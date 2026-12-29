// Every profile has its own passkey store. The engine turns its passkey support on only when it
// is given `--fp-webauthn-store`, and creates the file itself with the first passkey, so the
// switch has to be there on the very first launch of a new profile.
#![cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use burrowser_core::{Core, CoreConfig, CoreError, HandoffNotice, MemorySecretStore, Notifier, StaticLicense};

struct NoNotes;

impl Notifier for NoNotes {
    fn notify(&self, _n: HandoffNotice) {}
}

#[tokio::test]
async fn a_new_profile_is_launched_with_its_own_passkey_store() {
    // SAFETY: the only test in this binary; set before any kernel lookup.
    unsafe { std::env::remove_var("BURROWSER_KERNEL") };
    let tmp = tempfile::tempdir().unwrap();
    let args = tmp.path().join("args.txt");
    let kernel = tmp.path().join("kernel.sh");
    std::fs::write(&kernel, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 1\n", args.display())).unwrap();
    std::fs::set_permissions(&kernel, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut cfg = CoreConfig::new("t".repeat(64), Arc::new(StaticLicense("tok".into())));
    cfg.profiles_dir = tmp.path().join("profiles");
    cfg.kernel_path = Some(kernel);
    cfg.mcp_port = 0;
    cfg.geo_endpoints = vec![];
    cfg.secrets = Arc::new(MemorySecretStore::default());
    let core = Core::start(cfg, Arc::new(NoNotes)).await.unwrap();

    let id = core.create_identity("Work").await.unwrap().id;
    let store = tmp.path().join("profiles").join(&id).join("passkeys.json");
    assert!(!store.exists(), "a new profile has no passkeys yet");
    // The recording kernel exits during startup; only its arguments matter here.
    assert!(matches!(core.open_identity(&id).await, Err(CoreError::StartupCrash(_))));

    let launched = std::fs::read_to_string(&args).unwrap();
    let want = format!("--fp-webauthn-store={}", store.display());
    assert!(launched.lines().any(|a| a == want), "missing {want} in:\n{launched}");
}
