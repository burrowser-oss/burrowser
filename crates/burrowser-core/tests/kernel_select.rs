// The core on managed kernels: which kernel an open uses, fallback after startup failures,
// leases released when an open fails. Shell scripts stand in for the kernel.
#![cfg(unix)]
use std::path::Path;
use std::sync::Arc;

use burrowser_core::dist::DistConfig;
use burrowser_core::engine::kernel_manager::{KernelManager, Selection};
use burrowser_core::engine::kernels::{KernelStore, Platform};
use burrowser_core::{Core, CoreConfig, CoreError, CoreEvent, HandoffNotice, LogLevel, Notifier, StaticLicense};

struct NoNotes;

impl Notifier for NoNotes {
    fn notify(&self, _n: HandoffNotice) {}
}

// Waits for the first byte of Browser.getVersion on fd 3, answers it on fd 4, then idles: the
// launch succeeds, attaching to a page does not.
const ANSWER: &str = r#"dd bs=1 count=1 <&3 >/dev/null 2>&1
printf '{"id":1,"result":{"product":"Chrome/158.0.2.2"}}\000' >&4
sleep 5"#;

/// Writes `<data>/kernels/<id>/<exe>` as a script and lists it in installed.json.
fn kernel(data: &Path, id: &str, body: &str) -> serde_json::Value {
    use std::os::unix::fs::PermissionsExt;
    let rel = Platform::current().unwrap().default_exe_rel_path();
    let exe = data.join("kernels").join(id).join(rel);
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(&exe, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (version, build) = id.split_once('-').unwrap();
    serde_json::json!({
        "id": id, "version": version, "build": build, "label": "Chrome", "installedAt": 0,
        "platform": Platform::current().unwrap().manifest_key(), "exeRelPath": rel,
    })
}

fn write_index(data: &Path, kernels: Vec<serde_json::Value>, sel: &Selection) {
    let ix = serde_json::json!({ "kernels": kernels, "selection": sel });
    std::fs::write(data.join("kernels/installed.json"), serde_json::to_vec(&ix).unwrap()).unwrap();
}

async fn core(data: &Path) -> (Core, Arc<KernelManager>) {
    // SAFETY: only this test binary reads the variable, before any kernel lookup.
    unsafe { std::env::remove_var("BURROWSER_KERNEL") };
    let store = KernelStore::new(data, DistConfig::with_base("http://127.0.0.1:9").unwrap()).unwrap();
    let mgr = KernelManager::new(store);
    let mut cfg = CoreConfig::new("t".repeat(64), Arc::new(StaticLicense("tok".into())));
    cfg.profiles_dir = data.join("profiles");
    cfg.kernels = Some(mgr.clone());
    cfg.mcp_port = 0;
    // No location service: launches use this computer's settings and touch no network.
    cfg.geo_endpoints = vec![];
    (Core::start(cfg, Arc::new(NoNotes)).await.unwrap(), mgr)
}

#[tokio::test]
async fn a_new_kernel_that_fails_to_start_twice_falls_back_to_the_previous_one() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let old = kernel(data, "158.0.1.1-b1", "echo old >> \"$(dirname \"$0\")/runs\"; exit 1");
    let new = kernel(data, "158.0.2.2-b1", "echo new >> \"$(dirname \"$0\")/runs\"; exit 1");
    let sel = Selection {
        active: Some("158.0.1.1-b1".into()),
        active_proven: true,
        pending: Some("158.0.2.2-b1".into()),
        ..Default::default()
    };
    write_index(data, vec![old, new], &sel);
    let (c, mgr) = core(data).await;
    let mut events = c.subscribe();
    let who = c.create_identity("Work").await.unwrap();
    let runs = |id: &str| {
        let rel = Platform::current().unwrap().default_exe_rel_path();
        let f = data.join("kernels").join(id).join(rel).parent().unwrap().join("runs");
        std::fs::read_to_string(f).map(|s| s.lines().count()).unwrap_or(0)
    };

    // First open: the pending kernel becomes active, and fails.
    let e = c.open_identity(&who.id).await.unwrap_err();
    assert!(matches!(e, CoreError::StartupCrash(_)), "{e}");
    let s = mgr.selection().unwrap();
    assert_eq!((s.active.as_deref(), s.previous.as_deref(), s.startup_failures), (Some("158.0.2.2-b1"), Some("158.0.1.1-b1"), 1));
    assert_eq!(runs("158.0.1.1-b1"), 0);

    // Second failure: back to the previous kernel, which this same open then tries.
    let e = c.open_identity(&who.id).await.unwrap_err();
    assert!(matches!(e, CoreError::StartupCrash(_)), "{e}");
    let s = mgr.selection().unwrap();
    assert_eq!(s.active.as_deref(), Some("158.0.1.1-b1"));
    assert_eq!(s.bad, vec!["158.0.2.2-b1".to_string()]);
    assert!(runs("158.0.1.1-b1") > 0, "the open was retried on the previous kernel");
    assert!(mgr.in_use().is_empty(), "failed opens hold no kernel");
    assert!(c.kernel_status().path.contains("158.0.1.1-b1"));

    let mut said = false;
    while let Ok(ev) = events.try_recv() {
        if let CoreEvent::Log { level: LogLevel::Warn, message } = ev {
            said |= message.contains("158.0.2.2-b1") && message.contains("158.0.1.1-b1");
        }
    }
    assert!(said, "the fallback is logged");
    c.shutdown().await;
}

#[tokio::test]
async fn a_started_kernel_is_proven_and_released_when_the_open_fails_later() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let k = kernel(data, "158.0.2.2-b1", ANSWER);
    write_index(data, vec![k], &Selection::default());
    let (c, mgr) = core(data).await;
    let who = c.create_identity("Work").await.unwrap();
    let st = c.kernel_status();
    assert!(st.found && st.path.contains("158.0.2.2-b1"), "{st:?}");

    // The fake kernel answers CDP but has no page target: the open fails after the launch.
    let e = c.open_identity(&who.id).await.unwrap_err();
    assert!(!matches!(e, CoreError::StartupCrash(_) | CoreError::StartupTimeout(_)), "{e}");
    let s = mgr.selection().unwrap();
    assert_eq!(s.active.as_deref(), Some("158.0.2.2-b1"));
    assert!(s.active_proven);
    assert!(mgr.in_use().is_empty());
    c.shutdown().await;
}

#[tokio::test]
async fn an_open_during_the_first_download_waits_for_it_then_goes_on() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let (c, mgr) = core(data).await;
    let who = c.create_identity("Work").await.unwrap();
    let downloading = mgr.first_install().unwrap();
    let c = Arc::new(c);
    let (c2, id) = (c.clone(), who.id.clone());
    let open = tokio::spawn(async move { c2.open_identity(&id).await });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(!open.is_finished(), "the open waits for the engine");

    // The download finishes: the kernel is listed, then the install ends.
    let k = kernel(data, "158.0.2.2-b1", ANSWER);
    write_index(data, vec![k], &Selection { active: Some("158.0.2.2-b1".into()), ..Default::default() });
    drop(downloading);
    // The fake kernel starts (then has no page to attach to): the open used the new engine.
    let e = open.await.unwrap().unwrap_err();
    assert!(!matches!(e, CoreError::EngineDownloading(_) | CoreError::KernelNotFound(_)), "{e}");
    assert!(mgr.selection().unwrap().active_proven, "the new engine started");
    c.shutdown().await;
}

#[tokio::test]
async fn a_first_download_that_fails_tells_the_agent_to_try_again() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, mgr) = core(tmp.path()).await;
    let who = c.create_identity("Work").await.unwrap();
    let downloading = mgr.first_install().unwrap();
    let c = Arc::new(c);
    let (c2, id) = (c.clone(), who.id.clone());
    let open = tokio::spawn(async move { c2.open_identity(&id).await });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(!open.is_finished(), "the open waits for the engine");
    drop(downloading);
    let e = open.await.unwrap().unwrap_err();
    assert!(matches!(e, CoreError::EngineDownloading(_)), "{e}");
    let text = e.to_string();
    assert_eq!(text, "Burrowser is still downloading its browser engine. Try again in a minute.");
    assert!(!text.contains("kernel") && !text.contains("not found"));
    c.shutdown().await;
}

#[tokio::test]
async fn no_managed_kernel_is_kernel_not_found() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, _mgr) = core(tmp.path()).await;
    let who = c.create_identity("Work").await.unwrap();
    let e = c.open_identity(&who.id).await.unwrap_err();
    assert!(matches!(e, CoreError::KernelNotFound(_)), "{e}");
    assert!(!c.kernel_status().found);
    c.shutdown().await;
}
