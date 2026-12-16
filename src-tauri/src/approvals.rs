//! Permission requests from runs (the MCP `permission_prompt` tool). A conversation run shows a
//! card in the conversation and waits for the person; a task run (one with an observer) is
//! answered by its observer instead.

use crate::chat::RunObserver;
use crate::shell::Shell;
use async_trait::async_trait;
use burrowser_agents::ChatEvent;
use burrowser_core::mcp::{McpApprovals, PermissionAnswer, PermissionRequest};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use tokio::sync::oneshot;

/// What the agent is told when the run is unknown or already over.
// i18n-ignore: told to the agent
pub const NO_RUN: &str = "This run is over, so Burrowser can't ask the person.";

/// What `Approvals` needs from the app: which run a key belongs to, and how to tell the UI.
pub trait ApprovalHost: Send + Sync {
    /// The run id of a run that is still going, by its run key.
    fn run_id(&self, run_key: &str) -> Option<String>;
    /// Sends a conversation event of the run to the UI.
    fn emit(&self, run_id: &str, ev: &ChatEvent);
    /// The number of pending requests changed (sidebar and tray "needs you").
    fn changed(&self);
    /// A system notification for a new request.
    fn notify(&self, run_id: &str, req: &PermissionRequest);
}

#[derive(Default)]
struct Book {
    /// request id -> run id and the waiting `ask`
    pending: HashMap<String, (String, oneshot::Sender<PermissionAnswer>)>,
    /// run id -> observer, for runs watched from outside the UI (tasks)
    observers: HashMap<String, Arc<dyn RunObserver>>,
    /// Runs that were stopped or ended: what they ask later is declined at once.
    ended: HashSet<String>,
    /// run id -> requests the person already allowed; each is allowed once, without asking.
    pre: HashMap<String, Vec<PermissionRequest>>,
}

#[derive(Default)]
pub struct Approvals {
    host: OnceLock<Arc<dyn ApprovalHost>>,
    book: Mutex<Book>,
}

/// What the agent is told when a request was not allowed, by reason.
pub fn deny_message(reason: &str) -> String {
    match reason {
        "declined" => "The person declined this.", // i18n-ignore: told to the agent
        "stopped" => "The person stopped this run.", // i18n-ignore: told to the agent
        "closed" => "Burrowser is closing.",         // i18n-ignore: told to the agent
        _ => "The person did not allow this.",       // i18n-ignore: told to the agent
    }
    .into()
}

fn deny(reason: &str) -> PermissionAnswer {
    PermissionAnswer::Deny { message: deny_message(reason) }
}

fn answered(id: &str, allowed: bool, reason: Option<&str>) -> ChatEvent {
    ChatEvent::PermissionAnswered { id: id.into(), allowed, reason: reason.map(str::to_string) }
}

impl Approvals {
    pub fn new() -> Self {
        Self::default()
    }

    /// Set once, when the shell exists (the core, and with it this, is made before the shell).
    pub fn set_host(&self, host: Arc<dyn ApprovalHost>) {
        let _ = self.host.set(host);
    }

    /// The run is watched by `observer`: its requests go there instead of to a card.
    pub fn observe(&self, run_id: &str, observer: Arc<dyn RunObserver>) {
        self.book.lock().unwrap().observers.insert(run_id.to_string(), observer);
    }

    /// The person already allowed `req` (a run that stopped on it is resumed): the run's next
    /// request for the same tool with exactly the same input is allowed once, without a card.
    /// Ignored for a run that already ended.
    pub fn pre_approve(&self, run_id: &str, req: PermissionRequest) {
        let mut b = self.book.lock().unwrap();
        if !b.ended.contains(run_id) {
            b.pre.entry(run_id.to_string()).or_default().push(req);
        }
    }

    /// Takes the pre-approval that matches `req`, if there is one.
    fn take_pre_approved(&self, run_id: &str, req: &PermissionRequest) -> bool {
        let mut b = self.book.lock().unwrap();
        let Some(list) = b.pre.get_mut(run_id) else { return false };
        let Some(i) = list.iter().position(|p| p.tool == req.tool && p.input == req.input) else { return false };
        list.remove(i);
        if list.is_empty() {
            b.pre.remove(run_id);
        }
        true
    }

    /// Requests waiting for the person.
    pub fn pending_count(&self) -> usize {
        self.book.lock().unwrap().pending.len()
    }

    /// The person answered a card. False when the request is no longer pending.
    pub fn answer(&self, request_id: &str, allow: bool) -> bool {
        let Some((run_id, tx)) = self.book.lock().unwrap().pending.remove(request_id) else { return false };
        let reason = (!allow).then_some("declined");
        let _ = tx.send(if allow { PermissionAnswer::Allow } else { deny("declined") });
        if let Some(host) = self.host.get() {
            host.emit(&run_id, &answered(request_id, allow, reason));
            host.changed();
        }
        true
    }

    /// The run is over (stopped, ended, Burrowser quitting): declines what it has pending with
    /// `reason` ("stopped", "closed") and what it asks from now on.
    pub fn deny_run(&self, run_id: &str, reason: &str) {
        let gone: Vec<(String, oneshot::Sender<PermissionAnswer>)> = {
            let mut b = self.book.lock().unwrap();
            b.ended.insert(run_id.to_string());
            b.observers.remove(run_id);
            b.pre.remove(run_id);
            let ids: Vec<String> = b.pending.iter().filter(|(_, (r, _))| r == run_id).map(|(id, _)| id.clone()).collect();
            ids.into_iter().filter_map(|id| b.pending.remove(&id).map(|(_, tx)| (id, tx))).collect()
        };
        if gone.is_empty() {
            return;
        }
        let host = self.host.get();
        for (id, tx) in gone {
            let _ = tx.send(deny(reason));
            if let Some(h) = host {
                h.emit(run_id, &answered(&id, false, Some(reason)));
            }
        }
        if let Some(h) = host {
            h.changed();
        }
    }

    /// Declines every pending request of every run.
    pub fn deny_all(&self, reason: &str) {
        let runs: HashSet<String> = self.book.lock().unwrap().pending.values().map(|(r, _)| r.clone()).collect();
        for r in runs {
            self.deny_run(&r, reason);
        }
    }
}

/// Removes a request that is still pending when its `ask` goes away (the MCP request was
/// cancelled or the agent disconnected), so no card is left waiting.
struct PendingGuard<'a> {
    approvals: &'a Approvals,
    id: String,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        let gone = self.approvals.book.lock().unwrap().pending.remove(&self.id);
        if let (Some((run_id, _)), Some(host)) = (gone, self.approvals.host.get()) {
            host.emit(&run_id, &answered(&self.id, false, Some("cancelled")));
            host.changed();
        }
    }
}

#[async_trait]
impl McpApprovals for Approvals {
    async fn ask(&self, run_key: &str, req: PermissionRequest) -> PermissionAnswer {
        let no_run = || PermissionAnswer::Deny { message: NO_RUN.into() };
        let Some(host) = self.host.get().cloned() else { return no_run() };
        let Some(run_id) = host.run_id(run_key) else { return no_run() };
        if self.take_pre_approved(&run_id, &req) {
            return PermissionAnswer::Allow;
        }
        let observer = self.book.lock().unwrap().observers.get(&run_id).cloned();
        if let Some(o) = observer {
            return o.permission(&run_id, req);
        }
        let (tx, rx) = oneshot::channel();
        {
            let mut b = self.book.lock().unwrap();
            if b.ended.contains(&run_id) {
                return no_run();
            }
            if b.pending.contains_key(&req.id) {
                // i18n-ignore: told to the agent
                return PermissionAnswer::Deny { message: "This request is already waiting for the person.".into() };
            }
            b.pending.insert(req.id.clone(), (run_id.clone(), tx));
        }
        let _guard = PendingGuard { approvals: self, id: req.id.clone() };
        host.emit(&run_id, &ChatEvent::Permission { id: req.id.clone(), tool: req.tool.clone(), input: req.input.clone() });
        host.changed();
        host.notify(&run_id, &req);
        // a sender dropped without an answer never happens; decline rather than hang
        rx.await.unwrap_or_else(|_| deny("cancelled"))
    }
}

/// The app's side of `Approvals`. Weak: the shell owns the approvals.
pub struct ShellHost(pub Weak<Shell>);

impl ApprovalHost for ShellHost {
    fn run_id(&self, run_key: &str) -> Option<String> {
        let shell = self.0.upgrade()?;
        let id = shell.run_keys.lock().unwrap().get(run_key).cloned()?;
        let going = shell.runs.lock().unwrap().contains_key(&id);
        going.then_some(id)
    }

    fn emit(&self, run_id: &str, ev: &ChatEvent) {
        if let Some(shell) = self.0.upgrade() {
            crate::chat::emit_chat(&shell.app, run_id, ev);
        }
    }

    fn changed(&self) {
        if let Some(shell) = self.0.upgrade() {
            shell.broadcast();
        }
    }

    fn notify(&self, run_id: &str, req: &PermissionRequest) {
        let Some(shell) = self.0.upgrade() else { return };
        let agent = shell.agents.lock().unwrap().get(run_id).map(|r| r.agent.clone()).unwrap_or_else(|| crate::i18n::tr("handoffCard.yourAgent", &[]));
        let (title, body) = notice(crate::i18n::lang(), &agent, &req.tool);
        use tauri_plugin_notification::NotificationExt;
        if let Err(e) = shell.app.notification().builder().title(title).body(body).show() {
            log::warn!("could not show the permission notification: {e}");
        }
    }
}

/// The notification for a new request: title and body.
pub fn notice(lang: &str, agent: &str, tool: &str) -> (String, String) {
    let key = match tool {
        "Bash" | "PowerShell" => "notify.permission.run",
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => "notify.permission.change",
        "Read" | "Glob" | "Grep" | "LS" => "notify.permission.read",
        _ => "notify.permission.use",
    };
    let vars = [("agent", agent), ("tool", tool)];
    (crate::i18n::tr_in(lang, "notify.permission.title", &vars), crate::i18n::tr_in(lang, key, &vars))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    #[derive(Default)]
    struct FakeHost {
        runs: HashMap<String, String>,
        events: Mutex<Vec<(String, ChatEvent)>>,
        changed: Mutex<usize>,
        notified: Mutex<Vec<(String, String)>>,
        /// Read back like `Shell::broadcast` does, so a lock held across a host call deadlocks.
        approvals: OnceLock<Weak<Approvals>>,
    }

    impl FakeHost {
        fn with_runs(runs: &[(&str, &str)]) -> Arc<Self> {
            Arc::new(Self { runs: runs.iter().map(|(k, r)| (k.to_string(), r.to_string())).collect(), ..Default::default() })
        }
        fn events(&self) -> Vec<(String, ChatEvent)> {
            self.events.lock().unwrap().clone()
        }
        fn answered(&self) -> Vec<(String, ChatEvent)> {
            self.events().into_iter().filter(|(_, e)| matches!(e, ChatEvent::PermissionAnswered { .. })).collect()
        }
    }

    impl ApprovalHost for FakeHost {
        fn run_id(&self, run_key: &str) -> Option<String> {
            self.runs.get(run_key).cloned()
        }
        fn emit(&self, run_id: &str, ev: &ChatEvent) {
            self.events.lock().unwrap().push((run_id.to_string(), ev.clone()));
        }
        fn changed(&self) {
            if let Some(a) = self.approvals.get().and_then(Weak::upgrade) {
                a.pending_count();
            }
            *self.changed.lock().unwrap() += 1;
        }
        fn notify(&self, run_id: &str, req: &PermissionRequest) {
            self.notified.lock().unwrap().push((run_id.to_string(), req.id.clone()));
        }
    }

    fn setup(runs: &[(&str, &str)]) -> (Arc<Approvals>, Arc<FakeHost>) {
        let host = FakeHost::with_runs(runs);
        let a = Arc::new(Approvals::new());
        let _ = host.approvals.set(Arc::downgrade(&a));
        a.set_host(host.clone());
        (a, host)
    }

    fn req(id: &str) -> PermissionRequest {
        PermissionRequest { id: id.into(), tool: "Bash".into(), input: json!({ "command": "ls ~/Documents" }) }
    }

    fn asking(a: &Arc<Approvals>, key: &str, id: &str) -> tokio::task::JoinHandle<PermissionAnswer> {
        let (a, key, r) = (a.clone(), key.to_string(), req(id));
        tokio::spawn(async move { a.ask(&key, r).await })
    }

    async fn until(cond: impl Fn() -> bool) {
        for _ in 0..200 {
            if cond() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("timed out");
    }

    #[tokio::test]
    async fn ask_emits_a_card_and_waits_for_the_answer() {
        let (a, host) = setup(&[("k1", "r1")]);
        let t = asking(&a, "k1", "t1");
        until(|| a.pending_count() == 1).await;
        let ev = host.events();
        assert_eq!(ev, [("r1".to_string(), ChatEvent::Permission { id: "t1".into(), tool: "Bash".into(), input: json!({ "command": "ls ~/Documents" }) })]);
        assert_eq!(*host.notified.lock().unwrap(), [("r1".to_string(), "t1".to_string())]);
        assert!(*host.changed.lock().unwrap() >= 1);
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!t.is_finished(), "waits for the person");
        assert!(a.answer("t1", true));
        assert_eq!(t.await.unwrap(), PermissionAnswer::Allow);
        assert_eq!(a.pending_count(), 0);
        assert_eq!(host.answered(), [("r1".to_string(), ChatEvent::PermissionAnswered { id: "t1".into(), allowed: true, reason: None })]);
    }

    #[tokio::test]
    async fn allow_and_deny_reach_the_agent() {
        let (a, host) = setup(&[("k1", "r1")]);
        let yes = asking(&a, "k1", "t1");
        let no = asking(&a, "k1", "t2");
        until(|| a.pending_count() == 2).await;
        assert!(a.answer("t2", false));
        assert!(a.answer("t1", true));
        assert_eq!(yes.await.unwrap(), PermissionAnswer::Allow);
        assert_eq!(no.await.unwrap(), PermissionAnswer::Deny { message: "The person declined this.".into() });
        let answered = host.answered();
        assert!(answered.contains(&("r1".into(), ChatEvent::PermissionAnswered { id: "t2".into(), allowed: false, reason: Some("declined".into()) })));
        assert!(answered.contains(&("r1".into(), ChatEvent::PermissionAnswered { id: "t1".into(), allowed: true, reason: None })));
    }

    #[tokio::test]
    async fn stopping_the_run_declines_what_is_pending() {
        let (a, host) = setup(&[("k1", "r1"), ("k2", "r2")]);
        let one = asking(&a, "k1", "t1");
        let two = asking(&a, "k1", "t2");
        let other = asking(&a, "k2", "t3");
        until(|| a.pending_count() == 3).await;
        a.deny_run("r1", "stopped");
        let stopped = PermissionAnswer::Deny { message: "The person stopped this run.".into() };
        assert_eq!(one.await.unwrap(), stopped);
        assert_eq!(two.await.unwrap(), stopped);
        for id in ["t1", "t2"] {
            assert!(host.answered().contains(&("r1".into(), ChatEvent::PermissionAnswered { id: id.into(), allowed: false, reason: Some("stopped".into()) })));
        }
        // the other run still waits
        assert_eq!(a.pending_count(), 1);
        assert!(!other.is_finished());
        // what the stopped run asks later is declined at once, without a card
        let n = host.events().len();
        let late = tokio::time::timeout(Duration::from_secs(1), a.ask("k1", req("t4"))).await.unwrap();
        assert!(matches!(late, PermissionAnswer::Deny { .. }));
        assert_eq!(host.events().len(), n);
        a.deny_all("closed");
        assert_eq!(other.await.unwrap(), PermissionAnswer::Deny { message: "Burrowser is closing.".into() });
        assert!(host.answered().contains(&("r2".into(), ChatEvent::PermissionAnswered { id: "t3".into(), allowed: false, reason: Some("closed".into()) })));
    }

    #[tokio::test]
    async fn an_unknown_run_key_is_declined_at_once() {
        let (a, host) = setup(&[("k1", "r1")]);
        let r = tokio::time::timeout(Duration::from_secs(1), a.ask("nope", req("t1"))).await.unwrap();
        assert_eq!(r, PermissionAnswer::Deny { message: NO_RUN.into() });
        assert!(host.events().is_empty());
        assert!(host.notified.lock().unwrap().is_empty());
        // before the shell is there, nobody can be asked either
        let bare = Approvals::new();
        let r = tokio::time::timeout(Duration::from_secs(1), bare.ask("k1", req("t1"))).await.unwrap();
        assert_eq!(r, PermissionAnswer::Deny { message: NO_RUN.into() });
    }

    #[tokio::test]
    async fn answering_twice_is_ignored() {
        let (a, host) = setup(&[("k1", "r1")]);
        let t = asking(&a, "k1", "t1");
        until(|| a.pending_count() == 1).await;
        assert!(a.answer("t1", false));
        assert!(!a.answer("t1", true));
        assert!(!a.answer("never", true));
        assert!(matches!(t.await.unwrap(), PermissionAnswer::Deny { .. }));
        assert_eq!(host.answered().len(), 1);
    }

    #[tokio::test]
    async fn a_dropped_ask_leaves_no_card() {
        // the MCP request was cancelled or the agent went away: the `ask` future is dropped
        let (a, host) = setup(&[("k1", "r1")]);
        let t = asking(&a, "k1", "t1");
        until(|| a.pending_count() == 1).await;
        let changed = *host.changed.lock().unwrap();
        t.abort();
        until(|| a.pending_count() == 0).await;
        assert_eq!(host.answered(), [("r1".to_string(), ChatEvent::PermissionAnswered { id: "t1".into(), allowed: false, reason: Some("cancelled".into()) })]);
        assert!(*host.changed.lock().unwrap() > changed);
        assert!(!a.answer("t1", true));
    }

    #[tokio::test]
    async fn the_same_request_id_twice_does_not_replace_the_first() {
        let (a, _host) = setup(&[("k1", "r1")]);
        let first = asking(&a, "k1", "t1");
        until(|| a.pending_count() == 1).await;
        let again = tokio::time::timeout(Duration::from_secs(1), a.ask("k1", req("t1"))).await.unwrap();
        assert!(matches!(again, PermissionAnswer::Deny { .. }));
        assert_eq!(a.pending_count(), 1);
        assert!(a.answer("t1", true));
        assert_eq!(first.await.unwrap(), PermissionAnswer::Allow);
    }

    struct Allows;
    impl RunObserver for Allows {
        fn event(&self, _: &str, _: &ChatEvent) {}
        fn opened(&self, _: &str, _: &str) {}
        fn ended(&self, _: &str) {}
        fn permission(&self, run_id: &str, req: PermissionRequest) -> PermissionAnswer {
            PermissionAnswer::Deny { message: format!("{run_id} {}", req.id) }
        }
    }

    struct Silent;
    impl RunObserver for Silent {
        fn event(&self, _: &str, _: &ChatEvent) {}
        fn opened(&self, _: &str, _: &str) {}
        fn ended(&self, _: &str) {}
    }

    #[tokio::test]
    async fn a_task_run_asks_its_observer_not_the_person() {
        let (a, host) = setup(&[("k1", "r1"), ("k2", "r2")]);
        a.observe("r1", Arc::new(Allows));
        assert_eq!(a.ask("k1", req("t1")).await, PermissionAnswer::Deny { message: "r1 t1".into() });
        a.observe("r2", Arc::new(Silent));
        assert_eq!(a.ask("k2", req("t2")).await, PermissionAnswer::Deny { message: "The person was not there to allow this.".into() });
        assert!(host.events().is_empty());
        assert!(host.notified.lock().unwrap().is_empty());
        assert_eq!(a.pending_count(), 0);
    }

    #[tokio::test]
    async fn a_pre_approved_request_is_allowed_once_without_a_card() {
        let (a, host) = setup(&[("k1", "r1"), ("k2", "r2")]);
        a.pre_approve("r1", req("t0"));
        // another run does not get it
        let other = asking(&a, "k2", "t1");
        until(|| a.pending_count() == 1).await;
        // a new tool_use id, the same tool and input: allowed at once
        assert_eq!(a.ask("k1", req("t2")).await, PermissionAnswer::Allow);
        assert!(host.events().iter().all(|(r, _)| r == "r2"));
        assert!(host.notified.lock().unwrap().iter().all(|(r, _)| r == "r2"));
        // only once
        let again = asking(&a, "k1", "t3");
        until(|| a.pending_count() == 2).await;
        a.deny_all("closed");
        assert!(matches!(again.await.unwrap(), PermissionAnswer::Deny { .. }));
        assert!(matches!(other.await.unwrap(), PermissionAnswer::Deny { .. }));
    }

    #[tokio::test]
    async fn pre_approvals_go_when_the_run_ends() {
        let (a, _host) = setup(&[("k1", "r1")]);
        a.pre_approve("r1", req("t0"));
        a.deny_run("r1", "stopped");
        assert_eq!(a.ask("k1", req("t1")).await, PermissionAnswer::Deny { message: NO_RUN.into() });
        // and an ended run takes none
        a.pre_approve("r1", req("t0"));
        assert!(a.book.lock().unwrap().pre.is_empty());
    }

    #[test]
    fn the_notification_says_what_the_agent_wants() {
        assert_eq!(notice("en", "Claude Code", "Bash"), ("Claude Code needs you".into(), "Claude Code wants to run a command. Allow or decline it in Burrowser.".into()));
        assert_eq!(notice("en", "Claude Code", "Edit").1, "Claude Code wants to change a file. Allow or decline it in Burrowser.");
        assert_eq!(notice("en", "Claude Code", "Read").1, "Claude Code wants to read a file. Allow or decline it in Burrowser.");
        assert_eq!(notice("en", "Codex", "mcp__x__y").1, "Codex wants to use mcp__x__y. Allow or decline it in Burrowser.");
    }
}
