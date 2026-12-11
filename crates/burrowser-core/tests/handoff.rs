// Port of test/handoff.test.ts. Fake time: tokio paused clock (start_paused).
use std::collections::HashMap;
use std::future::pending;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use burrowser_core::handoff::{HandoffCoordinator, HandoffDeps, HandoffReason};
use burrowser_core::presence::{Presence, PresenceController, PresenceDriver};
use burrowser_core::{CoreError, HandoffKind, HandoffNotice, HandoffResult, Notifier, Result};
use futures_util::FutureExt;

async fn tick(ms: u64) {
    if ms > 0 {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

#[derive(Default)]
struct Notes {
    list: Mutex<Vec<HandoffNotice>>,
}

impl Notes {
    fn len(&self) -> usize {
        self.list.lock().unwrap().len()
    }
    fn get(&self, i: usize) -> HandoffNotice {
        self.list.lock().unwrap()[i].clone()
    }
}

struct RecNotifier(Arc<Notes>);

impl Notifier for RecNotifier {
    fn notify(&self, n: HandoffNotice) {
        self.0.list.lock().unwrap().push(n);
    }
}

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

type Probes = Arc<Mutex<HashMap<String, Vec<Option<HandoffKind>>>>>;

struct Setup {
    coord: HandoffCoordinator,
    presence: Arc<PresenceController>,
    notes: Arc<Notes>,
    probes: Probes,
    alive: Arc<Mutex<HashMap<String, bool>>>,
    probe_calls: Arc<AtomicUsize>,
    driver: Arc<RecDriver>,
}

impl Setup {
    fn click(&self, i: usize) {
        self.coord.clicked(&self.notes.get(i).session_id);
    }
    fn set_probes(&self, id: &str, v: Vec<Option<HandoffKind>>) {
        self.probes.lock().unwrap().insert(id.into(), v);
    }
    fn set_alive(&self, id: &str, v: bool) {
        self.alive.lock().unwrap().insert(id.into(), v);
    }
    fn current(&self, id: &str) -> Presence {
        self.presence.current(id).unwrap()
    }
}

fn reason(kind: HandoffKind, host: &str) -> HandoffReason {
    HandoffReason { kind, host: host.into(), note: None }
}

fn captcha(host: &str) -> HandoffReason {
    reason(HandoffKind::Captcha, host)
}

fn deps_for(
    presence: Arc<PresenceController>,
    notes: Arc<Notes>,
    probe: burrowser_core::handoff::ProbeFn,
    alive: Arc<Mutex<HashMap<String, bool>>>,
) -> HandoffDeps {
    let a = alive.clone();
    HandoffDeps::new(
        presence,
        Arc::new(RecNotifier(notes)),
        probe,
        Arc::new(move |id: &str| *a.lock().unwrap().get(id).unwrap_or(&true)),
    )
}

fn setup_with(timeout_ms: Option<u64>) -> Setup {
    let driver = Arc::new(RecDriver::default());
    let presence = Arc::new(PresenceController::new(driver.clone()));
    let notes = Arc::new(Notes::default());
    let probes: Probes = Arc::new(Mutex::new(HashMap::new()));
    let alive = Arc::new(Mutex::new(HashMap::new()));
    let probe_calls = Arc::new(AtomicUsize::new(0));
    let (pq, pc) = (probes.clone(), probe_calls.clone());
    let probe: burrowser_core::handoff::ProbeFn = Arc::new(move |id: String| {
        pc.fetch_add(1, Ordering::SeqCst);
        let mut map = pq.lock().unwrap();
        let q = map.entry(id).or_default();
        let v = if q.len() > 1 { q.remove(0) } else { q.first().copied().flatten() };
        async move { Ok(v) }.boxed()
    });
    let mut deps = deps_for(presence.clone(), notes.clone(), probe, alive.clone());
    if let Some(t) = timeout_ms {
        deps.timeout_ms = t;
    }
    let coord = HandoffCoordinator::new(deps);
    presence.register("a", 1);
    presence.register("b", 2);
    Setup { coord, presence, notes, probes, alive, probe_calls, driver }
}

fn setup() -> Setup {
    setup_with(None)
}

#[tokio::test(start_paused = true)]
async fn notifies_first_stays_hidden_until_click_then_shows() {
    let s = setup();
    s.set_probes("a", vec![Some(HandoffKind::Captcha)]);
    let p = s.coord.run("a", reason(HandoffKind::Captcha, "example.com"));
    tick(0).await;
    assert_eq!(s.notes.len(), 1);
    let n = s.notes.get(0);
    assert_eq!(n.title(), "Burrowser needs you");
    assert!(n.body().contains("captcha"));
    assert!(n.body().contains("example.com"));
    tick(3000).await;
    assert_eq!(s.current("a"), Presence::Hidden);
    s.click(0);
    tick(0).await;
    assert_eq!(s.current("a"), Presence::Shown);
    s.coord.complete("a");
    assert_eq!(p.await.unwrap(), HandoffResult::Resolved);
}

// The click comes from a plain thread with no Tokio context (a sync Tauri command or a tray
// event on the main thread). It used to panic with "there is no reactor running".
#[tokio::test(start_paused = true)]
async fn a_click_from_a_thread_without_a_runtime_shows_the_window() {
    let s = setup();
    s.set_probes("a", vec![Some(HandoffKind::Captcha)]);
    let p = s.coord.run("a", reason(HandoffKind::Captcha, "example.com"));
    tick(0).await;
    std::thread::scope(|sc| {
        sc.spawn(|| s.click(0)).join().unwrap();
    });
    tick(0).await;
    assert_eq!(s.current("a"), Presence::Shown);
    s.coord.complete("a");
    assert_eq!(p.await.unwrap(), HandoffResult::Resolved);
}

#[tokio::test(start_paused = true)]
async fn resolves_after_2_consecutive_clear_probes_and_hides_the_window() {
    let s = setup();
    s.set_probes(
        "a",
        vec![Some(HandoffKind::Captcha), None, Some(HandoffKind::Captcha), None, None],
    );
    let p = s.coord.run("a", captcha("h"));
    tick(0).await;
    s.click(0);
    tick(3000).await;
    assert!(!p.is_finished());
    assert_eq!(s.current("a"), Presence::Shown);
    tick(2000).await;
    assert!(p.is_finished());
    assert_eq!(p.await.unwrap(), HandoffResult::Resolved);
    assert_eq!(s.current("a"), Presence::Hidden);
    assert_eq!(s.coord.active(), None);
}

#[tokio::test(start_paused = true)]
async fn manual_kind_ignores_the_probe_and_resolves_on_complete() {
    let s = setup();
    let p = s.coord.run(
        "a",
        HandoffReason { kind: HandoffKind::Manual, host: "h".into(), note: Some("confirm payment".into()) },
    );
    tick(0).await;
    assert!(s.notes.get(0).body().contains("confirm payment"));
    s.click(0);
    tick(5000).await;
    assert_eq!(s.probe_calls.load(Ordering::SeqCst), 0);
    s.coord.complete("a");
    assert_eq!(p.await.unwrap(), HandoffResult::Resolved);
    assert_eq!(s.current("a"), Presence::Hidden);
}

#[tokio::test(start_paused = true)]
async fn complete_works_for_non_manual_kinds_and_is_a_noop_for_non_active_sessions() {
    let s = setup();
    s.set_probes("a", vec![Some(HandoffKind::Captcha)]);
    let p = s.coord.run("a", reason(HandoffKind::Payment, "h"));
    tick(0).await;
    s.coord.complete("b");
    s.coord.complete("nobody");
    tick(2000).await;
    assert_eq!(s.coord.active().as_deref(), Some("a"));
    s.coord.complete("a");
    assert_eq!(p.await.unwrap(), HandoffResult::Resolved);
}

#[tokio::test(start_paused = true)]
async fn keeps_going_while_hide_is_deferred_by_user_input_resolves_once_hidden() {
    let s = setup();
    s.set_probes("a", vec![None]);
    let p = s.coord.run("a", captcha("h"));
    tick(0).await;
    s.click(0);
    tick(0).await;
    s.presence.note_user_input("a").unwrap();
    tick(2000).await;
    assert!(!p.is_finished());
    assert_eq!(s.current("a"), Presence::Shown);
    tick(4000).await;
    assert!(p.is_finished());
    assert_eq!(p.await.unwrap(), HandoffResult::Resolved);
    assert_eq!(s.current("a"), Presence::Hidden);
}

#[tokio::test(start_paused = true)]
async fn returns_closed_within_one_poll_when_the_session_dies_without_touching_presence() {
    let s = setup();
    s.set_probes("a", vec![Some(HandoffKind::Captcha)]);
    let p = s.coord.run("a", captcha("h"));
    tick(0).await;
    s.click(0);
    tick(1500).await;
    let before = s.driver.calls.lock().unwrap().len();
    s.presence.unregister("a");
    s.set_alive("a", false);
    tick(1000).await;
    assert!(p.is_finished());
    assert_eq!(p.await.unwrap(), HandoffResult::Closed);
    assert_eq!(s.driver.calls.lock().unwrap().len(), before);
    assert_eq!(s.coord.active(), None);
}

#[tokio::test(start_paused = true)]
async fn closed_releases_the_queue_for_the_next_session() {
    let s = setup();
    s.set_probes("a", vec![Some(HandoffKind::Captcha)]);
    s.set_probes("b", vec![Some(HandoffKind::Captcha)]);
    let pa = s.coord.run("a", captcha("h"));
    let pb = s.coord.run("b", captcha("h2"));
    tick(0).await;
    s.set_alive("a", false);
    tick(1000).await;
    assert!(pa.is_finished());
    assert_eq!(pa.await.unwrap(), HandoffResult::Closed);
    tick(0).await;
    assert_eq!(s.coord.active().as_deref(), Some("b"));
    assert_eq!(s.notes.len(), 2);
    s.coord.complete("b");
    assert_eq!(pb.await.unwrap(), HandoffResult::Resolved);
}

#[tokio::test(start_paused = true)]
async fn times_out_after_600000_ms_with_the_window_still_hidden_when_never_clicked() {
    let s = setup();
    s.set_probes("a", vec![Some(HandoffKind::Captcha)]);
    let p = s.coord.run("a", captcha("h"));
    tick(599_000).await;
    assert!(!p.is_finished());
    tick(1000).await;
    assert!(p.is_finished());
    assert_eq!(p.await.unwrap(), HandoffResult::Timeout);
    assert_eq!(s.current("a"), Presence::Hidden);
    assert!(s.driver.calls.lock().unwrap().is_empty());
    assert_eq!(s.coord.active(), None);
}

#[tokio::test(start_paused = true)]
async fn times_out_and_hides_a_window_the_human_had_opened() {
    let s = setup_with(Some(10_000));
    s.set_probes("a", vec![Some(HandoffKind::Captcha)]);
    let p = s.coord.run("a", captcha("h"));
    tick(0).await;
    s.click(0);
    tick(10_000).await;
    assert!(p.is_finished());
    assert_eq!(p.await.unwrap(), HandoffResult::Timeout);
    assert_eq!(s.current("a"), Presence::Hidden);
}

#[tokio::test(start_paused = true)]
async fn counts_the_timeout_from_when_the_handoff_starts_not_from_run() {
    let s = setup_with(Some(10_000));
    s.set_probes("a", vec![Some(HandoffKind::Captcha)]);
    s.set_probes("b", vec![Some(HandoffKind::Captcha)]);
    let pa = s.coord.run("a", captcha("h"));
    let pb = s.coord.run("b", captcha("h"));
    tick(8000).await;
    s.coord.complete("a");
    assert_eq!(pa.await.unwrap(), HandoffResult::Resolved);
    // b started at ~8000 ms; 9000 ms into its own handoff it must still run
    tick(9000).await;
    assert!(!pb.is_finished());
    assert_eq!(s.coord.active().as_deref(), Some("b"));
    tick(1000).await;
    assert!(pb.is_finished());
    assert_eq!(pb.await.unwrap(), HandoffResult::Timeout);
    assert_eq!(s.notes.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn serializes_two_sessions_second_notifies_only_after_the_first_ends_never_two_shown() {
    let s = setup();
    s.set_probes("a", vec![Some(HandoffKind::Captcha)]);
    s.set_probes("b", vec![Some(HandoffKind::Captcha)]);
    let pa = s.coord.run("a", captcha("h1"));
    let pb = s.coord.run("b", captcha("h2"));
    tick(0).await;
    assert_eq!(s.notes.len(), 1);
    assert_eq!(s.coord.queued(), 1);
    s.click(0);
    tick(2000).await;
    assert_eq!(s.notes.len(), 1);
    assert_eq!(s.current("b"), Presence::Hidden);
    s.coord.complete("a");
    assert_eq!(pa.await.unwrap(), HandoffResult::Resolved);
    tick(0).await;
    assert_eq!(s.notes.len(), 2);
    assert!(s.notes.get(1).body().contains("h2"));
    assert_eq!(s.current("a"), Presence::Hidden);
    s.click(1);
    tick(0).await;
    assert_eq!(s.current("b"), Presence::Shown);
    assert_eq!(s.current("a"), Presence::Hidden);
    s.coord.complete("b");
    assert_eq!(pb.await.unwrap(), HandoffResult::Resolved);
}

#[tokio::test(start_paused = true)]
async fn a_stale_notification_click_after_the_handoff_ended_does_not_show_the_window() {
    let s = setup();
    let p = s.coord.run("a", reason(HandoffKind::Manual, "h"));
    tick(0).await;
    s.coord.complete("a");
    assert_eq!(p.await.unwrap(), HandoffResult::Resolved);
    s.click(0);
    tick(0).await;
    assert_eq!(s.current("a"), Presence::Hidden);
}

// ---- hardening ----

fn hung_probe() -> burrowser_core::handoff::ProbeFn {
    Arc::new(|_id: String| pending::<Result<Option<HandoffKind>>>().boxed())
}

fn hung(timeout_ms: Option<u64>) -> Setup {
    let mut s = setup_with(timeout_ms);
    let mut deps = deps_for(s.presence.clone(), s.notes.clone(), hung_probe(), s.alive.clone());
    if let Some(t) = timeout_ms {
        deps.timeout_ms = t;
    }
    s.coord = HandoffCoordinator::new(deps);
    s
}

#[tokio::test(start_paused = true)]
async fn a_hung_probe_ends_in_timeout_at_the_deadline() {
    let s = hung(None);
    let p = s.coord.run("a", captcha("h"));
    tick(599_000).await;
    assert!(!p.is_finished());
    tick(1000).await;
    assert!(p.is_finished());
    assert_eq!(p.await.unwrap(), HandoffResult::Timeout);
    assert_eq!(s.coord.active(), None);
}

#[tokio::test(start_paused = true)]
async fn a_hung_probe_plus_complete_resolves_promptly() {
    let s = hung(None);
    let p = s.coord.run("a", captcha("h"));
    tick(500).await;
    s.coord.complete("a");
    tick(0).await;
    assert!(p.is_finished());
    assert_eq!(p.await.unwrap(), HandoffResult::Resolved);
}

#[tokio::test(start_paused = true)]
async fn a_hung_probe_plus_a_dead_session_returns_closed_within_one_poll() {
    let s = hung(None);
    let p = s.coord.run("a", captcha("h"));
    tick(500).await;
    s.set_alive("a", false);
    tick(1000).await;
    assert!(p.is_finished());
    assert_eq!(p.await.unwrap(), HandoffResult::Closed);
}

struct HungDriver;

#[async_trait]
impl PresenceDriver for HungDriver {
    async fn set(&self, _s: &str, _w: i64, _p: Presence) -> Result<()> {
        pending::<()>().await;
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn a_hung_driver_show_does_not_wedge_the_handoff_on_complete() {
    let presence = Arc::new(PresenceController::new(Arc::new(HungDriver)));
    presence.register("a", 1);
    let notes = Arc::new(Notes::default());
    let alive = Arc::new(Mutex::new(HashMap::new()));
    let probe: burrowser_core::handoff::ProbeFn =
        Arc::new(|_id: String| async { Ok(Some(HandoffKind::Captcha)) }.boxed());
    let mut deps = deps_for(presence, notes.clone(), probe, alive);
    deps.timeout_ms = 30_000;
    let coord = HandoffCoordinator::new(deps);
    let p = coord.run("a", captcha("h"));
    tick(0).await;
    coord.clicked("a");
    tick(1000).await;
    coord.complete("a");
    tick(60_000).await;
    assert!(p.is_finished());
    assert_eq!(p.await.unwrap(), HandoffResult::Timeout);
    assert_eq!(coord.active(), None);
}

// Differs from the TS port on purpose (ruling after R1 review): an explicit "done" from the
// person ends deferral, so the window hides at once even with fresh input. Detector-cleared and
// timeout hides still defer (see keeps_going_while_hide_is_deferred_by_user_input... and
// timeout_with_a_deferred_hide...).
#[tokio::test(start_paused = true)]
async fn complete_while_shown_hides_at_once_despite_recent_input_and_releases_the_queue() {
    let s = setup();
    s.set_probes("a", vec![Some(HandoffKind::Captcha)]);
    s.set_probes("b", vec![Some(HandoffKind::Captcha)]);
    let pa = s.coord.run("a", captcha("h1"));
    let pb = s.coord.run("b", captcha("h2"));
    tick(0).await;
    s.click(0);
    tick(0).await;
    s.presence.note_user_input("a").unwrap();
    s.coord.complete("a");
    tick(0).await;
    assert!(pa.is_finished());
    assert_eq!(pa.await.unwrap(), HandoffResult::Resolved);
    assert_eq!(s.current("a"), Presence::Hidden);
    tick(0).await;
    assert_eq!(s.notes.len(), 2);
    s.coord.complete("b");
    assert_eq!(pb.await.unwrap(), HandoffResult::Resolved);
}

#[tokio::test(start_paused = true)]
async fn timeout_with_a_deferred_hide_retries_until_hidden_before_releasing_the_queue() {
    let s = setup_with(Some(10_000));
    s.set_probes("a", vec![Some(HandoffKind::Captcha)]);
    let p = s.coord.run("a", captcha("h"));
    tick(0).await;
    s.click(0);
    tick(9_500).await;
    s.presence.note_user_input("a").unwrap();
    tick(1000).await;
    assert!(!p.is_finished());
    assert_eq!(s.current("a"), Presence::Shown);
    tick(5000).await;
    assert!(p.is_finished());
    assert_eq!(p.await.unwrap(), HandoffResult::Timeout);
    assert_eq!(s.current("a"), Presence::Hidden);
}

struct FailHideDriver {
    calls: Mutex<Vec<String>>,
}

#[async_trait]
impl PresenceDriver for FailHideDriver {
    async fn set(&self, _s: &str, w: i64, p: Presence) -> Result<()> {
        self.calls.lock().unwrap().push(format!("{w}:{}", p.as_str()));
        if w == 1 && p == Presence::Hidden {
            return Err(CoreError::Other("boom".into()));
        }
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn a_failed_run_still_lets_the_next_queued_session_run() {
    let presence = Arc::new(PresenceController::new(Arc::new(FailHideDriver { calls: Mutex::new(vec![]) })));
    presence.register("a", 1);
    presence.register("b", 2);
    let notes = Arc::new(Notes::default());
    let alive = Arc::new(Mutex::new(HashMap::new()));
    let probe: burrowser_core::handoff::ProbeFn =
        Arc::new(|_id: String| async { Ok(Some(HandoffKind::Captcha)) }.boxed());
    let coord = HandoffCoordinator::new(deps_for(presence, notes.clone(), probe, alive));
    let pa = coord.run("a", reason(HandoffKind::Manual, "h1"));
    let pb = coord.run("b", reason(HandoffKind::Manual, "h2"));
    tick(0).await;
    coord.clicked("a");
    tick(0).await;
    coord.complete("a");
    tick(0).await;
    let err = pa.await.unwrap_err();
    assert!(err.to_string().contains("failed to hide"), "{err}");
    tick(0).await;
    assert_eq!(notes.len(), 2);
    coord.complete("b");
    assert_eq!(pb.await.unwrap(), HandoffResult::Resolved);
}

struct PanicOnceNotifier {
    n: AtomicUsize,
    notes: Arc<Notes>,
}

impl Notifier for PanicOnceNotifier {
    fn notify(&self, n: HandoffNotice) {
        if self.n.fetch_add(1, Ordering::SeqCst) == 0 {
            panic!("no notifications");
        }
        self.notes.list.lock().unwrap().push(n);
    }
}

#[tokio::test(start_paused = true)]
async fn a_panicking_notifier_does_not_wedge_the_queue() {
    let s = setup();
    let notes = Arc::new(Notes::default());
    let probe: burrowser_core::handoff::ProbeFn =
        Arc::new(|_id: String| async { Ok(Some(HandoffKind::Captcha)) }.boxed());
    let deps = HandoffDeps::new(
        s.presence.clone(),
        Arc::new(PanicOnceNotifier { n: AtomicUsize::new(0), notes: notes.clone() }),
        probe,
        Arc::new(|_: &str| true),
    );
    let coord = HandoffCoordinator::new(deps);
    let pa = coord.run("a", reason(HandoffKind::Manual, "h1"));
    let pb = coord.run("b", reason(HandoffKind::Manual, "h2"));
    tick(0).await;
    coord.complete("a");
    assert_eq!(pa.await.unwrap(), HandoffResult::Resolved);
    tick(0).await;
    assert_eq!(notes.len(), 1);
    coord.complete("b");
    assert_eq!(pb.await.unwrap(), HandoffResult::Resolved);
}

#[tokio::test(start_paused = true)]
async fn manual_notification_uses_the_note_as_main_text() {
    let s = setup();
    let _p = s.coord.run(
        "a",
        HandoffReason { kind: HandoffKind::Manual, host: "shop.com".into(), note: Some("Confirm the payment".into()) },
    );
    tick(0).await;
    let n = s.notes.get(0);
    assert_eq!(n.title(), "Burrowser needs you");
    assert_eq!(n.body(), "Confirm the payment (shop.com)");
}

#[tokio::test(start_paused = true)]
async fn active_notice_and_queue_count_reflect_state() {
    let s = setup();
    s.set_probes("a", vec![Some(HandoffKind::Captcha)]);
    s.set_probes("b", vec![Some(HandoffKind::Captcha)]);
    assert_eq!(s.coord.active_notice(), None);
    let pa = s.coord.run("a", captcha("h1"));
    let pb = s.coord.run("b", captcha("h2"));
    tick(0).await;
    let n = s.coord.active_notice().unwrap();
    assert_eq!((n.session_id.as_str(), n.kind, n.host.as_str()), ("a", HandoffKind::Captcha, "h1"));
    assert_eq!(s.coord.queued(), 1);
    s.coord.complete("a");
    pa.await.unwrap();
    tick(0).await;
    assert_eq!(s.coord.queued(), 0);
    s.coord.complete("b");
    pb.await.unwrap();
    assert_eq!(s.coord.active_notice(), None);
}

struct SlowDriver;

#[async_trait]
impl PresenceDriver for SlowDriver {
    async fn set(&self, _s: &str, _w: i64, _p: Presence) -> Result<()> {
        tokio::time::sleep(Duration::from_millis(5)).await;
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn timeout_with_an_async_driver_still_hides_the_window_before_releasing() {
    let presence = Arc::new(PresenceController::new(Arc::new(SlowDriver)));
    presence.register("a", 1);
    let notes = Arc::new(Notes::default());
    let alive = Arc::new(Mutex::new(HashMap::new()));
    let probe: burrowser_core::handoff::ProbeFn =
        Arc::new(|_id: String| async { Ok(Some(HandoffKind::Captcha)) }.boxed());
    let mut deps = deps_for(presence.clone(), notes, probe, alive);
    deps.timeout_ms = 10_000;
    let coord = HandoffCoordinator::new(deps);
    let p = coord.run("a", captcha("h"));
    tick(0).await;
    coord.clicked("a");
    tick(100).await;
    assert_eq!(presence.current("a").unwrap(), Presence::Shown);
    tick(10_000).await;
    tick(7_000).await;
    assert!(p.is_finished());
    assert_eq!(p.await.unwrap(), HandoffResult::Timeout);
    assert_eq!(presence.current("a").unwrap(), Presence::Hidden);
}

struct AlwaysTyping;

#[async_trait]
impl burrowser_core::presence::UserInputSource for AlwaysTyping {
    async fn idle_ms(&self, _s: &str) -> Option<u64> {
        Some(0)
    }
}

#[tokio::test(start_paused = true)]
async fn timeout_never_releases_the_queue_with_the_window_shown_even_while_the_person_types() {
    let driver = Arc::new(RecDriver::default());
    let opts = burrowser_core::presence::PresenceOptions { input: Some(Arc::new(AlwaysTyping)), ..Default::default() };
    let presence = Arc::new(PresenceController::with_options(driver.clone(), opts));
    presence.register("a", 1);
    presence.register("b", 2);
    let notes = Arc::new(Notes::default());
    let alive = Arc::new(Mutex::new(HashMap::new()));
    let probe: burrowser_core::handoff::ProbeFn =
        Arc::new(|_id: String| async { Ok(Some(HandoffKind::Captcha)) }.boxed());
    let mut deps = deps_for(presence.clone(), notes.clone(), probe, alive);
    deps.timeout_ms = 10_000;
    let coord = HandoffCoordinator::new(deps);
    let pa = coord.run("a", captcha("h1"));
    let _pb = coord.run("b", captcha("h2"));
    tick(0).await;
    coord.clicked("a");
    tick(10_000).await;
    assert_eq!(presence.current("a").unwrap(), Presence::Shown, "deferred while the person types");
    tick(7_000).await;
    assert!(pa.is_finished());
    assert_eq!(pa.await.unwrap(), HandoffResult::Timeout);
    assert_eq!(presence.current("a").unwrap(), Presence::Hidden, "a final forced hide before releasing");
    tick(0).await;
    assert_eq!(notes.len(), 2);
    assert_eq!(presence.current("b").unwrap(), Presence::Hidden);
}

/// Shows take 8 s; hides are immediate. Records the order of applied states.
struct SlowShow {
    applied: Mutex<Vec<Presence>>,
}

#[async_trait]
impl PresenceDriver for SlowShow {
    async fn set(&self, _s: &str, _w: i64, p: Presence) -> Result<()> {
        if p == Presence::Shown {
            tokio::time::sleep(Duration::from_millis(8000)).await;
        }
        self.applied.lock().unwrap().push(p);
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn the_final_timeout_hide_waits_for_a_show_still_in_flight() {
    let driver = Arc::new(SlowShow { applied: Mutex::new(vec![]) });
    let opts = burrowser_core::presence::PresenceOptions { input: Some(Arc::new(AlwaysTyping)), ..Default::default() };
    let presence = Arc::new(PresenceController::with_options(driver.clone(), opts));
    presence.register("a", 1);
    let notes = Arc::new(Notes::default());
    let alive = Arc::new(Mutex::new(HashMap::new()));
    let probe: burrowser_core::handoff::ProbeFn =
        Arc::new(|_id: String| async { Ok(Some(HandoffKind::Captcha)) }.boxed());
    let mut deps = deps_for(presence.clone(), notes, probe, alive);
    deps.timeout_ms = 10_000;
    let coord = HandoffCoordinator::new(deps);
    let p = coord.run("a", captcha("h"));
    // Clicked just before the deadline; the show lands at 17 s, after the retry window (16 s).
    tick(9_000).await;
    coord.clicked("a");
    tick(20_000).await;
    assert!(p.is_finished());
    assert_eq!(p.await.unwrap(), HandoffResult::Timeout);
    assert_eq!(*driver.applied.lock().unwrap(), vec![Presence::Shown, Presence::Hidden]);
    assert_eq!(presence.current("a").unwrap(), Presence::Hidden);
}

#[tokio::test(start_paused = true)]
async fn needs_you_is_true_while_a_handoff_is_active_or_queued() {
    let s = setup();
    assert!(!s.coord.needs_you("a"));
    let pa = s.coord.run("a", reason(HandoffKind::Manual, "h"));
    let pb = s.coord.run("b", reason(HandoffKind::Manual, "h"));
    tick(0).await;
    assert!(s.coord.needs_you("a"), "active");
    assert!(s.coord.needs_you("b"), "queued");
    s.coord.complete("a");
    assert_eq!(pa.await.unwrap(), HandoffResult::Resolved);
    tick(0).await;
    assert!(!s.coord.needs_you("a"));
    assert!(s.coord.needs_you("b"));
    s.coord.complete("b");
    assert_eq!(pb.await.unwrap(), HandoffResult::Resolved);
    assert!(!s.coord.needs_you("b"));
}


#[tokio::test(start_paused = true)]
async fn after_the_window_is_tucked_away_a_click_on_the_notice_shows_it_again() {
    let s = setup();
    let p = s.coord.run("a", reason(HandoffKind::Manual, "h"));
    tick(0).await;
    s.click(0);
    tick(0).await;
    assert_eq!(s.current("a"), Presence::Shown);
    // The person tucks it away (Core::tuck_away: this, then hide_now).
    s.coord.window_hidden("a").await;
    s.coord.window_hidden("b").await;
    s.presence.hide_now("a").await.unwrap();
    assert_eq!(s.current("a"), Presence::Hidden);
    s.click(0);
    tick(0).await;
    assert_eq!(s.current("a"), Presence::Shown, "the notice works again");
    s.coord.complete("a");
    assert_eq!(p.await.unwrap(), HandoffResult::Resolved);
    assert_eq!(s.current("a"), Presence::Hidden);
}

#[tokio::test(start_paused = true)]
async fn notices_name_the_identity() {
    let driver = Arc::new(RecDriver::default());
    let presence = Arc::new(PresenceController::new(driver));
    presence.register("a", 1);
    let notes = Arc::new(Notes::default());
    let probe: burrowser_core::handoff::ProbeFn = Arc::new(|_id: String| async { Ok(None) }.boxed());
    let mut deps = deps_for(presence, notes.clone(), probe, Arc::new(Mutex::new(HashMap::new())));
    deps.identity_of = Some(Arc::new(|sid: &str| (sid == "a").then(|| ("alice".to_string(), "Alice".to_string()))));
    let coord = HandoffCoordinator::new(deps);
    let p = coord.run("a", reason(HandoffKind::Manual, "h"));
    tick(0).await;
    let n = notes.get(0);
    assert_eq!((n.identity.as_str(), n.identity_name.as_str()), ("alice", "Alice"));
    assert_eq!(coord.active_notice().unwrap().identity_name, "Alice");
    coord.complete("a");
    p.await.unwrap();
}

/// Shows take 100 ms; hides are immediate.
#[derive(Default)]
struct SlowShowLog {
    calls: Mutex<Vec<Presence>>,
}

#[async_trait::async_trait]
impl burrowser_core::presence::PresenceDriver for SlowShowLog {
    async fn set(&self, _s: &str, _w: i64, p: Presence) -> burrowser_core::Result<()> {
        if p == Presence::Shown {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.calls.lock().unwrap().push(p);
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn tucking_away_during_a_notice_click_show_ends_hidden() {
    let driver = Arc::new(SlowShowLog::default());
    let presence = Arc::new(PresenceController::new(driver.clone()));
    presence.register("a", 1);
    let notes = Arc::new(Notes::default());
    let probe: burrowser_core::handoff::ProbeFn = Arc::new(|_id: String| async { Ok(None) }.boxed());
    let coord = HandoffCoordinator::new(deps_for(presence.clone(), notes.clone(), probe, Arc::new(Mutex::new(HashMap::new()))));
    let p = coord.run("a", reason(HandoffKind::Manual, "h"));
    tick(0).await;
    coord.clicked(&notes.get(0).session_id);
    tick(10).await; // the show is in flight
    // Core::tuck_away's order.
    coord.window_hidden("a").await;
    presence.hide_now("a").await.unwrap();
    tick(500).await;
    assert_eq!(*driver.calls.lock().unwrap(), vec![Presence::Shown, Presence::Hidden], "the hide comes last");
    assert_eq!(presence.current("a").unwrap(), Presence::Hidden);
    // And a new click shows it again.
    coord.clicked("a");
    tick(200).await;
    assert_eq!(presence.current("a").unwrap(), Presence::Shown);
    coord.complete("a");
    p.await.unwrap();
    assert_eq!(presence.current("a").unwrap(), Presence::Hidden);
}

// --- final review: hide errors keep the one-shown invariant; cancelled handoffs end ---

struct FlakyHideDriver {
    calls: Mutex<Vec<String>>,
    // Number of hide calls for window 1 that still fail; u32::MAX means "always".
    failures_left: Mutex<u32>,
}

impl FlakyHideDriver {
    fn new(failures: u32) -> Arc<Self> {
        Arc::new(FlakyHideDriver { calls: Mutex::new(vec![]), failures_left: Mutex::new(failures) })
    }
    fn heal(&self) {
        *self.failures_left.lock().unwrap() = 0;
    }
    fn has(&self, call: &str) -> bool {
        self.calls.lock().unwrap().iter().any(|c| c == call)
    }
}

#[async_trait]
impl PresenceDriver for FlakyHideDriver {
    async fn set(&self, _s: &str, w: i64, p: Presence) -> Result<()> {
        self.calls.lock().unwrap().push(format!("{w}:{}", p.as_str()));
        if w == 1 && p == Presence::Hidden {
            let mut left = self.failures_left.lock().unwrap();
            if *left > 0 {
                if *left != u32::MAX {
                    *left -= 1;
                }
                return Err(CoreError::Other("boom".into()));
            }
        }
        Ok(())
    }
}

type Alive = Arc<Mutex<HashMap<String, bool>>>;

fn flaky(failures: u32) -> (HandoffCoordinator, Arc<FlakyHideDriver>, Arc<Notes>, Alive) {
    let driver = FlakyHideDriver::new(failures);
    let presence = Arc::new(PresenceController::new(driver.clone()));
    presence.register("a", 1);
    presence.register("b", 2);
    let notes = Arc::new(Notes::default());
    let alive = Arc::new(Mutex::new(HashMap::new()));
    let probe: burrowser_core::handoff::ProbeFn = Arc::new(|_id: String| async { Ok(Some(HandoffKind::Captcha)) }.boxed());
    let coord = HandoffCoordinator::new(deps_for(presence, notes.clone(), probe, alive.clone()));
    (coord, driver, notes, alive)
}

#[tokio::test(start_paused = true)]
async fn a_hide_error_is_retried_and_resolves_once_the_hide_works() {
    let (coord, driver, _notes, _alive) = flaky(1);
    let pa = coord.run("a", reason(HandoffKind::Manual, "h1"));
    tick(0).await;
    coord.clicked("a");
    tick(0).await;
    coord.complete("a");
    assert_eq!(pa.await.unwrap(), HandoffResult::Resolved);
    let hides = driver.calls.lock().unwrap().iter().filter(|c| *c == "1:hidden").count();
    assert_eq!(hides, 2, "the failed hide is retried once");
}

#[tokio::test(start_paused = true)]
async fn a_window_that_cannot_be_hidden_blocks_the_next_show_until_a_hide_works() {
    let (coord, driver, notes, _alive) = flaky(u32::MAX);
    let pa = coord.run("a", reason(HandoffKind::Manual, "h1"));
    let pb = coord.run("b", reason(HandoffKind::Manual, "h2"));
    tick(0).await;
    coord.clicked("a");
    tick(0).await;
    coord.complete("a");
    assert!(pa.await.is_err());
    tick(0).await;
    // The next handoff is announced, but its window is not shown while a's state is unknown.
    assert_eq!(notes.len(), 2);
    coord.clicked("b");
    tick(1000).await;
    assert!(!driver.has("2:shown"), "never two windows shown");
    // Once a's window can be hidden, b's window is shown.
    driver.heal();
    tick(1000).await;
    assert!(driver.has("2:shown"));
    coord.complete("b");
    assert_eq!(pb.await.unwrap(), HandoffResult::Resolved);
}

#[tokio::test(start_paused = true)]
async fn a_stuck_window_stops_blocking_when_its_session_closes() {
    let (coord, driver, _notes, alive) = flaky(u32::MAX);
    let pa = coord.run("a", reason(HandoffKind::Manual, "h1"));
    let pb = coord.run("b", reason(HandoffKind::Manual, "h2"));
    tick(0).await;
    coord.clicked("a");
    tick(0).await;
    coord.complete("a");
    assert!(pa.await.is_err());
    tick(0).await;
    coord.clicked("b");
    tick(1000).await;
    assert!(!driver.has("2:shown"));
    alive.lock().unwrap().insert("a".into(), false);
    tick(1000).await;
    assert!(driver.has("2:shown"));
    coord.complete("b");
    assert_eq!(pb.await.unwrap(), HandoffResult::Resolved);
}

#[tokio::test(start_paused = true)]
async fn a_stuck_window_stops_blocking_when_the_person_hides_it() {
    let (coord, driver, _notes, _alive) = flaky(u32::MAX);
    let pa = coord.run("a", reason(HandoffKind::Manual, "h1"));
    let _pb = coord.run("b", reason(HandoffKind::Manual, "h2"));
    tick(0).await;
    coord.clicked("a");
    tick(0).await;
    coord.complete("a");
    assert!(pa.await.is_err());
    // E.g. Core::tuck_away hid it (the shell reports it); the hide driver here still fails,
    // so only the explicit report unblocks.
    coord.hidden("a");
    coord.clicked("b");
    tick(1000).await;
    assert!(driver.has("2:shown"));
}

#[tokio::test(start_paused = true)]
async fn cancelling_an_active_handoff_hides_its_window_and_ends_cancelled() {
    let s = setup();
    let p = s.coord.run("a", reason(HandoffKind::Manual, "h1"));
    tick(0).await;
    s.click(0);
    tick(0).await;
    assert_eq!(s.current("a"), Presence::Shown);
    p.cancel();
    tick(0).await;
    assert!(p.is_finished());
    assert_eq!(p.await.unwrap(), HandoffResult::Cancelled);
    assert_eq!(s.current("a"), Presence::Hidden);
    assert!(s.coord.active_notice().is_none());
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_queued_handoff_removes_it_without_a_notification() {
    let s = setup();
    let pa = s.coord.run("a", reason(HandoffKind::Manual, "h1"));
    let pb = s.coord.run("b", reason(HandoffKind::Manual, "h2"));
    tick(0).await;
    assert!(s.coord.needs_you("b"));
    pb.cancel();
    tick(0).await;
    assert_eq!(pb.await.unwrap(), HandoffResult::Cancelled);
    assert!(!s.coord.needs_you("b"));
    s.coord.complete("a");
    assert_eq!(pa.await.unwrap(), HandoffResult::Resolved);
    tick(0).await;
    assert_eq!(s.notes.len(), 1, "b was never announced");
}

#[tokio::test(start_paused = true)]
async fn dropping_the_waiter_with_cancel_on_drop_cancels_the_handoff() {
    let s = setup();
    let p = s.coord.run("a", reason(HandoffKind::Manual, "h1"));
    tick(0).await;
    assert!(s.coord.active_notice().is_some());
    drop(p.cancel_on_drop());
    tick(0).await;
    assert!(s.coord.active_notice().is_none());
    assert!(!s.coord.needs_you("a"));
}

#[tokio::test(start_paused = true)]
async fn a_posting_handoff_ignores_the_probe_and_waits_for_the_person() {
    let s = setup();
    s.set_probes("a", vec![None]);
    let p = s.coord.run("a", reason(HandoffKind::Posting, "x.com"));
    tick(10_000).await;
    assert!(!p.is_finished(), "a clear page does not end a posting handoff");
    assert_eq!(s.notes.get(0).kind, HandoffKind::Posting);
    s.coord.complete("a");
    assert_eq!(p.await.unwrap(), HandoffResult::Resolved);
}

#[tokio::test(start_paused = true)]
async fn dropping_the_handle_does_not_cancel_a_queued_handoff() {
    let s = setup();
    let pa = s.coord.run("a", reason(HandoffKind::Manual, "h1"));
    drop(s.coord.run("b", reason(HandoffKind::Manual, "h2")));
    tick(0).await;
    s.coord.complete("a");
    assert_eq!(pa.await.unwrap(), HandoffResult::Resolved);
    tick(0).await;
    assert!(s.coord.needs_you("b"), "b still runs");
    assert_eq!(s.notes.len(), 2);
}

// A stuck, the person clicks B's notice (its show waits for A), then B ends.
async fn stuck_then_b_clicked(failures: u32) -> (HandoffCoordinator, Arc<FlakyHideDriver>, burrowser_core::handoff::HandoffHandle) {
    let (coord, driver, _notes, _alive) = flaky(failures);
    let pa = coord.run("a", reason(HandoffKind::Manual, "h1"));
    let pb = coord.run("b", reason(HandoffKind::Manual, "h2"));
    tick(0).await;
    coord.clicked("a");
    tick(0).await;
    coord.complete("a");
    assert!(pa.await.is_err());
    tick(0).await;
    coord.clicked("b");
    tick(1000).await;
    assert!(!driver.has("2:shown"));
    (coord, driver, pb)
}

#[tokio::test(start_paused = true)]
async fn done_on_a_handoff_waiting_behind_a_stuck_window_ends_promptly_without_showing() {
    let (coord, driver, pb) = stuck_then_b_clicked(u32::MAX).await;
    let start = tokio::time::Instant::now();
    coord.complete("b");
    assert_eq!(pb.await.unwrap(), HandoffResult::Resolved);
    assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
    // A heals later: B's window is still never shown.
    driver.heal();
    tick(5000).await;
    assert!(!driver.has("2:shown"));
}

#[tokio::test(start_paused = true)]
async fn cancel_on_a_handoff_waiting_behind_a_stuck_window_ends_promptly_and_frees_the_queue() {
    let (coord, driver, pb) = stuck_then_b_clicked(u32::MAX).await;
    let start = tokio::time::Instant::now();
    pb.cancel();
    let pc = coord.run("a", reason(HandoffKind::Manual, "h3"));
    assert_eq!(pb.await.unwrap(), HandoffResult::Cancelled);
    assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
    tick(0).await;
    assert!(coord.active_notice().is_some(), "the next handoff runs");
    coord.complete("a");
    assert_eq!(pc.await.unwrap(), HandoffResult::Resolved);
    assert!(!driver.has("2:shown"));
}
