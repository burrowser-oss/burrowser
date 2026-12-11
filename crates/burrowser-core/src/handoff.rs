//! Hands a hidden browser window to the person and back, one handoff at a time.
//!
//! Order of a handoff: notify (window stays hidden) -> the person clicks the notice -> show ->
//! poll the page until it is clear (or the person says done) -> hide -> next queued handoff.
//! Every dependency call is bounded by a per-call timer, so a hung probe, show or hide never
//! wedges the queue; a dead session ends the handoff as `Closed` within one poll.
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::future::BoxFuture;
use tokio::sync::{watch, Notify};
use tokio::time::{sleep, Instant};

use crate::error::{CoreError, Result};
use crate::presence::{HideOutcome, PresenceController};
use crate::types::{CoreEvent, HandoffKind, HandoffNotice, HandoffResult, Notifier};

pub type ProbeFn = Arc<dyn Fn(String) -> BoxFuture<'static, Result<Option<HandoffKind>>> + Send + Sync>;
pub type AliveFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;
pub type EventFn = Arc<dyn Fn(CoreEvent) + Send + Sync>;
pub type IdentityFn = Arc<dyn Fn(&str) -> Option<(String, String)> + Send + Sync>;

pub struct HandoffDeps {
    pub presence: Arc<PresenceController>,
    pub notifier: Arc<dyn Notifier>,
    /// Classifies the session's page; `None` means nothing needs a person any more.
    pub probe: ProbeFn,
    pub is_alive: AliveFn,
    pub on_event: Option<EventFn>,
    /// Identity id and name of a session, for notices.
    pub identity_of: Option<IdentityFn>,
    pub poll_ms: u64,
    pub timeout_ms: u64,
    pub clear_polls: u32,
    /// How long a deferred hide is retried after a timeout before the queue is released.
    pub hide_retry_ms: u64,
}

impl HandoffDeps {
    pub fn new(
        presence: Arc<PresenceController>,
        notifier: Arc<dyn Notifier>,
        probe: ProbeFn,
        is_alive: AliveFn,
    ) -> Self {
        HandoffDeps {
            presence,
            notifier,
            probe,
            is_alive,
            on_event: None,
            identity_of: None,
            poll_ms: 1000,
            timeout_ms: 600_000,
            clear_polls: 2,
            hide_retry_ms: 6000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffReason {
    pub kind: HandoffKind,
    pub host: String,
    pub note: Option<String>,
}

/// The result of `run`. The handoff runs to completion even if this is dropped; use
/// `cancel_on_drop` to end it when the waiter goes away.
pub struct HandoffHandle(tokio::task::JoinHandle<Result<HandoffResult>>, Arc<watch::Sender<bool>>);

impl HandoffHandle {
    pub fn is_finished(&self) -> bool {
        self.0.is_finished()
    }

    /// Ends the handoff as `Cancelled`: a queued one leaves the queue, an active one hides its
    /// window (regardless of recent input) and lets the next one go.
    pub fn cancel(&self) {
        self.1.send_replace(true);
    }

    /// A guard that cancels the handoff when dropped, unless `disarm`ed first.
    pub fn cancel_on_drop(&self) -> CancelOnDrop {
        CancelOnDrop(Some(self.1.clone()))
    }
}

pub struct CancelOnDrop(Option<Arc<watch::Sender<bool>>>);

impl CancelOnDrop {
    pub fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            tx.send_replace(true);
        }
    }
}

impl Future for HandoffHandle {
    type Output = Result<HandoffResult>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.0).poll(cx).map(|r| match r {
            Ok(r) => r,
            Err(e) => Err(CoreError::Handoff(format!("handoff task failed: {e}"))),
        })
    }
}

struct Active {
    session_id: String,
    notice: HandoffNotice,
    finished: AtomicBool,
    completed: AtomicBool,
    /// Ended by the agent's side (request gone); `completed` is set too.
    cancelled: AtomicBool,
    shown: AtomicBool,
    completion: Notify,
    showing: Mutex<Option<watch::Receiver<bool>>>,
    /// The runtime the handoff runs on. A click arrives from a plain thread (a sync Tauri
    /// command or a tray event on the main thread), where `tokio::spawn` would panic.
    rt: tokio::runtime::Handle,
}

struct Inner {
    deps: HandoffDeps,
    queue: Mutex<VecDeque<u64>>,
    waiting: Mutex<HashMap<u64, String>>,
    next_ticket: AtomicU64,
    turn: Notify,
    active: Mutex<Option<Arc<Active>>>,
    /// A session whose window could not be hidden when its handoff ended (state unknown). No
    /// other handoff window is shown until a hide of it succeeds or it closes.
    stuck: Mutex<Option<String>>,
}

#[derive(Clone)]
pub struct HandoffCoordinator {
    inner: Arc<Inner>,
}

enum Guarded<T> {
    Ok(T),
    Error(CoreError),
    Timeout,
    Completed,
    Dead,
}

enum Hide {
    Hidden,
    Deferred,
    Failed,
    Dead,
}

impl HandoffCoordinator {
    pub fn new(deps: HandoffDeps) -> Self {
        HandoffCoordinator {
            inner: Arc::new(Inner {
                deps,
                queue: Mutex::new(VecDeque::new()),
                waiting: Mutex::new(HashMap::new()),
                next_ticket: AtomicU64::new(0),
                turn: Notify::new(),
                active: Mutex::new(None),
                stuck: Mutex::new(None),
            }),
        }
    }

    /// Queues behind any running handoff (in call order); the timeout counts from when this
    /// handoff starts.
    pub fn run(&self, session_id: &str, reason: HandoffReason) -> HandoffHandle {
        let ticket = self.inner.next_ticket.fetch_add(1, Ordering::SeqCst);
        self.inner.queue.lock().unwrap().push_back(ticket);
        self.inner.waiting.lock().unwrap().insert(ticket, session_id.to_string());
        let inner = self.inner.clone();
        let session_id = session_id.to_string();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        HandoffHandle(
            tokio::spawn(async move {
                let mut release = Release(inner.clone(), ticket, false);
                tokio::select! {
                    _ = inner.wait_turn(ticket) => {}
                    // A dropped handle (sender gone) is not a cancel: the handoff keeps going.
                    true = async { cancel_rx.wait_for(|c| *c).await.is_ok() || std::future::pending().await } => {
                        return Ok(HandoffResult::Cancelled)
                    }
                }
                release.2 = true;
                inner.execute(session_id, reason, cancel_rx).await
            }),
            Arc::new(cancel_tx),
        )
    }

    /// Marks the active handoff as done by the person. No-op for any other session.
    pub fn complete(&self, session_id: &str) {
        if let Some(a) = self.active_for(session_id) {
            a.completed.store(true, Ordering::SeqCst);
            a.completion.notify_waiters();
        }
    }

    /// The person clicked the notice: show the window. No-op unless this session's handoff is active.
    pub fn clicked(&self, session_id: &str) {
        if let Some(a) = self.active_for(session_id) {
            self.inner.on_click(a);
        }
    }

    /// The person is tucking this session's window away outside the handoff. Call before
    /// hiding: marks the active handoff's window as not shown (a later click on the notice shows
    /// it again) and waits (up to 5 s) for a show from an earlier click that is still being
    /// applied, so the hide that follows is not overtaken by it.
    pub async fn window_hidden(&self, session_id: &str) {
        let Some(a) = self.active_for(session_id) else { return };
        let pending = {
            let mut showing = a.showing.lock().unwrap();
            a.shown.store(false, Ordering::SeqCst);
            showing.take()
        };
        if let Some(mut rx) = pending {
            let _ = tokio::time::timeout(Duration::from_secs(5), rx.wait_for(|done| *done)).await;
        }
    }

    /// This session's window was hidden (e.g. tucked away by the person): if an earlier handoff
    /// left it in an unknown state, the next handoff may show its window again.
    pub fn hidden(&self, session_id: &str) {
        self.inner.unstick(session_id);
    }

    /// A handoff for this session is active or queued.
    pub fn needs_you(&self, session_id: &str) -> bool {
        self.inner.waiting.lock().unwrap().values().any(|s| s == session_id)
    }

    pub fn active(&self) -> Option<String> {
        self.inner.active.lock().unwrap().as_ref().map(|a| a.session_id.clone())
    }

    pub fn active_notice(&self) -> Option<HandoffNotice> {
        self.inner.active.lock().unwrap().as_ref().map(|a| a.notice.clone())
    }

    /// Handoffs waiting behind the active one.
    pub fn queued(&self) -> usize {
        let len = self.inner.queue.lock().unwrap().len();
        let active = usize::from(self.inner.active.lock().unwrap().is_some());
        len.saturating_sub(active)
    }

    fn active_for(&self, session_id: &str) -> Option<Arc<Active>> {
        self.inner.active.lock().unwrap().as_ref().filter(|a| a.session_id == session_id).cloned()
    }
}

/// Leaves the queue and, once this ticket got its turn, clears the active handoff; also when
/// the task panics. A ticket that leaves before its turn (cancelled) must not touch the active one.
struct Release(Arc<Inner>, u64, bool);

impl Drop for Release {
    fn drop(&mut self) {
        let ticket = self.1;
        self.0.queue.lock().unwrap().retain(|t| *t != ticket);
        self.0.waiting.lock().unwrap().remove(&ticket);
        if self.2 {
            if let Some(a) = self.0.active.lock().unwrap().take() {
                a.finished.store(true, Ordering::SeqCst);
            }
        }
        self.0.turn.notify_waiters();
    }
}

impl Inner {
    async fn wait_turn(&self, ticket: u64) {
        loop {
            let mut notified = pin!(self.turn.notified());
            notified.as_mut().enable();
            if self.queue.lock().unwrap().front() == Some(&ticket) {
                return;
            }
            notified.await;
        }
    }

    fn emit(&self, e: CoreEvent) {
        if let Some(f) = &self.deps.on_event {
            f(e);
        }
    }

    fn on_click(self: &Arc<Self>, a: Arc<Active>) {
        let (tx, rx) = watch::channel(false);
        {
            // `showing` is set before `shown` flips, under one lock, so whoever sees `shown`
            // also finds the show to wait for; a second click finds `shown` and does nothing.
            let mut showing = a.showing.lock().unwrap();
            if a.finished.load(Ordering::SeqCst) || a.shown.load(Ordering::SeqCst) {
                return;
            }
            *showing = Some(rx);
            a.shown.store(true, Ordering::SeqCst);
        }
        let presence = self.deps.presence.clone();
        let inner = self.clone();
        let rt = a.rt.clone();
        rt.spawn(async move {
            // One window at a time: a window left in an unknown state by an earlier handoff is
            // hidden first; until that works (or its session closes) this one is not shown.
            // Re-checked after the wait: a handoff that ended (or was completed or cancelled)
            // meanwhile must not show its window when the stuck one heals.
            if !inner.clear_stuck(&a).await || inner.ending(&a) {
                a.shown.store(false, Ordering::SeqCst);
                let _ = tx.send(true);
                return;
            }
            if presence.show(&a.session_id).await.is_err() {
                a.shown.store(false, Ordering::SeqCst);
            }
            let _ = tx.send(true);
        });
    }

    /// This handoff is over or about to be: finished, or completed / cancelled (it only waits
    /// for its hide).
    fn ending(&self, a: &Active) -> bool {
        a.finished.load(Ordering::SeqCst) || a.completed.load(Ordering::SeqCst)
    }

    /// Waits until no other session's window is in an unknown state. False if this handoff
    /// ended, was completed or was cancelled meanwhile (its show is then dropped). Each hide
    /// attempt is bounded, so a hung driver cannot hold the show either.
    async fn clear_stuck(&self, a: &Active) -> bool {
        let attempt = Duration::from_millis(self.deps.poll_ms * 5);
        loop {
            let Some(s) = self.stuck.lock().unwrap().clone() else { return true };
            let done = s == a.session_id
                || !self.alive(&s)
                || matches!(tokio::time::timeout(attempt, self.deps.presence.hide_now(&s)).await, Ok(Ok(())));
            if done {
                self.unstick(&s);
                return true;
            }
            if self.ending(a) {
                return false;
            }
            tokio::select! {
                _ = sleep(Duration::from_millis(self.deps.poll_ms)) => {}
                _ = a.completion.notified() => {}
            }
        }
    }

    fn unstick(&self, session_id: &str) {
        let mut g = self.stuck.lock().unwrap();
        if g.as_deref() == Some(session_id) {
            *g = None;
        }
    }

    // A hide of this handoff's window failed while its session lives. Try `hide_now` a few times
    // within the budget; if the window still cannot be hidden, remember it as stuck (the next
    // handoff's window waits for it) and report the error.
    async fn after_hide_error(&self, a: &Active, deadline: Instant, e: CoreError) -> Result<HandoffResult> {
        for _ in 0..3 {
            let hide = self.deps.presence.hide_now(&a.session_id);
            match self.guard(a, hide, self.call_limit(deadline), false).await {
                Guarded::Ok(()) => return Ok(HandoffResult::Resolved),
                Guarded::Dead => return Ok(HandoffResult::Closed),
                _ if !self.alive(&a.session_id) => return Ok(HandoffResult::Closed),
                _ => {}
            }
            if Instant::now() >= deadline {
                break;
            }
            sleep(Duration::from_millis(self.deps.poll_ms)).await;
        }
        *self.stuck.lock().unwrap() = Some(a.session_id.clone());
        Err(e)
    }

    fn alive(&self, id: &str) -> bool {
        (self.deps.is_alive)(id)
    }

    // Races a dependency call against a per-call timer, session death and (optionally) complete().
    async fn guard<T>(
        &self,
        a: &Active,
        fut: impl Future<Output = Result<T>>,
        limit: Duration,
        abort_on_complete: bool,
    ) -> Guarded<T> {
        let poll = Duration::from_millis(self.deps.poll_ms);
        let dead = async {
            let mut iv = tokio::time::interval_at(Instant::now() + poll, poll);
            loop {
                iv.tick().await;
                if !self.alive(&a.session_id) {
                    return;
                }
            }
        };
        let completed = async {
            if !abort_on_complete {
                return std::future::pending::<()>().await;
            }
            let mut n = pin!(a.completion.notified());
            n.as_mut().enable();
            if a.completed.load(Ordering::SeqCst) {
                return;
            }
            n.await
        };
        tokio::select! {
            biased;
            _ = completed => Guarded::Completed,
            r = fut => match r { Ok(v) => Guarded::Ok(v), Err(e) => Guarded::Error(e) },
            _ = sleep(limit) => Guarded::Timeout,
            _ = dead => Guarded::Dead,
        }
    }

    // One poll interval; complete() wakes it early.
    async fn nap(&self, a: &Active) {
        let n = a.completion.notified();
        tokio::select! {
            _ = sleep(Duration::from_millis(self.deps.poll_ms)) => {}
            _ = n => {}
        }
    }

    // One bounded hide attempt, each call capped by `budget`. `Failed` covers a hung call; a driver
    // error is returned.
    async fn hide_window(&self, a: &Active, budget: Instant) -> Result<Hide> {
        if !a.shown.load(Ordering::SeqCst) {
            return Ok(Hide::Hidden);
        }
        match self.wait_show(a, budget).await {
            Guarded::Dead => return Ok(Hide::Dead),
            Guarded::Timeout => return Ok(Hide::Failed),
            _ => {}
        }
        // An explicit "done" from the person ends deferral; detector-cleared and timeout hides
        // still wait for the person to stop using the window.
        let presence = self.deps.presence.clone();
        let sid = a.session_id.clone();
        let force = a.completed.load(Ordering::SeqCst);
        let hide = async move {
            if force {
                presence.hide_now(&sid).await.map(|_| HideOutcome::Hidden)
            } else {
                presence.hide(&sid).await
            }
        };
        match self.guard(a, hide, self.call_limit(budget), false).await {
            Guarded::Dead => Ok(Hide::Dead),
            Guarded::Timeout | Guarded::Completed => Ok(Hide::Failed),
            Guarded::Error(e) => {
                if !self.alive(&a.session_id) {
                    Ok(Hide::Dead)
                } else {
                    Err(CoreError::Handoff(format!("failed to hide window for {}: {e}", a.session_id)))
                }
            }
            Guarded::Ok(HideOutcome::Hidden) => Ok(Hide::Hidden),
            Guarded::Ok(HideOutcome::Deferred) => Ok(Hide::Deferred),
        }
    }

    // Waits (within `budget`) for a show that is still being applied, so a hide is not
    // overtaken by it.
    async fn wait_show(&self, a: &Active, budget: Instant) -> Guarded<()> {
        let showing = a.showing.lock().unwrap().clone();
        let Some(mut rx) = showing else { return Guarded::Ok(()) };
        let wait = async move {
            let _ = rx.wait_for(|done| *done).await;
            Ok(())
        };
        self.guard(a, wait, self.call_limit(budget), false).await
    }

    // Per-call limit: poll_ms*5, but never past `budget`.
    fn call_limit(&self, budget: Instant) -> Duration {
        let left = budget.saturating_duration_since(Instant::now());
        Duration::from_millis(self.deps.poll_ms * 5).min(left)
    }

    // Best effort, but a deferred hide is retried so the queue is not released with a window shown.
    // The main deadline has already passed here, so hide calls are budgeted by the retry window.
    async fn finish_timeout(&self, a: &Active) -> HandoffResult {
        let until = Instant::now() + Duration::from_millis(self.deps.hide_retry_ms);
        while a.shown.load(Ordering::SeqCst) {
            match self.hide_window(a, until).await {
                Err(_) | Ok(Hide::Hidden) | Ok(Hide::Dead) => break,
                _ => {}
            }
            if Instant::now() >= until {
                break;
            }
            self.nap(a).await;
        }
        // Still deferred after the retry window: hide anyway, so the queue never moves on with
        // this window shown.
        if a.shown.load(Ordering::SeqCst) && self.alive(&a.session_id) {
            let budget = Instant::now() + Duration::from_millis(self.deps.poll_ms * 5);
            if matches!(self.wait_show(a, budget).await, Guarded::Dead) {
                return HandoffResult::Timeout;
            }
            let budget = Instant::now() + Duration::from_millis(self.deps.poll_ms * 5);
            let hide = self.deps.presence.hide_now(&a.session_id);
            let hidden = matches!(self.guard(a, hide, self.call_limit(budget), false).await, Guarded::Ok(()));
            if !hidden && self.alive(&a.session_id) {
                *self.stuck.lock().unwrap() = Some(a.session_id.clone());
            }
        }
        HandoffResult::Timeout
    }

    async fn execute(&self, session_id: String, reason: HandoffReason, mut cancel: watch::Receiver<bool>) -> Result<HandoffResult> {
        let (identity, identity_name) =
            self.deps.identity_of.as_ref().and_then(|f| f(&session_id)).unwrap_or_default();
        let notice = HandoffNotice {
            session_id: session_id.clone(),
            identity,
            identity_name,
            kind: reason.kind,
            host: reason.host.clone(),
            note: reason.note.clone(),
        };
        let a = Arc::new(Active {
            session_id: session_id.clone(),
            notice: notice.clone(),
            finished: AtomicBool::new(false),
            completed: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            shown: AtomicBool::new(false),
            completion: Notify::new(),
            showing: Mutex::new(None),
            rt: tokio::runtime::Handle::current(),
        });
        *self.active.lock().unwrap() = Some(a.clone());
        self.emit(CoreEvent::HandoffStarted { notice: notice.clone() });

        // The agent's side went away: finish like a "done", but report it as cancelled.
        let watcher = {
            let a = a.clone();
            tokio::spawn(async move {
                if cancel.wait_for(|c| *c).await.is_ok() {
                    a.cancelled.store(true, Ordering::SeqCst);
                    a.completed.store(true, Ordering::SeqCst);
                    a.completion.notify_waiters();
                }
            })
        };
        let r = self.handoff_loop(&a, notice, reason.kind).await;
        watcher.abort();
        let r = match r {
            Ok(HandoffResult::Resolved) if a.cancelled.load(Ordering::SeqCst) => Ok(HandoffResult::Cancelled),
            other => other,
        };
        a.finished.store(true, Ordering::SeqCst);
        let (result, error) = match &r {
            Ok(v) => (Some(*v), None),
            Err(e) => (None, Some(e.to_string())),
        };
        self.emit(CoreEvent::HandoffEnded { session_id, result, error });
        r
    }

    async fn handoff_loop(&self, a: &Active, notice: HandoffNotice, kind: HandoffKind) -> Result<HandoffResult> {
        let deadline = Instant::now() + Duration::from_millis(self.deps.timeout_ms);
        // A broken notifier must not wedge the queue; the tray Done item still works.
        let notifier = self.deps.notifier.clone();
        let _ = std::panic::catch_unwind(AssertUnwindSafe(|| notifier.notify(notice)));

        let mut clear_count: u32 = 0;
        loop {
            if !self.alive(&a.session_id) {
                return Ok(HandoffResult::Closed);
            }
            if Instant::now() >= deadline {
                return Ok(self.finish_timeout(a).await);
            }

            let mut cleared = a.completed.load(Ordering::SeqCst);
            // Manual and posting handoffs end when the person says so; the page cannot tell.
            if !cleared && !matches!(kind, HandoffKind::Manual | HandoffKind::Posting) {
                let probe = (self.deps.probe)(a.session_id.clone());
                let r = self.guard(a, probe, self.call_limit(deadline), true).await;
                if matches!(r, Guarded::Dead) || !self.alive(&a.session_id) {
                    return Ok(HandoffResult::Closed);
                }
                match r {
                    Guarded::Completed => cleared = true,
                    Guarded::Ok(None) => clear_count += 1,
                    _ => clear_count = 0,
                }
                cleared = cleared || clear_count >= self.deps.clear_polls;
            }

            if cleared {
                match self.hide_window(a, deadline).await {
                    Ok(Hide::Dead) => return Ok(HandoffResult::Closed),
                    Ok(Hide::Hidden) => return Ok(HandoffResult::Resolved),
                    // deferred or hung: retry on the next poll
                    Ok(Hide::Deferred | Hide::Failed) => {}
                    // The kernel refused the hide while the session lives: the queue must not
                    // move on with this window shown.
                    Err(e) => return self.after_hide_error(a, deadline, e).await,
                }
            }

            if Instant::now() >= deadline {
                return Ok(self.finish_timeout(a).await);
            }
            self.nap(a).await;
        }
    }
}
