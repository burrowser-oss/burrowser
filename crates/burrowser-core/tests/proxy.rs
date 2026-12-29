// Proxies with a username and password: the password lives only in the secret store, the kernel
// gets it inline in --proxy-server (the only channel the kernel reads), and "Test proxy"
// reports the exit through local HTTP and SOCKS5 proxies. No test touches the network.
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use burrowser_core::engine::geo::{geo_endpoints_from, parse_geo_body, rejected_geo_endpoints, test_proxy, BURROWSER_GEO_URL};
use burrowser_core::engine::profiles::{normalize_proxy, proxy_secret_key, Profiles};
use burrowser_core::{
    Core, CoreConfig, CoreError, HandoffNotice, MemorySecretStore, Notifier, ProxyConfig, ProxyFailure, ProxyScheme,
    ProxyTestResult, SecretStore, StaticLicense,
};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

mod support;
use support::{closed_port, http_proxy, read_head, silent_proxy, socks5_proxy, PW};

fn px(scheme: ProxyScheme, host: &str, port: u16, user: Option<&str>, pw: Option<&str>) -> ProxyConfig {
    ProxyConfig { scheme, host: host.into(), port, username: user.map(Into::into), password: pw.map(Into::into) }
}

#[test]
fn accepts_credentials_for_http_and_socks5() {
    for scheme in [ProxyScheme::Http, ProxyScheme::Https, ProxyScheme::Socks5] {
        let n = normalize_proxy(&px(scheme, "Proxy.Example", 1080, Some(" me "), Some(PW))).unwrap();
        assert_eq!((n.host.as_str(), n.username.as_deref(), n.password.as_deref()), ("proxy.example", Some("me"), Some(PW)));
    }
    // A user name alone is fine (some proxies take a token as the user name).
    assert_eq!(normalize_proxy(&px(ProxyScheme::Http, "h", 1, Some("tok"), None)).unwrap().password, None);
    // Empty strings mean none.
    let n = normalize_proxy(&px(ProxyScheme::Http, "h", 1, Some(" "), Some(""))).unwrap();
    assert_eq!((n.username, n.password), (None, None));

    // What the kernel cannot take, refused without echoing the password.
    let long = "x".repeat(256);
    for (user, pw) in [
        (None, Some(PW)),            // a password needs a user name
        (Some("a:b"), Some("p")),    // the kernel splits user and password on the first ':'
        (Some("me"), Some("a b")),   // whitespace
        (Some("me"), Some("a;b")),   // ';' and ',' and '=' are --proxy-server rule separators
        (Some("me"), Some("a,b")),
        (Some("me"), Some("a=b")),
        (Some("mé"), Some("p")),     // the kernel reads the switch as ASCII only
        (Some("me"), Some("pä")),
        (Some("me"), Some("a\tb")),
        (Some(long.as_str()), Some("p")), // SOCKS5 caps both at 255 bytes
        (Some("me"), Some(long.as_str())),
    ] {
        let e = normalize_proxy(&px(ProxyScheme::Socks5, "h", 1, user, pw)).unwrap_err();
        assert!(matches!(e, CoreError::InvalidInput(_)), "{user:?} {pw:?}: {e}");
        if let Some(pw) = pw.filter(|p| p.len() > 2) {
            assert!(!e.to_string().contains(pw), "error echoes the password: {e}");
        }
    }

    // Stored: user name in identity.json, password in the secret store, both in the launch value.
    let dir = tempfile::tempdir().unwrap();
    let p = Profiles::new(dir.path().to_path_buf());
    let s = MemorySecretStore::default();
    let a = p.create("Alice").unwrap();
    p.set_proxy(&a.id, Some(px(ProxyScheme::Socks5, "10.0.0.2", 1080, Some("me"), Some(PW))), &s).unwrap();
    let (got, _) = p.settings(&a.id).unwrap();
    let got = got.unwrap();
    assert_eq!((got.username.as_deref(), got.password.as_deref()), (Some("me"), None));
    assert_eq!(got.server(), "socks5://10.0.0.2:1080", "the display form never has credentials");
    assert_eq!(s.get(&proxy_secret_key(&a.id)).unwrap().as_deref(), Some(PW));
    assert_eq!(p.launch_proxy(&a.id, &s).unwrap().as_deref(), Some(format!("socks5://me:{PW}@10.0.0.2:1080").as_str()));

    p.set_proxy(&a.id, Some(px(ProxyScheme::Http, "::1", 3128, Some("me"), Some("pw2"))), &s).unwrap();
    assert_eq!(p.launch_proxy(&a.id, &s).unwrap().as_deref(), Some("http://me:pw2@[::1]:3128"));
    // User name only: no ':' in the inline credentials.
    p.set_proxy(&a.id, Some(px(ProxyScheme::Http, "h.test", 3128, Some("tok"), None)), &s).unwrap();
    assert_eq!(s.get(&proxy_secret_key(&a.id)).unwrap(), None, "a replaced proxy without a password drops the old one");
    assert_eq!(p.launch_proxy(&a.id, &s).unwrap().as_deref(), Some("http://tok@h.test:3128"));
    // No credentials, and removing the proxy, leave nothing behind.
    p.set_proxy(&a.id, Some(px(ProxyScheme::Http, "h.test", 3128, Some("me"), Some(PW))), &s).unwrap();
    p.set_proxy(&a.id, None, &s).unwrap();
    assert_eq!(s.get(&proxy_secret_key(&a.id)).unwrap(), None);
    assert_eq!(p.launch_proxy(&a.id, &s).unwrap(), None);
    // A refused proxy changes nothing.
    p.set_proxy(&a.id, Some(px(ProxyScheme::Http, "h.test", 3128, Some("me"), Some(PW))), &s).unwrap();
    assert!(p.set_proxy(&a.id, Some(px(ProxyScheme::Http, "h.test", 3128, Some("me"), Some("a b"))), &s).is_err());
    assert_eq!(s.get(&proxy_secret_key(&a.id)).unwrap().as_deref(), Some(PW));
}

struct NoNotes;

impl Notifier for NoNotes {
    fn notify(&self, _n: HandoffNotice) {}
}

/// A secret store whose reads fail while `fail` is set (keychain locked, access denied).
#[derive(Default)]
struct FlakyStore {
    inner: MemorySecretStore,
    fail: std::sync::atomic::AtomicBool,
}

impl SecretStore for FlakyStore {
    fn get(&self, key: &str) -> burrowser_core::Result<Option<String>> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(CoreError::Other("Burrowser could not read the system keychain: locked".into()));
        }
        self.inner.get(key)
    }
    fn set(&self, key: &str, value: &str) -> burrowser_core::Result<()> {
        self.inner.set(key, value)
    }
    fn delete(&self, key: &str) -> burrowser_core::Result<()> {
        self.inner.delete(key)
    }
}

async fn core_with(dir: &std::path::Path, secrets: Arc<dyn SecretStore>, kernel: std::path::PathBuf, geo: Vec<String>) -> Core {
    let mut cfg = CoreConfig::new("t".repeat(64), Arc::new(StaticLicense("tok".into())));
    cfg.profiles_dir = dir.join("profiles");
    cfg.kernel_path = Some(kernel);
    cfg.mcp_port = 0;
    cfg.secrets = secrets;
    cfg.geo_endpoints = geo;
    Core::start(cfg, Arc::new(NoNotes)).await.unwrap()
}

#[tokio::test]
async fn password_never_leaves_keychain() {
    let tmp = tempfile::tempdir().unwrap();
    let secrets = Arc::new(FlakyStore::default());
    // A kernel that records its arguments and prints them to stderr, then exits during startup.
    #[cfg(unix)]
    let args_file = tmp.path().join("args.txt");
    #[cfg(unix)]
    let kernel = {
        use std::os::unix::fs::PermissionsExt;
        let k = tmp.path().join("kernel.sh");
        std::fs::write(&k, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\necho \"$* (launch args)\" >&2\nexit 1\n", args_file.display())).unwrap();
        std::fs::set_permissions(&k, std::fs::Permissions::from_mode(0o755)).unwrap();
        k
    };
    #[cfg(not(unix))]
    let kernel = tmp.path().join("no-such-kernel");
    // A working proxy and location service: the launch gets as far as the kernel.
    let (hp, _) = http_proxy().await;
    let geo = geo_server().await;
    let c = core_with(tmp.path(), secrets.clone(), kernel, vec![format!("{geo}/own")]).await;
    let mut events = c.subscribe();
    let a = c.create_identity("Work").await.unwrap();
    c.set_proxy(&a.id, Some(px(ProxyScheme::Http, "127.0.0.1", hp, Some("me"), Some(PW)))).unwrap();

    let meta = std::fs::read_to_string(tmp.path().join("profiles").join(&a.id).join("identity.json")).unwrap();
    assert!(meta.contains("\"me\"") && !meta.contains(PW), "identity.json: {meta}");
    assert_eq!(secrets.get(&proxy_secret_key(&a.id)).unwrap().as_deref(), Some(PW));

    let d = c.identity_detail(&a.id).await.unwrap();
    let p = d.proxy.clone().unwrap();
    assert_eq!((p.username.as_deref(), p.has_password), (Some("me"), true));
    let json = serde_json::to_string(&d).unwrap();
    assert!(json.contains("\"hasPassword\":true") && !json.contains(PW), "detail: {json}");
    // For the shell's "keep the saved password" edit only.
    assert_eq!(c.proxy_password(&a.id).unwrap().as_deref(), Some(PW));

    // A keychain that cannot be read is said so, never taken for "no password".
    secrets.fail.store(true, Ordering::SeqCst);
    let p = c.identity_detail(&a.id).await.unwrap().proxy.unwrap();
    assert_eq!((p.has_password, p.password_unreadable), (false, true));
    assert!(c.proxy_password(&a.id).is_err());
    assert!(c.open_identity(&a.id).await.is_err(), "no launch without the password");
    secrets.fail.store(false, Ordering::SeqCst);
    assert_eq!(secrets.get(&proxy_secret_key(&a.id)).unwrap().as_deref(), Some(PW), "nothing was deleted");
    let p = c.identity_detail(&a.id).await.unwrap().proxy.unwrap();
    assert_eq!((p.has_password, p.password_unreadable), (true, false));

    // Refusals do not repeat the password.
    let e = c.set_proxy(&a.id, Some(px(ProxyScheme::Http, "bad host", 3128, Some("me"), Some(PW)))).unwrap_err();
    assert!(!e.to_string().contains(PW), "{e}");
    let e = c.test_proxy(&px(ProxyScheme::Http, "bad host", 3128, Some("me"), Some(PW))).await.unwrap_err();
    assert!(!e.to_string().contains(PW), "{e}");

    // The kernel gets it; the startup error built from the kernel's stderr does not show it.
    let e = c.open_identity(&a.id).await.unwrap_err();
    assert!(!e.to_string().contains(PW), "launch error: {e}");
    #[cfg(unix)]
    {
        assert!(matches!(e, CoreError::StartupCrash(_)), "{e}");
        assert!(e.to_string().contains("launch args"), "stderr is still reported: {e}");
        let args = std::fs::read_to_string(&args_file).unwrap();
        assert!(args.lines().any(|l| l == format!("--proxy-server=http://me:{PW}@127.0.0.1:{hp}")), "{args}");
    }
    while let Ok(ev) = events.try_recv() {
        assert!(!format!("{ev:?}").contains(PW), "event: {ev:?}");
    }

    // Deleting the profile deletes its password.
    c.delete_identity(&a.id).unwrap();
    assert_eq!(secrets.get(&proxy_secret_key(&a.id)).unwrap(), None);
    c.shutdown().await;
}

// ---- proxy test against local servers ----

const OWN_GEO: &str = r#"{"ip":"203.0.113.7","country":"PT","countryName":"Portugal","city":"Lisbon","timezone":"Europe/Lisbon","languages":["pt-PT","pt"]}"#;
/// ip-api's shape: no longer accepted (no public fallback).
const IPAPI_GEO: &str = r#"{"status":"success","country":"Japan","countryCode":"JP","city":"Tokyo","timezone":"Asia/Tokyo","query":"198.51.100.9"}"#;

/// A geo endpoint: /own answers Burrowser's shape, /ipapi ip-api's, /missing is a 404, /slow
/// never answers.
async fn geo_server() -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else { return };
            tokio::spawn(async move {
                let head = read_head(&mut s).await;
                let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                let (status, body) = match path.as_str() {
                    "/own" => ("200 OK", OWN_GEO),
                    "/ipapi" => ("200 OK", IPAPI_GEO),
                    "/slow" => {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        return;
                    }
                    _ => ("404 Not Found", "no"),
                };
                let _ = s
                    .write_all(format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes())
                    .await;
            });
        }
    });
    format!("http://{addr}")
}

fn failed(r: &ProxyTestResult) -> (ProxyFailure, String) {
    match r {
        ProxyTestResult::Failed { reason, message } => (*reason, message.clone()),
        ProxyTestResult::Ok { .. } => panic!("expected a failure, got {r:?}"),
    }
}

#[tokio::test]
async fn test_proxy_reports_exit_ip_and_latency() {
    let geo = geo_server().await;
    let (hp, http_passed) = http_proxy().await;
    let (sp, socks_passed) = socks5_proxy().await;
    let t = Duration::from_secs(5);
    let own = vec![format!("{geo}/own")];

    // HTTP proxy, Basic auth: the exit as the geo endpoint saw it.
    let r = test_proxy(&px(ProxyScheme::Http, "127.0.0.1", hp, Some("me"), Some(PW)), &own, t).await;
    let ProxyTestResult::Ok { exit, latency_ms } = &r else { panic!("{r:?}") };
    assert_eq!((exit.ip.as_str(), exit.country.as_str(), exit.country_code.as_str(), exit.city.as_str()), ("203.0.113.7", "Portugal", "PT", "Lisbon"));
    assert_eq!(exit.timezone, "Europe/Lisbon");
    assert!(*latency_ms < 5000);
    assert_eq!(http_passed.load(Ordering::SeqCst), 1, "the request went through the proxy");
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["status"], "ok");
    assert!(v.get("latencyMs").is_some() && v["exit"].get("countryCode").is_some(), "{v}");

    assert_eq!(exit.languages, vec!["pt-PT".to_string(), "pt".to_string()]);

    // SOCKS5 with user/password, going on from a missing endpoint to the next one.
    let both = vec![format!("{geo}/missing"), format!("{geo}/own")];
    let r = test_proxy(&px(ProxyScheme::Socks5, "127.0.0.1", sp, Some("me"), Some(PW)), &both, t).await;
    let ProxyTestResult::Ok { exit, .. } = &r else { panic!("{r:?}") };
    assert_eq!((exit.ip.as_str(), exit.city.as_str()), ("203.0.113.7", "Lisbon"));
    assert!(socks_passed.load(Ordering::SeqCst) >= 1);

    // Only HTTPS endpoints (plain HTTP only on this computer, for tests): a plain-HTTP one
    // elsewhere is never asked.
    let before = http_passed.load(Ordering::SeqCst);
    let r = test_proxy(&px(ProxyScheme::Http, "127.0.0.1", hp, Some("me"), Some(PW)), &["http://geo.example/geo".to_string()], t).await;
    let (reason, message) = failed(&r);
    assert_eq!(reason, ProxyFailure::LookupFailed, "{message}");
    assert!(message.contains("couldn't look up"), "{message}");
    assert_eq!(http_passed.load(Ordering::SeqCst), before, "not requested");

    // Authentication failed: HTTP (plain request, and CONNECT for https endpoints) and SOCKS5.
    for (proxy, eps) in [
        (px(ProxyScheme::Http, "127.0.0.1", hp, Some("me"), Some("wrong")), own.clone()),
        (px(ProxyScheme::Http, "127.0.0.1", hp, None, None), own.clone()),
        (px(ProxyScheme::Http, "127.0.0.1", hp, Some("me"), Some("wrong")), vec!["https://127.0.0.1:9/geo".to_string()]),
        (px(ProxyScheme::Socks5, "127.0.0.1", sp, Some("me"), Some("wrong")), own.clone()),
        (px(ProxyScheme::Socks5, "127.0.0.1", sp, None, None), own.clone()),
    ] {
        let r = test_proxy(&proxy, &eps, t).await;
        let (reason, message) = failed(&r);
        assert_eq!(reason, ProxyFailure::AuthFailed, "{proxy:?} {message}");
        assert!(!message.contains("wrong") && !message.contains(PW), "{message}");
    }

    // Cannot connect.
    let closed = closed_port().await;
    for scheme in [ProxyScheme::Http, ProxyScheme::Socks5] {
        let r = test_proxy(&px(scheme, "127.0.0.1", closed, Some("me"), Some(PW)), &own, t).await;
        let (reason, message) = failed(&r);
        assert_eq!(reason, ProxyFailure::CannotConnect, "{message}");
        assert!(!message.contains(PW), "{message}");
    }

    // The proxy works but cannot reach the location service (a 502 on CONNECT or on a plain
    // request, SOCKS5 reply "connection refused"): the lookup failed, the proxy is not blamed.
    let unreachable_https = vec![format!("https://127.0.0.1:{closed}/geo")];
    let unreachable_http = vec![format!("http://127.0.0.1:{closed}/geo")];
    for (proxy, eps) in [
        (px(ProxyScheme::Http, "127.0.0.1", hp, Some("me"), Some(PW)), &unreachable_https),
        (px(ProxyScheme::Http, "127.0.0.1", hp, Some("me"), Some(PW)), &unreachable_http),
        (px(ProxyScheme::Socks5, "127.0.0.1", sp, Some("me"), Some(PW)), &unreachable_https),
    ] {
        let r = test_proxy(&proxy, eps, t).await;
        let (reason, message) = failed(&r);
        assert_eq!(reason, ProxyFailure::LookupFailed, "{proxy:?} {message}");
        assert!(message.contains("couldn't look up the proxy's location"), "{message}");
        assert!(!message.contains(PW), "{message}");
    }

    // Timeout: a proxy that never answers, and an endpoint that never answers.
    let silent = silent_proxy().await;
    let short = Duration::from_millis(400);
    let r = test_proxy(&px(ProxyScheme::Http, "127.0.0.1", silent, Some("me"), Some(PW)), &own, short).await;
    assert_eq!(failed(&r).0, ProxyFailure::Timeout, "{r:?}");
    let r = test_proxy(&px(ProxyScheme::Http, "127.0.0.1", hp, Some("me"), Some(PW)), &[format!("{geo}/slow")], short).await;
    assert_eq!(failed(&r).0, ProxyFailure::Timeout, "{r:?}");

    // The proxy works but no endpoint gave a location (missing, or a shape it does not use).
    for path in ["/missing", "/ipapi"] {
        let r = test_proxy(&px(ProxyScheme::Http, "127.0.0.1", hp, Some("me"), Some(PW)), &[format!("{geo}{path}")], t).await;
        let (reason, message) = failed(&r);
        assert_eq!(reason, ProxyFailure::LookupFailed, "{message}");
        assert!(message.contains("couldn't look up the proxy's location"), "{message}");
    }
    let r = test_proxy(&px(ProxyScheme::Http, "127.0.0.1", hp, Some("me"), Some(PW)), &[format!("{geo}/missing")], t).await;
    assert!(failed(&r).1.contains("404"), "{r:?}");

    // Through the core: the configured endpoints, the form's proxy checked first.
    let tmp = tempfile::tempdir().unwrap();
    let c = core_with(tmp.path(), Arc::new(MemorySecretStore::default()), tmp.path().join("k"), own.clone()).await;
    let r = c.test_proxy(&px(ProxyScheme::Http, "127.0.0.1", hp, Some("me"), Some(PW))).await.unwrap();
    assert!(matches!(r, ProxyTestResult::Ok { .. }), "{r:?}");
    assert!(matches!(c.test_proxy(&px(ProxyScheme::Http, "a b", hp, None, None)).await, Err(CoreError::InvalidInput(_))));
    c.shutdown().await;
}

#[test]
fn geo_bodies_of_burrowsers_shape_only() {
    let own = parse_geo_body(OWN_GEO).unwrap();
    assert_eq!((own.ip.as_str(), own.country_code.as_str(), own.country.as_str()), ("203.0.113.7", "PT", "Portugal"));
    assert_eq!((own.city.as_str(), own.timezone.as_str(), own.languages.len()), ("Lisbon", "Europe/Lisbon", 2));
    // Nulls when the endpoint has no geo for the caller; city and languages may be missing.
    let bare = parse_geo_body(r#"{"ip":"1.2.3.4","country":"US","countryName":null,"city":null,"timezone":"America/Chicago"}"#).unwrap();
    assert_eq!((bare.city.as_str(), bare.languages.len()), ("", 0));
    assert!(parse_geo_body(r#"{"ip":null,"timezone":null}"#).is_err());
    assert!(parse_geo_body(r#"{"ip":"1.2.3.4"}"#).is_err());
    assert!(parse_geo_body(IPAPI_GEO).is_err(), "no ip-api fallback");
    assert!(parse_geo_body("<html>").is_err());
    assert!(parse_geo_body("").is_err());
}

#[test]
fn geo_endpoints_are_burrowsers_unless_overridden_and_https_only() {
    assert_eq!(geo_endpoints_from(None), vec![BURROWSER_GEO_URL.to_string()]);
    assert_eq!(geo_endpoints_from(Some(" ")), vec![BURROWSER_GEO_URL.to_string()]);
    assert_eq!(BURROWSER_GEO_URL, "https://burrowser.com/api/v1/geo");
    let got = geo_endpoints_from(Some("https://dev.example/api/v1/geo, http://127.0.0.1:8787/geo ,http://localhost:1/g,http://ip-api.com/json,ftp://x.test/,nonsense"));
    assert_eq!(got, ["https://dev.example/api/v1/geo", "http://127.0.0.1:8787/geo", "http://localhost:1/g"]);
    // What is left out is logged by scheme and host only (a URL may carry a token).
    let rejected = rejected_geo_endpoints(Some("https://ok.example/g, http://u:tok@geo.example/x?key=1,nonsense"));
    assert_eq!(rejected, ["http://geo.example", "an entry that is not a URL"]);
    assert!(rejected_geo_endpoints(None).is_empty());
    // An override with nothing usable falls back to Burrowser's endpoint rather than none.
    assert_eq!(geo_endpoints_from(Some("http://ip-api.com/json")), vec![BURROWSER_GEO_URL.to_string()]);
}

#[test]
fn invalid_host_error_never_echoes_credentials() {
    // Someone pasted a whole proxy URL into the host field.
    let bad = px(ProxyScheme::Http, "alice:s3cretPW@proxy example", 8080, None, None);
    let msg = normalize_proxy(&bad).unwrap_err().to_string();
    assert!(msg.contains("invalid proxy host"), "{msg}");
    assert!(!msg.contains("s3cretPW") && !msg.contains("alice"), "{msg}");
}

#[test]
fn debug_output_redacts_the_password() {
    let p = px(ProxyScheme::Socks5, "h.example", 1080, Some("me"), Some("s3cretPW"));
    let s = format!("{p:?}");
    assert!(!s.contains("s3cretPW"), "{s}");
    assert!(s.contains("password: <redacted>") && s.contains("h.example") && s.contains("me"), "{s}");
    let none = format!("{:?}", px(ProxyScheme::Http, "h", 1, None, None));
    assert!(none.contains("password: <none>"), "{none}");
    let mut init = burrowser_core::ProfileInit::named("n");
    init.proxy = Some(p);
    let s = format!("{init:?}");
    assert!(!s.contains("s3cretPW") && s.contains("password: <redacted>"), "{s}");
}
