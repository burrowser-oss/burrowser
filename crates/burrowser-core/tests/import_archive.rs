// Importing a profile file: the user-data is unpacked and the profile created in one step, and a
// refused file leaves no directory and no keychain entry behind.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use burrowser_core::engine::import::{parse_manifest, unpack_profile_data};
use burrowser_core::engine::persona::StoredPersona;
use burrowser_core::engine::profiles::Profiles;
use burrowser_core::{Core, CoreConfig, CoreError, HandoffNotice, MemorySecretStore, Notifier, SecretStore, StaticLicense};
use serde_json::{json, Value};

struct NoNotes;

impl Notifier for NoNotes {
    fn notify(&self, _n: HandoffNotice) {}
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
        self.inner.delete(key)
    }
}

fn manifest(os: &str, proxy: Option<&str>) -> Value {
    let mut profile = json!({
        "name": "Shop",
        "persona": {
            "seed": "aaaaaaaaaaaaaaaa", "canvas_seed": "bbbbbbbbbbbbbbbb", "audio_seed": "cccccccccccccccc", "domrect_seed": "dddddddddddddddd",
            "chrome_major": 140, "os": os
        }
    });
    if let Some(p) = proxy {
        profile["proxy"] = json!({ "raw": p });
    }
    json!({ "format": "fp-launcher-profile", "version": 1, "profile": profile })
}

/// Writes a zip with the given entries (name, bytes) to `<dir>/<file>`.
fn make_zip(dir: &Path, file: &str, entries: &[(&str, &[u8])]) -> PathBuf {
    let path = dir.join(file);
    let mut w = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    let opts = zip::write::SimpleFileOptions::default();
    for (name, data) in entries {
        w.start_file(*name, opts).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap();
    path
}

fn open(path: &Path) -> zip::ZipArchive<std::fs::File> {
    zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap()
}

fn entries(root: &Path) -> Vec<String> {
    match std::fs::read_dir(root) {
        Ok(rd) => rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect(),
        Err(_) => vec![],
    }
}

async fn core_with(dir: &Path, secrets: Arc<dyn SecretStore>) -> Core {
    // SAFETY: only this test binary reads the variable, before any kernel lookup.
    unsafe { std::env::remove_var("BURROWSER_KERNEL") };
    let mut cfg = CoreConfig::new("t".repeat(64), Arc::new(StaticLicense("tok".into())));
    cfg.profiles_dir = dir.join("profiles");
    cfg.kernel_path = Some(dir.join("no-such-kernel"));
    cfg.mcp_port = 0;
    cfg.geo_endpoints = vec![];
    cfg.secrets = secrets;
    Core::start(cfg, Arc::new(NoNotes)).await.unwrap()
}

/// Imports `zip_path` the way Core does, at the Profiles level and with a small size limit.
fn import_with_limit(p: &Profiles, s: &dyn SecretStore, zip_path: &Path, max: u64) -> burrowser_core::Result<burrowser_core::IdentityInfo> {
    let mut archive = open(zip_path);
    let bytes = {
        use std::io::Read;
        let mut b = Vec::new();
        archive.by_name("manifest.json").unwrap().read_to_end(&mut b).unwrap();
        b
    };
    let imp = parse_manifest(&bytes, "155").unwrap();
    p.create_imported(imp.init, s, &StoredPersona::V2(Box::new(imp.persona)), |dir| unpack_profile_data(&mut archive, dir, max))
}

#[tokio::test]
async fn import_creates_profile_with_data() {
    let tmp = tempfile::tempdir().unwrap();
    let cookies: &[u8] = &[0, 1, 2, 3, 250, 251];
    let m = serde_json::to_vec(&manifest("windows", None)).unwrap();
    let file = make_zip(tmp.path(), "a.fpprofile", &[("manifest.json", &m), ("user-data/Default/Network/Cookies", cookies), ("passkeys.json", b"[]")]);
    let c = core_with(tmp.path(), Arc::new(MemorySecretStore::default())).await;
    let info = c.import_identity(&file).await.unwrap();
    assert_eq!(info.name, "Shop");
    assert!(c.identities().unwrap().iter().any(|i| i.id == info.id));
    let dir = tmp.path().join("profiles").join(&info.id);
    assert_eq!(std::fs::read(dir.join("user-data/Default/Network/Cookies")).unwrap(), cookies);
    assert_eq!(std::fs::read(dir.join("passkeys.json")).unwrap(), b"[]");
    let persona = std::fs::read_to_string(dir.join("persona.json")).unwrap();
    assert!(persona.contains("aaaaaaaaaaaaaaaa"), "{persona}");
}

#[tokio::test]
async fn same_file_twice_gives_two_profiles() {
    let tmp = tempfile::tempdir().unwrap();
    let m = serde_json::to_vec(&manifest("windows", None)).unwrap();
    let file = make_zip(tmp.path(), "a.fpprofile", &[("manifest.json", &m)]);
    let c = core_with(tmp.path(), Arc::new(MemorySecretStore::default())).await;
    let a = c.import_identity(&file).await.unwrap();
    let b = c.import_identity(&file).await.unwrap();
    assert_eq!((a.id.as_str(), b.id.as_str()), ("shop", "shop-2"));
}

#[test]
fn zip_slip_is_refused_and_leaves_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let m = serde_json::to_vec(&manifest("windows", None)).unwrap();
    let file = make_zip(tmp.path(), "a.fpprofile", &[("manifest.json", &m), ("user-data/../../evil", b"x")]);
    let root = tmp.path().join("profiles");
    let p = Profiles::new(root.clone());
    let s = MemorySecretStore::default();
    let before = entries(&root).len();
    match import_with_limit(&p, &s, &file, 1 << 20) {
        Err(CoreError::InvalidInput(m)) => assert_eq!(m, "this profile file is damaged (unsafe path inside)"),
        other => panic!("expected a refusal: {other:?}"),
    }
    assert_eq!(entries(&root).len(), before);
    assert!(!tmp.path().join("evil").exists() && !root.join("evil").exists());
}

#[test]
fn backslash_traversal_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let m = serde_json::to_vec(&manifest("windows", None)).unwrap();
    let file = make_zip(tmp.path(), "a.fpprofile", &[("manifest.json", &m), ("user-data\\..\\..\\evil", b"x")]);
    let root = tmp.path().join("profiles");
    let p = Profiles::new(root.clone());
    let r = import_with_limit(&p, &MemorySecretStore::default(), &file, 1 << 20);
    assert!(matches!(r, Err(CoreError::InvalidInput(_))), "{r:?}");
    assert!(entries(&root).is_empty());
}

#[test]
fn too_large_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let m = serde_json::to_vec(&manifest("windows", None)).unwrap();
    let file = make_zip(tmp.path(), "a.fpprofile", &[("manifest.json", &m), ("user-data/big", &[7u8; 11])]);
    let root = tmp.path().join("profiles");
    let p = Profiles::new(root.clone());
    match import_with_limit(&p, &MemorySecretStore::default(), &file, 10) {
        Err(CoreError::InvalidInput(m)) => assert_eq!(m, "this profile file is too large to import"),
        other => panic!("expected a refusal: {other:?}"),
    }
    assert!(entries(&root).is_empty());
}

#[test]
fn corrupt_entry_data_is_reported_as_damaged() {
    let tmp = tempfile::tempdir().unwrap();
    let m = serde_json::to_vec(&manifest("windows", None)).unwrap();
    let data: Vec<u8> = (0..4000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    let file = make_zip(tmp.path(), "a.fpprofile", &[("manifest.json", &m), ("user-data/blob", &data)]);
    // Flip bytes inside the entry's compressed stream (found by its position after the manifest).
    let mut raw = std::fs::read(&file).unwrap();
    let start = raw.windows(b"user-data/blob".len()).position(|w| w == b"user-data/blob").unwrap() + "user-data/blob".len();
    for b in &mut raw[start + 100..start + 140] {
        *b ^= 0xA5;
    }
    std::fs::write(&file, &raw).unwrap();
    let root = tmp.path().join("profiles");
    let p = Profiles::new(root.clone());
    match import_with_limit(&p, &MemorySecretStore::default(), &file, 1 << 20) {
        Err(CoreError::InvalidInput(m)) => assert!(m.contains("damaged"), "{m}"),
        other => panic!("expected a refusal: {other:?}"),
    }
    assert!(entries(&root).is_empty());
}

#[tokio::test]
async fn other_entries_are_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let m = serde_json::to_vec(&manifest("windows", None)).unwrap();
    let file = make_zip(
        tmp.path(),
        "a.fpprofile",
        &[("manifest.json", &m), ("profile.json", b"{}"), ("fp-config.json", b"{}"), ("user-data/keep", b"k")],
    );
    let c = core_with(tmp.path(), Arc::new(MemorySecretStore::default())).await;
    let info = c.import_identity(&file).await.unwrap();
    let dir = tmp.path().join("profiles").join(&info.id);
    assert!(!dir.join("profile.json").exists());
    assert!(!dir.join("fp-config.json").exists());
    assert!(!dir.join("manifest.json").exists());
    assert_eq!(std::fs::read(dir.join("user-data/keep")).unwrap(), b"k");
}

#[tokio::test]
async fn secret_failure_rolls_back() {
    let tmp = tempfile::tempdir().unwrap();
    let m = serde_json::to_vec(&manifest("windows", Some("socks5://me:pw@proxy.example:1080"))).unwrap();
    let file = make_zip(tmp.path(), "a.fpprofile", &[("manifest.json", &m), ("user-data/keep", b"k")]);
    let store = Arc::new(FailingStore::default());
    store.fail_writes.store(true, Ordering::SeqCst);
    let c = core_with(tmp.path(), store.clone()).await;
    let e = c.import_identity(&file).await.unwrap_err();
    assert!(e.to_string().contains("keychain"), "{e}");
    assert!(entries(&tmp.path().join("profiles")).is_empty());
}

#[tokio::test]
async fn proxy_password_goes_to_the_secret_store_only() {
    let tmp = tempfile::tempdir().unwrap();
    let m = serde_json::to_vec(&manifest("windows", Some("socks5://me:pw9@proxy.example:1080"))).unwrap();
    let file = make_zip(tmp.path(), "a.fpprofile", &[("manifest.json", &m)]);
    let store = Arc::new(MemorySecretStore::default());
    let c = core_with(tmp.path(), store.clone()).await;
    let info = c.import_identity(&file).await.unwrap();
    assert_eq!(store.get(&burrowser_core::engine::profiles::proxy_secret_key(&info.id)).unwrap().as_deref(), Some("pw9"));
    let meta = std::fs::read_to_string(tmp.path().join("profiles").join(&info.id).join("identity.json")).unwrap();
    assert!(!meta.contains("pw9"), "{meta}");
}

#[tokio::test]
async fn not_a_zip_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("a.fpprofile");
    std::fs::write(&file, b"hello").unwrap();
    let c = core_with(tmp.path(), Arc::new(MemorySecretStore::default())).await;
    match c.import_identity(&file).await {
        Err(CoreError::InvalidInput(m)) => assert_eq!(m, "this is not a profile file"),
        other => panic!("{other:?}"),
    }
    let file2 = make_zip(tmp.path(), "b.fpprofile", &[("other.txt", b"x")]);
    match c.import_identity(&file2).await {
        Err(CoreError::InvalidInput(m)) => assert_eq!(m, "this is not a profile file"),
        other => panic!("{other:?}"),
    }
    assert!(entries(&tmp.path().join("profiles")).is_empty());
}

#[tokio::test]
async fn read_profile_file_reads_the_manifest() {
    let tmp = tempfile::tempdir().unwrap();
    let m = serde_json::to_vec(&manifest("windows", None)).unwrap();
    let file = make_zip(tmp.path(), "a.fpprofile", &[("manifest.json", &m)]);
    let got = burrowser_core::engine::import::read_profile_file(&file, "155").unwrap();
    assert_eq!(got.init.name, "Shop");
}

#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn mac_persona_refused_off_mac() {
    let tmp = tempfile::tempdir().unwrap();
    let m = serde_json::to_vec(&manifest("macos", None)).unwrap();
    let file = make_zip(tmp.path(), "a.fpprofile", &[("manifest.json", &m)]);
    let c = core_with(tmp.path(), Arc::new(MemorySecretStore::default())).await;
    let r = c.import_identity(&file).await;
    assert!(matches!(r, Err(CoreError::DeviceUnavailable(_))), "{r:?}");
    assert!(entries(&tmp.path().join("profiles")).is_empty());
}

fn work_with_cookies(p: &Profiles, s: &dyn SecretStore) -> (String, PathBuf) {
    let id = p.create_with(burrowser_core::ProfileInit::from("Work"), s).unwrap().id;
    let cookies = p.user_data_dir(&id).join("Default/Cookies");
    std::fs::create_dir_all(cookies.parent().unwrap()).unwrap();
    std::fs::write(&cookies, b"mine").unwrap();
    (id, cookies)
}

/// Replacing a profile that fails half way puts the old browser data back.
#[test]
fn a_replacement_that_fails_after_the_old_data_moved_restores_it() {
    let tmp = tempfile::tempdir().unwrap();
    let p = Profiles::new(tmp.path().join("profiles"));
    let s = MemorySecretStore::default();
    let (id, cookies) = work_with_cookies(&p, &s);
    std::fs::write(p.passkeys_path(&id), b"[1]").unwrap();
    // The last step, the fingerprint, cannot be put in place: a directory is in the way.
    std::fs::create_dir_all(p.persona_path(&id).join("in-the-way")).unwrap();
    let imp = parse_manifest(&serde_json::to_vec(&manifest("windows", None)).unwrap(), "155").unwrap();
    let r = p.replace_with(&id, imp.init, &s, &StoredPersona::V2(Box::new(imp.persona)), |dir| {
        std::fs::create_dir_all(dir.join("user-data/Default"))?;
        std::fs::write(dir.join("user-data/Default/Cookies"), b"theirs")?;
        Ok(std::fs::write(dir.join("passkeys.json"), b"[]")?)
    });
    assert!(r.is_err());
    assert_eq!(std::fs::read(&cookies).unwrap(), b"mine");
    assert_eq!(std::fs::read(p.passkeys_path(&id)).unwrap(), b"[1]");
    assert_eq!(p.get(&id).unwrap().name, "Work");
}
