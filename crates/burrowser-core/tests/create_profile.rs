// Creating a profile with its settings in one step: everything is checked first, so a refused
// setting leaves no directory and no keychain entry behind; a keychain failure after the
// directory was made removes it again.
use std::sync::atomic::{AtomicBool, Ordering};

use burrowser_core::engine::profiles::{proxy_secret_key, Profiles};
use burrowser_core::{CoreError, Device, MemorySecretStore, ProfileInit, ProxyConfig, ProxyScheme, SecretStore};

const PW: &str = "s3cret:with@chars";

fn px(host: &str, port: u16, user: Option<&str>, pw: Option<&str>) -> ProxyConfig {
    ProxyConfig { scheme: ProxyScheme::Socks5, host: host.into(), port, username: user.map(Into::into), password: pw.map(Into::into) }
}

fn init(name: &str) -> ProfileInit {
    ProfileInit {
        name: name.into(),
        device: Device::Host,
        proxy: Some(px("Proxy.Example", 1080, Some("me"), Some(PW))),
        start_url: Some("https://example.com".into()),
        groups: vec![" Work ".into(), "work".into(), "Shop".into()],
    }
}

/// Entries in the profiles root (directories and stray files).
fn entries(root: &std::path::Path) -> Vec<String> {
    match std::fs::read_dir(root) {
        Ok(rd) => rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect(),
        Err(_) => vec![],
    }
}

#[derive(Default)]
struct FailingStore {
    inner: MemorySecretStore,
    fail_writes: AtomicBool,
}

impl SecretStore for FailingStore {
    fn get(&self, key: &str) -> burrowser_core::Result<Option<String>> {
        self.inner.get(key)
    }
    fn set(&self, key: &str, value: &str) -> burrowser_core::Result<()> {
        if self.fail_writes.load(Ordering::SeqCst) {
            return Err(CoreError::Other("Burrowser could not write to the system keychain: locked".into()));
        }
        self.inner.set(key, value)
    }
    fn delete(&self, key: &str) -> burrowser_core::Result<()> {
        if self.fail_writes.load(Ordering::SeqCst) {
            return Err(CoreError::Other("Burrowser could not write to the system keychain: locked".into()));
        }
        self.inner.delete(key)
    }
}

#[test]
fn create_with_settings() {
    let dir = tempfile::tempdir().unwrap();
    let p = Profiles::new(dir.path().to_path_buf());
    let s = MemorySecretStore::default();

    // Everything written in one call.
    let a = p.create_with(init("Work account"), &s).unwrap();
    assert_eq!((a.id.as_str(), a.name.as_str()), ("work-account", "Work account"));
    assert_eq!(a.groups, vec!["Work".to_string(), "Shop".to_string()]);
    let (proxy, start) = p.settings(&a.id).unwrap();
    let proxy = proxy.unwrap();
    assert_eq!((proxy.host.as_str(), proxy.port, proxy.username.as_deref(), proxy.password), ("proxy.example", 1080, Some("me"), None));
    assert_eq!(start.as_deref(), Some("https://example.com/"));
    assert_eq!(p.device(&a.id).unwrap(), Device::Host);
    assert_eq!(s.get(&proxy_secret_key(&a.id)).unwrap().as_deref(), Some(PW));
    let meta = std::fs::read_to_string(p.dir(&a.id).join("identity.json")).unwrap();
    assert!(!meta.contains(PW), "the password stays out of identity.json: {meta}");
    assert!(meta.contains(r#""device": "host""#), "{meta}");
    assert_eq!(p.launch_proxy(&a.id, &s).unwrap().as_deref(), Some(format!("socks5://me:{PW}@proxy.example:1080").as_str()));

    // Defaults: the plain create (and MCP's resolve_or_create) is device host, no proxy.
    let b = p.create("Plain").unwrap();
    assert_eq!(p.settings(&b.id).unwrap(), (None, None));
    assert_eq!(p.device(&b.id).unwrap(), Device::Host);
    let c = p.resolve_or_create("By agent").unwrap();
    assert_eq!((p.settings(&c.id).unwrap(), p.device(&c.id).unwrap()), ((None, None), Device::Host));
    assert!(s.get(&proxy_secret_key(&b.id)).unwrap().is_none());

    // Any refused setting: nothing is created, no directory, no keychain entry.
    let before = entries(dir.path());
    let bad: Vec<(&str, ProfileInit)> = vec![
        ("empty name", ProfileInit { name: "  ".into(), ..init("x") }),
        ("proxy port", ProfileInit { proxy: Some(px("h", 0, None, None)), ..init("Bad port") }),
        ("proxy host", ProfileInit { proxy: Some(px("a b", 1, None, None)), ..init("Bad host") }),
        ("password without user", ProfileInit { proxy: Some(px("h", 1, None, Some(PW))), ..init("No user") }),
        ("password charset", ProfileInit { proxy: Some(px("h", 1, Some("me"), Some("a;b"))), ..init("Bad pw") }),
        ("start url", ProfileInit { start_url: Some("ftp://example.com".into()), ..init("Bad url") }),
        ("group", ProfileInit { groups: vec!["x".repeat(41)], ..init("Bad group") }),
    ];
    for (what, i) in bad {
        let e = p.create_with(i, &s).unwrap_err();
        assert!(matches!(e, CoreError::InvalidInput(_) | CoreError::InvalidName(_)), "{what}: {e}");
        assert!(!e.to_string().contains("a;b"), "{what}: error echoes the password: {e}");
        assert_eq!(entries(dir.path()), before, "{what}: something was created");
    }
    let keys = ["no-user", "bad-pw", "bad-port", "bad-host", "bad-url", "bad-group"];
    for k in keys {
        assert!(s.get(&proxy_secret_key(k)).unwrap().is_none(), "{k}: keychain entry left behind");
    }

    // An empty start page and empty groups are fine and mean none.
    let d = p.create_with(ProfileInit { start_url: Some("  ".into()), groups: vec![" ".into()], proxy: None, ..init("Empty") }, &s).unwrap();
    assert_eq!((p.settings(&d.id).unwrap(), d.groups.len()), ((None, None), 0));
}

#[test]
fn a_stale_password_never_reaches_a_new_profile_with_the_same_id() {
    let dir = tempfile::tempdir().unwrap();
    let p = Profiles::new(dir.path().to_path_buf());
    let s = MemorySecretStore::default();
    // Left behind by a delete whose keychain cleanup failed.
    s.set(&proxy_secret_key("work"), "old").unwrap();
    let a = p.create_with(ProfileInit { proxy: Some(px("h", 1, Some("me"), None)), ..init("Work") }, &s).unwrap();
    assert_eq!(a.id, "work");
    assert!(s.get(&proxy_secret_key("work")).unwrap().is_none());
    assert_eq!(p.launch_proxy(&a.id, &s).unwrap().as_deref(), Some("socks5://me@h:1"));
}

#[test]
fn keychain_failure_rolls_back_the_new_profile() {
    let dir = tempfile::tempdir().unwrap();
    let p = Profiles::new(dir.path().to_path_buf());
    let s = FailingStore::default();
    p.create("Existing").unwrap();
    let before = entries(dir.path());
    s.fail_writes.store(true, Ordering::SeqCst);
    for proxy in [px("h", 1, Some("me"), Some(PW)), px("h", 1, Some("me"), None)] {
        let e = p.create_with(ProfileInit { proxy: Some(proxy), ..init("Work") }, &s).unwrap_err();
        assert!(e.to_string().contains("keychain"), "{e}");
        assert!(!e.to_string().contains(PW), "{e}");
        assert_eq!(entries(dir.path()), before, "the new profile's directory was left behind");
        assert!(p.list().unwrap().iter().all(|i| i.name != "Work"));
    }
    // A profile without a password needs no keychain write and is created.
    let ok = p.create_with(ProfileInit { proxy: None, ..init("Work") }, &s).unwrap();
    assert_eq!(ok.id, "work");
}
