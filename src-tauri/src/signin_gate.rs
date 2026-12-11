//! Sign-in happens when a browser has to start, not at launch. A browser needs a license token,
//! and that needs a signed-in account. Whoever is about to start a browser while nobody is
//! signed in waits here: the person (Open on an identity) or an agent (MCP `open_profile`,
//! which chat runs use too). One prompt is shown however many are waiting; one sign-in lets all
//! of them go on, one dismissal fails all of them. Each waiter has its own time limit. When the
//! last waiter leaves (its request went away or timed out) the prompt ends.
//!
//! Whether someone is signed in is not kept here: the gate asks `check` (the shell passes
//! "the license is armed"), so it can never disagree with the license after a sign-in and a
//! sign-out race.
//!
//! Plain Tokio, no Tauri: the shell turns `on_change` into the sign-in sheet and the toast.

use serde::Serialize;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

/// Same budget as a handoff.
pub const SIGN_IN_WAIT: Duration = Duration::from_secs(600);

/// Who waits for the sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waiter {
    Person,
    Agent,
}

/// The prompt being shown: `Agent` while any agent waits (it gets a toast like a handoff),
/// `Person` while only the person waits (the sheet in the main window is enough).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Prompt {
    Person,
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitError {
    /// The person closed the sign-in prompt.
    Dismissed,
    TimedOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    SignedIn,
    Dismissed,
}

struct Round {
    id: u64,
    tx: watch::Sender<Option<Outcome>>,
    agents: usize,
    people: usize,
}

impl Round {
    /// What the UI shows: the prompt kind and whether the person is among the waiters.
    fn view(&self) -> (Option<Prompt>, bool) {
        (self.prompt(), self.people > 0)
    }

    fn prompt(&self) -> Option<Prompt> {
        if self.agents > 0 {
            Some(Prompt::Agent)
        } else if self.people > 0 {
            Some(Prompt::Person)
        } else {
            None
        }
    }
}

#[derive(Default)]
struct State {
    round: Option<Round>,
    next_id: u64,
}

pub type OnChange = Arc<dyn Fn(Option<Prompt>) + Send + Sync>;
pub type SignedInCheck = Arc<dyn Fn() -> bool + Send + Sync>;

pub struct SignInGate {
    state: Mutex<State>,
    on_change: Mutex<Option<OnChange>>,
    signed_in: SignedInCheck,
}

impl Default for SignInGate {
    fn default() -> Self {
        Self::new()
    }
}

/// Leaves the round when a wait ends, however it ends (also when its future is dropped).
struct Leave<'a> {
    gate: &'a SignInGate,
    round: u64,
    who: Waiter,
}

impl Drop for Leave<'_> {
    fn drop(&mut self) {
        self.gate.leave(self.round, self.who);
    }
}

impl SignInGate {
    /// Never signed in by itself; only `signed_in()` lets waiters go (tests).
    pub fn new() -> Self {
        Self::with_check(Arc::new(|| false))
    }

    /// `signed_in` says whether a browser could start now; a wait returns at once when it does.
    pub fn with_check(signed_in: SignedInCheck) -> Self {
        Self { state: Mutex::new(State::default()), on_change: Mutex::new(None), signed_in }
    }

    /// Called (outside any lock) whenever the prompt starts, ends or changes kind, and when the
    /// person starts or stops being among the waiters.
    pub fn set_on_change(&self, f: OnChange) {
        *self.on_change.lock().unwrap() = Some(f);
    }

    fn changed(&self, p: Option<Prompt>) {
        let f = self.on_change.lock().unwrap().clone();
        if let Some(f) = f {
            f(p);
        }
    }

    pub fn prompt(&self) -> Option<Prompt> {
        self.state.lock().unwrap().round.as_ref().and_then(Round::prompt)
    }

    /// The person waits (their own Open), possibly next to agents: the sheet must come up even
    /// when the prompt is an agent's.
    pub fn person_waiting(&self) -> bool {
        self.state.lock().unwrap().round.as_ref().is_some_and(|r| r.people > 0)
    }

    /// Waits until the person signs in. Returns at once when someone is signed in already.
    pub async fn wait(&self, who: Waiter, limit: Duration) -> Result<(), WaitError> {
        let (mut rx, round, before, after) = {
            let mut st = self.state.lock().unwrap();
            // checked under the lock: a sign-in arms the license before it calls `signed_in`,
            // so it is either seen here or it resolves the round this waiter joins
            if (self.signed_in)() {
                return Ok(());
            }
            if st.round.is_none() {
                let id = st.next_id;
                st.next_id += 1;
                st.round = Some(Round { id, tx: watch::channel(None).0, agents: 0, people: 0 });
            }
            let r = st.round.as_mut().expect("round");
            let before = r.view();
            match who {
                Waiter::Agent => r.agents += 1,
                Waiter::Person => r.people += 1,
            }
            (r.tx.subscribe(), r.id, before, r.view())
        };
        let _leave = Leave { gate: self, round, who };
        if before != after {
            self.changed(after.0);
        }
        let outcome = tokio::time::timeout(limit, async { rx.wait_for(Option::is_some).await.ok().and_then(|v| *v) }).await;
        match outcome {
            Ok(Some(Outcome::SignedIn)) => Ok(()),
            Ok(_) => Err(WaitError::Dismissed),
            Err(_) => Err(WaitError::TimedOut),
        }
    }

    fn leave(&self, round: u64, who: Waiter) {
        let change = {
            let mut st = self.state.lock().unwrap();
            let Some(r) = st.round.as_mut().filter(|r| r.id == round) else { return };
            let before = r.view();
            match who {
                Waiter::Agent => r.agents = r.agents.saturating_sub(1),
                Waiter::Person => r.people = r.people.saturating_sub(1),
            }
            let after = r.view();
            if after.0.is_none() {
                st.round = None;
            }
            (before != after).then_some(after.0)
        };
        if let Some(p) = change {
            self.changed(p);
        }
    }

    fn resolve(&self, outcome: Outcome) {
        let ended = self.state.lock().unwrap().round.take();
        if let Some(r) = ended {
            r.tx.send_replace(Some(outcome));
            self.changed(None);
        }
    }

    /// Someone signed in (or a stored sign-in was restored), after the license was armed:
    /// every waiter goes on.
    pub fn signed_in(&self) {
        self.resolve(Outcome::SignedIn);
    }

    /// The person closed the sign-in prompt: every waiter fails.
    pub fn dismiss(&self) {
        self.resolve(Outcome::Dismissed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recording(gate: &SignInGate) -> Arc<Mutex<Vec<Option<Prompt>>>> {
        let seen = Arc::new(Mutex::new(vec![]));
        let s = seen.clone();
        gate.set_on_change(Arc::new(move |p| s.lock().unwrap().push(p)));
        seen
    }

    async fn settle() {
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    use std::sync::atomic::{AtomicBool, Ordering};

    fn checked() -> (Arc<SignInGate>, Arc<AtomicBool>) {
        let flag = Arc::new(AtomicBool::new(false));
        let f = flag.clone();
        (Arc::new(SignInGate::with_check(Arc::new(move || f.load(Ordering::SeqCst)))), flag)
    }

    #[tokio::test]
    async fn returns_at_once_when_signed_in() {
        let (gate, flag) = checked();
        let seen = recording(&gate);
        flag.store(true, Ordering::SeqCst);
        assert_eq!(gate.wait(Waiter::Agent, Duration::from_millis(10)).await, Ok(()));
        assert!(seen.lock().unwrap().is_empty(), "no prompt");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn one_prompt_for_many_waiters_and_one_sign_in_lets_all_go_on() {
        let gate = Arc::new(SignInGate::new());
        let seen = recording(&gate);
        let mut tasks = vec![];
        for _ in 0..3 {
            let g = gate.clone();
            tasks.push(tokio::spawn(async move { g.wait(Waiter::Agent, SIGN_IN_WAIT).await }));
        }
        settle().await;
        assert_eq!(gate.prompt(), Some(Prompt::Agent));
        assert_eq!(*seen.lock().unwrap(), vec![Some(Prompt::Agent)], "one prompt");
        gate.signed_in();
        for t in tasks {
            assert_eq!(t.await.unwrap(), Ok(()));
        }
        assert_eq!(gate.prompt(), None);
        assert_eq!(*seen.lock().unwrap(), vec![Some(Prompt::Agent), None]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dismissing_fails_every_waiter() {
        let gate = Arc::new(SignInGate::new());
        let (a, b) = (gate.clone(), gate.clone());
        let t1 = tokio::spawn(async move { a.wait(Waiter::Agent, SIGN_IN_WAIT).await });
        let t2 = tokio::spawn(async move { b.wait(Waiter::Person, SIGN_IN_WAIT).await });
        settle().await;
        gate.dismiss();
        assert_eq!(t1.await.unwrap(), Err(WaitError::Dismissed));
        assert_eq!(t2.await.unwrap(), Err(WaitError::Dismissed));
        assert_eq!(gate.prompt(), None);
    }

    #[tokio::test]
    async fn a_wait_times_out_and_the_prompt_ends_with_the_last_waiter() {
        let gate = SignInGate::new();
        let seen = recording(&gate);
        assert_eq!(gate.wait(Waiter::Agent, Duration::from_millis(40)).await, Err(WaitError::TimedOut));
        assert_eq!(gate.prompt(), None);
        assert_eq!(*seen.lock().unwrap(), vec![Some(Prompt::Agent), None]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn each_waiter_has_its_own_time_limit() {
        let gate = Arc::new(SignInGate::new());
        let (a, b) = (gate.clone(), gate.clone());
        let short = tokio::spawn(async move { a.wait(Waiter::Agent, Duration::from_millis(40)).await });
        let long = tokio::spawn(async move { b.wait(Waiter::Agent, SIGN_IN_WAIT).await });
        assert_eq!(short.await.unwrap(), Err(WaitError::TimedOut));
        assert_eq!(gate.prompt(), Some(Prompt::Agent), "the other one still waits");
        gate.signed_in();
        assert_eq!(long.await.unwrap(), Ok(()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_waiter_that_goes_away_leaves_and_the_prompt_follows_who_is_left() {
        let gate = Arc::new(SignInGate::new());
        let seen = recording(&gate);
        let p = gate.clone();
        let person = tokio::spawn(async move { p.wait(Waiter::Person, SIGN_IN_WAIT).await });
        settle().await;
        assert_eq!(gate.prompt(), Some(Prompt::Person));
        let a = gate.clone();
        let agent = tokio::spawn(async move { a.wait(Waiter::Agent, SIGN_IN_WAIT).await });
        settle().await;
        assert_eq!(gate.prompt(), Some(Prompt::Agent));
        // the agent's request went away (its future is dropped)
        agent.abort();
        let _ = agent.await;
        assert_eq!(gate.prompt(), Some(Prompt::Person));
        person.abort();
        let _ = person.await;
        assert_eq!(gate.prompt(), None);
        assert_eq!(*seen.lock().unwrap(), vec![Some(Prompt::Person), Some(Prompt::Agent), Some(Prompt::Person), None]);
        assert!(!gate.person_waiting());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_person_joining_an_agents_prompt_is_announced() {
        let gate = Arc::new(SignInGate::new());
        let seen = recording(&gate);
        let a = gate.clone();
        let agent = tokio::spawn(async move { a.wait(Waiter::Agent, SIGN_IN_WAIT).await });
        settle().await;
        assert!(!gate.person_waiting());
        let p = gate.clone();
        let person = tokio::spawn(async move { p.wait(Waiter::Person, SIGN_IN_WAIT).await });
        settle().await;
        assert_eq!(gate.prompt(), Some(Prompt::Agent));
        assert!(gate.person_waiting());
        // the prompt kind stays Agent, but the person joining is still reported
        assert_eq!(*seen.lock().unwrap(), vec![Some(Prompt::Agent), Some(Prompt::Agent)]);
        person.abort();
        let _ = person.await;
        assert!(!gate.person_waiting());
        assert_eq!(seen.lock().unwrap().len(), 3);
        gate.signed_in();
        assert_eq!(agent.await.unwrap(), Ok(()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn after_signing_out_the_next_start_asks_again() {
        let (gate, flag) = checked();
        flag.store(true, Ordering::SeqCst);
        assert_eq!(gate.wait(Waiter::Person, SIGN_IN_WAIT).await, Ok(()));
        flag.store(false, Ordering::SeqCst);
        let g = gate.clone();
        let t = tokio::spawn(async move { g.wait(Waiter::Person, SIGN_IN_WAIT).await });
        settle().await;
        assert_eq!(gate.prompt(), Some(Prompt::Person));
        gate.signed_in();
        assert_eq!(t.await.unwrap(), Ok(()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_round_after_a_dismissal_is_independent() {
        let gate = Arc::new(SignInGate::new());
        let g = gate.clone();
        let first = tokio::spawn(async move { g.wait(Waiter::Agent, SIGN_IN_WAIT).await });
        settle().await;
        gate.dismiss();
        assert_eq!(first.await.unwrap(), Err(WaitError::Dismissed));
        let g = gate.clone();
        let second = tokio::spawn(async move { g.wait(Waiter::Agent, SIGN_IN_WAIT).await });
        settle().await;
        assert_eq!(gate.prompt(), Some(Prompt::Agent));
        gate.signed_in();
        assert_eq!(second.await.unwrap(), Ok(()));
    }
}
