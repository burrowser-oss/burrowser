//! Window presence per session: hidden while the agent works, shown when a person is needed.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::cdp::CdpSend;
use crate::error::{CoreError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Presence {
    Hidden,
    Shown,
}

impl Presence {
    pub fn as_str(self) -> &'static str {
        match self {
            Presence::Hidden => "hidden",
            Presence::Shown => "shown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HideOutcome {
    Hidden,
    /// The person used the window within the idle period; nothing was changed.
    Deferred,
}

/// Applies presence to a real window. `session_id` names the browser that owns the window,
/// because window ids are only unique per browser.
#[async_trait]
pub trait PresenceDriver: Send + Sync {
    async fn set(&self, session_id: &str, window_id: i64, presence: Presence) -> Result<()>;
}

/// How long ago the person last used a session's window, as the page saw it. `None`: no input
/// yet, or the page could not be asked.
#[async_trait]
pub trait UserInputSource: Send + Sync {
    async fn idle_ms(&self, session_id: &str) -> Option<u64>;
}

/// Asking the page must not stall a hide.
const INPUT_QUERY_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Milliseconds on some monotonic scale.
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

pub struct PresenceOptions {
    pub now: Option<Clock>,
    pub user_idle_ms: u64,
    /// Asked before each hide of a shown window; input within `user_idle_ms` defers the hide.
    pub input: Option<Arc<dyn UserInputSource>>,
}

impl Default for PresenceOptions {
    fn default() -> Self {
        PresenceOptions { now: None, user_idle_ms: 5000, input: None }
    }
}

/// Monotonic milliseconds from tokio's clock, so paused test time applies.
pub fn tokio_clock() -> Clock {
    let base = tokio::time::Instant::now();
    Arc::new(move || tokio::time::Instant::now().saturating_duration_since(base).as_millis() as u64)
}

struct Entry {
    window_id: i64,
    state: Presence,
    last_input_at: Option<u64>,
    /// Kept shown by the person ("Open the window"): hides from handoffs leave it alone.
    pinned: bool,
}

pub struct PresenceController {
    driver: Arc<dyn PresenceDriver>,
    entries: Mutex<HashMap<String, Entry>>,
    now: Clock,
    user_idle_ms: u64,
    input: Option<Arc<dyn UserInputSource>>,
}

impl PresenceController {
    pub fn new(driver: Arc<dyn PresenceDriver>) -> Self {
        Self::with_options(driver, PresenceOptions::default())
    }

    pub fn with_options(driver: Arc<dyn PresenceDriver>, opts: PresenceOptions) -> Self {
        PresenceController {
            driver,
            entries: Mutex::new(HashMap::new()),
            now: opts.now.unwrap_or_else(tokio_clock),
            user_idle_ms: opts.user_idle_ms,
            input: opts.input,
        }
    }

    /// Registers a session whose window is assumed hidden. Re-registering resets state.
    pub fn register(&self, session_id: &str, window_id: i64) {
        self.entries.lock().unwrap().insert(
            session_id.to_string(),
            Entry { window_id, state: Presence::Hidden, last_input_at: None, pinned: false },
        );
    }

    /// Forgets a session. Safe for an unknown id.
    pub fn unregister(&self, session_id: &str) {
        self.entries.lock().unwrap().remove(session_id);
    }

    pub async fn show(&self, session_id: &str) -> Result<()> {
        let window_id = self.with_entry(session_id, |e| e.window_id)?;
        self.driver.set(session_id, window_id, Presence::Shown).await?;
        self.set_state(session_id, Presence::Shown);
        Ok(())
    }

    /// Hides the window unless the person typed or clicked within the idle period, in which
    /// case nothing changes and `Deferred` is returned.
    pub async fn hide(&self, session_id: &str) -> Result<HideOutcome> {
        let now = (self.now)();
        let idle = self.user_idle_ms;
        let decision = self.with_entry(session_id, |e| {
            if e.state == Presence::Hidden || e.pinned {
                return None;
            }
            if let Some(t) = e.last_input_at {
                if now.saturating_sub(t) < idle {
                    return Some(Err(()));
                }
            }
            Some(Ok(e.window_id))
        })?;
        match decision {
            None => Ok(HideOutcome::Hidden),
            Some(Err(())) => Ok(HideOutcome::Deferred),
            Some(Ok(window_id)) => {
                if let Some(src) = &self.input {
                    let age = tokio::time::timeout(INPUT_QUERY_LIMIT, src.idle_ms(session_id)).await.ok().flatten();
                    if age.is_some_and(|a| a < idle) {
                        return Ok(HideOutcome::Deferred);
                    }
                }
                self.driver.set(session_id, window_id, Presence::Hidden).await?;
                self.set_state(session_id, Presence::Hidden);
                Ok(HideOutcome::Hidden)
            }
        }
    }

    /// Keeps a window the person opened shown: `hide` and `hide_now` leave a pinned window
    /// as it is (and report it as done). Unpin first to hide it.
    pub fn pin(&self, session_id: &str, pinned: bool) -> Result<()> {
        self.with_entry(session_id, |e| e.pinned = pinned)
    }

    pub fn is_pinned(&self, session_id: &str) -> Result<bool> {
        self.with_entry(session_id, |e| e.pinned)
    }

    /// Hides the window regardless of recent input: the person said they are done.
    pub async fn hide_now(&self, session_id: &str) -> Result<()> {
        let (window_id, pinned) = self.with_entry(session_id, |e| (e.window_id, e.pinned))?;
        if pinned {
            return Ok(());
        }
        self.driver.set(session_id, window_id, Presence::Hidden).await?;
        self.set_state(session_id, Presence::Hidden);
        Ok(())
    }

    pub fn note_user_input(&self, session_id: &str) -> Result<()> {
        let now = (self.now)();
        self.with_entry(session_id, |e| e.last_input_at = Some(now))
    }

    pub fn current(&self, session_id: &str) -> Result<Presence> {
        self.with_entry(session_id, |e| e.state)
    }

    fn with_entry<T>(&self, session_id: &str, f: impl FnOnce(&mut Entry) -> T) -> Result<T> {
        let mut map = self.entries.lock().unwrap();
        match map.get_mut(session_id) {
            Some(e) => Ok(f(e)),
            None => Err(CoreError::UnknownSession(session_id.to_string())),
        }
    }

    // A session unregistered while the driver call ran stays forgotten.
    fn set_state(&self, session_id: &str, p: Presence) {
        if let Some(e) = self.entries.lock().unwrap().get_mut(session_id) {
            e.state = p;
        }
    }
}

type Resolver = dyn Fn(&str) -> Option<Arc<dyn CdpSend>> + Send + Sync;

/// Drives presence through the kernel CDP method `Browser.fpSetWindowPresence`,
/// on the browser-level CDP of the session's own browser.
pub struct CdpPresenceDriver {
    resolve: Box<Resolver>,
}

impl CdpPresenceDriver {
    pub fn new(resolve: impl Fn(&str) -> Option<Arc<dyn CdpSend>> + Send + Sync + 'static) -> Self {
        CdpPresenceDriver { resolve: Box::new(resolve) }
    }
}

#[async_trait]
impl PresenceDriver for CdpPresenceDriver {
    async fn set(&self, session_id: &str, window_id: i64, presence: Presence) -> Result<()> {
        let cdp = (self.resolve)(session_id).ok_or_else(|| CoreError::UnknownSession(session_id.to_string()))?;
        cdp.send(
            "Browser.fpSetWindowPresence",
            json!({ "windowId": window_id, "presence": presence.as_str() }),
        )
        .await?;
        Ok(())
    }
}
