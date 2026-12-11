//! Debug builds only: `BURROWSER_DEV_SELFTEST=1` walks the person's browser flow against the
//! running core through the same calls the Browsers screen makes, and logs each step. It lets
//! the integration be checked on a developer machine without clicking through the UI.
//!
//! Steps: make (or reuse) the identity "Integration Check", set its start page to
//! `BURROWSER_DEV_SELFTEST_URL` if given, open it for the person, tuck it away, take a
//! thumbnail while it is tucked (written to `<data dir>/selftest-thumb.jpg`), bring the main
//! window back so the Browsers screen refreshes, wait `BURROWSER_DEV_SELFTEST_HOLD` seconds
//! (default 20), then close the browser.

use crate::shell::Shell;
use std::sync::Arc;
use std::time::Duration;

const NAME: &str = "Integration Check";

macro_rules! step {
    ($($t:tt)*) => { eprintln!("[burrowser selftest] {}", format!($($t)*)) };
}

pub fn maybe_start(shell: Arc<Shell>) {
    if std::env::var("BURROWSER_DEV_SELFTEST").as_deref() != Ok("1") {
        return;
    }
    tauri::async_runtime::spawn(async move {
        match run(&shell).await {
            Ok(()) => step!("PASS"),
            Err(e) => step!("FAIL: {e}"),
        }
    });
}

async fn run(shell: &Arc<Shell>) -> Result<(), String> {
    let core = shell.core.clone();
    step!("core: {} mcp: {} listening: {}", core.kind(), core.mcp_url(), core.mcp_listening());
    let k = core.kernel_status();
    step!("kernel: found={} version={:?} source={:?} path={:?}", k.found, k.version, k.source, k.path);
    tokio::time::sleep(Duration::from_secs(3)).await;

    let ids = core.identities().map_err(|e| e.to_string())?;
    let id = match ids.iter().find(|i| i.name == NAME) {
        Some(i) => i.id.clone(),
        None => core.create_identity(NAME.into()).await.map_err(|e| e.to_string())?.id,
    };
    shell.broadcast();
    step!("identities listed: {} (screen shows {})", ids.len() + 1, shell.browsers().len());
    if let Ok(u) = std::env::var("BURROWSER_DEV_SELFTEST_URL") {
        core.set_start_url(&id, Some(u.clone())).map_err(|e| e.to_string())?;
        step!("start page set: {u}");
    }

    let s = core.open_identity_for_person(&id).await.map_err(|e| e.to_string())?;
    shell.broadcast();
    step!("opened for the person: session={} shown={} opened_by={:?}", s.id, s.shown, s.opened_by);
    tokio::time::sleep(Duration::from_secs(3)).await;

    core.tuck_away(&s.id).await.map_err(|e| e.to_string())?;
    shell.broadcast();
    let now = core.sessions().into_iter().find(|x| x.id == s.id).ok_or("session gone after tuck")?;
    step!("tucked: shown={} url={:?} title={:?}", now.shown, now.url, now.title);

    let jpg = core.thumbnail(&s.id, 640).await.map_err(|e| e.to_string())?;
    let out = shell.data_dir.join("selftest-thumb.jpg");
    std::fs::write(&out, &jpg).map_err(|e| e.to_string())?;
    step!("thumbnail while tucked: {} bytes -> {}", jpg.len(), out.display());

    crate::show_main(&shell.app);
    let hold = std::env::var("BURROWSER_DEV_SELFTEST_HOLD").ok().and_then(|v| v.parse().ok()).unwrap_or(20u64);
    step!("holding {hold} s for screenshots");
    tokio::time::sleep(Duration::from_secs(hold)).await;

    core.close_identity(&s.id).await.map_err(|e| e.to_string())?;
    shell.broadcast();
    step!("closed: sessions now {}", core.sessions().len());
    Ok(())
}
