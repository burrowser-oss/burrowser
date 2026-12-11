// Port of test/presence.test.ts.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use burrowser_core::cdp::CdpSend;
use burrowser_core::presence::{
    CdpPresenceDriver, HideOutcome, Presence, PresenceController, PresenceDriver, PresenceOptions,
};
use burrowser_core::{CoreError, Result};
use serde_json::{json, Value};

#[derive(Default)]
struct RecDriver {
    calls: Mutex<Vec<(i64, Presence)>>,
}

#[async_trait]
impl PresenceDriver for RecDriver {
    async fn set(&self, _s: &str, w: i64, p: Presence) -> Result<()> {
        self.calls.lock().unwrap().push((w, p));
        Ok(())
    }
}

impl RecDriver {
    fn calls(&self) -> Vec<(i64, Presence)> {
        self.calls.lock().unwrap().clone()
    }
    fn clear(&self) {
        self.calls.lock().unwrap().clear()
    }
}

struct Setup {
    driver: Arc<RecDriver>,
    ctl: PresenceController,
    t: Arc<AtomicU64>,
}

impl Setup {
    fn advance(&self, ms: u64) {
        self.t.fetch_add(ms, Ordering::SeqCst);
    }
}

fn setup_with(idle: Option<u64>, start: u64) -> Setup {
    let driver = Arc::new(RecDriver::default());
    let t = Arc::new(AtomicU64::new(start));
    let tc = t.clone();
    let mut opts = PresenceOptions {
        now: Some(Arc::new(move || tc.load(Ordering::SeqCst))),
        ..Default::default()
    };
    if let Some(i) = idle {
        opts.user_idle_ms = i;
    }
    let ctl = PresenceController::with_options(driver.clone(), opts);
    Setup { driver, ctl, t }
}

fn setup() -> Setup {
    setup_with(None, 1_000_000)
}

#[tokio::test]
async fn starts_hidden_after_register() {
    let s = setup();
    s.ctl.register("s1", 7);
    assert_eq!(s.ctl.current("s1").unwrap(), Presence::Hidden);
}

#[tokio::test]
async fn show_drives_the_window_and_flips_state() {
    let s = setup();
    s.ctl.register("s1", 7);
    s.ctl.show("s1").await.unwrap();
    assert_eq!(s.driver.calls(), vec![(7, Presence::Shown)]);
    assert_eq!(s.ctl.current("s1").unwrap(), Presence::Shown);
}

#[tokio::test]
async fn defers_hide_for_5000_ms_after_user_input() {
    let s = setup();
    s.ctl.register("s1", 7);
    s.ctl.show("s1").await.unwrap();
    s.driver.clear();
    s.ctl.note_user_input("s1").unwrap();
    s.advance(4999);
    assert_eq!(s.ctl.hide("s1").await.unwrap(), HideOutcome::Deferred);
    assert_eq!(s.driver.calls(), vec![]);
    assert_eq!(s.ctl.current("s1").unwrap(), Presence::Shown);
    s.advance(1);
    assert_eq!(s.ctl.hide("s1").await.unwrap(), HideOutcome::Hidden);
    assert_eq!(s.driver.calls(), vec![(7, Presence::Hidden)]);
    assert_eq!(s.ctl.current("s1").unwrap(), Presence::Hidden);
}

#[tokio::test]
async fn hide_when_already_hidden_does_not_call_the_driver() {
    let s = setup();
    s.ctl.register("s1", 7);
    assert_eq!(s.ctl.hide("s1").await.unwrap(), HideOutcome::Hidden);
    assert_eq!(s.driver.calls(), vec![]);
}

#[tokio::test]
async fn hide_on_never_shown_session_returns_hidden_even_after_user_input() {
    let s = setup();
    s.ctl.register("s1", 7);
    s.ctl.note_user_input("s1").unwrap();
    assert_eq!(s.ctl.hide("s1").await.unwrap(), HideOutcome::Hidden);
    assert_eq!(s.driver.calls(), vec![]);
}

#[tokio::test]
async fn honors_a_custom_user_idle_ms() {
    let s = setup_with(Some(100), 0);
    s.ctl.register("s", 1);
    s.ctl.show("s").await.unwrap();
    s.ctl.note_user_input("s").unwrap();
    s.t.store(99, Ordering::SeqCst);
    assert_eq!(s.ctl.hide("s").await.unwrap(), HideOutcome::Deferred);
    s.t.store(100, Ordering::SeqCst);
    assert_eq!(s.ctl.hide("s").await.unwrap(), HideOutcome::Hidden);
}

#[tokio::test]
async fn unregister_forgets_the_session_and_is_idempotent() {
    let s = setup();
    s.ctl.register("s1", 7);
    s.ctl.unregister("s1");
    let err = s.ctl.current("s1").unwrap_err();
    assert!(err.to_string().contains("unknown session"));
    s.ctl.unregister("s1");
}

#[tokio::test]
async fn errors_for_an_unknown_session() {
    let s = setup();
    assert!(matches!(s.ctl.current("nope"), Err(CoreError::UnknownSession(_))));
    assert!(matches!(s.ctl.show("nope").await, Err(CoreError::UnknownSession(_))));
    assert!(matches!(s.ctl.hide("nope").await, Err(CoreError::UnknownSession(_))));
    assert!(matches!(s.ctl.note_user_input("nope"), Err(CoreError::UnknownSession(_))));
}

// ---- CdpPresenceDriver ----

struct RecCdp {
    tag: String,
    sent: Arc<Mutex<Vec<(String, String, Value)>>>,
}

#[async_trait]
impl CdpSend for RecCdp {
    async fn send(&self, method: &str, params: Value) -> Result<Value> {
        self.sent.lock().unwrap().push((self.tag.clone(), method.to_string(), params));
        Ok(json!({}))
    }
}

#[tokio::test]
async fn sends_fp_set_window_presence_to_the_cdp_of_the_given_session() {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let cdp: Arc<dyn CdpSend> = Arc::new(RecCdp { tag: "s9".into(), sent: sent.clone() });
    let a = asked.clone();
    let driver = CdpPresenceDriver::new(move |id: &str| {
        a.lock().unwrap().push(id.to_string());
        Some(cdp.clone())
    });
    driver.set("s9", 3, Presence::Shown).await.unwrap();
    assert_eq!(*asked.lock().unwrap(), vec!["s9".to_string()]);
    assert_eq!(
        *sent.lock().unwrap(),
        vec![(
            "s9".to_string(),
            "Browser.fpSetWindowPresence".to_string(),
            json!({"windowId": 3, "presence": "shown"})
        )]
    );
}

#[tokio::test]
async fn routes_two_sessions_that_share_a_window_id_to_their_own_browsers() {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let a: Arc<dyn CdpSend> = Arc::new(RecCdp { tag: "a".into(), sent: sent.clone() });
    let b: Arc<dyn CdpSend> = Arc::new(RecCdp { tag: "b".into(), sent: sent.clone() });
    let driver = CdpPresenceDriver::new(move |id: &str| match id {
        "a" => Some(a.clone()),
        "b" => Some(b.clone()),
        _ => None,
    });
    let ctl = PresenceController::new(Arc::new(driver));
    ctl.register("a", 1);
    ctl.register("b", 1);
    ctl.show("b").await.unwrap();
    ctl.show("a").await.unwrap();
    ctl.hide("b").await.unwrap();
    ctl.hide("a").await.unwrap();
    let got: Vec<(String, Value)> = sent.lock().unwrap().iter().map(|(t, _, p)| (t.clone(), p.clone())).collect();
    assert_eq!(
        got,
        vec![
            ("b".to_string(), json!({"windowId": 1, "presence": "shown"})),
            ("a".to_string(), json!({"windowId": 1, "presence": "shown"})),
            ("b".to_string(), json!({"windowId": 1, "presence": "hidden"})),
            ("a".to_string(), json!({"windowId": 1, "presence": "hidden"})),
        ]
    );
    assert_eq!(ctl.current("a").unwrap(), Presence::Hidden);
    assert_eq!(ctl.current("b").unwrap(), Presence::Hidden);
}

#[tokio::test]
async fn rejects_for_a_session_that_no_longer_exists() {
    let driver = CdpPresenceDriver::new(|_: &str| None);
    let err = driver.set("gone", 1, Presence::Shown).await.unwrap_err();
    assert!(err.to_string().contains("unknown session"));
}

// The page reports how long ago the person last used it (isolated-world hook, polled only
// when a hide is attempted).
struct PageInput {
    age: Mutex<Option<u64>>,
    asked: AtomicU64,
}

#[async_trait]
impl burrowser_core::presence::UserInputSource for PageInput {
    async fn idle_ms(&self, _session_id: &str) -> Option<u64> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        *self.age.lock().unwrap()
    }
}

#[tokio::test]
async fn hide_is_deferred_by_recent_input_reported_by_the_page() {
    let driver = Arc::new(RecDriver::default());
    let input = Arc::new(PageInput { age: Mutex::new(Some(1200)), asked: AtomicU64::new(0) });
    let opts = PresenceOptions { input: Some(input.clone()), ..Default::default() };
    let ctl = PresenceController::with_options(driver.clone(), opts);
    ctl.register("s", 7);
    // Hidden already: the page is not asked.
    assert_eq!(ctl.hide("s").await.unwrap(), HideOutcome::Hidden);
    assert_eq!(input.asked.load(Ordering::SeqCst), 0);
    ctl.show("s").await.unwrap();
    assert_eq!(ctl.hide("s").await.unwrap(), HideOutcome::Deferred);
    assert_eq!(ctl.current("s").unwrap(), Presence::Shown);
    *input.age.lock().unwrap() = Some(5000);
    assert_eq!(ctl.hide("s").await.unwrap(), HideOutcome::Hidden);
    ctl.show("s").await.unwrap();
    *input.age.lock().unwrap() = None;
    assert_eq!(ctl.hide("s").await.unwrap(), HideOutcome::Hidden, "never used");
}

#[tokio::test]
async fn hide_now_ignores_recent_input() {
    let driver = Arc::new(RecDriver::default());
    let input = Arc::new(PageInput { age: Mutex::new(Some(0)), asked: AtomicU64::new(0) });
    let opts = PresenceOptions { input: Some(input.clone()), ..Default::default() };
    let ctl = PresenceController::with_options(driver.clone(), opts);
    ctl.register("s", 7);
    ctl.show("s").await.unwrap();
    ctl.note_user_input("s").unwrap();
    assert_eq!(ctl.hide("s").await.unwrap(), HideOutcome::Deferred);
    ctl.hide_now("s").await.unwrap();
    assert_eq!(ctl.current("s").unwrap(), Presence::Hidden);
    assert_eq!(driver.calls().last(), Some(&(7, Presence::Hidden)));
    assert!(matches!(ctl.hide_now("nope").await, Err(CoreError::UnknownSession(_))));
}

#[tokio::test]
async fn a_pinned_window_stays_shown_through_hide_and_hide_now_until_unpinned() {
    let s = setup();
    s.ctl.register("s1", 7);
    s.ctl.pin("s1", true).unwrap();
    s.ctl.show("s1").await.unwrap();
    assert_eq!(s.ctl.hide("s1").await.unwrap(), HideOutcome::Hidden, "a pinned window is not a pending hide");
    s.ctl.hide_now("s1").await.unwrap();
    assert_eq!(s.ctl.current("s1").unwrap(), Presence::Shown);
    assert_eq!(s.driver.calls(), vec![(7, Presence::Shown)]);
    assert!(s.ctl.is_pinned("s1").unwrap());
    s.ctl.pin("s1", false).unwrap();
    s.ctl.hide_now("s1").await.unwrap();
    assert_eq!(s.ctl.current("s1").unwrap(), Presence::Hidden);
    assert!(s.ctl.pin("nope", true).is_err());
}
