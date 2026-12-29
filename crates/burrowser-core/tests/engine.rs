// Engine: kernel path, profiles, host-consistent persona, fp-config, launcher args,
// /json/version polling, startup retry rules.
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use burrowser_core::engine::kernel::resolve_kernel_path;
use burrowser_core::engine::launcher::{
    close_left_running, build_args, classify_exit, launch_with_retry, parse_devtools_active_port, poll_devtools_active_port, DebugTransport,
    LaunchSpec, StderrTail,
};
use burrowser_core::engine::persona::{
    build_fp_config, device_memory_gb, languages_for, normalize_locale, HostFacts, HostOs, Persona, ScreenFacts,
};
use burrowser_core::engine::profiles::{slugify, Profiles};
use burrowser_core::CoreError;
use serde_json::{json, Value};

// ---- kernel path ----

#[test]
fn kernel_path_env_overrides_config_and_config_overrides_default() {
    let cfg = Some(PathBuf::from("/cfg/Chromium"));
    assert_eq!(resolve_kernel_path(cfg.clone(), Some("/env/Chromium".into())), PathBuf::from("/env/Chromium"));
    assert_eq!(resolve_kernel_path(cfg, None), PathBuf::from("/cfg/Chromium"));
    let d = resolve_kernel_path(None, Some(String::new()));
    if cfg!(target_os = "macos") {
        assert!(d.ends_with("chromium-build/v158/pkg/Chromium.app/Contents/MacOS/Chromium"), "{d:?}");
    }
}

// ---- profiles ----

#[test]
fn slugify_makes_ascii_ids() {
    assert_eq!(slugify("Alice Work"), "alice-work");
    assert_eq!(slugify("  --Shop__Bot 2!! "), "shop-bot-2");
    assert_eq!(slugify("\u{5f20}\u{4e09}"), "identity");
    assert_eq!(slugify(&"x".repeat(80)).len(), 40);
}

#[test]
fn profiles_create_list_rename_delete() {
    let tmp = tempfile::tempdir().unwrap();
    let p = Profiles::new(tmp.path().to_path_buf());
    assert!(p.list().unwrap().is_empty());
    let a = p.create("Alice").unwrap();
    let a2 = p.create("alice").unwrap();
    assert_eq!(a.id, "alice");
    assert_eq!(a2.id, "alice-2");
    assert_eq!(a.name, "Alice");
    assert!(a.created_at > 1_700_000_000_000);
    assert_eq!(a.last_used_at, None);
    let meta: Value = serde_json::from_str(&std::fs::read_to_string(tmp.path().join("alice/identity.json")).unwrap()).unwrap();
    assert_eq!(meta["name"], "Alice");

    p.touch("alice").unwrap();
    assert!(p.get("alice").unwrap().last_used_at.is_some());
    p.rename("alice", "Alice Work").unwrap();
    assert_eq!(p.get("alice").unwrap().name, "Alice Work");
    assert_eq!(p.list().unwrap().len(), 2);

    assert_eq!(p.resolve_or_create("Alice Work").unwrap().id, "alice");
    assert_eq!(p.resolve_or_create("alice-2").unwrap().id, "alice-2");
    assert_eq!(p.resolve_or_create("bob").unwrap().id, "bob");
    assert_eq!(p.list().unwrap().len(), 3);

    p.delete("alice-2").unwrap();
    assert!(!tmp.path().join("alice-2").exists());
    assert!(matches!(p.delete("alice-2"), Err(CoreError::UnknownIdentity(_))));
    assert!(matches!(p.rename("nope", "x"), Err(CoreError::UnknownIdentity(_))));
    assert!(matches!(p.create("   "), Err(CoreError::InvalidName(_))));
    assert!(matches!(p.rename("alice", "a\nb"), Err(CoreError::InvalidName(_))));
}

#[test]
fn groups_round_trip_and_are_normalized() {
    let tmp = tempfile::tempdir().unwrap();
    let p = Profiles::new(tmp.path().to_path_buf());
    let a = p.create("Alice").unwrap();
    assert!(a.groups.is_empty());
    // no groups: nothing written, so older builds read the file unchanged
    let meta: Value = serde_json::from_str(&std::fs::read_to_string(tmp.path().join("alice/identity.json")).unwrap()).unwrap();
    assert!(meta.get("groups").is_none());
    let stored = p.set_groups("alice", &[" Work ".into(), "".into(), "work".into(), "Shopping".into()]).unwrap();
    assert_eq!(stored, ["Work", "Shopping"]);
    assert_eq!(p.get("alice").unwrap().groups, ["Work", "Shopping"]);
    assert_eq!(p.list().unwrap()[0].groups, ["Work", "Shopping"]);
    let meta: Value = serde_json::from_str(&std::fs::read_to_string(tmp.path().join("alice/identity.json")).unwrap()).unwrap();
    assert_eq!(meta["groups"], serde_json::json!(["Work", "Shopping"]));
    // other settings survive a groups change and the other way round
    p.rename("alice", "Alice W").unwrap();
    assert_eq!(p.get("alice").unwrap().groups, ["Work", "Shopping"]);
    assert!(matches!(p.set_groups("alice", &["a\nb".into()]), Err(CoreError::InvalidInput(_))));
    assert!(matches!(p.set_groups("alice", &["x".repeat(41)]), Err(CoreError::InvalidInput(_))));
    let many: Vec<String> = (0..21).map(|i| format!("g{i}")).collect();
    assert!(matches!(p.set_groups("alice", &many), Err(CoreError::InvalidInput(_))));
    assert!(matches!(p.set_groups("nope", &[]), Err(CoreError::UnknownIdentity(_))));
    assert!(p.set_groups("alice", &[]).unwrap().is_empty());
    assert!(p.get("alice").unwrap().groups.is_empty());
}

#[test]
fn concurrent_changes_to_one_identity_are_neither_lost_nor_corrupting() {
    let tmp = tempfile::tempdir().unwrap();
    let p = Profiles::new(tmp.path().to_path_buf());
    p.create("Alice").unwrap();
    let mut handles = vec![];
    // agents opening the identity touch it again and again, from separate Profiles values
    for _ in 0..6 {
        let q = Profiles::new(tmp.path().to_path_buf());
        handles.push(std::thread::spawn(move || {
            for _ in 0..60 {
                q.touch("alice").unwrap();
                // a reader never sees a missing or partial file
                q.get("alice").unwrap();
            }
        }));
    }
    // meanwhile the person saves groups and a start page once each
    let q = p.clone();
    handles.push(std::thread::spawn(move || {
        q.set_groups("alice", &["Work".into()]).unwrap();
        q.set_start_url("alice", Some("https://example.com/".into())).unwrap();
    }));
    for h in handles {
        h.join().unwrap();
    }
    let a = p.get("alice").unwrap();
    assert_eq!(a.groups, ["Work"], "a concurrent touch must not drop the groups");
    assert_eq!(p.settings("alice").unwrap().1.as_deref(), Some("https://example.com/"));
    assert!(a.last_used_at.is_some());
    let leftovers: Vec<_> = std::fs::read_dir(tmp.path().join("alice"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "no temp files left behind");
}

#[test]
fn identity_files_without_groups_still_load() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("old")).unwrap();
    std::fs::write(tmp.path().join("old/identity.json"), r#"{"name":"Old","createdAt":5,"lastUsedAt":null,"startUrl":"https://example.com/"}"#).unwrap();
    let p = Profiles::new(tmp.path().to_path_buf());
    let old = p.get("old").unwrap();
    assert_eq!(old.name, "Old");
    assert!(old.groups.is_empty());
    p.set_groups("old", &["Work".into()]).unwrap();
    // the rest of the old file is kept
    assert_eq!(p.settings("old").unwrap().1.as_deref(), Some("https://example.com/"));
}

#[test]
fn all_groups_lists_each_group_once() {
    let ident = |name: &str, groups: &[&str]| burrowser_core::IdentityInfo {
        id: name.to_lowercase(),
        name: name.into(),
        created_at: 1,
        last_used_at: None,
        groups: groups.iter().map(|g| g.to_string()).collect(),
    };
    let list = [ident("A", &["Work", "shop"]), ident("B", &["work"]), ident("C", &[])];
    assert_eq!(burrowser_core::engine::profiles::all_groups(&list), ["shop", "Work"]);
}

#[test]
fn mcp_resolution_prefers_exact_names_over_ids() {
    let tmp = tempfile::tempdir().unwrap();
    let p = Profiles::new(tmp.path().to_path_buf());
    let upper = p.create("Alice").unwrap();
    let lower = p.create("alice").unwrap();
    assert_eq!((upper.id.as_str(), lower.id.as_str()), ("alice", "alice-2"));
    // "alice" is the id of "Alice" but the exact name of the second identity: the name wins.
    assert_eq!(p.resolve_or_create("alice").unwrap().id, "alice-2");
    assert_eq!(p.resolve_or_create("Alice").unwrap().id, "alice");
    // No name matches: fall back to the id.
    assert_eq!(p.resolve_or_create("alice-2").unwrap().id, "alice-2");
    assert_eq!(p.list().unwrap().len(), 2);
    // The UI path takes ids only.
    assert_eq!(p.get("alice").unwrap().name, "Alice");
    assert!(matches!(p.get("Alice"), Err(CoreError::UnknownIdentity(_))));
}

#[test]
fn profiles_reject_path_traversal_ids() {
    let tmp = tempfile::tempdir().unwrap();
    let p = Profiles::new(tmp.path().join("profiles"));
    assert!(p.delete("../x").is_err());
    assert!(p.get("..").is_err());
}

// ---- persona ----

fn host() -> HostFacts {
    HostFacts {
        os: HostOs::Mac,
        arch: "aarch64".into(),
        cores: 10,
        memory_bytes: Some(16 * 1024 * 1024 * 1024),
        screen: Some(ScreenFacts { width: 1512, height: 982, avail_width: 1512, avail_height: 944, device_pixel_ratio: 2.0 }),
        timezone: Some("Asia/Shanghai".into()),
        locale: Some("zh-CN".into()),
    }
}

#[test]
fn persona_is_created_once_and_stable() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("persona.json");
    let a = Persona::load_or_create(&path).unwrap();
    let b = Persona::load_or_create(&path).unwrap();
    assert_eq!(a, b);
    assert_eq!(a.seed.len(), 16);
    assert!(a.seed.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(a.canvas_seed, a.audio_seed);
    let other = Persona::load_or_create(&tmp.path().join("other.json")).unwrap();
    assert_ne!(a.seed, other.seed, "each identity gets its own seed");
    assert!(!tmp.path().join("persona.json.tmp").exists(), "written through a temp file");
}

#[test]
fn a_corrupt_persona_is_reported_and_only_replaced_on_request() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("persona.json");
    std::fs::write(&path, b"{\"version\": 1, \"seed\": ").unwrap();
    let e = Persona::load_or_create(&path).unwrap_err();
    assert!(matches!(e, CoreError::CorruptPersona(_)), "{e}");
    assert!(e.to_string().contains("persona.json"), "{e}");
    // Untouched: the person decides.
    assert_eq!(std::fs::read(&path).unwrap(), b"{\"version\": 1, \"seed\": ");
    let fresh = Persona::regenerate(&path).unwrap();
    assert_eq!(Persona::load_or_create(&path).unwrap(), fresh);
}

#[test]
fn fp_config_follows_the_host_and_uses_only_documented_keys() {
    let p = Persona::load_or_create(&tempfile::tempdir().unwrap().path().join("p.json")).unwrap();
    let c = build_fp_config(&p, &host(), "alice", None, false);
    assert_eq!(c["version"], 1);
    assert_eq!(c["seed"], p.seed.as_str());
    assert_eq!(c["label"], "alice");
    assert_eq!(c["timezone"], "Asia/Shanghai");
    assert_eq!(
        c["navigator"],
        json!({ "platform": "MacIntel", "language": "zh-CN", "languages": ["zh-CN", "zh"], "hardwareConcurrency": 10, "deviceMemory": 16.0 })
    );
    assert_eq!(
        c["screen"],
        json!({ "width": 1512, "height": 982, "availWidth": 1512, "availHeight": 944, "devicePixelRatio": 2.0 })
    );
    assert_eq!(c["canvas"]["seed"], p.canvas_seed.as_str());
    assert_eq!(c["audio"]["seed"], p.audio_seed.as_str());
    assert_eq!(c["domrect"]["seed"], p.domrect_seed.as_str());
    // Host identity is real: never spoof UA, GPU or fonts.
    let example: Value =
        serde_json::from_str(include_str!("fixtures/fp-config.example.json")).unwrap();
    for (k, v) in c.as_object().unwrap() {
        assert!(example.get(k).is_some(), "undocumented top-level key {k}");
        if let (Some(obj), Some(ex)) = (v.as_object(), example[k].as_object()) {
            for sub in obj.keys() {
                assert!(ex.contains_key(sub), "undocumented key {k}.{sub}");
            }
        }
    }
    assert!(c["navigator"].get("userAgent").is_none());
    assert!(c.get("webgl").is_none());
    assert!(c.get("fonts").is_none());
}

#[test]
fn fp_config_omits_what_the_host_could_not_tell() {
    let p = Persona::load_or_create(&tempfile::tempdir().unwrap().path().join("p.json")).unwrap();
    let h = HostFacts { screen: None, timezone: None, locale: None, memory_bytes: None, os: HostOs::Linux, ..host() };
    let c = build_fp_config(&p, &h, "x", None, false);
    assert!(c.get("screen").is_none());
    assert!(c.get("timezone").is_none());
    assert!(c["navigator"].get("language").is_none());
    assert!(c["navigator"].get("deviceMemory").is_none());
    assert_eq!(c["navigator"]["platform"], "Linux aarch64");
    assert_eq!(c["navigator"]["hardwareConcurrency"], 10);
}

#[test]
fn fp_config_is_stable_for_the_same_identity_and_host() {
    let dir = tempfile::tempdir().unwrap();
    let a = build_fp_config(&Persona::load_or_create(&dir.path().join("p.json")).unwrap(), &host(), "a", None, false);
    let b = build_fp_config(&Persona::load_or_create(&dir.path().join("p.json")).unwrap(), &host(), "a", None, false);
    assert_eq!(a, b);
}

#[test]
fn device_memory_matches_chrome_buckets() {
    // blink ApproximatedDeviceMemory (158): nearest power of two in MiB, ties go down,
    // clamped to [2, 32] GiB on desktop.
    let gb = 1024u64 * 1024 * 1024;
    assert_eq!(device_memory_gb(16 * gb), 16.0);
    assert_eq!(device_memory_gb(8 * gb), 8.0);
    assert_eq!(device_memory_gb(4 * gb), 4.0);
    assert_eq!(device_memory_gb(3 * gb), 2.0, "a tie rounds down");
    assert_eq!(device_memory_gb(6 * gb), 4.0, "a tie rounds down");
    assert_eq!(device_memory_gb(6 * gb + gb / 2), 8.0);
    assert_eq!(device_memory_gb(6 * gb - gb / 2), 4.0);
    assert_eq!(device_memory_gb(gb / 8), 2.0);
    assert_eq!(device_memory_gb(128 * gb), 32.0);
}

#[test]
fn locales_are_normalized_to_navigator_language() {
    assert_eq!(normalize_locale("en-US").as_deref(), Some("en-US"));
    assert_eq!(normalize_locale("en_US.UTF-8").as_deref(), Some("en-US"));
    assert_eq!(normalize_locale("zh-Hans-CN").as_deref(), Some("zh-CN"));
    assert_eq!(normalize_locale("zh-Hant-TW").as_deref(), Some("zh-TW"));
    assert_eq!(normalize_locale("zh-Hans").as_deref(), Some("zh-CN"));
    assert_eq!(normalize_locale("de").as_deref(), Some("de"));
    assert_eq!(normalize_locale("C"), None);
    assert_eq!(normalize_locale("POSIX"), None);
    assert_eq!(languages_for("zh-CN"), vec!["zh-CN", "zh"]);
    assert_eq!(languages_for("de"), vec!["de"]);
}

#[test]
fn detected_host_is_consistent_with_this_machine() {
    let h = HostFacts::detect();
    let cores = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(0);
    assert_eq!(h.cores, cores);
    if cfg!(target_os = "macos") {
        assert_eq!(h.os, HostOs::Mac);
        assert!(h.memory_bytes.unwrap() > 1 << 30);
    }
    if let Some(s) = &h.screen {
        assert!(s.width >= s.avail_width && s.height >= s.avail_height && s.avail_height > 0);
    }
    if let Some(tz) = &h.timezone {
        assert!(tz.contains('/') || tz == "UTC" || tz == "GMT", "{tz}");
    }
}

// ---- launcher ----

fn spec() -> LaunchSpec {
    LaunchSpec {
        kernel: "/k/Chromium".into(),
        user_data_dir: "/p/alice/user-data".into(),
        fp_config: "/p/alice/fp-config.json".into(),
        license: "tok.sig".into(),
        extra_args: vec!["--lang=en".into()],
        proxy_server: None,
        start_url: None,
        webauthn_store: None,
    }
}

#[test]
fn launcher_args_follow_the_kernel_conventions() {
    let a = build_args(&spec(), DebugTransport::Pipe);
    assert!(!a.iter().any(|x| x.starts_with("--remote-debugging-port")), "no TCP port with the pipe");
    let w = build_args(&spec(), DebugTransport::PortFile);
    assert!(w.iter().any(|x| x == "--remote-debugging-port=0"));
    assert!(!w.iter().any(|x| x == "--remote-debugging-pipe"));
    assert_eq!(DebugTransport::native(), if cfg!(unix) { DebugTransport::Pipe } else { DebugTransport::PortFile });
    for want in [
        "--user-data-dir=/p/alice/user-data",
        "--fp-config=/p/alice/fp-config.json",
        "--fp-license=tok.sig",
        "--remote-debugging-pipe",
        "--fp-no-activate",
        "--fp-product-name=Burrowser",
        "--no-first-run",
        "--no-default-browser-check",
        "--hide-crash-restore-bubble",
        "--lang=en",
    ] {
        assert!(a.iter().any(|x| x == want), "missing {want} in {a:?}");
    }
    assert_eq!(a.last().map(String::as_str), Some("about:blank"));
    assert!(!a.iter().any(|x| x.contains("AppleLanguages")), "the kernel takes the app locale from fp-config, -AppleLanguages is unnecessary");
    assert!(!a.iter().any(|x| x.starts_with("--remote-debugging-address")));
}

#[test]
fn stderr_tail_keeps_the_last_4_kb() {
    let mut t = StderrTail::default();
    t.push(&vec![b'a'; 5000]);
    t.push(b"END");
    let s = t.text();
    assert_eq!(s.len(), 4096);
    assert!(s.ends_with("END"));
}

#[test]
fn exit_classification_matches_kernel_messages() {
    let lic = classify_exit("[1:1:ERROR:fp_license.cc(334)] fp-license: invalid or expired license token; refusing to start.\n");
    // without the log line's process ids, time and source file: people read this
    assert!(matches!(&lic, CoreError::LicenseRejected(m) if m == "invalid or expired license token; refusing to start."), "{lic}");
    let miss = classify_exit("fp-license: missing license token; refusing to start.");
    assert!(matches!(miss, CoreError::LicenseRejected(_)));
    let mi = classify_exit("fp-license: concurrent instance limit (1) reached; refusing to start.");
    assert!(matches!(mi, CoreError::ConcurrencyLimit(_)));
    let crash = classify_exit("Received signal 11 SEGV_MAPERR");
    assert!(matches!(crash, CoreError::StartupCrash(_)));
}

#[tokio::test]
async fn retries_startup_crashes_up_to_two_times() {
    let n = Arc::new(AtomicU32::new(0));
    let c = n.clone();
    let r: Result<u32, CoreError> = launch_with_retry(2, move |attempt| {
        let c = c.clone();
        async move {
            c.fetch_add(1, Ordering::SeqCst);
            if attempt < 2 {
                Err(CoreError::StartupCrash("segv".into()))
            } else {
                Ok(attempt)
            }
        }
    })
    .await;
    assert_eq!(r.unwrap(), 2);
    assert_eq!(n.load(Ordering::SeqCst), 3);

    let n2 = Arc::new(AtomicU32::new(0));
    let c2 = n2.clone();
    let r2: Result<(), CoreError> = launch_with_retry(2, move |_| {
        let c = c2.clone();
        async move {
            c.fetch_add(1, Ordering::SeqCst);
            Err(CoreError::StartupCrash("segv".into()))
        }
    })
    .await;
    assert!(matches!(r2, Err(CoreError::StartupCrash(_))));
    assert_eq!(n2.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn license_concurrency_and_timeout_failures_are_not_retried() {
    for err in [
        CoreError::LicenseRejected("x".into()),
        CoreError::ConcurrencyLimit("x".into()),
        CoreError::StartupTimeout("x".into()),
    ] {
        let n = Arc::new(AtomicU32::new(0));
        let c = n.clone();
        let e = Arc::new(Mutex::new(Some(err)));
        let r: Result<(), CoreError> = launch_with_retry(2, move |_| {
            let c = c.clone();
            let e = e.lock().unwrap().take();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                Err(e.unwrap_or(CoreError::Other("again".into())))
            }
        })
        .await;
        assert!(r.is_err());
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn devtools_active_port_names_the_browser_endpoint() {
    assert_eq!(
        parse_devtools_active_port("53123\n/devtools/browser/abc-def\n").as_deref(),
        Some("ws://127.0.0.1:53123/devtools/browser/abc-def")
    );
    assert_eq!(parse_devtools_active_port("53123\n"), None, "half written");
    assert_eq!(parse_devtools_active_port("0\n/devtools/browser/x"), None);
    assert_eq!(parse_devtools_active_port(""), None);
}

#[tokio::test]
async fn devtools_active_port_polling_waits_and_stops_on_exit_or_timeout() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let d = dir.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        std::fs::write(d.join("DevToolsActivePort"), "4242\n/devtools/browser/zz\n").unwrap();
    });
    let ws = poll_devtools_active_port(&dir, Duration::from_secs(5), || false).await.unwrap();
    assert_eq!(ws, "ws://127.0.0.1:4242/devtools/browser/zz");

    let empty = tempfile::tempdir().unwrap();
    let exited = poll_devtools_active_port(empty.path(), Duration::from_secs(5), || true).await.unwrap_err();
    assert!(matches!(exited, CoreError::StartupCrash(_)), "{exited}");
    let t = poll_devtools_active_port(empty.path(), Duration::from_millis(600), || false).await.unwrap_err();
    assert!(matches!(t, CoreError::StartupTimeout(_)), "{t}");
}

// ---- launcher over the debugging pipe, with a shell script as the kernel ----

#[cfg(unix)]
fn fake_kernel(dir: &std::path::Path, body: &str) -> LaunchSpec {
    use std::os::unix::fs::PermissionsExt;
    let k = dir.join("kernel.sh");
    std::fs::write(&k, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&k, std::fs::Permissions::from_mode(0o755)).unwrap();
    LaunchSpec {
        kernel: k,
        user_data_dir: dir.join("ud"),
        fp_config: dir.join("fp.json"),
        license: "tok".into(),
        extra_args: vec![],
        proxy_server: None,
        start_url: None,
        webauthn_store: None,
    }
}

// Waits for the first byte of Browser.getVersion on fd 3, answers it on fd 4.
#[cfg(unix)]
const ANSWER: &str = r#"dd bs=1 count=1 <&3 >/dev/null 2>&1
printf '{"id":1,"result":{"product":"Fake/1"}}\000' >&4"#;

#[cfg(unix)]
#[tokio::test]
async fn pipe_launch_reports_a_normal_exit_as_clean_and_a_crash_as_not() {
    let tmp = tempfile::tempdir().unwrap();
    let k = burrowser_core::engine::launcher::launch(&fake_kernel(tmp.path(), &format!("{ANSWER}\nsleep 0.3\nexit 0")))
        .await
        .unwrap();
    let v = k.conn.call("Browser.getVersion", json!({}), None).await;
    assert!(v.is_err() || v.is_ok(), "only the first answer is scripted");
    let mut ex = k.exit_signal();
    tokio::time::timeout(Duration::from_secs(5), ex.wait_for(|e| *e)).await.unwrap().unwrap();
    assert_eq!(k.exited_cleanly(), Some(true), "a person quitting the browser is not a crash");

    let tmp2 = tempfile::tempdir().unwrap();
    let k2 = burrowser_core::engine::launcher::launch(&fake_kernel(tmp2.path(), &format!("{ANSWER}\nsleep 0.3\nkill -SEGV $$")))
        .await
        .unwrap();
    let mut ex2 = k2.exit_signal();
    tokio::time::timeout(Duration::from_secs(5), ex2.wait_for(|e| *e)).await.unwrap().unwrap();
    assert_eq!(k2.exited_cleanly(), Some(false));

    let tmp3 = tempfile::tempdir().unwrap();
    let k3 = burrowser_core::engine::launcher::launch(&fake_kernel(tmp3.path(), &format!("{ANSWER}\nsleep 30"))).await.unwrap();
    assert_eq!(k3.exited_cleanly(), None, "still running");
    k3.kill().await;
    assert_eq!(k3.exited_cleanly(), Some(false), "killed");
}

#[cfg(unix)]
#[tokio::test]
async fn pipe_launch_classifies_a_license_rejection_from_stderr() {
    let tmp = tempfile::tempdir().unwrap();
    let Err(e) = burrowser_core::engine::launcher::launch(&fake_kernel(
        tmp.path(),
        "echo 'fp-license: invalid or expired license token; refusing to start.' >&2\nexit 7",
    ))
    .await
    else {
        panic!("a rejected license must not launch");
    };
    assert!(matches!(e, CoreError::LicenseRejected(_)), "{e}");
}

#[cfg(unix)]
#[tokio::test]
async fn the_kernel_inherits_only_fds_3_and_4_of_ours() {
    if !std::path::Path::new("/usr/sbin/lsof").exists() && !std::path::Path::new("/usr/bin/lsof").exists() {
        eprintln!("lsof not found; skipped");
        return;
    }
    // Whatever started the tests may have left its own inheritable fds open (GitHub's macOS runner does).
    // SAFETY: F_GETFD only reads the flags of a number, open or not.
    let outer: Vec<u32> = (5..1024).filter(|fd| matches!(unsafe { libc::fcntl(*fd, libc::F_GETFD) }, f if f >= 0 && f & libc::FD_CLOEXEC == 0)).map(|fd| fd as u32).collect();
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("fds.txt");
    // The script's own open fds (lsof -F f prints one "f<fd>" line per descriptor).
    // -b: no calls that can block on a slow mount, which has nothing to do with fds.
    let body = format!("lsof -b -w -a -p $$ -d 0-1023 -F f > '{}' 2>/dev/null\n{ANSWER}\nsleep 0.2\nexit 0", out.display());
    let spec = fake_kernel(tmp.path(), &body);
    // bash, not sh: dash (sh on Ubuntu) keeps its script and saved stdio on fds 10 to 12.
    let script = std::fs::read_to_string(&spec.kernel).unwrap().replacen("#!/bin/sh", "#!/bin/bash", 1);
    std::fs::write(&spec.kernel, script).unwrap();
    let k = burrowser_core::engine::launcher::launch(&spec).await.unwrap();
    let mut ex = k.exit_signal();
    tokio::time::timeout(Duration::from_secs(5), ex.wait_for(|e| *e)).await.unwrap().unwrap();
    let text = std::fs::read_to_string(&out).unwrap();
    // 255 is where bash keeps the script it is reading.
    let mut fds: Vec<u32> = text.lines().filter_map(|l| l.strip_prefix('f')?.parse().ok()).filter(|f| *f != 255 && !outer.contains(f)).collect();
    fds.sort();
    assert_eq!(fds, vec![0, 1, 2, 3, 4], "only stdio and the pipe pair: {text}");
}

#[test]
fn how_a_session_end_is_reported() {
    use burrowser_core::session_end_crashed as crashed;
    // Page closed by the person, browser still running.
    assert!(!crashed(Some(false), false, None));
    // Renderer crash.
    assert!(crashed(Some(true), false, None));
    // The pipe closed because the kernel died: its exit status decides.
    assert!(crashed(Some(false), true, Some(false)));
    assert!(!crashed(Some(false), true, Some(true)), "the person quit the browser");
    // The process exited first.
    assert!(crashed(None, true, Some(false)));
    assert!(!crashed(None, true, Some(true)));
    assert!(crashed(None, true, None), "unknown status counts as a crash");
}

// A browser left running by an app that crashed or was killed (Windows, where nothing closes it).

/// A browser endpoint that notes the CDP methods it gets and hangs up on `Browser.close`.
async fn fake_browser(dir: &std::path::Path) -> tokio::task::JoinHandle<Vec<String>> {
    use futures_util::{SinkExt, StreamExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    std::fs::write(dir.join("DevToolsActivePort"), format!("{}\n/devtools/browser/abc", l.local_addr().unwrap().port())).unwrap();
    tokio::spawn(async move {
        let mut got = vec![];
        // the first connection may only look whether anything listens
        while let Ok((s, _)) = l.accept().await {
            let Ok(mut ws) = tokio_tungstenite::accept_async(s).await else { continue };
            while let Some(Ok(m)) = ws.next().await {
                let Ok(v) = serde_json::from_str::<serde_json::Value>(m.to_text().unwrap_or("")) else { continue };
                got.push(v["method"].as_str().unwrap_or("").to_string());
                let _ = ws.send(tokio_tungstenite::tungstenite::Message::text(format!("{{\"id\":{},\"result\":{{}}}}", v["id"]))).await;
                if got.last().is_some_and(|m| m == "Browser.close") {
                    let _ = ws.close(None).await;
                    return got;
                }
            }
        }
        got
    })
}

#[tokio::test]
async fn a_browser_left_running_is_closed_the_clean_way() {
    let dir = tempfile::tempdir().unwrap();
    let browser = fake_browser(dir.path()).await;
    assert!(close_left_running(dir.path()).await);
    let got = tokio::time::timeout(std::time::Duration::from_secs(5), browser).await.unwrap().unwrap();
    assert_eq!(got.last().map(String::as_str), Some("Browser.close"));
    assert!(!dir.path().join("DevToolsActivePort").exists());
}

#[tokio::test]
async fn a_port_file_of_a_browser_that_is_gone_is_only_removed() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!close_left_running(dir.path()).await);
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    std::fs::write(dir.path().join("DevToolsActivePort"), format!("{port}\n/devtools/browser/abc")).unwrap();
    let t = std::time::Instant::now();
    assert!(!close_left_running(dir.path()).await);
    assert!(t.elapsed() < std::time::Duration::from_secs(1));
    assert!(!dir.path().join("DevToolsActivePort").exists());
}
