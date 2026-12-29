// Cloud sync between two computers (two cores) and one account (an in-memory cloud). The browser
// is a script that adds a line to the profile's cookies and exits, so an open changes the profile
// the way a real session does; that open itself reports a startup crash.
#![cfg(unix)]
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use burrowser_core::engine::cloud::{content_version, CloudCopy, CloudEntry, SyncProblem, SyncRemote, SyncState};
use burrowser_core::{Core, CoreConfig, CoreError, HandoffNotice, MemorySecretStore, Notifier, SecretStore, StaticLicense, SyncChoice};

struct NoNotes;

impl Notifier for NoNotes {
    fn notify(&self, _n: HandoffNotice) {}
}

type Hook = Box<dyn FnOnce() + Send>;

/// Sync id to the profile's name and file.
type Files = BTreeMap<String, (String, Option<Vec<u8>>)>;

/// One account's cloud. `cut_after_upload` and `during_upload` make things go wrong.
#[derive(Default)]
struct Cloud {
    files: Mutex<Files>,
    cut_after_upload: AtomicBool,
    during_upload: Mutex<Option<Hook>>,
}

impl Cloud {
    fn only_copy(&self) -> Vec<u8> {
        let f = self.files.lock().unwrap();
        assert_eq!(f.len(), 1);
        f.values().next().unwrap().1.clone().unwrap()
    }
}

/// A computer's way to the cloud, signed in as `account`.
struct Link {
    cloud: Arc<Cloud>,
    account: Mutex<Option<&'static str>>,
    offline: AtomicBool,
    max: u64,
}

impl Link {
    fn up(&self) -> Result<(), SyncProblem> {
        if self.offline.load(Ordering::SeqCst) {
            return Err(SyncProblem::Offline);
        }
        Ok(())
    }
}

#[async_trait]
impl SyncRemote for Link {
    async fn account(&self) -> Result<String, SyncProblem> {
        self.up()?;
        self.account.lock().unwrap().map(str::to_string).ok_or(SyncProblem::SignedOut)
    }
    async fn list(&self) -> Result<Vec<CloudEntry>, SyncProblem> {
        self.up()?;
        let f = self.cloud.files.lock().unwrap();
        Ok(f.iter()
            .map(|(id, (name, d))| CloudEntry { sync_id: id.clone(), name: name.clone(), size: d.as_ref().map(|d| d.len() as u64), uploaded_at: None })
            .collect())
    }
    async fn copy(&self, sync_id: &str) -> Result<CloudCopy, SyncProblem> {
        self.up()?;
        Ok(match self.cloud.files.lock().unwrap().get(sync_id) {
            None => CloudCopy::Gone,
            Some((_, None)) => CloudCopy::Empty,
            Some((_, Some(d))) => CloudCopy::Version(content_version(d)),
        })
    }
    async fn register(&self, sync_id: &str, name: &str) -> Result<(), SyncProblem> {
        self.up()?;
        self.cloud.files.lock().unwrap().entry(sync_id.into()).or_insert((String::new(), None)).0 = name.into();
        Ok(())
    }
    async fn upload(&self, sync_id: &str, file: &Path) -> Result<String, SyncProblem> {
        self.up()?;
        let hook = self.cloud.during_upload.lock().unwrap().take();
        if let Some(h) = hook {
            h();
        }
        let data = std::fs::read(file).unwrap();
        let v = content_version(&data);
        self.cloud.files.lock().unwrap().get_mut(sync_id).unwrap().1 = Some(data);
        if self.cloud.cut_after_upload.swap(false, Ordering::SeqCst) {
            return Err(SyncProblem::Offline);
        }
        Ok(v)
    }
    async fn download(&self, sync_id: &str, to: &Path) -> Result<String, SyncProblem> {
        self.up()?;
        let f = self.cloud.files.lock().unwrap();
        let d = f[sync_id].1.as_ref().unwrap();
        std::fs::write(to, d).unwrap();
        Ok(content_version(d))
    }
    async fn remove(&self, sync_id: &str) -> Result<(), SyncProblem> {
        self.up()?;
        self.cloud.files.lock().unwrap().remove(sync_id);
        Ok(())
    }
    fn max_bytes(&self) -> u64 {
        self.max
    }
}

struct Pc {
    core: Core,
    link: Arc<Link>,
    secrets: Arc<MemorySecretStore>,
    root: PathBuf,
    _tmp: tempfile::TempDir,
}

const KERNEL: &str = r#"#!/bin/sh
for a in "$@"; do case "$a" in --user-data-dir=*) d="${a#--user-data-dir=}";; esac; done
mkdir -p "$d/Default"
printf 'TAG;' >> "$d/Default/Cookies"
exit 1
"#;

async fn pc_with(cloud: &Arc<Cloud>, tag: &str, max: u64) -> Pc {
    // SAFETY: only this test binary reads the variable, before any kernel lookup.
    unsafe { std::env::remove_var("BURROWSER_KERNEL") };
    let tmp = tempfile::tempdir().unwrap();
    let kernel = tmp.path().join("kernel.sh");
    std::fs::write(&kernel, KERNEL.replace("TAG", tag)).unwrap();
    std::fs::set_permissions(&kernel, std::fs::Permissions::from_mode(0o755)).unwrap();
    let link = Arc::new(Link { cloud: cloud.clone(), account: Mutex::new(Some("ann")), offline: AtomicBool::new(false), max });
    let secrets = Arc::new(MemorySecretStore::default());
    let mut cfg = CoreConfig::new("t".repeat(64), Arc::new(StaticLicense("tok".into())));
    cfg.profiles_dir = tmp.path().join("profiles");
    cfg.kernel_path = Some(kernel);
    cfg.mcp_port = 0;
    cfg.geo_endpoints = vec![];
    cfg.secrets = secrets.clone();
    cfg.sync = Some(link.clone());
    let core = Core::start(cfg, Arc::new(NoNotes)).await.unwrap();
    Pc { core, link, secrets, root: tmp.path().join("profiles"), _tmp: tmp }
}

async fn pc(cloud: &Arc<Cloud>, tag: &str) -> Pc {
    pc_with(cloud, tag, 100_000_000).await
}

impl Pc {
    /// Opens the profile; every start attempt adds this computer's tag to its cookies.
    async fn browse(&self, id: &str) {
        assert!(matches!(self.core.open_identity(id).await, Err(CoreError::StartupCrash(_))));
    }
    fn cookies(&self, id: &str) -> String {
        std::fs::read_to_string(self.root.join(id).join("user-data/Default/Cookies")).unwrap_or_default()
    }
    fn state(&self, id: &str) -> SyncState {
        self.core.sync_status(id).state
    }
    async fn settled(&self, id: &str) {
        for _ in 0..200 {
            if self.state(id) == SyncState::Synced {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never synced: {:?}", self.core.sync_status(id));
    }
    async fn add_only(&self) -> String {
        let l = self.core.cloud_profiles().await.unwrap();
        assert_eq!(l.len(), 1, "{l:?}");
        assert_eq!(l[0].local_id, None);
        self.core.sync_add(&l[0].sync_id).await.unwrap().id
    }
}

#[tokio::test]
async fn a_profile_moves_between_two_computers_and_back() {
    let cloud = Arc::new(Cloud::default());
    let (a, b) = (pc(&cloud, "a").await, pc(&cloud, "b").await);
    let id = a.core.create_identity("Shop").await.unwrap().id;
    a.browse(&id).await;
    let first = a.cookies(&id);
    assert_eq!(a.state(&id), SyncState::Off);
    a.core.sync_enable(&id).await.unwrap();
    assert_eq!(a.state(&id), SyncState::Synced);

    let there = b.add_only().await;
    assert_eq!(b.cookies(&there), first);
    assert_eq!(b.state(&there), SyncState::Synced);
    assert_eq!(b.core.cloud_profiles().await.unwrap()[0].local_id.as_deref(), Some(there.as_str()));

    // Used there: uploaded once its browser is gone, without anyone asking.
    b.browse(&there).await;
    let theirs = b.cookies(&there);
    assert!(theirs.starts_with(&first) && theirs.len() > first.len());
    b.settled(&there).await;

    // Opened here: the newer copy comes first, then this computer adds to it.
    a.browse(&id).await;
    assert!(a.cookies(&id).starts_with(&theirs), "{} does not follow {theirs}", a.cookies(&id));
    a.settled(&id).await;
}

#[tokio::test]
async fn settings_travel_too() {
    let cloud = Arc::new(Cloud::default());
    let (a, b) = (pc(&cloud, "a").await, pc(&cloud, "b").await);
    let id = a.core.create_identity("Shop").await.unwrap().id;
    a.core.sync_enable(&id).await.unwrap();
    let there = b.add_only().await;

    a.core.rename_identity(&id, "Store").unwrap();
    a.core.set_groups(&id, &["Work".into()]).unwrap();
    let proxy = burrowser_core::ProxyConfig { scheme: burrowser_core::ProxyScheme::Http, host: "10.0.0.2".into(), port: 3128, username: Some("me".into()), password: Some("pw".into()) };
    a.core.set_proxy(&id, Some(proxy)).unwrap();
    assert_eq!(a.state(&id), SyncState::Pending);
    a.settled(&id).await;

    b.core.sync_now(&there).await.unwrap();
    let got = b.core.identities().unwrap().remove(0);
    assert_eq!((got.id.as_str(), got.name.as_str(), got.groups), (there.as_str(), "Store", vec!["Work".to_string()]));
    assert_eq!(b.secrets.get(&format!("proxy:{there}")).unwrap().as_deref(), Some("pw"));
    assert_eq!(b.state(&there), SyncState::Synced);
}

/// Local ids are made from names, so two computers easily have the same one.
#[tokio::test]
async fn same_named_profiles_of_two_computers_stay_apart() {
    let cloud = Arc::new(Cloud::default());
    let (a, b) = (pc(&cloud, "a").await, pc(&cloud, "b").await);
    let (ia, ib) = (a.core.create_identity("Work").await.unwrap().id, b.core.create_identity("Work").await.unwrap().id);
    assert_eq!(ia, ib);
    a.core.sync_enable(&ia).await.unwrap();
    b.core.sync_enable(&ib).await.unwrap();
    assert_eq!(cloud.files.lock().unwrap().len(), 2);
}

async fn both_changed(cloud: &Arc<Cloud>) -> (Pc, String, Pc, String) {
    let (a, b) = (pc(cloud, "a").await, pc(cloud, "b").await);
    let id = a.core.create_identity("Shop").await.unwrap().id;
    a.core.sync_enable(&id).await.unwrap();
    let there = b.add_only().await;
    a.link.offline.store(true, Ordering::SeqCst);
    a.browse(&id).await;
    b.browse(&there).await;
    b.settled(&there).await;
    a.link.offline.store(false, Ordering::SeqCst);
    (a, id, b, there)
}

#[tokio::test]
async fn when_both_changed_nothing_is_overwritten_until_the_person_chooses() {
    let cloud = Arc::new(Cloud::default());
    let (a, id, b, there) = both_changed(&cloud).await;
    let (mine, stored) = (a.cookies(&id), cloud.only_copy());
    a.core.sync_now(&id).await.unwrap();
    assert_eq!(a.state(&id), SyncState::Conflict);
    assert_eq!((a.cookies(&id), cloud.only_copy()), (mine.clone(), stored));
    // It still opens, on this computer's copy.
    a.browse(&id).await;
    assert!(a.cookies(&id).starts_with(&mine));
    assert_eq!(a.state(&id), SyncState::Conflict);

    a.core.sync_resolve(&id, SyncChoice::Cloud).await.unwrap();
    assert_eq!((a.state(&id), a.cookies(&id)), (SyncState::Synced, b.cookies(&there)));
}

#[tokio::test]
async fn the_person_can_keep_this_computers_copy() {
    let cloud = Arc::new(Cloud::default());
    let (a, id, b, there) = both_changed(&cloud).await;
    a.core.sync_now(&id).await.unwrap();
    a.core.sync_resolve(&id, SyncChoice::ThisComputer).await.unwrap();
    assert_eq!(a.state(&id), SyncState::Synced);
    b.core.sync_now(&there).await.unwrap();
    assert_eq!(b.cookies(&there), a.cookies(&id));
}

#[tokio::test]
async fn offline_a_profile_opens_and_waits_to_sync() {
    let cloud = Arc::new(Cloud::default());
    let a = pc(&cloud, "a").await;
    let id = a.core.create_identity("Shop").await.unwrap().id;
    a.core.sync_enable(&id).await.unwrap();
    a.link.offline.store(true, Ordering::SeqCst);
    a.browse(&id).await;
    assert!(!a.cookies(&id).is_empty());
    assert!(a.core.sync_now(&id).await.is_err());
    let s = a.core.sync_status(&id);
    assert_eq!((s.state, s.problem), (SyncState::Pending, Some(SyncProblem::Offline)));
    a.link.offline.store(false, Ordering::SeqCst);
    a.core.sync_now(&id).await.unwrap();
    assert_eq!(a.core.sync_status(&id).problem, None);
    assert_eq!(a.state(&id), SyncState::Synced);
}

/// The upload arrived but its answer did not: the copy in the cloud is this computer's own.
#[tokio::test]
async fn an_upload_whose_answer_was_lost_is_not_a_conflict() {
    let cloud = Arc::new(Cloud::default());
    let a = pc(&cloud, "a").await;
    let id = a.core.create_identity("Shop").await.unwrap().id;
    a.core.sync_enable(&id).await.unwrap();
    a.core.rename_identity(&id, "Store").unwrap();
    cloud.cut_after_upload.store(true, Ordering::SeqCst);
    assert!(a.core.sync_now(&id).await.is_err());
    a.core.sync_now(&id).await.unwrap();
    assert_eq!(a.state(&id), SyncState::Synced);
}

#[tokio::test]
async fn a_change_made_during_an_upload_is_uploaded_next() {
    let cloud = Arc::new(Cloud::default());
    let (a, b) = (pc(&cloud, "a").await, pc(&cloud, "b").await);
    let id = a.core.create_identity("Shop").await.unwrap().id;
    let (core, i) = (a.core.clone(), id.clone());
    *cloud.during_upload.lock().unwrap() = Some(Box::new(move || core.rename_identity(&i, "Store").unwrap()));
    a.core.sync_enable(&id).await.unwrap();
    a.settled(&id).await;
    let there = b.add_only().await;
    assert_eq!(b.core.identities().unwrap()[0].name, "Store");
    assert_eq!(b.state(&there), SyncState::Synced);
}

#[tokio::test]
async fn a_profile_that_is_too_large_is_refused_and_leaves_nothing_in_the_cloud() {
    let cloud = Arc::new(Cloud::default());
    let a = pc_with(&cloud, "a", 200).await;
    let id = a.core.create_identity("Shop").await.unwrap().id;
    match a.core.sync_enable(&id).await {
        Err(CoreError::Sync(SyncProblem::TooLarge { size, max })) => assert!(size > max && max == 200),
        r => panic!("{r:?}"),
    }
    assert_eq!(a.state(&id), SyncState::Off);
    assert!(cloud.files.lock().unwrap().is_empty());
}

#[tokio::test]
async fn turning_sync_off_removes_the_cloud_copy_and_keeps_every_local_one() {
    let cloud = Arc::new(Cloud::default());
    let (a, b) = (pc(&cloud, "a").await, pc(&cloud, "b").await);
    let id = a.core.create_identity("Shop").await.unwrap().id;
    a.browse(&id).await;
    a.core.sync_enable(&id).await.unwrap();
    let there = b.add_only().await;
    a.core.sync_disable(&id).await.unwrap();
    assert!(cloud.files.lock().unwrap().is_empty());
    assert_eq!(a.state(&id), SyncState::Off);
    // The other computer notices, keeps its profile, and does not put the copy back.
    b.browse(&there).await;
    assert_eq!(b.state(&there), SyncState::Off);
    assert!(b.cookies(&there).starts_with(&a.cookies(&id)));
    assert!(cloud.files.lock().unwrap().is_empty());
}

#[tokio::test]
async fn another_account_never_gets_the_profile() {
    let cloud = Arc::new(Cloud::default());
    let a = pc(&cloud, "a").await;
    let id = a.core.create_identity("Shop").await.unwrap().id;
    a.core.sync_enable(&id).await.unwrap();
    let before = cloud.only_copy();
    *a.link.account.lock().unwrap() = Some("bob");
    a.browse(&id).await;
    assert!(matches!(a.core.sync_now(&id).await, Err(CoreError::Sync(SyncProblem::OtherAccount))));
    assert_eq!(cloud.only_copy(), before);
}

#[tokio::test]
async fn sync_needs_an_account() {
    let cloud = Arc::new(Cloud::default());
    let a = pc(&cloud, "a").await;
    *a.link.account.lock().unwrap() = None;
    let id = a.core.create_identity("Shop").await.unwrap().id;
    assert!(matches!(a.core.sync_enable(&id).await, Err(CoreError::Sync(SyncProblem::SignedOut))));
    assert_eq!(a.state(&id), SyncState::Off);
}

/// A damaged download never replaces the profile.
#[tokio::test]
async fn a_damaged_cloud_copy_leaves_the_local_profile_alone() {
    let cloud = Arc::new(Cloud::default());
    let a = pc(&cloud, "a").await;
    let id = a.core.create_identity("Shop").await.unwrap().id;
    a.browse(&id).await;
    a.core.sync_enable(&id).await.unwrap();
    let mine = a.cookies(&id);
    cloud.files.lock().unwrap().values_mut().next().unwrap().1 = Some(b"not a zip".to_vec());
    assert!(a.core.sync_now(&id).await.is_err());
    assert_eq!(a.cookies(&id), mine);
    assert_eq!(a.core.identities().unwrap()[0].name, "Shop");
}

#[tokio::test]
async fn deleting_a_profile_can_take_its_cloud_copy_along() {
    let cloud = Arc::new(Cloud::default());
    let (a, b) = (pc(&cloud, "a").await, pc(&cloud, "b").await);
    let id = a.core.create_identity("Shop").await.unwrap().id;
    a.core.sync_enable(&id).await.unwrap();
    let there = b.add_only().await;

    a.core.delete_identity_and_cloud_copy(&id).await.unwrap();
    assert!(a.core.identities().unwrap().is_empty());
    assert!(cloud.files.lock().unwrap().is_empty());

    // The other computer keeps its profile, and using it does not bring the cloud copy back.
    b.browse(&there).await;
    b.core.sync_now(&there).await.unwrap();
    assert_eq!(b.state(&there), SyncState::Off);
    assert_eq!(b.core.identities().unwrap().len(), 1);
    assert!(cloud.files.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_cloud_copy_that_cannot_be_removed_keeps_the_profile_here_too() {
    let cloud = Arc::new(Cloud::default());
    let a = pc(&cloud, "a").await;
    let id = a.core.create_identity("Shop").await.unwrap().id;
    a.core.sync_enable(&id).await.unwrap();
    a.link.offline.store(true, Ordering::SeqCst);
    assert!(matches!(a.core.delete_identity_and_cloud_copy(&id).await, Err(CoreError::Sync(SyncProblem::Offline))));
    assert_eq!(a.core.identities().unwrap().len(), 1);
    assert_eq!(cloud.files.lock().unwrap().len(), 1);

    // Without it the profile goes and the copy stays.
    a.core.delete_identity(&id).unwrap();
    assert!(a.core.identities().unwrap().is_empty());
    assert_eq!(cloud.files.lock().unwrap().len(), 1);
}
