// Exporting a profile: everything needed to use it on another computer goes into one file, and
// importing that file gives the same profile back.
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use burrowser_core::engine::persona::{HostOs, StoredPersona};
use burrowser_core::{Core, CoreConfig, Device, HandoffNotice, MemorySecretStore, Notifier, ProfileInit, ProxyConfig, ProxyScheme, SecretStore, StaticLicense};

struct NoNotes;

impl Notifier for NoNotes {
    fn notify(&self, _n: HandoffNotice) {}
}

async fn core_in(dir: &Path) -> (Core, Arc<MemorySecretStore>) {
    // SAFETY: only this test binary reads the variable, before any kernel lookup.
    unsafe { std::env::remove_var("BURROWSER_KERNEL") };
    let secrets = Arc::new(MemorySecretStore::default());
    let mut cfg = CoreConfig::new("t".repeat(64), Arc::new(StaticLicense("tok".into())));
    cfg.profiles_dir = dir.join("profiles");
    cfg.kernel_path = Some(dir.join("no-such-kernel"));
    cfg.mcp_port = 0;
    cfg.geo_endpoints = vec![];
    cfg.secrets = secrets.clone();
    (Core::start(cfg, Arc::new(NoNotes)).await.unwrap(), secrets)
}

fn put(root: &Path, rel: &str, data: &[u8]) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, data).unwrap();
}

fn names(file: &Path) -> Vec<String> {
    let z = zip::ZipArchive::new(std::fs::File::open(file).unwrap()).unwrap();
    let mut n: Vec<String> = z.file_names().map(str::to_string).collect();
    n.sort();
    n
}

fn manifest(file: &Path) -> serde_json::Value {
    let mut z = zip::ZipArchive::new(std::fs::File::open(file).unwrap()).unwrap();
    let mut s = String::new();
    z.by_name("manifest.json").unwrap().read_to_string(&mut s).unwrap();
    serde_json::from_str(&s).unwrap()
}

fn shop() -> ProfileInit {
    ProfileInit {
        name: "Shop".into(),
        device: Device::Windows,
        proxy: Some(ProxyConfig { scheme: ProxyScheme::Socks5, host: "10.0.0.2".into(), port: 1080, username: Some("me".into()), password: Some("p:w%40@/x".into()) }),
        start_url: Some("https://example.com/start".into()),
        groups: vec!["Work".into(), "EU".into()],
    }
}

#[tokio::test]
async fn an_exported_profile_comes_back_the_same_on_another_computer() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (one, _) = core_in(a.path()).await;
    let id = one.create_identity(shop()).await.unwrap().id;
    let dir = a.path().join("profiles").join(&id);
    put(&dir, "user-data/Default/Network/Cookies", &[0, 1, 2, 250]);
    put(&dir, "passkeys.json", b"[{\"rpId\":\"example.com\"}]");

    let file = a.path().join("Shop.fpprofile");
    one.export_identity(&id, &file).await.unwrap();

    let (two, secrets) = core_in(b.path()).await;
    let got = two.import_identity(&file).await.unwrap();
    assert_eq!((got.name.as_str(), &got.groups), ("Shop", &vec!["Work".to_string(), "EU".to_string()]));
    let back = b.path().join("profiles").join(&got.id);
    assert_eq!(std::fs::read(back.join("user-data/Default/Network/Cookies")).unwrap(), [0, 1, 2, 250]);
    assert_eq!(std::fs::read(back.join("passkeys.json")).unwrap(), b"[{\"rpId\":\"example.com\"}]");
    // The whole fingerprint, not only the parts the shared file format has fields for.
    let persona = |d: &Path| match StoredPersona::read(&d.join("persona.json")).unwrap().unwrap() {
        StoredPersona::V2(p) => *p,
        StoredPersona::V1(_) => panic!("version 1"),
    };
    assert_eq!(persona(&back), persona(&dir));
    let d = two.identity_detail(&got.id).await.unwrap();
    assert_eq!(d.start_url.as_deref(), Some("https://example.com/start"));
    assert_eq!(d.proxy.map(|p| (p.host, p.port, p.username)), Some(("10.0.0.2".into(), 1080, Some("me".into()))));
    assert_eq!(secrets.get(&format!("proxy:{}", got.id)).unwrap().as_deref(), Some("p:w%40@/x"));
}

#[tokio::test]
async fn caches_locks_and_this_computers_own_files_stay_out() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, _) = core_in(tmp.path()).await;
    let id = c.create_identity("Work").await.unwrap().id;
    let dir = tmp.path().join("profiles").join(&id);
    for keep in [
        "user-data/Local State",
        "user-data/Default/Preferences",
        "user-data/Default/IndexedDB/https_a.com_0.indexeddb.leveldb/000003.log",
        // The same name as a component, but inside the person's data.
        "user-data/Default/SODA/mine",
    ] {
        put(&dir, keep, b"keep");
    }
    for drop in [
        "user-data/SingletonLock",
        "user-data/lockfile",
        "user-data/Default/IndexedDB/https_a.com_0.indexeddb.leveldb/LOCK",
        "user-data/Default/Cache/f",
        "user-data/Default/Code Cache/js/f",
        "user-data/Default/Service Worker/CacheStorage/f",
        "user-data/Default/File System/000/f",
        "user-data/Default/IndexedDB/https_a.com_0.indexeddb.blob/1/f",
        "user-data/SODA/model",
        "user-data/OptGuideOnDeviceModel/weights.bin",
        "user-data/BrowserMetrics-spare.pma",
        "user-data.clearing-1/Default/Preferences",
        "fp-config.json",
        "exit-geo.json",
    ] {
        put(&dir, drop, b"drop");
    }
    let file = tmp.path().join("w.fpprofile");
    c.export_identity(&id, &file).await.unwrap();
    assert_eq!(
        names(&file),
        [
            "manifest.json",
            "user-data/Default/IndexedDB/https_a.com_0.indexeddb.leveldb/000003.log",
            "user-data/Default/Preferences",
            "user-data/Default/SODA/mine",
            "user-data/Local State",
        ]
    );
}

/// A profile that is "this computer" cannot take another system along: it becomes that computer,
/// with the same canvas, audio and layout seeds.
#[tokio::test]
async fn a_same_as_this_computer_profile_fits_the_computer_it_lands_on() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, _) = core_in(tmp.path()).await;
    let id = c.create_identity("Home").await.unwrap().id;
    let file = tmp.path().join("h.fpprofile");
    c.export_identity(&id, &file).await.unwrap();
    let m = manifest(&file);
    assert_eq!(m["burrowser"]["device"], "host");

    let stored = StoredPersona::read(&tmp.path().join("profiles").join(&id).join("persona.json")).unwrap().unwrap();
    let StoredPersona::V2(was) = &stored else { panic!("version 1") };
    let other = if HostOs::current() == HostOs::Windows { HostOs::Linux } else { HostOs::Windows };
    let (moved, changed) = stored.clone().settled_on(Device::Host, other);
    assert!(changed);
    let StoredPersona::V2(now) = &moved else { panic!("version 1") };
    assert_eq!((&now.seed, &now.canvas_seed, &now.audio_seed, &now.domrect_seed), (&was.seed, &was.canvas_seed, &was.audio_seed, &was.domrect_seed));
    assert!(moved.device_note(other).is_none(), "it claims the computer it is on");
    // Same system: left alone. A profile with a device of its own: always left alone.
    assert!(!stored.clone().settled_on(Device::Host, HostOs::current()).1);
    assert!(!stored.settled_on(Device::Windows, other).1);
}

#[tokio::test]
async fn a_failed_export_leaves_an_existing_file_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, _) = core_in(tmp.path()).await;
    let file = tmp.path().join("old.fpprofile");
    std::fs::write(&file, b"older export").unwrap();
    assert!(c.export_identity("nobody", &file).await.is_err());
    assert_eq!(std::fs::read(&file).unwrap(), b"older export");
}
