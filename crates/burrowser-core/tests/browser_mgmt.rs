// Browser management: identity settings (proxy, start URL), clearing browsing data, disk size,
// kernel status, launch args, persona summary, thumbnails and page change tracking.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use burrowser_core::cdp::{CdpConnection, CdpPage};
use burrowser_core::engine::kernel::{bundle_version, kernel_status, version_from_product, KernelCache};
use burrowser_core::engine::launcher::{build_args, DebugTransport, LaunchSpec};
use burrowser_core::engine::persona::{build_fp_config, persona_summary, HostFacts, HostOs, Persona, ScreenFacts};
use burrowser_core::engine::profiles::{dir_size, Profiles};
use burrowser_core::{CoreError, MemorySecretStore, ProxyConfig, ProxyScheme, SecretStore};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn proxy(scheme: ProxyScheme, user: Option<&str>) -> ProxyConfig {
    ProxyConfig {
        scheme,
        host: "10.0.0.2".into(),
        port: 1080,
        username: user.map(str::to_string),
        password: user.map(|_| "pw".to_string()),
    }
}

#[test]
fn proxy_and_start_url_are_kept_in_identity_json_without_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let p = Profiles::new(dir.path().to_path_buf());
    let s = MemorySecretStore::default();
    let a = p.create("Alice").unwrap();
    assert_eq!(p.settings(&a.id).unwrap(), (None, None));

    p.set_proxy(&a.id, Some(proxy(ProxyScheme::Socks5, None)), &s).unwrap();
    p.set_start_url(&a.id, Some("https://example.com/start".into())).unwrap();
    let (px, start) = p.settings(&a.id).unwrap();
    assert_eq!(px.as_ref().map(ProxyConfig::server).as_deref(), Some("socks5://10.0.0.2:1080"));
    assert_eq!(start.as_deref(), Some("https://example.com/start"));
    assert_eq!(p.get(&a.id).unwrap().name, "Alice", "the rest of identity.json is kept");

    // Credentials are kept: the password in the secret store only (see tests/proxy.rs).
    p.set_proxy(&a.id, Some(proxy(ProxyScheme::Socks5, Some("u"))), &s).unwrap();
    let text = std::fs::read_to_string(dir.path().join(&a.id).join("identity.json")).unwrap();
    assert!(!text.contains("pw"), "no password on disk");

    // Bad input: only a domain, an IPv4 or an IPv6 address.
    for (host, port) in [
        ("", 80),
        ("a b", 80),
        ("u@h", 80),
        ("h/x", 80),
        ("h", 0),
        ("h:8080", 80),
        ("1.2.3.4:80", 80),
        ("%31.2.3.4", 80),
        ("ex%61mple.com", 80),
        ("[example.com]", 80),
        ("[1.2.3.4]", 80),
        ("[::1", 80),
        ("::g", 80),
        ("a,b", 80),
        ("a;b", 80),
        ("a\nb", 80),
        ("http://h", 80),
        ("h?x", 80),
        ("h#x", 80),
        ("a..b", 80),
    ] {
        let bad = ProxyConfig { scheme: ProxyScheme::Http, host: host.into(), port, username: None, password: None };
        assert!(matches!(p.set_proxy(&a.id, Some(bad), &s), Err(CoreError::InvalidInput(_))), "{host}:{port}");
    }
    // Stored normalised.
    for (host, stored, server) in [
        ("EXAMPLE.com", "example.com", "http://example.com:3128"),
        (" proxy.test ", "proxy.test", "http://proxy.test:3128"),
        ("bücher.de", "xn--bcher-kva.de", "http://xn--bcher-kva.de:3128"),
        ("0x7f.1", "127.0.0.1", "http://127.0.0.1:3128"),
        ("::1", "::1", "http://[::1]:3128"),
        ("[0:0::1]", "::1", "http://[::1]:3128"),
        ("[2001:DB8::1]", "2001:db8::1", "http://[2001:db8::1]:3128"),
    ] {
        let ok = ProxyConfig { scheme: ProxyScheme::Http, host: host.into(), port: 3128, username: None, password: None };
        p.set_proxy(&a.id, Some(ok), &s).unwrap();
        let got = p.settings(&a.id).unwrap().0.unwrap();
        assert_eq!(got.host, stored, "{host}");
        assert_eq!(got.server(), server);
        assert_eq!(p.launch_proxy(&a.id, &s).unwrap().as_deref(), Some(server));
    }
    for u in ["ftp://x.test/", "javascript:alert(1)", "file:///etc/passwd", "not a url"] {
        assert!(matches!(p.set_start_url(&a.id, Some(u.into())), Err(CoreError::InvalidInput(_))), "{u}");
    }

    // A proxy edited into identity.json by hand that no longer passes: no launch at all.
    let meta = dir.path().join(&a.id).join("identity.json");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&meta).unwrap()).unwrap();
    v["proxy"] = json!({ "scheme": "http", "host": "evil host,direct://", "port": 8080 });
    std::fs::write(&meta, v.to_string()).unwrap();
    assert!(matches!(p.launch_proxy(&a.id, &s), Err(CoreError::InvalidInput(_))));

    // Clearing.
    p.set_proxy(&a.id, None, &s).unwrap();
    p.set_start_url(&a.id, Some("  ".into())).unwrap();
    assert_eq!(p.settings(&a.id).unwrap(), (None, None));
    assert!(p.set_proxy("nobody", None, &s).is_err());
}

#[test]
fn proxy_server_brackets_ipv6_hosts() {
    let p = ProxyConfig { scheme: ProxyScheme::Https, host: "::1".into(), port: 8443, username: None, password: None };
    assert_eq!(p.server(), "https://[::1]:8443");
    let h = ProxyConfig { scheme: ProxyScheme::Http, host: "proxy.test".into(), port: 3128, username: None, password: None };
    assert_eq!(h.server(), "http://proxy.test:3128");
}

#[test]
fn launch_args_carry_the_proxy_and_end_with_the_start_url() {
    let spec = LaunchSpec {
        kernel: "/k/Chromium".into(),
        user_data_dir: "/p/a/user-data".into(),
        fp_config: "/p/a/fp-config.json".into(),
        license: "t".into(),
        extra_args: vec![],
        proxy_server: Some("socks5://10.0.0.2:1080".into()),
        start_url: Some("https://example.com/".into()),
        webauthn_store: None,
    };
    let a = build_args(&spec, DebugTransport::Pipe);
    assert!(a.iter().any(|x| x == "--proxy-server=socks5://10.0.0.2:1080"));
    assert_eq!(a.last().map(String::as_str), Some("https://example.com/"));
    let plain = build_args(&LaunchSpec { proxy_server: None, start_url: None, ..spec }, DebugTransport::Pipe);
    assert!(!plain.iter().any(|x| x.starts_with("--proxy-server")));
    assert_eq!(plain.last().map(String::as_str), Some("about:blank"));
    assert!(!plain.iter().any(|x| x.starts_with("--fp-webauthn")));
}

#[test]
fn launch_args_carry_the_passkey_store_only_when_the_profile_has_one() {
    let spec = LaunchSpec {
        kernel: "/k/Chromium".into(),
        user_data_dir: "/p/a/user-data".into(),
        fp_config: "/p/a/fp-config.json".into(),
        license: "t".into(),
        extra_args: vec![],
        proxy_server: None,
        start_url: None,
        webauthn_store: Some("/p/a/passkeys.json".into()),
    };
    let a = build_args(&spec, DebugTransport::Pipe);
    assert!(a.iter().any(|x| x == "--fp-webauthn-store=/p/a/passkeys.json"));
    assert!(!a.iter().any(|x| x.starts_with("--fp-webauthn-create")));
    let none = build_args(&LaunchSpec { webauthn_store: None, ..spec }, DebugTransport::Pipe);
    assert!(!none.iter().any(|x| x.contains("webauthn")));
}

#[test]
fn clearing_browsing_data_keeps_the_identity_and_survives_an_interrupted_clear() {
    let dir = tempfile::tempdir().unwrap();
    let p = Profiles::new(dir.path().to_path_buf());
    let a = p.create("Alice").unwrap();
    let idir = dir.path().join(&a.id);
    std::fs::write(p.persona_path(&a.id), b"{}").unwrap();
    let ud = p.user_data_dir(&a.id);
    std::fs::create_dir_all(ud.join("Default/Network")).unwrap();
    std::fs::write(ud.join("Default/Network/Cookies"), vec![0u8; 3000]).unwrap();
    std::fs::write(ud.join("Local State"), vec![0u8; 500]).unwrap();
    assert_eq!(dir_size(&ud), 3500);
    // Left over by a crash in an earlier clear.
    std::fs::create_dir_all(idir.join("user-data.clearing-1/Default")).unwrap();

    p.clear_user_data(&a.id).unwrap();
    assert!(!ud.join("Default/Network/Cookies").exists());
    assert_eq!(dir_size(&ud), 0);
    assert!(p.persona_path(&a.id).exists());
    assert_eq!(p.get(&a.id).unwrap().name, "Alice");
    let names: Vec<String> = std::fs::read_dir(&idir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into()).collect();
    assert!(!names.iter().any(|n| n.starts_with("user-data.clearing-")), "{names:?}");
    // Nothing to clear is fine.
    p.clear_user_data(&a.id).unwrap();
    assert!(matches!(p.clear_user_data("nobody"), Err(CoreError::UnknownIdentity(_))));
}

#[cfg(unix)]
#[test]
fn disk_size_does_not_follow_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let big = tempfile::tempdir().unwrap();
    std::fs::write(big.path().join("f"), vec![0u8; 10_000]).unwrap();
    std::fs::write(dir.path().join("a"), vec![0u8; 10]).unwrap();
    std::os::unix::fs::symlink(big.path(), dir.path().join("link")).unwrap();
    assert_eq!(dir_size(dir.path()), 10);
}

#[test]
fn kernel_status_reads_the_bundle_version_and_the_last_launch_cache() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("Chromium.app/Contents");
    std::fs::create_dir_all(app.join("MacOS")).unwrap();
    let bin = app.join("MacOS/Chromium");
    std::fs::write(&bin, b"").unwrap();
    std::fs::write(
        app.join("Info.plist"),
        "<plist><dict><key>CFBundleName</key><string>Chromium</string>\n<key>CFBundleShortVersionString</key>\n\t<string>158.0.8127.37</string></dict></plist>",
    )
    .unwrap();
    assert_eq!(bundle_version(&bin).as_deref(), Some("158.0.8127.37"));

    let cache_file = dir.path().join("kernel.json");
    assert_eq!(KernelCache::load(&cache_file), None);
    let s = kernel_status(&bin, None);
    assert!(s.found);
    assert_eq!(s.version.as_deref(), Some("158.0.8127.37"));
    assert_eq!(s.supports_presence, None, "never launched");

    let cache = KernelCache { path: bin.display().to_string(), version: Some("1.2".into()), supports_presence: Some(true) };
    cache.save(&cache_file).unwrap();
    let loaded = KernelCache::load(&cache_file);
    assert_eq!(loaded.as_ref(), Some(&cache));
    let s = kernel_status(&bin, loaded.clone());
    assert_eq!(s.supports_presence, Some(true));
    assert_eq!(s.version.as_deref(), Some("158.0.8127.37"), "the bundle wins over the cache");

    // Without a bundle (Windows, Linux) the cached version is used; another path's cache is not.
    let plain = dir.path().join("chrome");
    std::fs::write(&plain, b"").unwrap();
    let mine = KernelCache { path: plain.display().to_string(), ..cache.clone() };
    assert_eq!(kernel_status(&plain, Some(mine)).version.as_deref(), Some("1.2"));
    let s = kernel_status(&plain, loaded);
    assert_eq!((s.version, s.supports_presence), (None, None));
    let missing = kernel_status(&dir.path().join("none"), None);
    assert!(!missing.found);

    assert_eq!(version_from_product("Chrome/158.0.8127.37").as_deref(), Some("158.0.8127.37"));
    assert_eq!(version_from_product("HeadlessChrome/"), None);
}

#[test]
fn persona_summary_reflects_the_fp_config() {
    let host = HostFacts {
        os: HostOs::Mac,
        arch: "arm64".into(),
        locale: Some("zh-CN".into()),
        timezone: Some("Asia/Shanghai".into()),
        cores: 10,
        memory_bytes: Some(16 * 1024 * 1024 * 1024),
        screen: Some(ScreenFacts { width: 1512, height: 982, avail_width: 1512, avail_height: 944, device_pixel_ratio: 2.0 }),
    };
    let p = Persona::load_or_create(&tempfile::tempdir().unwrap().path().join("p.json")).unwrap();
    let s = persona_summary(&build_fp_config(&p, &host, "alice", None, false));
    assert_eq!(s.os, "macOS");
    assert_eq!(s.screen.as_deref(), Some("1512x982"));
    assert_eq!(s.language.as_deref(), Some("zh-CN"));
    assert_eq!(s.timezone.as_deref(), Some("Asia/Shanghai"));
    assert_eq!(s.hardware_concurrency, 10);
    assert_eq!(s.device_memory_gb, Some(16.0));
    assert_eq!(s.browser_version, None);
    let v = serde_json::to_value(&s).unwrap();
    assert!(v.get("hardwareConcurrency").is_some() && v.get("deviceMemoryGb").is_some(), "camelCase: {v}");
}

#[test]
fn the_memory_secret_store_gets_sets_and_deletes() {
    let s = MemorySecretStore::default();
    assert_eq!(s.get("k").unwrap(), None);
    s.set("k", "v").unwrap();
    assert_eq!(s.get("k").unwrap().as_deref(), Some("v"));
    s.delete("k").unwrap();
    s.delete("k").unwrap();
    assert_eq!(s.get("k").unwrap(), None);
}

// ---- page: thumbnails and change tracking, against a fake browser on a pipe ----

type Log = Arc<Mutex<Vec<(String, Value)>>>;

fn fake_browser() -> (Arc<CdpConnection>, Log, tokio::sync::mpsc::UnboundedSender<Value>) {
    let (c, l, e, _) = fake_browser_failing();
    (c, l, e)
}

/// Like fake_browser; captures fail while the flag is set.
fn fake_browser_failing() -> (Arc<CdpConnection>, Log, tokio::sync::mpsc::UnboundedSender<Value>, Arc<AtomicBool>) {
    let (c, l, e, f, _) = fake_browser_full();
    (c, l, e, f)
}

/// Also returns the url and title the browser reports for T1 (changeable; no event says so).
#[allow(clippy::type_complexity)]
fn fake_browser_full() -> (Arc<CdpConnection>, Log, tokio::sync::mpsc::UnboundedSender<Value>, Arc<AtomicBool>, Arc<Mutex<(String, String)>>) {
    let fail = Arc::new(AtomicBool::new(false));
    let f = fail.clone();
    let title = Arc::new(Mutex::new(("http://127.0.0.1:47911/start".to_string(), "Start page".to_string())));
    let tt = title.clone();
    let (ours, theirs) = tokio::io::duplex(1 << 20);
    let (r, w) = tokio::io::split(ours);
    let conn = CdpConnection::from_pipe(r, w);
    let (tr, mut tw) = tokio::io::split(theirs);
    let log: Log = Arc::new(Mutex::new(vec![]));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let l = log.clone();
    let reply_tx = tx.clone();
    tokio::spawn(async move {
        let mut r = BufReader::new(tr);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            if r.read_until(0, &mut buf).await.unwrap_or(0) == 0 {
                break;
            }
            buf.pop();
            let m: Value = serde_json::from_slice(&buf).unwrap();
            let method = m["method"].as_str().unwrap().to_string();
            l.lock().unwrap().push((method.clone(), m["params"].clone()));
            if method == "Page.captureScreenshot" && f.load(Ordering::SeqCst) {
                let _ = reply_tx.send(json!({ "id": m["id"], "error": { "code": -32000, "message": "Unable to capture screenshot" } }));
                continue;
            }
            let res = match method.as_str() {
                "Target.attachToTarget" => json!({ "sessionId": "S1" }),
                "Page.getFrameTree" => json!({ "frameTree": { "frame": { "id": "T1", "url": "about:blank" } } }),
                "Page.createIsolatedWorld" => json!({ "executionContextId": 42 }),
                "Page.getLayoutMetrics" => {
                    json!({
                    "cssVisualViewport": { "pageX": 0.0, "pageY": 120.0, "clientWidth": 1280.0, "clientHeight": 800.0 },
                    "visualViewport": { "clientWidth": 2560.0, "clientHeight": 1600.0 }
                })
                }
                "Page.captureScreenshot" => json!({ "data": "/9j/AAEC" }),
                // The start page finished loading before attach: no event will say so.
                "Target.getTargetInfo" => {
                    let (u, t) = tt.lock().unwrap().clone();
                    json!({ "targetInfo": { "targetId": "T1", "type": "page", "url": u, "title": t } })
                }
                _ => json!({}),
            };
            let _ = reply_tx.send(json!({ "id": m["id"], "result": res }));
        }
    });
    tokio::spawn(async move {
        while let Some(v) = rx.recv().await {
            let mut b = v.to_string().into_bytes();
            b.push(0);
            if tw.write_all(&b).await.is_err() {
                break;
            }
        }
    });
    (conn, log, tx, fail, title)
}

#[tokio::test]
async fn thumbnails_are_jpeg_of_the_viewport_scaled_and_rate_limited_per_page() {
    let (conn, log, _ev) = fake_browser();
    let page = CdpPage::attach(conn, "T1").await.unwrap();
    let a = page.thumbnail(320).await.unwrap();
    assert_eq!(a, vec![0xff, 0xd8, 0xff, 0x00, 0x01, 0x02]);
    let caps: Vec<Value> = log.lock().unwrap().iter().filter(|(m, _)| m == "Page.captureScreenshot").map(|(_, p)| p.clone()).collect();
    assert_eq!(
        caps,
        vec![json!({
            "format": "jpeg", "quality": 60, "fromSurface": true,
            "clip": { "x": 0.0, "y": 120.0, "width": 1280.0, "height": 800.0, "scale": 0.125 }
        })]
    );
    // Within 2 s: the same bytes, no new capture.
    let b = page.thumbnail(320).await.unwrap();
    assert_eq!(a, b);
    let n = log.lock().unwrap().iter().filter(|(m, _)| m == "Page.captureScreenshot").count();
    assert_eq!(n, 1);
    // Nothing that could raise or focus the window.
    let methods: Vec<String> = log.lock().unwrap().iter().map(|(m, _)| m.clone()).collect();
    assert!(!methods.iter().any(|m| m == "Page.bringToFront" || m.starts_with("Emulation.") || m == "Runtime.enable"), "{methods:?}");
    // 320 px wide output: 1280 CSS px x 0.125 x devicePixelRatio 2. Wider than the page: never upscaled.
    tokio::time::sleep(Duration::from_millis(2050)).await;
    page.thumbnail(4000).await.unwrap();
    let last = log.lock().unwrap().iter().rev().find(|(m, _)| m == "Page.captureScreenshot").unwrap().1.clone();
    assert_eq!(last["clip"]["scale"], 1.0);
}

#[tokio::test]
async fn url_title_and_navigation_changes_move_the_change_counter() {
    let (conn, _log, ev, _fail, state) = fake_browser_full();
    let page = CdpPage::attach(conn, "T1").await.unwrap();
    let mut ch = page.changes();
    let info = |url: &str, title: &str| {
        json!({ "method": "Target.targetInfoChanged", "params": { "targetInfo": { "targetId": "T1", "type": "page", "url": url, "title": title } } })
    };
    *state.lock().unwrap() = ("https://a.test/".into(), "A".into());
    ev.send(info("https://a.test/", "A")).unwrap();
    tokio::time::timeout(Duration::from_secs(2), ch.changed()).await.unwrap().unwrap();
    assert_eq!(page.last_url().as_deref(), Some("https://a.test/"));
    assert_eq!(page.last_title().as_deref(), Some("A"));
    let seen = *ch.borrow_and_update();

    // The same info again is not a change; another target's is not ours.
    ev.send(info("https://a.test/", "A")).unwrap();
    ev.send(json!({ "method": "Target.targetInfoChanged", "params": { "targetInfo": { "targetId": "T9", "url": "https://x.test/", "title": "X" } } })).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(*ch.borrow(), seen);
    assert_eq!(page.last_url().as_deref(), Some("https://a.test/"));

    // A main-frame navigation of our page.
    *state.lock().unwrap() = ("https://b.test/".into(), "B".into());
    ev.send(json!({ "method": "Page.frameNavigated", "sessionId": "S1", "params": { "frame": { "id": "T1", "url": "https://b.test/" } } })).unwrap();
    tokio::time::timeout(Duration::from_secs(2), ch.changed()).await.unwrap().unwrap();
    assert_eq!(page.last_url().as_deref(), Some("https://b.test/"));
}

#[tokio::test]
async fn the_thumbnail_rate_limit_is_per_width_and_covers_failed_captures() {
    let (conn, log, _ev, fail) = fake_browser_failing();
    let page = CdpPage::attach(conn, "T1").await.unwrap();
    let captures = || log.lock().unwrap().iter().filter(|(m, _)| m == "Page.captureScreenshot").count();
    page.thumbnail(320).await.unwrap();
    page.thumbnail(640).await.unwrap();
    assert_eq!(captures(), 2, "another width is another image");
    let last = log.lock().unwrap().iter().rev().find(|(m, _)| m == "Page.captureScreenshot").unwrap().1.clone();
    assert_eq!(last["clip"]["scale"], 0.25);
    page.thumbnail(320).await.unwrap();
    page.thumbnail(640).await.unwrap();
    assert_eq!(captures(), 2);

    // A failing capture is not retried within 2 s either.
    fail.store(true, Ordering::SeqCst);
    let e1 = page.thumbnail(100).await.unwrap_err();
    let e2 = page.thumbnail(100).await.unwrap_err();
    assert_eq!(captures(), 3, "{e1} / {e2}");
    assert!(e2.to_string().contains("Unable to capture screenshot"), "{e2}");
    assert_eq!(std::mem::discriminant(&e1), std::mem::discriminant(&e2), "the cached error keeps its variant");
    assert_eq!(e1.to_string(), e2.to_string());
    fail.store(false, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(2050)).await;
    page.thumbnail(100).await.unwrap();
    assert_eq!(captures(), 4);
}

#[tokio::test]
async fn url_and_title_are_seeded_from_the_target_after_attach() {
    let (conn, log, ev) = fake_browser();
    let page = CdpPage::attach(conn, "T1").await.unwrap();
    assert_eq!(page.last_url().as_deref(), Some("http://127.0.0.1:47911/start"));
    assert_eq!(page.last_title().as_deref(), Some("Start page"));
    // Asked once discovery is on, so a later change cannot slip between the two.
    let methods: Vec<String> = log.lock().unwrap().iter().map(|(m, _)| m.clone()).collect();
    let disc = methods.iter().position(|m| m == "Target.setDiscoverTargets").unwrap();
    let info = methods.iter().position(|m| m == "Target.getTargetInfo").unwrap();
    assert!(disc < info, "{methods:?}");
    // A title set later (after the document parsed <title>) still arrives.
    let mut ch = page.changes();
    ev.send(json!({ "method": "Target.targetInfoChanged", "params": { "targetInfo": { "targetId": "T1", "type": "page", "url": "http://127.0.0.1:47911/start", "title": "Welcome" } } })).unwrap();
    tokio::time::timeout(Duration::from_secs(2), ch.changed()).await.unwrap().unwrap();
    assert_eq!(page.last_title().as_deref(), Some("Welcome"));
}

#[tokio::test]
async fn a_title_set_later_is_picked_up_without_any_title_event() {
    // Chrome sends no targetInfoChanged when only the title changes.
    let (conn, log, ev, _fail, title) = fake_browser_full();
    let page = CdpPage::attach(conn, "T1").await.unwrap();
    assert_eq!(page.last_title().as_deref(), Some("Start page"));
    let mut ch = page.changes();

    // After a load event the browser is asked again.
    title.lock().unwrap().1 = "Loaded".into();
    ev.send(json!({ "method": "Page.loadEventFired", "sessionId": "S1", "params": { "timestamp": 1.0 } })).unwrap();
    tokio::time::timeout(Duration::from_secs(1), ch.changed()).await.expect("refreshed on load").unwrap();
    assert_eq!(page.last_title().as_deref(), Some("Loaded"));

    // A script sets the title with no page event at all: the poll finds it.
    title.lock().unwrap().1 = "(3) Inbox".into();
    tokio::time::timeout(Duration::from_secs(3), ch.changed()).await.expect("found by the poll").unwrap();
    assert_eq!(page.last_title().as_deref(), Some("(3) Inbox"));
    let asks = log.lock().unwrap().iter().filter(|(m, _)| m == "Target.getTargetInfo").count();
    assert!(asks >= 3, "{asks}");
    // Only browser-side commands: nothing was sent to the page for this.
    assert!(!log.lock().unwrap().iter().any(|(m, _)| m == "Runtime.enable"));
}
