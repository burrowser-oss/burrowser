//! Trailing debounce: `f` runs once the triggers have been quiet for `delay`.
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Runs `f` after each burst of triggers, `delay` after the last one. Ends when every sender is
/// dropped (a pending burst still fires).
pub fn spawn(delay: Duration, mut rx: mpsc::UnboundedReceiver<()>, mut f: impl FnMut() + Send + 'static) -> JoinHandle<()> {
    tokio::spawn(async move {
        while rx.recv().await.is_some() {
            loop {
                tokio::select! {
                    r = rx.recv() => {
                        if r.is_none() {
                            f();
                            return;
                        }
                    }
                    _ = tokio::time::sleep(delay) => break,
                }
            }
            f();
        }
    })
}
