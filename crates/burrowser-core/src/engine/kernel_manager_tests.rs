use super::*;
use crate::engine::kernels::tests::{kernel_zip, manifest_json, plat, store, Resp, Server};
use std::path::Path;

// ---------- fixtures ----------

fn inst(version: &str, build: &str) -> InstalledKernel {
    InstalledKernel {
        id: format!("{version}-{build}"),
        version: version.into(),
        build: build.into(),
        label: format!("Chrome {version}"),
        platform: plat().manifest_key().into(),
        exe_rel_path: plat().default_exe_rel_path().into(),
        installed_at: 0,
    }
}

/// Puts a kernel on disk the way a finished install leaves it.
fn put(m: &KernelManager, version: &str, build: &str) -> InstalledKernel {
    let k = inst(version, build);
    let exe = m.store().exe_path(&k);
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(&exe, b"kernel").unwrap();
    m.store().record_installed(&k).unwrap();
    k
}

fn manager(data: &Path, base: &str) -> Arc<KernelManager> {
    KernelManager::new(store(data, base))
}

fn set(m: &KernelManager, f: impl FnOnce(&mut Selection)) {
    m.store().with_index(|ix| f(&mut ix.selection)).unwrap();
}

fn sel(m: &KernelManager) -> Selection {
    m.selection().unwrap()
}

fn catalog(rows: &[(&str, &str, &str, &str)]) -> KernelCatalog {
    KernelCatalog::parse(&manifest_json(rows), plat()).unwrap()
}

fn other_platform() -> &'static str {
    if plat() == crate::engine::kernels::Platform::Win64 { "mac-universal" } else { "win64" }
}

fn ids(m: &KernelManager) -> Vec<String> {
    let mut v: Vec<String> = m.store().installed().into_iter().map(|k| k.id).collect();
    v.sort();
    v
}

const NO_SERVER: &str = "http://127.0.0.1:9";

// ---------- tests ----------

#[tokio::test]
async fn auto_update_picks_latest_for_platform() {
    let zip = kernel_zip(false);
    let here = plat().manifest_key();
    let manifest = manifest_json(&[
        ("158.0.1.1", here, "k158.zip", "b1"),
        ("159.0.2.2", here, "k159.zip", "b1"),
        ("159.0.2.2", here, "k159-old.zip", "a0"),
        ("160.0.0.1", other_platform(), "k160-other.zip", "b1"),
    ]);
    let srv = Server::start(move |req| match req.path.as_str() {
        "/fp-browser-versions.json" => Resp::ok(manifest.clone()),
        _ => Resp::ok(zip.clone()),
    })
    .await;
    let data = tempfile::tempdir().unwrap();
    let m = manager(data.path(), &srv.base);
    let old = put(&m, "158.0.1.1", "b1");
    set(&m, |s| s.active = Some(old.id.clone()));

    let out = m.check_for_updates(true, false, |_, _| {}).await.unwrap();
    let (k, then) = out.installed.clone().unwrap();
    assert_eq!((k.id.as_str(), then), ("159.0.2.2-b1", AfterInstall::Pending));
    assert_eq!(srv.hits_for("/k159.zip"), 1);
    assert_eq!(srv.hits_for("/k160-other.zip") + srv.hits_for("/k159-old.zip"), 0);
    let s = sel(&m);
    assert_eq!(s.active.as_deref(), Some("158.0.1.1-b1"), "downloading does not switch");
    assert_eq!(s.pending.as_deref(), Some("159.0.2.2-b1"));
    assert!(s.last_checked_at.is_some());

    // The next browser, with none open, switches.
    let lease = m.lease().unwrap();
    assert_eq!(lease.kernel.id, "159.0.2.2-b1");
    assert!(lease.promoted);
    assert_eq!(lease.exe, m.store().exe_path(&lease.kernel));
    let s = sel(&m);
    assert_eq!((s.active.as_deref(), s.previous.as_deref(), s.pending.as_deref()), (Some("159.0.2.2-b1"), Some("158.0.1.1-b1"), None));

    // Up to date: nothing more is downloaded.
    drop(lease);
    let out = m.check_for_updates(true, true, |_, _| {}).await.unwrap();
    assert_eq!(out.installed, None);
    assert_eq!(srv.hits_for("/k159.zip"), 1);
}

#[tokio::test]
async fn first_check_installs_and_activates_even_without_auto_update() {
    let zip = kernel_zip(false);
    let here = plat().manifest_key();
    let manifest = manifest_json(&[("157.0.9.9", here, "k157.zip", "b1"), ("158.0.1.1", here, "k158.zip", "b1")]);
    let srv = Server::start(move |req| match req.path.as_str() {
        "/fp-browser-versions.json" => Resp::ok(manifest.clone()),
        _ => Resp::ok(zip.clone()),
    })
    .await;
    let data = tempfile::tempdir().unwrap();
    let m = manager(data.path(), &srv.base);
    assert!(matches!(m.lease(), Err(KernelError::NoKernel)));
    assert_eq!(m.active(), None);

    let out = m.check_for_updates(false, false, |_, _| {}).await.unwrap();
    assert_eq!(out.installed.map(|(k, t)| (k.id, t)), Some(("158.0.1.1-b1".to_string(), AfterInstall::Activate)));
    assert_eq!(sel(&m).active.as_deref(), Some("158.0.1.1-b1"));
    assert_eq!(m.active().unwrap().id, "158.0.1.1-b1");
    let lease = m.lease().unwrap();
    assert!(!lease.promoted);
    assert!(lease.exe.is_file());
    assert_eq!(active_exe(data.path()), Some(lease.exe.clone()));
}

#[tokio::test]
async fn update_waits_for_open_sessions() {
    let data = tempfile::tempdir().unwrap();
    let m = manager(data.path(), NO_SERVER);
    let a = put(&m, "158.0.1.1", "b1");
    let b = put(&m, "158.0.2.2", "b1");
    set(&m, |s| s.active = Some(a.id.clone()));

    // A browser runs on A when B finishes downloading.
    let first = m.lease().unwrap();
    assert_eq!(first.kernel.id, a.id);
    set(&m, |s| after_install(s, &[a.clone(), b.clone()], &b.id, AfterInstall::Pending));

    // Another browser opens while the first is still running: it stays on A.
    let second = m.lease().unwrap();
    assert_eq!(second.kernel.id, a.id);
    assert!(!second.promoted);
    assert_eq!(sel(&m).pending.as_deref(), Some(b.id.as_str()));
    assert_eq!(m.in_use(), HashSet::from([a.id.clone()]));
    assert!(m.cleanup().unwrap().is_empty());

    // All closed: the next one switches to B, A is kept as the previous kernel.
    drop(first);
    drop(second);
    assert!(m.in_use().is_empty());
    let third = m.lease().unwrap();
    assert_eq!(third.kernel.id, b.id);
    assert!(third.promoted);
    let s = sel(&m);
    assert_eq!((s.active, s.previous), (Some(b.id.clone()), Some(a.id.clone())));
    assert!(m.store().kernel_dir(&a).exists());
}

#[test]
fn update_waits_for_open_sessions_pure() {
    let (a, b) = (inst("158.0.1.1", "b1"), inst("158.0.2.2", "b1"));
    let installed = [a.clone(), b.clone()];
    let mut s = Selection { active: Some(a.id.clone()), pending: Some(b.id.clone()), ..Default::default() };
    assert!(!promote_pending(&mut s, &installed, true));
    assert_eq!(s.pending.as_deref(), Some(b.id.as_str()));
    assert!(promote_pending(&mut s, &installed, false));
    assert_eq!((s.active.as_deref(), s.previous.as_deref(), s.pending.as_deref()), (Some(b.id.as_str()), Some(a.id.as_str()), None));
    // A pending kernel that disappeared is dropped.
    let mut s = Selection { active: Some(a.id.clone()), pending: Some("158.9.9.9-x".into()), ..Default::default() };
    assert!(!promote_pending(&mut s, &installed, false));
    assert_eq!((s.active.as_deref(), s.pending), (Some(a.id.as_str()), None));
}

#[test]
fn falls_back_to_previous_on_launch_failure() {
    let (a, b) = (inst("158.0.1.1", "b1"), inst("158.0.2.2", "b1"));
    let installed = [a.clone(), b.clone()];
    let fresh = || Selection { active: Some(b.id.clone()), previous: Some(a.id.clone()), ..Default::default() };

    // Two consecutive startup failures of the newly activated kernel.
    let mut s = fresh();
    assert_eq!(record_launch(&mut s, &installed, &b.id, LaunchOutcome::StartupFailed, 1), None);
    let fb = record_launch(&mut s, &installed, &b.id, LaunchOutcome::StartupFailed, 2).unwrap();
    assert_eq!(fb, Fallback { from: b.id.clone(), to: a.id.clone(), at: 2 });
    assert_eq!(s.active.as_deref(), Some(a.id.as_str()));
    assert_eq!(s.bad, vec![b.id.clone()]);
    assert_eq!(s.last_fallback, Some(fb));
    assert_eq!(s.previous, None);

    // The bad kernel is never chosen automatically again.
    let cat = catalog(&[("158.0.2.2", plat().manifest_key(), "b.zip", "b1"), ("158.0.1.1", plat().manifest_key(), "a.zip", "b1")]);
    assert_eq!(plan_update(&s, &cat, &installed, true), None);
    let mut lost = Selection { active: None, bad: s.bad.clone(), ..Default::default() };
    assert_eq!(ensure_active(&mut lost, &installed), Some(a.id.clone()));
    // Unless the person picks it by hand.
    use_version(&mut s, &installed, Some(&b.id)).unwrap();
    assert!(s.bad.is_empty());
    assert_eq!(s.pending.as_deref(), Some(b.id.as_str()));

    // A start in between resets the count, and a proven kernel never falls back.
    let mut s = fresh();
    record_launch(&mut s, &installed, &b.id, LaunchOutcome::StartupFailed, 1);
    record_launch(&mut s, &installed, &b.id, LaunchOutcome::Started, 2);
    assert_eq!(record_launch(&mut s, &installed, &b.id, LaunchOutcome::StartupFailed, 3), None);
    assert_eq!(record_launch(&mut s, &installed, &b.id, LaunchOutcome::StartupFailed, 4), None);
    assert_eq!(s.active.as_deref(), Some(b.id.as_str()));

    // Nothing to go back to: keep it.
    let mut s = Selection { active: Some(b.id.clone()), ..Default::default() };
    record_launch(&mut s, &installed, &b.id, LaunchOutcome::StartupFailed, 1);
    assert_eq!(record_launch(&mut s, &installed, &b.id, LaunchOutcome::StartupFailed, 2), None);
    assert!(s.bad.is_empty());

    // A launch on another kernel than the active one says nothing about it.
    let mut s = fresh();
    record_launch(&mut s, &installed, &a.id, LaunchOutcome::StartupFailed, 1);
    record_launch(&mut s, &installed, &a.id, LaunchOutcome::StartupFailed, 2);
    assert_eq!(s, fresh());
}

#[test]
fn falls_back_through_the_manager_and_drops_the_bad_kernel() {
    let data = tempfile::tempdir().unwrap();
    let m = manager(data.path(), NO_SERVER);
    let a = put(&m, "158.0.1.1", "b1");
    let b = put(&m, "158.0.2.2", "b1");
    set(&m, |s| {
        s.active = Some(a.id.clone());
        s.active_proven = true;
        s.pending = Some(b.id.clone());
    });
    let l = m.lease().unwrap();
    assert_eq!(l.kernel.id, b.id);
    drop(l);
    assert_eq!(m.record_launch(&b.id, LaunchOutcome::StartupFailed).unwrap(), None);
    let fb = m.record_launch(&b.id, LaunchOutcome::StartupFailed).unwrap().unwrap();
    assert_eq!((fb.from.as_str(), fb.to.as_str()), (b.id.as_str(), a.id.as_str()));
    assert_eq!(m.lease().unwrap().kernel.id, a.id);
    assert_eq!(m.cleanup().unwrap(), vec![b.id.clone()]);
    assert!(!m.store().kernel_dir(&b).exists());
    assert_eq!(sel(&m).bad, vec![b.id.clone()]);
}

#[test]
fn keeps_previous_and_removes_older() {
    let data = tempfile::tempdir().unwrap();
    let m = manager(data.path(), NO_SERVER);
    let k1 = put(&m, "158.0.1.1", "b1");
    let k2 = put(&m, "158.0.2.2", "b1");
    let k3 = put(&m, "158.0.3.3", "b1");
    let k4 = put(&m, "158.0.4.4", "b1");
    set(&m, |s| {
        s.active = Some(k3.id.clone());
        s.previous = Some(k2.id.clone());
    });
    // A browser still runs on the oldest one.
    let running = KernelLease { exe: m.store().exe_path(&k1), kernel: k1.clone(), promoted: false, manager: Arc::downgrade(&m) };
    m.uses.lock().unwrap().insert(k1.id.clone(), 1);

    let removed = m.cleanup().unwrap();
    assert_eq!(removed, vec![k4.id.clone()], "neither active, previous nor in use");
    assert_eq!(ids(&m), vec![k1.id.clone(), k2.id.clone(), k3.id.clone()]);
    assert!(m.store().kernel_dir(&k1).exists());
    assert!(!m.store().kernel_dir(&k4).exists());
    assert!(std::fs::read_dir(m.store().root().join(".trash")).unwrap().next().is_none(), "trash emptied");

    drop(running);
    assert_eq!(m.cleanup().unwrap(), vec![k1.id.clone()]);
    assert_eq!(ids(&m), vec![k2.id.clone(), k3.id.clone()]);

    // Pending and pinned kernels are kept too.
    let s = Selection {
        active: Some("a".into()),
        previous: Some("p".into()),
        pending: Some("n".into()),
        pinned: Some("x".into()),
        update_ready: Some("u".into()),
        ..Default::default()
    };
    let all: Vec<String> = ["a", "p", "n", "x", "u", "old", "busy"].map(String::from).to_vec();
    assert_eq!(plan_cleanup(&s, &all, &HashSet::from(["busy".to_string()])), vec!["old".to_string()]);
}

#[tokio::test]
async fn pinned_version_is_not_auto_updated() {
    let zip = kernel_zip(false);
    let here = plat().manifest_key();
    let manifest = manifest_json(&[("158.0.1.1", here, "k1.zip", "b1"), ("158.0.2.2", here, "k2.zip", "b1")]);
    let srv = Server::start(move |req| match req.path.as_str() {
        "/fp-browser-versions.json" => Resp::ok(manifest.clone()),
        _ => Resp::ok(zip.clone()),
    })
    .await;
    let data = tempfile::tempdir().unwrap();
    let m = manager(data.path(), &srv.base);
    let a = put(&m, "158.0.1.1", "b1");
    set(&m, |s| s.active = Some(a.id.clone()));
    m.use_version(Some(&a.id)).unwrap();
    assert_eq!(sel(&m).pending, None, "already active");

    // Downloaded, not switched to.
    let out = m.check_for_updates(true, false, |_, _| {}).await.unwrap();
    assert_eq!(out.installed.map(|(k, t)| (k.id, t)), Some(("158.0.2.2-b1".to_string(), AfterInstall::Keep)));
    let s = sel(&m);
    assert_eq!((s.active.as_deref(), s.pending.as_deref(), s.pinned.as_deref()), (Some(a.id.as_str()), None, Some(a.id.as_str())));
    assert_eq!(s.update_ready.as_deref(), Some("158.0.2.2-b1"));
    assert_eq!(m.lease().unwrap().kernel.id, a.id);
    // Not downloaded twice, and not deleted while pinned.
    let out = m.check_for_updates(true, true, |_, _| {}).await.unwrap();
    assert_eq!(out.installed, None);
    assert_eq!(srv.hits_for("/k2.zip"), 1);
    assert_eq!(ids(&m).len(), 2);

    // Unpinned: the newest becomes pending without another download.
    m.use_version(None).unwrap();
    let out = m.check_for_updates(true, true, |_, _| {}).await.unwrap();
    assert_eq!(out.installed.map(|(k, t)| (k.id, t)), Some(("158.0.2.2-b1".to_string(), AfterInstall::Pending)));
    assert_eq!(srv.hits_for("/k2.zip"), 1);
    assert_eq!(m.lease().unwrap().kernel.id, "158.0.2.2-b1");

    // Auto update off: nothing new is planned.
    let s = Selection { active: Some(a.id.clone()), ..Default::default() };
    let cat = catalog(&[("158.0.9.9", here, "k9.zip", "b1")]);
    assert_eq!(plan_update(&s, &cat, std::slice::from_ref(&a), false), None);
    assert!(plan_update(&s, &cat, std::slice::from_ref(&a), true).is_some());
}

#[test]
fn min_kernel_version() {
    assert_eq!(MIN_KERNEL_MAJOR, 158);
    let data = tempfile::tempdir().unwrap();
    let m = manager(data.path(), NO_SERVER);
    let old = put(&m, "157.0.9.9", "b1");
    set(&m, |s| s.active = Some(old.id.clone()));
    assert!(matches!(m.lease(), Err(KernelError::NoKernel)));
    assert_eq!(m.active(), None);
    assert!(matches!(m.use_version(Some(&old.id)), Err(KernelError::TooOld { min: 158, .. })));
    assert!(matches!(m.use_version(Some("158.0.0.0-none")), Err(KernelError::NotInstalled(_))));

    let here = plat().manifest_key();
    let s = Selection::default();
    assert_eq!(plan_update(&s, &catalog(&[("157.0.9.9", here, "k.zip", "b2")]), std::slice::from_ref(&old), true), None);
    let plan = plan_update(&s, &catalog(&[("158.0.0.1", here, "k.zip", "b1"), ("157.0.9.9", here, "o.zip", "b2")]), std::slice::from_ref(&old), true);
    assert_eq!(plan.map(|p| (p.release.id(), p.then)), Some(("158.0.0.1-b1".to_string(), AfterInstall::Activate)));

    let new = put(&m, "158.0.0.1", "b1");
    let lease = m.lease().unwrap();
    assert_eq!(lease.kernel.id, new.id);
    assert_eq!(sel(&m).active.as_deref(), Some(new.id.as_str()));
}

#[test]
fn ensure_active_prefers_pinned_then_newest() {
    let (a, b, c) = (inst("158.0.1.1", "b1"), inst("158.0.10.1", "b1"), inst("158.0.2.1", "b1"));
    let installed = [a.clone(), b.clone(), c.clone()];
    let mut s = Selection::default();
    assert_eq!(ensure_active(&mut s, &installed), Some(b.id.clone()), "numeric, not text, order");
    let mut s = Selection { active: Some("gone".into()), pinned: Some(c.id.clone()), ..Default::default() };
    assert_eq!(ensure_active(&mut s, &installed), Some(c.id.clone()));
    assert_eq!(s.active.as_deref(), Some(c.id.as_str()));
}

#[test]
fn a_kernel_dir_that_cannot_be_moved_stays_listed_and_is_retried() {
    let data = tempfile::tempdir().unwrap();
    let m = manager(data.path(), NO_SERVER);
    let k1 = put(&m, "158.0.1.1", "b1");
    let k2 = put(&m, "158.0.2.2", "b1");
    let k3 = put(&m, "158.0.3.3", "b1");
    let k4 = put(&m, "158.0.4.4", "b1");
    set(&m, |s| s.active = Some(k4.id.clone()));
    // Windows: a child process or antivirus still holds a file in the oldest kernel.
    m.store().fail_trash.lock().unwrap().insert(k1.id.clone());

    let r = m.cleanup();
    assert!(r.is_err(), "the failure is reported");
    assert!(!m.store().kernel_dir(&k2).exists() && !m.store().kernel_dir(&k3).exists(), "the others still go");
    assert!(m.store().kernel_dir(&k1).exists());
    let listed: Vec<String> = m.store().with_index(|ix| ix.kernels.iter().map(|k| k.id.clone()).collect()).unwrap();
    assert_eq!(listed, vec![k1.id.clone(), k4.id.clone()], "only moved kernels leave the index");

    // Released later: the next cleanup finishes the job.
    m.store().fail_trash.lock().unwrap().clear();
    assert_eq!(m.cleanup().unwrap(), vec![k1.id.clone()]);
    assert!(!m.store().kernel_dir(&k1).exists());
    assert_eq!(ids(&m), vec![k4.id.clone()]);
}

#[tokio::test]
async fn a_cleanup_during_an_update_check_keeps_the_new_kernel() {
    let zip = kernel_zip(false);
    let here = plat().manifest_key();
    let manifest = manifest_json(&[("158.0.1.1", here, "k1.zip", "b1"), ("158.0.2.2", here, "k2.zip", "b1")]);
    let srv = Server::start(move |req| match req.path.as_str() {
        "/fp-browser-versions.json" => Resp::ok(manifest.clone()),
        _ => Resp::ok(zip.clone()),
    })
    .await;
    let data = tempfile::tempdir().unwrap();
    let m = manager(data.path(), &srv.base);
    let a = put(&m, "158.0.1.1", "b1");
    set(&m, |s| s.active = Some(a.id.clone()));

    // A browser closing at the worst moment: a cleanup after every index write.
    let weak = Arc::downgrade(&m);
    let busy = Arc::new(std::sync::atomic::AtomicBool::new(false));
    *m.store().on_index_written.lock().unwrap() = Some(Arc::new(move || {
        if busy.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return; // the cleanup's own write
        }
        if let Some(m) = weak.upgrade() {
            // Not from inside a cleanup or a lease (they hold the use count).
            let free = m.uses.try_lock().is_ok();
            if free {
                let _ = m.cleanup();
            }
        }
        busy.store(false, std::sync::atomic::Ordering::SeqCst);
    }));

    let out = m.check_for_updates(true, false, |_, _| {}).await.unwrap();
    assert_eq!(out.installed.map(|(k, t)| (k.id, t)), Some(("158.0.2.2-b1".to_string(), AfterInstall::Pending)));
    assert_eq!(sel(&m).pending.as_deref(), Some("158.0.2.2-b1"));
    assert_eq!(ids(&m), vec![a.id.clone(), "158.0.2.2-b1".to_string()]);
    assert_eq!(m.lease().unwrap().kernel.id, "158.0.2.2-b1");
    assert_eq!(srv.hits_for("/k2.zip"), 1);
}

#[test]
fn remove_refuses_the_active_and_in_use_kernels() {
    let data = tempfile::tempdir().unwrap();
    let m = manager(data.path(), NO_SERVER);
    let a = put(&m, "158.0.1.1", "b1");
    let b = put(&m, "158.0.2.2", "b1");
    let c = put(&m, "158.0.3.3", "b1");
    set(&m, |s| s.active = Some(a.id.clone()));
    // A browser still runs on A after B became active.
    let lease = m.lease().unwrap();
    set(&m, |s| {
        s.active = Some(b.id.clone());
        s.previous = Some(c.id.clone());
    });

    assert!(matches!(m.remove(&b.id), Err(KernelError::ActiveKernel(id)) if id == b.id));
    assert!(matches!(m.remove(&a.id), Err(KernelError::KernelInUse(id)) if id == a.id));
    assert!(matches!(m.remove("159.0.0.1-b1"), Err(KernelError::NotInstalled(_))));
    assert_eq!(ids(&m), [a.id.clone(), b.id.clone(), c.id.clone()]);

    // The previous kernel can go; the selection forgets it.
    m.remove(&c.id).unwrap();
    assert_eq!(ids(&m), [a.id.clone(), b.id.clone()]);
    assert!(!m.store().kernel_dir(&c).exists());
    assert_eq!(sel(&m).previous, None);

    // Once its browser closed, A can go too.
    drop(lease);
    m.remove(&a.id).unwrap();
    assert_eq!(ids(&m), std::slice::from_ref(&b.id));
}

#[test]
fn removing_a_pinned_update_unpins_it() {
    let data = tempfile::tempdir().unwrap();
    let m = manager(data.path(), NO_SERVER);
    let a = put(&m, "158.0.1.1", "b1");
    let b = put(&m, "158.0.2.2", "b1");
    set(&m, |s| s.active = Some(a.id.clone()));
    m.use_version(Some(&b.id)).unwrap();
    assert_eq!((sel(&m).pending, sel(&m).pinned), (Some(b.id.clone()), Some(b.id.clone())));
    m.remove(&b.id).unwrap();
    let s = sel(&m);
    assert_eq!((s.active, s.pending, s.pinned), (Some(a.id.clone()), None, None));
}

#[tokio::test]
async fn install_version_downloads_and_pins_it() {
    let zip = kernel_zip(false);
    let here = plat().manifest_key();
    let manifest = manifest_json(&[("158.0.1.1", here, "k158.zip", "b1"), ("159.0.2.2", here, "k159.zip", "b1"), ("157.0.0.1", here, "k157.zip", "b1")]);
    let srv = Server::start(move |req| match req.path.as_str() {
        "/fp-browser-versions.json" => Resp::ok(manifest.clone()),
        _ => Resp::ok(zip.clone()),
    })
    .await;
    let data = tempfile::tempdir().unwrap();
    let m = manager(data.path(), &srv.base);
    let newest = put(&m, "159.0.2.2", "b1");
    set(&m, |s| s.active = Some(newest.id.clone()));

    let mut seen = 0u64;
    let k = m.install_version("158.0.1.1-b1", |got, _| seen = got).await.unwrap();
    assert_eq!(k.id, "158.0.1.1-b1");
    assert!(seen > 0, "progress was reported");
    let s = sel(&m);
    assert_eq!((s.active, s.pending, s.pinned), (Some(newest.id.clone()), Some(k.id.clone()), Some(k.id.clone())));
    // Kept by cleanup, and the next browser uses it.
    assert!(m.cleanup().unwrap().is_empty());
    assert_eq!(m.lease().unwrap().kernel.id, k.id);

    assert!(matches!(m.install_version("160.0.0.1-b1", |_, _| {}).await, Err(KernelError::NotOffered(_))));
    assert!(matches!(m.install_version("157.0.0.1-b1", |_, _| {}).await, Err(KernelError::TooOld { .. })));
}

#[tokio::test]
async fn opens_can_wait_for_the_first_install() {
    let data = tempfile::tempdir().unwrap();
    let m = manager(data.path(), NO_SERVER);
    assert!(!m.first_install_running());
    assert!(m.wait_first_install(Duration::from_millis(10)).await, "nothing to wait for");

    let guard = m.first_install().unwrap();
    assert!(m.first_install_running());
    // The budget runs out while it downloads.
    assert!(!m.wait_first_install(Duration::from_millis(50)).await);

    // It ends while someone waits: the wait returns at once, not at the end of the budget.
    let m2 = m.clone();
    let waiter = tokio::spawn(async move { m2.wait_first_install(Duration::from_secs(30)).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!waiter.is_finished());
    let t = std::time::Instant::now();
    drop(guard);
    assert!(waiter.await.unwrap());
    assert!(t.elapsed() < Duration::from_secs(5));
    assert!(!m.first_install_running());

    // With a usable kernel there is no first install.
    let k = put(&m, "158.0.1.1", "b1");
    set(&m, |s| s.active = Some(k.id.clone()));
    assert!(m.first_install().is_none());
}

#[tokio::test]
async fn a_failed_first_check_ends_the_first_install() {
    let data = tempfile::tempdir().unwrap();
    let m = manager(data.path(), NO_SERVER);
    // Nothing listens there: the catalog fails, and opens must not wait for a download any more.
    assert!(m.check_for_updates(true, true, |_, _| {}).await.is_err());
    assert!(!m.first_install_running());
}
