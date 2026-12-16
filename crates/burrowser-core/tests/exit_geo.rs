// Time zone, languages and the WebRTC address follow where the profile comes out on the
// internet: through its proxy, or this computer's own connection without one. Local servers
// only; no test touches the network.
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use burrowser_core::engine::geo::{exit_for_launch, lookup, read_cache, route_key, CachedExit, CACHE_TTL, MAX_STALE};
use burrowser_core::engine::persona::{build_fp_config, HostFacts, HostOs, Persona, ScreenFacts};
use burrowser_core::{
    ExitGeo, ProxyConfig, ProxyFailure, ProxyScheme,
};
#[cfg(unix)]
use burrowser_core::{Core, CoreConfig, CoreError, GeoSource, HandoffNotice, MemorySecretStore, Notifier, StaticLicense};
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

mod support;
use support::{closed_port, http_proxy, read_head, socks5_proxy, PW};

fn px(scheme: ProxyScheme, port: u16, user: Option<&str>, pw: Option<&str>) -> ProxyConfig {
    ProxyConfig { scheme, host: "127.0.0.1".into(), port, username: user.map(Into::into), password: pw.map(Into::into) }
}

/// A location service: /geo answers with the address in `ip` (changeable) in Lisbon, /missing
/// is a 404. Counts the /geo answers.
struct Geo {
    base: String,
    ip: Arc<Mutex<String>>,
    hits: Arc<AtomicUsize>,
}

impl Geo {
    fn url(&self) -> Vec<String> {
        vec![format!("{}/geo", self.base)]
    }
    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
    fn set_ip(&self, ip: &str) {
        *self.ip.lock().unwrap() = ip.into();
    }
}

async fn geo_server() -> Geo {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let ip = Arc::new(Mutex::new("203.0.113.7".to_string()));
    let hits = Arc::new(AtomicUsize::new(0));
    let (ip2, hits2) = (ip.clone(), hits.clone());
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else { return };
            let (ip, hits) = (ip2.clone(), hits2.clone());
            tokio::spawn(async move {
                let head = read_head(&mut s).await;
                let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                let (status, body) = if path == "/geo" {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let ip = ip.lock().unwrap().clone();
                    let body = json!({
                        "ip": ip, "country": "PT", "countryName": "Portugal", "city": "Lisbon",
                        "timezone": "Europe/Lisbon", "languages": ["pt-PT", "pt"],
                    });
                    ("200 OK", body.to_string())
                } else {
                    ("404 Not Found", "no".to_string())
                };
                let _ = s
                    .write_all(format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes())
                    .await;
            });
        }
    });
    Geo { base, ip, hits }
}

const T: Duration = Duration::from_secs(5);

#[tokio::test]
async fn lookup_through_proxy() {
    let geo = geo_server().await;
    let (hp, http_passed) = http_proxy().await;
    let (sp, socks_passed) = socks5_proxy().await;
    let missing_then_geo = vec![format!("{}/missing", geo.base), format!("{}/geo", geo.base)];

    // Through the proxy, going on from an endpoint that gave no location to the next one.
    for (proxy, passed) in [(px(ProxyScheme::Http, hp, Some("me"), Some(PW)), &http_passed), (px(ProxyScheme::Socks5, sp, Some("me"), Some(PW)), &socks_passed)] {
        let before = passed.load(Ordering::SeqCst);
        let (exit, _ms) = lookup(Some(&proxy), &missing_then_geo, T).await.unwrap();
        assert_eq!((exit.ip.as_str(), exit.country_code.as_str(), exit.country.as_str()), ("203.0.113.7", "PT", "Portugal"));
        assert_eq!((exit.timezone.as_str(), exit.languages.clone()), ("Europe/Lisbon", vec!["pt-PT".to_string(), "pt".to_string()]));
        assert!(passed.load(Ordering::SeqCst) > before, "{proxy:?}: the request went through the proxy");
    }

    // Without a proxy: this computer's own connection.
    let before = http_passed.load(Ordering::SeqCst);
    let (exit, _) = lookup(None, &geo.url(), T).await.unwrap();
    assert_eq!(exit.ip, "203.0.113.7");
    assert_eq!(http_passed.load(Ordering::SeqCst), before, "not through a proxy");

    // A proxy that cannot be reached, and a working one that cannot reach the service.
    let closed = closed_port().await;
    let e = lookup(Some(&px(ProxyScheme::Http, closed, Some("me"), Some(PW))), &geo.url(), T).await.unwrap_err();
    assert_eq!(e.reason, ProxyFailure::CannotConnect);
    let e = lookup(Some(&px(ProxyScheme::Http, hp, Some("me"), Some(PW))), &[format!("https://127.0.0.1:{closed}/geo")], T).await.unwrap_err();
    assert_eq!(e.reason, ProxyFailure::LookupFailed, "{e:?}");
    assert!(!format!("{e:?}").contains(PW));
    // No location service set up.
    let e = lookup(Some(&px(ProxyScheme::Http, hp, Some("me"), Some(PW))), &[], T).await.unwrap_err();
    assert_eq!(e.reason, ProxyFailure::LookupFailed);
}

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

fn lisbon(languages: &[&str]) -> ExitGeo {
    ExitGeo {
        ip: "203.0.113.7".into(),
        country: "Portugal".into(),
        country_code: "PT".into(),
        city: "Lisbon".into(),
        timezone: "Europe/Lisbon".into(),
        languages: languages.iter().map(|l| l.to_string()).collect(),
    }
}

#[test]
fn fp_config_uses_exit_geo() {
    let p = Persona::load_or_create(&tempfile::tempdir().unwrap().path().join("p.json")).unwrap();

    // Field names as the kernel reads them: `timezone`, `navigator.language`/`languages`,
    // `webrtc.mode` = "passthrough" with `webrtc.publicIp`.
    let c = build_fp_config(&p, &host(), "Work", Some(&lisbon(&["pt-PT", "pt"])), true);
    assert_eq!(c["timezone"], "Europe/Lisbon");
    assert_eq!(c["navigator"]["language"], "pt-PT");
    assert_eq!(c["navigator"]["languages"], json!(["pt-PT", "pt"]));
    assert_eq!(c["webrtc"], json!({ "mode": "passthrough", "publicIp": "203.0.113.7" }));
    // The rest still follows this computer.
    assert_eq!(c["navigator"]["platform"], "MacIntel");
    assert_eq!(c["screen"]["width"], 1512);

    // Languages unknown for the exit: this computer's.
    let c = build_fp_config(&p, &host(), "Work", Some(&lisbon(&[])), true);
    assert_eq!((c["timezone"].as_str(), c["navigator"]["language"].as_str()), (Some("Europe/Lisbon"), Some("zh-CN")));
    assert_eq!(c["navigator"]["languages"], json!(["zh-CN", "zh"]));
    // A single language gets its base language after it, as Chrome lists them.
    let c = build_fp_config(&p, &host(), "Work", Some(&lisbon(&["pt-PT"])), true);
    assert_eq!(c["navigator"]["languages"], json!(["pt-PT", "pt"]));

    // No exit known: this computer's settings, WebRTC left to the kernel.
    // This computer's own exit (no proxy): time zone and languages follow it, WebRTC is left to
    // the kernel (passthrough would turn all WebRTC UDP off without a proxy).
    let c = build_fp_config(&p, &host(), "Work", Some(&lisbon(&["pt-PT", "pt"])), false);
    assert_eq!((c["timezone"].as_str(), c["navigator"]["language"].as_str()), (Some("Europe/Lisbon"), Some("pt-PT")));
    assert!(c.get("webrtc").is_none(), "{c}");

    let c = build_fp_config(&p, &host(), "Work", None, true);
    assert_eq!((c["timezone"].as_str(), c["navigator"]["language"].as_str()), (Some("Asia/Shanghai"), Some("zh-CN")));
    assert!(c.get("webrtc").is_none());
}

#[cfg(unix)]
struct NoNotes;

#[cfg(unix)]
impl Notifier for NoNotes {
    fn notify(&self, _n: HandoffNotice) {}
}

#[cfg(unix)]
async fn core_with(dir: &std::path::Path, kernel: std::path::PathBuf, geo: Vec<String>) -> Core {
    let mut cfg = CoreConfig::new("t".repeat(64), Arc::new(StaticLicense("tok".into())));
    cfg.profiles_dir = dir.join("profiles");
    cfg.kernel_path = Some(kernel);
    cfg.mcp_port = 0;
    cfg.secrets = Arc::new(MemorySecretStore::default());
    cfg.geo_endpoints = geo;
    Core::start(cfg, Arc::new(NoNotes)).await.unwrap()
}

/// A kernel that writes its arguments to `args.txt` next to it and exits during startup.
#[cfg(unix)]
fn recording_kernel(dir: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let k = dir.join("kernel.sh");
    std::fs::write(&k, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\nexit 1\n", dir.join("args.txt").display())).unwrap();
    std::fs::set_permissions(&k, std::fs::Permissions::from_mode(0o755)).unwrap();
    k
}

#[cfg(unix)]
fn fp_config(dir: &std::path::Path, id: &str) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(dir.join("profiles").join(id).join("fp-config.json")).unwrap()).unwrap()
}

#[cfg(unix)]
#[tokio::test]
async fn fp_config_follows_the_exit_at_launch() {
    let tmp = tempfile::tempdir().unwrap();
    let geo = geo_server().await;
    let (hp, _) = http_proxy().await;
    let c = core_with(tmp.path(), recording_kernel(tmp.path()), geo.url()).await;

    // With a proxy: the proxy's exit.
    let work = c.create_identity("Work").await.unwrap();
    c.set_proxy(&work.id, Some(px(ProxyScheme::Http, hp, Some("me"), Some(PW)))).unwrap();
    // Before the first launch the detail says where the values will come from, without asking.
    let d = c.identity_detail(&work.id).await.unwrap();
    assert_eq!((d.persona.geo_source, d.persona.geo_place.clone(), d.persona.timezone.clone()), (GeoSource::Proxy, None, None));
    assert_eq!(geo.hits(), 0, "looking does not look up");
    assert!(matches!(c.open_identity(&work.id).await, Err(CoreError::StartupCrash(_))));
    let cfg = fp_config(tmp.path(), &work.id);
    assert_eq!(cfg["timezone"], "Europe/Lisbon");
    assert_eq!(cfg["navigator"]["languages"], json!(["pt-PT", "pt"]));
    assert_eq!(cfg["webrtc"], json!({ "mode": "passthrough", "publicIp": "203.0.113.7" }));
    let d = c.identity_detail(&work.id).await.unwrap();
    assert_eq!((d.persona.geo_source, d.persona.geo_place.as_deref()), (GeoSource::Proxy, Some("Lisbon, Portugal")));
    assert_eq!((d.persona.timezone.as_deref(), d.persona.language.as_deref()), (Some("Europe/Lisbon"), Some("pt-PT")));
    let v = serde_json::to_value(&d.persona).unwrap();
    assert_eq!((v["geoSource"].as_str(), v["geoPlace"].as_str()), (Some("proxy"), Some("Lisbon, Portugal")));

    // Without a proxy: this computer's own exit.
    let home = c.create_identity("Home").await.unwrap();
    assert!(matches!(c.open_identity(&home.id).await, Err(CoreError::StartupCrash(_))));
    let cfg = fp_config(tmp.path(), &home.id);
    assert_eq!((cfg["timezone"].as_str(), cfg["navigator"]["language"].as_str()), (Some("Europe/Lisbon"), Some("pt-PT")));
    assert!(cfg.get("webrtc").is_none(), "no proxy: the kernel's own WebRTC mode: {cfg}");
    let d = c.identity_detail(&home.id).await.unwrap();
    assert_eq!((d.persona.geo_source, d.persona.geo_place.as_deref()), (GeoSource::Network, Some("Lisbon, Portugal")));
    c.shutdown().await;

    // No proxy and no answer: this computer's settings, as before.
    let tmp = tempfile::tempdir().unwrap();
    let c = core_with(tmp.path(), recording_kernel(tmp.path()), vec![format!("{}/missing", geo.base)]).await;
    let home = c.create_identity("Home").await.unwrap();
    assert!(matches!(c.open_identity(&home.id).await, Err(CoreError::StartupCrash(_))), "launched anyway");
    let cfg = fp_config(tmp.path(), &home.id);
    let local = HostFacts::detect();
    assert_eq!(cfg["timezone"].as_str(), local.timezone.as_deref());
    assert!(cfg.get("webrtc").is_none(), "{cfg}");
    let d = c.identity_detail(&home.id).await.unwrap();
    assert_eq!((d.persona.geo_source, d.persona.geo_place), (GeoSource::Computer, None));
    c.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn geo_failure_blocks_launch() {
    let tmp = tempfile::tempdir().unwrap();
    let geo = geo_server().await;
    let (hp, _) = http_proxy().await;
    let closed = closed_port().await;
    let c = core_with(tmp.path(), recording_kernel(tmp.path()), geo.url()).await;
    let args = tmp.path().join("args.txt");

    // The proxy cannot be reached: no browser, and the person or agent is told why.
    let work = c.create_identity("Work").await.unwrap();
    c.set_proxy(&work.id, Some(px(ProxyScheme::Http, closed, Some("me"), Some(PW)))).unwrap();
    for e in [c.open_identity(&work.id).await.unwrap_err(), c.open_identity_for_person(&work.id).await.unwrap_err()] {
        assert!(matches!(e, CoreError::ProxyUnreachable(_)), "{e}");
        let m = e.to_string();
        assert!(m.starts_with("Couldn't reach the proxy for Work"), "{m}");
        assert!(!m.contains(PW), "{m}");
    }
    assert!(!args.exists(), "the kernel was started");
    assert!(c.sessions().is_empty());

    // The proxy refuses the password: still the proxy.
    c.set_proxy(&work.id, Some(px(ProxyScheme::Http, hp, Some("me"), Some("wrong")))).unwrap();
    let e = c.open_identity(&work.id).await.unwrap_err();
    assert!(matches!(e, CoreError::ProxyUnreachable(_)), "{e}");
    assert!(e.to_string().contains("user name or password") && !e.to_string().contains("wrong"), "{e}");

    // The proxy works but the location lookup does not: said as such, the proxy not blamed.
    c.set_proxy(&work.id, Some(px(ProxyScheme::Http, hp, Some("me"), Some(PW)))).unwrap();
    geo.set_ip("");
    let e = c.open_identity(&work.id).await.unwrap_err();
    assert!(matches!(e, CoreError::GeoLookupFailed(_)), "{e}");
    let m = e.to_string();
    assert!(m.contains("location") && m.contains("Work") && !m.contains("Couldn't reach the proxy"), "{m}");
    assert!(!m.contains(PW), "{m}");
    assert!(!args.exists(), "the kernel was started");
    c.shutdown().await;
}

#[tokio::test]
async fn geo_is_cached_per_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let geo = geo_server().await;
    let (hp, _) = http_proxy().await;
    let (hp2, _) = http_proxy().await;
    let (a, b) = (tmp.path().join("a.json"), tmp.path().join("b.json"));
    let proxy = px(ProxyScheme::Http, hp, Some("me"), Some(PW));
    let ttl = CACHE_TTL.as_millis() as i64;
    let t0 = 1_000_000_000_000i64;

    let exit = exit_for_launch(&a, Some(&proxy), &geo.url(), T, t0).await.unwrap().unwrap().exit;
    assert_eq!((exit.ip.as_str(), geo.hits()), ("203.0.113.7", 1));
    // The same proxy within 6 hours: not asked again, even if its exit moved meanwhile.
    geo.set_ip("198.51.100.9");
    let exit = exit_for_launch(&a, Some(&proxy), &geo.url(), T, t0 + ttl - 1).await.unwrap().unwrap().exit;
    assert_eq!((exit.ip.as_str(), geo.hits()), ("203.0.113.7", 1));
    // The cache holds no password.
    assert!(!std::fs::read_to_string(&a).unwrap().contains(PW));
    // Per profile: another profile with the same proxy asks for itself.
    let exit = exit_for_launch(&b, Some(&proxy), &geo.url(), T, t0 + 1).await.unwrap().unwrap().exit;
    assert_eq!((exit.ip.as_str(), geo.hits()), ("198.51.100.9", 2));

    // After 6 hours it is asked again, and the new exit replaces the old one.
    let exit = exit_for_launch(&a, Some(&proxy), &geo.url(), T, t0 + ttl).await.unwrap().unwrap().exit;
    assert_eq!((exit.ip.as_str(), geo.hits()), ("198.51.100.9", 3));
    assert_eq!(read_cache(&a).unwrap().exit.ip, "198.51.100.9");
    assert_eq!(read_cache(&a).unwrap().checked_at, t0 + ttl);

    // A different proxy (or none) is a different exit: asked at once.
    let other = px(ProxyScheme::Http, hp2, Some("me"), Some(PW));
    exit_for_launch(&a, Some(&other), &geo.url(), T, t0 + ttl + 1).await.unwrap().unwrap();
    assert_eq!(geo.hits(), 4);
    exit_for_launch(&a, None, &geo.url(), T, t0 + ttl + 2).await.unwrap().unwrap();
    assert_eq!(geo.hits(), 5);
    exit_for_launch(&a, None, &geo.url(), T, t0 + ttl + 3).await.unwrap().unwrap();
    assert_eq!(geo.hits(), 5, "this computer's exit is cached too");

    // Past 6 hours with the proxy down: refused, not launched on the old answer.
    let closed = closed_port().await;
    let down = px(ProxyScheme::Http, closed, Some("me"), Some(PW));
    let old = CachedExit { route: route_key(Some(&down), None), exit: read_cache(&b).unwrap().exit, checked_at: t0 + ttl };
    std::fs::write(&b, serde_json::to_vec(&old).unwrap()).unwrap();
    let e = exit_for_launch(&b, Some(&down), &geo.url(), T, t0 + 2 * ttl).await.unwrap_err();
    assert_eq!(e.reason, ProxyFailure::CannotConnect, "a proxy that cannot be reached never launches on an old answer");
    // Within 6 hours that answer would have been used without asking.
    assert!(exit_for_launch(&b, Some(&down), &geo.url(), T, t0 + ttl + 1).await.unwrap().is_some());

    // The proxy works but the location service does not: an answer for the same route up to
    // 7 days old is used (and said to be old); an older one is not.
    let missing = vec![format!("{}/missing", geo.base)];
    let d = tmp.path().join("d.json");
    let fresh = exit_for_launch(&d, Some(&proxy), &geo.url(), T, t0).await.unwrap().unwrap();
    assert_eq!(fresh.stale_since, None);
    let hits = geo.hits();
    let used = exit_for_launch(&d, Some(&proxy), &missing, T, t0 + ttl + 1).await.unwrap().unwrap();
    assert_eq!((used.exit.ip.as_str(), used.stale_since, used.via_proxy), (fresh.exit.ip.as_str(), Some(t0), true));
    let max = MAX_STALE.as_millis() as i64;
    assert!(exit_for_launch(&d, Some(&proxy), &missing, T, t0 + max).await.unwrap().is_some(), "7 days is still fine");
    let e = exit_for_launch(&d, Some(&proxy), &missing, T, t0 + max + 1).await.unwrap_err();
    assert_eq!(e.reason, ProxyFailure::LookupFailed, "too old");
    assert_eq!(geo.hits(), hits, "the missing endpoint was asked, not /geo");
    // Another route's answer is never used.
    let e = exit_for_launch(&d, Some(&px(ProxyScheme::Http, hp2, Some("me"), Some(PW))), &missing, T, t0 + ttl + 1).await.unwrap_err();
    assert_eq!(e.reason, ProxyFailure::LookupFailed);
    // The stale answer was not rewritten as fresh.
    assert_eq!(read_cache(&d).unwrap().checked_at, t0);
    // Without a proxy and without an answer: nothing, and nothing cached.
    let c = tmp.path().join("c.json");
    assert_eq!(exit_for_launch(&c, None, &[format!("{}/missing", geo.base)], T, t0).await.unwrap(), None);
    assert!(read_cache(&c).is_none());
}
