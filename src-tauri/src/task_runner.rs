//! Runs scheduled tasks: decides what is due, keeps one task run going at a time (queueing the
//! rest), starts each as a conversation run in a hidden browser and writes how it ended.

use crate::i18n::tr;
use crate::chat::{resolve_scope, ChatScope, RunObserver};
use crate::core_api::{CoreEvent, HandoffNotice, IdentityInfo, OpenedBy};
use crate::schedule::{due_now, Due, Schedule};
use crate::shell::{CmdError, Shell};
use crate::task_outcome::OutcomeFolder;
use crate::tasks::{RunOutcome, RunRecord, RunTrigger, Task, TaskStore, MAX_RUNS_KEPT, STALE_RUNNING_REASON};
use burrowser_agents::{AgentId, ChatEvent};
use burrowser_core::mcp::{PermissionAnswer, PermissionRequest};
use chrono::{DateTime, Local, TimeZone};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use tauri::Emitter;

/// A queued task that has not started this long after it was queued is given up.
pub const BUSY_LIMIT: chrono::Duration = chrono::Duration::minutes(30);

/// Put in front of every task's own instruction.
// i18n-ignore: told to the agent
pub const TASK_PREAMBLE: &str = "This is a scheduled task from Burrowser. The person may not be at the computer.\n\
Do not pay for anything and do not post, send or publish anything; if a step needs that, or a sign-in, captcha or confirmation, call request_human and stop when it times out.\n\
Close the profiles you opened when you are done.\n\
End with a short summary for the person: what you did and what they should look at.";

/// The instruction for a run that continues one that needed the person.
// i18n-ignore: told to the agent
pub const CONTINUE_PROMPT: &str =
    "I took care of it in the browser. Continue the task from where you stopped, then end with a short summary.";

/// Sent with `{ taskId }` whenever a task or one of its records changes.
pub const EV_TASKS: &str = "bw://tasks";

/// The kind of a NeedsYou record written when nobody is signed in to Burrowser.
pub const SIGNIN_KIND: &str = "signin";

/// The kind of a NeedsYou record written when the run asked for something the person must allow.
pub const PERMISSION_KIND: &str = "permission";

/// What a task run is told when it asks for something the person must allow. Worded as "wait",
/// not "don't try": an agent told not to try again refuses to retry once it is resumed.
// i18n-ignore: told to the agent
pub const PERMISSION_DENY: &str =
    "This needs the person's approval and they are away. Stop here and end your turn; the run will be resumed after they decide.";

/// The instruction for a run that continues after the person allowed its request.
// i18n-ignore: told to the agent
pub const PERMISSION_CONTINUE_PROMPT: &str =
    "The operation that was blocked a moment ago has now been approved by the person. Please continue.";

/// How long a run that was told to stop on a permission request gets to end its turn by
/// itself (which keeps its session clean for the resume) before it is stopped.
const PERMISSION_GRACE_MS: u64 = 15_000;

const TASK_BUSY: &str = "err.task.busyAllow";

const ALREADY_ANSWERED: &str = "err.task.alreadyAnswered";

const AGENT_CHANGED: &str = "err.task.agentChanged";

/// What the runner needs from the app. The real one is [`ShellHost`]; tests use a fake.
pub trait TaskHost: Send + Sync {
    fn now(&self) -> DateTime<Local>;
    fn identities(&self) -> Result<Vec<IdentityInfo>, CmdError>;
    /// Whether any conversation or task run is going.
    fn busy(&self) -> bool;
    /// Starts a run; the observer may be called before this returns. Returns the run id.
    /// `fresh_prompt` replaces `prompt` if the agent cannot find the session to resume.
    #[allow(clippy::too_many_arguments)]
    fn start(
        &self,
        agent: AgentId,
        scope: &ChatScope,
        project_id: &str,
        prompt: &str,
        resume: Option<String>,
        fresh_prompt: Option<String>,
        observer: Arc<dyn RunObserver>,
    ) -> Result<String, CmdError>;
    fn stop(&self, run_id: &str) -> bool;
    fn active_handoff(&self) -> Option<HandoffNotice>;
    /// Ends the active handoff as done, like "Hand back to agent" on the toast.
    fn handoff_done(&self);
    /// Whether someone is signed in to Burrowser (a browser can start without asking).
    fn signed_in(&self) -> bool;
    /// Whether the first browser engine download is still running (no browser can start yet).
    fn engine_downloading(&self) -> bool;
    /// Closes the browsers of these identities that a run opened, except one the person has to
    /// act in, has in front of them or opened themselves.
    fn close_opened(&self, names: &[String]);
    /// A run of the task ended (or was missed, or failed to start).
    fn notify(&self, task: &Task, record: &RunRecord);
    /// Tells the UI that the task or its records changed (`bw://tasks`).
    fn changed(&self, task_id: &str);
    /// The run's next request for exactly this tool call is allowed once without asking.
    fn pre_approve(&self, run_id: &str, req: PermissionRequest);
}

/// A task waiting for its turn. It gets a record only when it starts; the record id is chosen
/// now so the UI can follow it.
struct Queued {
    task_id: String,
    record_id: String,
    trigger: RunTrigger,
    /// Unix millis the run was due (now for a run by hand); the queue is in this order.
    due: i64,
    queued_at: DateTime<Local>,
    /// The agent session to resume, for a continued run.
    resume: Option<String>,
    /// The request the person allowed, for a run that continues after one.
    allowed: Option<PermissionRequest>,
    /// The record whose request `allowed` answers; it can be answered again until this run has
    /// started.
    answers: Option<String>,
}

/// The task run in progress (also while it is being started).
struct Current {
    task_id: String,
    record_id: String,
    /// Known once `start` returned.
    run_id: Option<String>,
    observer: Option<Arc<TaskObserver>>,
    stop_requested: bool,
}

#[derive(Default)]
struct State {
    current: Option<Current>,
    queue: Vec<Queued>,
}

pub struct TaskRunner {
    me: Weak<TaskRunner>,
    host: Arc<dyn TaskHost>,
    store: Arc<TaskStore>,
    state: Mutex<State>,
    /// Set when the app quits: nothing new starts after that.
    closing: AtomicBool,
    /// [`PERMISSION_GRACE_MS`]; shorter in tests.
    permission_grace_ms: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

impl TaskRunner {
    pub fn new(host: Arc<dyn TaskHost>, store: Arc<TaskStore>) -> Arc<TaskRunner> {
        Arc::new_cyclic(|me| TaskRunner {
            me: me.clone(),
            host,
            store,
            state: Mutex::new(State::default()),
            closing: AtomicBool::new(false),
            permission_grace_ms: AtomicU64::new(PERMISSION_GRACE_MS),
        })
    }

    /// Starts the runner for the app: a tick right away (catch-up after launch), then every
    /// 30 s by the wall clock, so a computer waking from sleep catches up too.
    pub fn spawn(shell: Arc<Shell>) -> Arc<TaskRunner> {
        let runner = TaskRunner::new(Arc::new(ShellHost { shell: shell.clone() }), shell.tasks.clone());
        let r = runner.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                r.tick();
                tokio::time::sleep(TICK).await;
            }
        });
        runner
    }

    /// Queues what is due, records what was missed, gives up on runs that waited too long and
    /// starts the next one when nothing else runs.
    pub fn tick(&self) {
        if self.is_closing() {
            return;
        }
        let now = self.host.now();
        for task in self.store.list() {
            if !task.enabled || task.schedule == Schedule::Manual {
                continue;
            }
            let last_ms = task.last_due.unwrap_or(task.created_at);
            let Some(last) = Local.timestamp_millis_opt(last_ms).single() else { continue };
            let (t, trigger) = match due_now(&task.schedule, last, now) {
                Due::NotYet => continue,
                Due::OnTime(t) => (t, Some(RunTrigger::Scheduled)),
                Due::CatchUp(t) => (t, Some(RunTrigger::CatchUp)),
                Due::Missed(t) => (t, None),
            };
            let due = t.timestamp_millis();
            // the slot is handled from now on, whatever happens to it
            if let Err(e) = self.store.set_last_due(&task.id, due) {
                log::warn!("could not save the task's last due time: {}", e.message);
                continue;
            }
            match trigger {
                Some(trigger) => {
                    self.enqueue(&task.id, trigger, due, None, None, None);
                }
                None => {
                    let rec = RunRecord {
                        id: new_id(),
                        task_id: task.id.clone(),
                        trigger: RunTrigger::Scheduled,
                        started_at: due,
                        ended_at: Some(now.timestamp_millis()),
                        outcome: RunOutcome::Missed,
                        summary: None,
                        agent_session: None,
                        cost_usd: None,
                        agent: Some(task.agent),
                        downloads: Vec::new(),
                    };
                    self.write_final(rec, true);
                }
            }
        }
        self.expire(now);
        self.pump();
    }

    /// Runs a task now (or as soon as the run before it ended). Returns the record id; a task
    /// already running or waiting keeps its run.
    pub fn run_now(&self, task_id: &str, trigger: RunTrigger) -> Result<String, CmdError> {
        self.open_for(task_id)?;
        let (id, _) = self.enqueue(task_id, trigger, self.host.now().timestamp_millis(), None, None, None);
        self.pump();
        Ok(id)
    }

    /// Runs a task again after the person took care of what its run needed, in the same agent
    /// session. A run that never started because nobody was signed in starts afresh. A run that
    /// stopped on a permission request continues with exactly that request allowed once.
    pub fn continue_run(&self, task_id: &str, record_id: &str) -> Result<String, CmdError> {
        self.open_for(task_id)?;
        let Some(task) = self.store.get(task_id) else {
            return Err(CmdError::new("not_found", tr("err.task.gone", &[])));
        };
        let Some(rec) = self.store.runs(task_id, MAX_RUNS_KEPT).into_iter().find(|r| r.id == record_id) else {
            return Err(CmdError::new("not_found", tr("err.run.gone", &[])));
        };
        let RunOutcome::NeedsYou { kind, identity, permission, .. } = &rec.outcome else {
            return Err(CmdError::new("invalid_params", tr("err.run.notNeedsYou", &[])));
        };
        if rec.agent.is_some_and(|a| a != task.agent) {
            return Err(CmdError::new("invalid_params", tr(AGENT_CHANGED, &[])));
        }
        let resume = if kind == SIGNIN_KIND {
            None
        } else {
            let Some(session) = rec.agent_session.clone() else {
                return Err(CmdError::new("invalid_params", tr("err.run.cantContinue", &[])));
            };
            Some(session)
        };
        // the person says they took care of it: a handoff still open on that identity is done
        if !identity.is_empty() && self.host.active_handoff().is_some_and(|h| h.identity_name.eq_ignore_ascii_case(identity)) {
            self.host.handoff_done();
        }
        let allowed = if kind == PERMISSION_KIND {
            let Some(req) = permission.clone() else {
                return Err(CmdError::new("invalid_params", tr(ALREADY_ANSWERED, &[])));
            };
            Some(req)
        } else {
            None
        };
        let is_permission = allowed.is_some();
        let (id, queued) =
            self.enqueue(task_id, RunTrigger::Continue, self.host.now().timestamp_millis(), resume, allowed, Some(record_id.to_string()));
        // the task already runs or waits: the request stays open for later
        if is_permission && !queued {
            return Err(CmdError::new("invalid_params", tr(TASK_BUSY, &[])));
        }
        self.pump();
        Ok(id)
    }

    /// The person declined what a run asked for: the run fails with that as the reason.
    pub fn decline(&self, task_id: &str, record_id: &str) -> Result<(), CmdError> {
        if self.store.get(task_id).is_none() {
            return Err(CmdError::new("not_found", tr("err.task.gone", &[])));
        }
        let Some(mut rec) = self.store.runs(task_id, MAX_RUNS_KEPT).into_iter().find(|r| r.id == record_id) else {
            return Err(CmdError::new("not_found", tr("err.run.gone", &[])));
        };
        let req = match &rec.outcome {
            RunOutcome::NeedsYou { kind, permission: Some(req), .. } if kind == PERMISSION_KIND => req.clone(),
            RunOutcome::NeedsYou { kind, permission: None, .. } if kind == PERMISSION_KIND => {
                return Err(CmdError::new("invalid_params", tr(ALREADY_ANSWERED, &[])))
            }
            _ => return Err(CmdError::new("invalid_params", tr("err.run.notWaitingForOk", &[]))),
        };
        rec.outcome = RunOutcome::Failed { reason: crate::task_copy::declined(crate::i18n::lang(), &req) };
        self.store.update_run(&rec)?;
        // an Allow still waiting for its turn is taken back
        lock(&self.state).queue.retain(|q| q.answers.as_deref() != Some(record_id));
        self.host.changed(task_id);
        Ok(())
    }

    /// Stops the task's run, or drops it from the queue. False when it was neither.
    pub fn stop(&self, task_id: &str) -> bool {
        let (run_id, dropped) = {
            let mut st = lock(&self.state);
            let before = st.queue.len();
            st.queue.retain(|q| q.task_id != task_id);
            let dropped = st.queue.len() != before;
            let run_id = match st.current.as_mut() {
                Some(c) if c.task_id == task_id => {
                    c.stop_requested = true;
                    Some(c.run_id.clone())
                }
                _ => None,
            };
            (run_id, dropped)
        };
        if dropped {
            self.host.changed(task_id);
        }
        match run_id {
            // still starting: stopped as soon as its run id is known
            Some(None) => true,
            Some(Some(id)) => {
                self.host.stop(&id);
                true
            }
            None => dropped,
        }
    }

    /// The app is quitting: drop the queue and start nothing more (the run going now is
    /// stopped with every other chat run and still gets its record).
    pub fn shutdown(&self) {
        self.closing.store(true, Ordering::SeqCst);
        lock(&self.state).queue.clear();
    }

    fn is_closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }

    /// Whether the task waits for its turn (shown as Waiting).
    pub fn waiting(&self, task_id: &str) -> bool {
        lock(&self.state).queue.iter().any(|q| q.task_id == task_id)
    }

    /// The task running now (also while it is being started) and its conversation run id, once
    /// that is known.
    pub fn current(&self) -> Option<(String, Option<String>)> {
        let st = lock(&self.state);
        let c = st.current.as_ref()?;
        Some((c.task_id.clone(), c.run_id.clone()))
    }

    /// Handoff events reach the running task's outcome.
    pub fn on_core_event(&self, ev: &CoreEvent) {
        if !matches!(ev, CoreEvent::HandoffStarted { .. } | CoreEvent::HandoffEnded { .. }) {
            return;
        }
        let obs = lock(&self.state).current.as_ref().and_then(|c| c.observer.clone());
        if let Some(o) = obs {
            if let Some(f) = lock(&o.inner).folder.as_mut() {
                f.core(ev);
            }
        }
    }

    /// An event of a run sent by Burrowser itself (not the agent), such as a download: goes to
    /// the task run's observer when `run_id` is the run going now.
    pub fn on_chat_event(&self, run_id: &str, ev: &ChatEvent) {
        let obs = lock(&self.state).current.as_ref().filter(|c| c.run_id.as_deref() == Some(run_id)).and_then(|c| c.observer.clone());
        if let Some(o) = obs {
            o.event(run_id, ev);
        }
    }

    /// The task exists and the app is not quitting.
    fn open_for(&self, task_id: &str) -> Result<(), CmdError> {
        if self.is_closing() {
            return Err(CmdError::new("closing", tr("err.app.quitting", &[])));
        }
        if self.store.get(task_id).is_none() {
            return Err(CmdError::new("not_found", tr("err.task.gone", &[])));
        }
        Ok(())
    }

    /// Adds a run to the queue unless the task already runs or waits; returns the record id and
    /// whether this call queued it (false: the id of the run already going or waiting).
    fn enqueue(
        &self,
        task_id: &str,
        trigger: RunTrigger,
        due: i64,
        resume: Option<String>,
        allowed: Option<PermissionRequest>,
        answers: Option<String>,
    ) -> (String, bool) {
        let id = {
            let mut st = lock(&self.state);
            if let Some(c) = st.current.as_ref().filter(|c| c.task_id == task_id) {
                return (c.record_id.clone(), false);
            }
            if let Some(q) = st.queue.iter().find(|q| q.task_id == task_id) {
                return (q.record_id.clone(), false);
            }
            let id = new_id();
            let answers = allowed.as_ref().and(answers);
            let q = Queued { task_id: task_id.into(), record_id: id.clone(), trigger, due, queued_at: self.host.now(), resume, allowed, answers };
            let at = st.queue.iter().position(|o| o.due > due).unwrap_or(st.queue.len());
            st.queue.insert(at, q);
            id
        };
        self.host.changed(task_id);
        (id, true)
    }

    /// Gives up on queued runs that could not start within [`BUSY_LIMIT`].
    fn expire(&self, now: DateTime<Local>) {
        let expired: Vec<Queued> = {
            let mut st = lock(&self.state);
            let (gone, keep) = std::mem::take(&mut st.queue).into_iter().partition(|q| now - q.queued_at >= BUSY_LIMIT);
            st.queue = keep;
            gone
        };
        for q in expired {
            let agent = self.store.get(&q.task_id).map(|t| t.agent);
            let rec = RunRecord {
                id: q.record_id,
                task_id: q.task_id,
                trigger: q.trigger,
                started_at: q.queued_at.timestamp_millis(),
                ended_at: Some(now.timestamp_millis()),
                outcome: RunOutcome::Failed { reason: tr(BUSY_REASON, &[]) },
                summary: None,
                agent_session: None,
                cost_usd: None,
                agent,
                downloads: Vec::new(),
            };
            self.write_final(rec, true);
        }
    }

    /// Starts queued runs until one is going, nothing is left, or the app is busy.
    fn pump(&self) {
        loop {
            if self.is_closing() || self.host.busy() {
                return;
            }
            let q = {
                let mut st = lock(&self.state);
                if st.current.is_some() || st.queue.is_empty() {
                    return;
                }
                let q = st.queue.remove(0);
                st.current = Some(Current {
                    task_id: q.task_id.clone(),
                    record_id: q.record_id.clone(),
                    run_id: None,
                    observer: None,
                    stop_requested: false,
                });
                q
            };
            if self.launch(q) {
                return;
            }
        }
    }

    /// Starts one queued run. False when it did not start (its record says why, unless the
    /// task is gone).
    fn launch(&self, q: Queued) -> bool {
        let Some(task) = self.store.get(&q.task_id) else {
            self.clear_current(&q.record_id);
            return false;
        };
        let now = self.host.now().timestamp_millis();
        let mut rec = RunRecord {
            id: q.record_id.clone(),
            task_id: q.task_id.clone(),
            trigger: q.trigger,
            started_at: now,
            ended_at: None,
            outcome: RunOutcome::Running,
            summary: None,
            agent_session: None,
            cost_usd: None,
            agent: Some(task.agent),
            downloads: Vec::new(),
        };
        // signed out, a browser could not start without the person: say so instead of letting
        // the agent wait at the sign-in sheet
        if !self.host.signed_in() {
            self.clear_current(&q.record_id);
            rec.ended_at = Some(now);
            rec.outcome = RunOutcome::NeedsYou { kind: SIGNIN_KIND.into(), identity: String::new(), site: None, note: None, permission: None };
            self.write_final(rec, true);
            return false;
        }
        // no engine yet: a plain reason instead of an agent that runs into "not found"
        if self.host.engine_downloading() {
            self.clear_current(&q.record_id);
            rec.ended_at = Some(now);
            rec.outcome = RunOutcome::Failed { reason: tr("err.core.engineDownloading", &[]) };
            self.write_final(rec, true);
            return false;
        }
        let scoped = self.host.identities().and_then(|all| resolve_scope(crate::i18n::lang(), &task.scope, &all, "task"));
        let names = match scoped {
            Ok(s) => s.into_iter().map(|i| i.name).collect(),
            Err(e) => {
                self.clear_current(&q.record_id);
                rec.ended_at = Some(now);
                rec.outcome = RunOutcome::Failed { reason: e.message };
                self.write_final(rec, true);
                return false;
            }
        };
        if let Err(e) = self.store.append_run(&rec) {
            log::warn!("could not record the task run: {}", e.message);
        }
        let observer = Arc::new(TaskObserver {
            runner: self.me.clone(),
            record: rec.clone(),
            inner: Mutex::new(ObserverInner { folder: Some(OutcomeFolder::new(names)), opened: Vec::new(), permission: None }),
        });
        if let Some(c) = lock(&self.state).current.as_mut().filter(|c| c.record_id == q.record_id) {
            c.observer = Some(observer.clone());
        }
        self.host.changed(&task.id);
        let whole = format!("{TASK_PREAMBLE}\n\n{}", task.prompt);
        // a continuation asks to go on; if its session is gone the fresh one gets the whole task
        let (prompt, fresh_prompt) = match (&q.resume, &q.allowed) {
            (Some(_), Some(_)) => (PERMISSION_CONTINUE_PROMPT.to_string(), Some(whole)),
            (Some(_), None) => (CONTINUE_PROMPT.to_string(), Some(whole)),
            (None, _) => (whole, None),
        };
        match self.host.start(task.agent, &task.scope, &task.project_id, &prompt, q.resume, fresh_prompt, observer.clone()) {
            Ok(run_id) => {
                // first thing: the agent needs seconds before it asks again
                if let Some(req) = q.allowed {
                    self.host.pre_approve(&run_id, req);
                }
                if let Some(src) = &q.answers {
                    self.mark_answered(&q.task_id, src);
                }
                let (going, stop) = {
                    let mut st = lock(&self.state);
                    match st.current.as_mut().filter(|c| c.record_id == q.record_id) {
                        Some(c) => {
                            c.run_id = Some(run_id.clone());
                            (true, c.stop_requested)
                        }
                        // it already ended
                        None => (false, false),
                    }
                };
                if going {
                    // the UI can follow the run now
                    self.host.changed(&task.id);
                }
                if stop {
                    self.host.stop(&run_id);
                }
                true
            }
            Err(e) => {
                // nothing was started, so no observer call follows
                lock(&observer.inner).folder = None;
                self.clear_current(&q.record_id);
                rec.ended_at = Some(self.host.now().timestamp_millis());
                rec.outcome = RunOutcome::Failed { reason: e.message };
                self.write_final(rec, false);
                false
            }
        }
    }

    /// The resumed run started: the record keeps its note for history but its request can't be
    /// allowed or declined again.
    fn mark_answered(&self, task_id: &str, record_id: &str) {
        let Some(mut rec) = self.store.runs(task_id, MAX_RUNS_KEPT).into_iter().find(|r| r.id == record_id) else { return };
        if let RunOutcome::NeedsYou { permission, .. } = &mut rec.outcome {
            *permission = None;
        }
        if let Err(e) = self.store.update_run(&rec) {
            log::warn!("could not mark the request answered: {}", e.message);
        }
        self.host.changed(task_id);
    }

    fn clear_current(&self, record_id: &str) {
        let mut st = lock(&self.state);
        if st.current.as_ref().is_some_and(|c| c.record_id == record_id) {
            st.current = None;
        }
    }

    /// Stores a record that has ended (added, or replacing its Running record), tells the UI
    /// and notifies. Skipped when the task was deleted.
    fn write_final(&self, rec: RunRecord, append: bool) {
        let Some(task) = self.store.get(&rec.task_id) else { return };
        let saved = if append { self.store.append_run(&rec) } else { self.store.update_run(&rec) };
        if let Err(e) = saved {
            log::warn!("could not record the task run: {}", e.message);
        }
        self.host.changed(&rec.task_id);
        // the person is quitting; a notification about that would only be noise
        if !self.is_closing() {
            self.host.notify(&task, &rec);
        }
    }

    /// The run behind `obs` ended: fold its outcome, write it, then start the next one.
    fn run_ended(&self, obs: &TaskObserver) {
        let (folder, opened, permission) = {
            let mut inner = lock(&obs.inner);
            (inner.folder.take(), inner.opened.clone(), inner.permission.take())
        };
        self.clear_current(&obs.record.id);
        if let Some(folder) = folder {
            let active = self
                .host
                .active_handoff()
                .is_some_and(|h| opened.iter().any(|n| n.eq_ignore_ascii_case(&h.identity_name)));
            let folded = folder.finish(active, crate::i18n::lang());
            let mut rec = obs.record.clone();
            rec.ended_at = Some(self.host.now().timestamp_millis());
            rec.outcome = match (folded.outcome, permission) {
                // it was told to stop for the person's OK (and maybe stopped for it): that is what
                // the person has to do, however the agent ended
                (_, Some(req)) => RunOutcome::NeedsYou {
                    kind: PERMISSION_KIND.into(),
                    identity: String::new(),
                    site: None,
                    note: Some(crate::task_copy::describe(crate::i18n::lang(), &req)),
                    permission: Some(req),
                },
                // the quit path stopped it, not the person
                (RunOutcome::Stopped, None) if self.is_closing() => RunOutcome::Failed { reason: tr(STALE_RUNNING_REASON, &[]) },
                (o, None) => o,
            };
            rec.summary = folded.summary;
            rec.agent_session = folded.agent_session;
            rec.cost_usd = folded.cost_usd;
            rec.downloads = folded.downloads;
            // a sign-in or check waits in its browser; a permission request waits in Burrowser only
            let keep_open = matches!(&rec.outcome, RunOutcome::NeedsYou { kind, .. } if kind != PERMISSION_KIND);
            self.write_final(rec, false);
            // free the browsers for the next task or the person's chat (quitting closes them all)
            if !keep_open && !opened.is_empty() && !self.is_closing() {
                self.host.close_opened(&opened);
            }
        }
        self.pump();
    }
}

impl TaskRunner {
    /// Stops the run after the grace period unless it ended by itself (or another run of the
    /// same record is going). Runs off the caller's thread: the caller answers an MCP request.
    fn stop_soon(&self, record_id: &str, run_id: &str) {
        let grace = std::time::Duration::from_millis(self.permission_grace_ms.load(Ordering::SeqCst));
        let (me, record_id, run_id) = (self.me.clone(), record_id.to_string(), run_id.to_string());
        let spawned = std::thread::Builder::new().name("task-permission-stop".into()).spawn(move || {
            std::thread::sleep(grace);
            let Some(runner) = me.upgrade() else { return };
            let going = lock(&runner.state)
                .current
                .as_ref()
                .is_some_and(|c| c.record_id == record_id && c.run_id.as_deref().is_none_or(|r| r == run_id));
            if going {
                runner.host.stop(&run_id);
            }
        });
        if let Err(e) = spawned {
            log::warn!("could not schedule the stop of a task run: {e}");
        }
    }
}

/// Stored as the failure reason of a queued run that never started (worded when written).
const BUSY_REASON: &str = "err.task.busyReason";
const TICK: std::time::Duration = std::time::Duration::from_secs(30);

struct ObserverInner {
    /// Taken when the run ends.
    folder: Option<OutcomeFolder>,
    opened: Vec<String>,
    /// The first request the run made that needs the person; the run ends as NeedsYou for it.
    permission: Option<PermissionRequest>,
}

/// Follows one task run. Made before the run starts, so callbacks that come before `start`
/// returns still land. Never panics: a panic here would skip the chat run's cleanup.
struct TaskObserver {
    runner: Weak<TaskRunner>,
    /// The Running record of this run.
    record: RunRecord,
    inner: Mutex<ObserverInner>,
}

impl RunObserver for TaskObserver {
    fn event(&self, _run_id: &str, ev: &ChatEvent) {
        if let Some(f) = lock(&self.inner).folder.as_mut() {
            f.chat(ev);
        }
    }

    fn opened(&self, _run_id: &str, identity_name: &str) {
        let mut inner = lock(&self.inner);
        if let Some(f) = inner.folder.as_mut() {
            f.opened(identity_name);
        }
        if !inner.opened.iter().any(|n| n.eq_ignore_ascii_case(identity_name)) {
            inner.opened.push(identity_name.to_string());
        }
    }

    /// Nobody is there to allow it: remember it, tell the agent to stop and end its turn, and
    /// stop the run if it does not. The person allows or declines it from the record.
    fn permission(&self, run_id: &str, req: PermissionRequest) -> PermissionAnswer {
        let first = {
            let mut inner = lock(&self.inner);
            let first = inner.permission.is_none() && inner.folder.is_some();
            if first {
                inner.permission = Some(req);
            }
            first
        };
        if first {
            if let Some(runner) = self.runner.upgrade() {
                runner.stop_soon(&self.record.id, run_id);
            }
        }
        PermissionAnswer::Deny { message: PERMISSION_DENY.into() }
    }

    fn ended(&self, _run_id: &str) {
        let Some(runner) = self.runner.upgrade() else { return };
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| runner.run_ended(self)));
        if r.is_err() {
            log::error!("the task runner failed while a run ended");
        }
    }
}

/// The app as the runner sees it.
pub struct ShellHost {
    shell: Arc<Shell>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct TasksPayload<'a> {
    task_id: &'a str,
}

/// Tells the UI (`bw://tasks`) and the tray that a task or its records changed.
pub fn tasks_changed(shell: &Shell, task_id: &str) {
    let _ = shell.app.emit(EV_TASKS, TasksPayload { task_id });
    // the tray counts tasks that need the person or run
    shell.broadcast();
}

impl TaskHost for ShellHost {
    fn now(&self) -> DateTime<Local> {
        Local::now()
    }

    fn identities(&self) -> Result<Vec<IdentityInfo>, CmdError> {
        self.shell.core.identities().map_err(CmdError::from)
    }

    fn busy(&self) -> bool {
        crate::chat::busy(&self.shell)
    }

    fn start(
        &self,
        agent: AgentId,
        scope: &ChatScope,
        project_id: &str,
        prompt: &str,
        resume: Option<String>,
        fresh_prompt: Option<String>,
        observer: Arc<dyn RunObserver>,
    ) -> Result<String, CmdError> {
        crate::chat::start(self.shell.clone(), agent, scope, project_id, "task", prompt, resume, fresh_prompt, Some(observer)).map(|(id, _)| id)
    }

    fn stop(&self, run_id: &str) -> bool {
        crate::chat::stop(&self.shell, run_id)
    }

    fn active_handoff(&self) -> Option<HandoffNotice> {
        self.shell.core.active_handoff()
    }

    fn handoff_done(&self) {
        self.shell.core.handoff_done();
        crate::toast::hide(&self.shell.app);
        self.shell.broadcast();
    }

    fn signed_in(&self) -> bool {
        // the same check the sign-in gate makes
        self.shell.license.source() != "none"
    }

    fn engine_downloading(&self) -> bool {
        self.shell.kernels.as_ref().is_some_and(|m| m.first_install_running())
    }

    fn close_opened(&self, names: &[String]) {
        let waiting = self.shell.core.active_handoff().map(|h| h.session_id);
        let ids: Vec<String> = self
            .shell
            .core
            .sessions()
            .into_iter()
            .filter(|s| names.iter().any(|n| n.eq_ignore_ascii_case(&s.identity_name)))
            .filter(|s| !matches!(s.opened_by, OpenedBy::Person) && !s.shown && !s.needs_you)
            .filter(|s| waiting.as_deref() != Some(s.id.as_str()))
            .map(|s| s.id)
            .collect();
        if ids.is_empty() {
            return;
        }
        let shell = self.shell.clone();
        tauri::async_runtime::spawn(async move {
            for id in ids {
                if let Err(e) = shell.core.close_identity(&id).await {
                    log::warn!("could not close a task's browser: {}", CmdError::from(e).message);
                }
            }
            shell.broadcast();
        });
    }

    fn notify(&self, task: &Task, record: &RunRecord) {
        log::info!("task {:?} ended: {:?}", task.name, record.outcome);
        let Some((title, body)) = crate::task_copy::notice_for_record(crate::i18n::lang(), task, record) else { return };
        use tauri_plugin_notification::NotificationExt;
        // The text stands on its own: a click on a notification is not reported dependably.
        if let Err(e) = self.shell.app.notification().builder().title(title).body(body).show() {
            log::warn!("could not show the task notification: {e}");
        }
    }

    fn changed(&self, task_id: &str) {
        tasks_changed(&self.shell, task_id);
    }

    fn pre_approve(&self, run_id: &str, req: PermissionRequest) {
        self.shell.approvals.pre_approve(run_id, req);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core_api::HandoffKind;
    use crate::i18n::tr_in;
    use crate::schedule::{HhMm, Schedule};
    use crate::approvals::{ApprovalHost, Approvals};
    use burrowser_core::mcp::{McpApprovals, PermissionAnswer, PermissionRequest};
    use chrono::TimeZone;
    use serde_json::json;
    use std::sync::Mutex;

    type StartHook = Box<dyn FnOnce(&Arc<dyn RunObserver>, &str) + Send>;

    struct Started {
        task_prompt: String,
        fresh_prompt: Option<String>,
        project_id: String,
        resume: Option<String>,
        run_id: String,
        observer: Arc<dyn RunObserver>,
    }

    struct FakeHost {
        now: Mutex<DateTime<Local>>,
        busy: AtomicBool,
        identities: Mutex<Vec<IdentityInfo>>,
        started: Mutex<Vec<Started>>,
        stopped: Mutex<Vec<String>>,
        handoff: Mutex<Option<HandoffNotice>>,
        notified: Mutex<Vec<(String, RunOutcome)>>,
        /// Identity the fake run opens from inside `start`, before the run id is returned.
        open_early: Mutex<Option<String>>,
        /// Runs once inside the next `start`, after the run is recorded.
        hook: Mutex<Option<StartHook>>,
        /// The next `start` fails with this message.
        fail_next: Mutex<Option<String>>,
        signed_in: AtomicBool,
        /// Each `close_opened` call.
        closed: Mutex<Vec<Vec<String>>>,
        handoffs_done: Mutex<usize>,
        engine_downloading: AtomicBool,
        /// "start <run id>" and "changed <task id>", in order.
        log: Mutex<Vec<String>>,
        /// Real approvals: run keys are run ids, and each started run is observed like the app does.
        approvals: Arc<Approvals>,
        /// Each `pre_approve` call.
        pre_approved: Mutex<Vec<(String, PermissionRequest)>>,
    }

    /// Run keys are the run ids; the UI side does nothing.
    struct KeyHost;
    impl ApprovalHost for KeyHost {
        fn run_id(&self, run_key: &str) -> Option<String> {
            Some(run_key.to_string())
        }
        fn emit(&self, _: &str, _: &ChatEvent) {}
        fn changed(&self) {}
        fn notify(&self, _: &str, _: &PermissionRequest) {}
    }

    impl FakeHost {
        fn new(now: DateTime<Local>) -> Arc<FakeHost> {
            Arc::new(FakeHost {
                now: Mutex::new(now),
                busy: AtomicBool::new(false),
                identities: Mutex::new(vec![IdentityInfo {
                    id: "w".into(),
                    name: "Work".into(),
                    created_at: 1,
                    last_used_at: None,
                    groups: vec![],
                }]),
                started: Mutex::new(vec![]),
                stopped: Mutex::new(vec![]),
                handoff: Mutex::new(None),
                notified: Mutex::new(vec![]),
                open_early: Mutex::new(None),
                hook: Mutex::new(None),
                fail_next: Mutex::new(None),
                signed_in: AtomicBool::new(true),
                engine_downloading: AtomicBool::new(false),
                closed: Mutex::new(vec![]),
                handoffs_done: Mutex::new(0),
                log: Mutex::new(vec![]),
                approvals: {
                    let a = Arc::new(Approvals::new());
                    a.set_host(Arc::new(KeyHost));
                    a
                },
                pre_approved: Mutex::new(vec![]),
            })
        }
        /// Waits for the stop that follows a permission request.
        fn until_stopped(&self, run_id: &str) {
            for _ in 0..400 {
                if self.stopped.lock().unwrap().iter().any(|s| s == run_id) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("{run_id} was not stopped");
        }
        fn starts(&self) -> usize {
            self.started.lock().unwrap().len()
        }
        fn set_now(&self, t: DateTime<Local>) {
            *self.now.lock().unwrap() = t;
        }
        /// Plays the end of the n-th run: its events, then `ended`.
        fn finish(&self, n: usize, events: &[ChatEvent]) {
            let (run_id, obs) = {
                let s = self.started.lock().unwrap();
                (s[n].run_id.clone(), s[n].observer.clone())
            };
            for e in events {
                obs.event(&run_id, e);
            }
            obs.ended(&run_id);
        }
    }

    impl TaskHost for FakeHost {
        fn now(&self) -> DateTime<Local> {
            *self.now.lock().unwrap()
        }
        fn identities(&self) -> Result<Vec<IdentityInfo>, CmdError> {
            Ok(self.identities.lock().unwrap().clone())
        }
        fn busy(&self) -> bool {
            self.busy.load(Ordering::SeqCst)
        }
        fn start(
            &self,
            _agent: AgentId,
            _scope: &ChatScope,
            project_id: &str,
            prompt: &str,
            resume: Option<String>,
            fresh_prompt: Option<String>,
            observer: Arc<dyn RunObserver>,
        ) -> Result<String, CmdError> {
            let failed = self.fail_next.lock().unwrap().take();
            if let Some(m) = failed {
                return Err(CmdError::new("not_installed", m));
            }
            let run_id = format!("run{}", self.starts());
            self.approvals.observe(&run_id, observer.clone());
            if let Some(name) = self.open_early.lock().unwrap().clone() {
                observer.opened(&run_id, &name);
            }
            self.started.lock().unwrap().push(Started {
                task_prompt: prompt.into(),
                fresh_prompt,
                project_id: project_id.into(),
                resume,
                run_id: run_id.clone(),
                observer: observer.clone(),
            });
            let hook = self.hook.lock().unwrap().take();
            if let Some(h) = hook {
                h(&observer, &run_id);
            }
            self.log.lock().unwrap().push(format!("start {run_id}"));
            Ok(run_id)
        }
        fn stop(&self, run_id: &str) -> bool {
            self.stopped.lock().unwrap().push(run_id.into());
            true
        }
        fn active_handoff(&self) -> Option<HandoffNotice> {
            self.handoff.lock().unwrap().clone()
        }
        fn handoff_done(&self) {
            *self.handoffs_done.lock().unwrap() += 1;
            *self.handoff.lock().unwrap() = None;
        }
        fn signed_in(&self) -> bool {
            self.signed_in.load(Ordering::SeqCst)
        }
        fn engine_downloading(&self) -> bool {
            self.engine_downloading.load(Ordering::SeqCst)
        }
        fn close_opened(&self, names: &[String]) {
            self.closed.lock().unwrap().push(names.to_vec());
        }
        fn notify(&self, task: &Task, record: &RunRecord) {
            self.notified.lock().unwrap().push((task.name.clone(), record.outcome.clone()));
        }
        fn changed(&self, task_id: &str) {
            self.log.lock().unwrap().push(format!("changed {task_id}"));
        }
        fn pre_approve(&self, run_id: &str, req: PermissionRequest) {
            self.pre_approved.lock().unwrap().push((run_id.into(), req.clone()));
            self.approvals.pre_approve(run_id, req);
        }
    }

    fn at(d: u32, h: u32, m: u32, s: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, d, h, m, s).unwrap()
    }

    fn daily(id: &str, h: u8, last_due: Option<DateTime<Local>>) -> Task {
        Task {
            id: id.into(),
            name: format!("Task {id}"),
            prompt: "Check the inbox".into(),
            agent: AgentId::Claude,
            scope: ChatScope::All,
            schedule: Schedule::Daily { at: HhMm { h, m: 0 } },
            enabled: true,
            notify_done: true,
            created_at: at(1, 0, 0, 0).timestamp_millis(),
            last_due: last_due.map(|t| t.timestamp_millis()),
            project_id: "proj".into(),
        }
    }

    struct Rig {
        _dir: tempfile::TempDir,
        host: Arc<FakeHost>,
        store: Arc<TaskStore>,
        runner: Arc<TaskRunner>,
    }

    fn rig(now: DateTime<Local>, tasks: Vec<Task>) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(TaskStore::open(dir.path(), "proj"));
        for t in tasks {
            store.upsert(t).unwrap();
        }
        let host = FakeHost::new(now);
        let runner = TaskRunner::new(host.clone(), store.clone());
        runner.permission_grace_ms.store(0, Ordering::SeqCst);
        Rig { _dir: dir, host, store, runner }
    }

    fn done(ok: bool, result: Option<&str>, error: Option<&str>) -> ChatEvent {
        ChatEvent::Done {
            ok,
            result: result.map(Into::into),
            error: error.map(Into::into),
            cost_usd: Some(0.1),
            duration_ms: None,
            session_id: Some("sess-9".into()),
        }
    }

    #[test]
    fn a_task_starts_in_its_project() {
        let mut t = daily("a", 9, Some(at(3, 9, 0, 0)));
        t.project_id = "work-proj".into();
        let r = rig(at(4, 9, 0, 30), vec![t]);
        r.runner.tick();
        assert_eq!(r.host.started.lock().unwrap()[0].project_id, "work-proj");
    }

    #[test]
    fn a_download_of_the_run_going_now_is_kept_in_its_record() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(3, 9, 0, 0)))]);
        r.runner.tick();
        let run_id = r.host.started.lock().unwrap()[0].run_id.clone();
        let path = "/p/My Project \u{9879}/downloads/a b.pdf";
        r.runner.on_chat_event(&run_id, &ChatEvent::Download { path: path.into() });
        // another run's download is not this record's
        r.runner.on_chat_event("other-run", &ChatEvent::Download { path: "/p/other.pdf".into() });
        r.host.finish(0, &[done(true, Some("ok"), None)]);
        assert_eq!(r.store.last_run("a").unwrap().downloads, vec![path.to_string()]);
    }

    #[test]
    fn due_task_runs_once() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(3, 9, 0, 0)))]);
        r.runner.tick();
        assert_eq!(r.host.starts(), 1);
        let rec = r.store.last_run("a").unwrap();
        assert_eq!(rec.trigger, RunTrigger::Scheduled);
        assert_eq!(rec.outcome, RunOutcome::Running);
        assert_eq!(r.store.get("a").unwrap().last_due, Some(at(4, 9, 0, 0).timestamp_millis()));
        assert!(r.host.started.lock().unwrap()[0].task_prompt.starts_with(TASK_PREAMBLE));
        assert!(TASK_PREAMBLE.contains("\nClose the profiles you opened when you are done.\nEnd with"));
        assert!(r.host.started.lock().unwrap()[0].task_prompt.ends_with("Check the inbox"));
        r.runner.tick();
        r.host.finish(0, &[done(true, Some("ok"), None)]);
        r.host.set_now(at(4, 9, 1, 0));
        r.runner.tick();
        assert_eq!(r.host.starts(), 1);
        assert_eq!(r.store.runs("a", 10).len(), 1);
    }

    #[test]
    fn a_new_task_counts_from_its_creation() {
        // created yesterday at 10:00, never due yet: today 09:00 is its first slot
        let mut t = daily("a", 9, None);
        t.created_at = at(3, 10, 0, 0).timestamp_millis();
        let r = rig(at(4, 9, 0, 10), vec![t]);
        r.runner.tick();
        assert_eq!(r.host.starts(), 1);
    }

    #[test]
    fn catch_up_marked() {
        let r = rig(at(4, 12, 0, 0), vec![daily("a", 9, Some(at(3, 9, 0, 0)))]);
        r.runner.tick();
        assert_eq!(r.host.starts(), 1);
        assert_eq!(r.store.last_run("a").unwrap().trigger, RunTrigger::CatchUp);

        let r = rig(at(4, 22, 0, 0), vec![daily("a", 9, Some(at(3, 9, 0, 0)))]);
        r.runner.tick();
        assert_eq!(r.host.starts(), 0);
        let rec = r.store.last_run("a").unwrap();
        assert_eq!(rec.outcome, RunOutcome::Missed);
        assert_eq!(r.store.get("a").unwrap().last_due, Some(at(4, 9, 0, 0).timestamp_millis()));
        r.runner.tick();
        assert_eq!(r.store.runs("a", 10).len(), 1);
    }

    #[test]
    fn disabled_and_manual_never_tick() {
        let mut off = daily("off", 9, Some(at(3, 9, 0, 0)));
        off.enabled = false;
        let mut manual = daily("manual", 9, Some(at(3, 9, 0, 0)));
        manual.schedule = Schedule::Manual;
        let r = rig(at(4, 9, 0, 30), vec![off, manual]);
        r.runner.tick();
        assert_eq!(r.host.starts(), 0);
        assert!(r.store.runs("off", 10).is_empty() && r.store.runs("manual", 10).is_empty());
        // a disabled task can still be run by hand
        r.runner.run_now("off", RunTrigger::Manual).unwrap();
        assert_eq!(r.host.starts(), 1);
    }

    #[test]
    fn one_at_a_time() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(3, 9, 0, 0))), daily("b", 8, Some(at(3, 8, 0, 0)))]);
        r.runner.tick();
        // b was due first
        assert_eq!(r.host.starts(), 1);
        assert_eq!(r.runner.current().unwrap().0, "b");
        assert!(r.runner.waiting("a") && !r.runner.waiting("b"));
        // a has no record until it starts
        assert!(r.store.runs("a", 10).is_empty());
        r.host.finish(0, &[done(true, Some("b done"), None)]);
        assert_eq!(r.host.starts(), 2);
        assert_eq!(r.runner.current().unwrap().0, "a");
        assert!(!r.runner.waiting("a"));
        assert_eq!(r.store.last_run("a").unwrap().trigger, RunTrigger::Scheduled);
        assert_eq!(r.store.last_run("b").unwrap().trigger, RunTrigger::CatchUp);
    }

    #[test]
    fn run_now_while_running_waits_and_is_not_queued_twice() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0))), daily("b", 9, Some(at(4, 9, 0, 0)))]);
        let ra = r.runner.run_now("a", RunTrigger::Manual).unwrap();
        assert_eq!(r.runner.run_now("a", RunTrigger::Manual).unwrap(), ra);
        let rb = r.runner.run_now("b", RunTrigger::Manual).unwrap();
        assert_eq!(r.runner.run_now("b", RunTrigger::Manual).unwrap(), rb);
        assert_eq!(r.host.starts(), 1);
        assert!(r.runner.waiting("b"));
        r.host.finish(0, &[done(true, None, None)]);
        assert_eq!(r.store.last_run("b").unwrap().id, rb);
        assert_eq!(r.store.last_run("a").unwrap().id, ra);
        assert_eq!(r.runner.run_now("nope", RunTrigger::Manual).unwrap_err().code, "not_found");
    }

    #[test]
    fn waits_while_chat_runs() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(3, 9, 0, 0)))]);
        r.host.busy.store(true, Ordering::SeqCst);
        r.runner.tick();
        assert_eq!(r.host.starts(), 0);
        assert!(r.runner.waiting("a"));
        r.host.busy.store(false, Ordering::SeqCst);
        r.host.set_now(at(4, 9, 1, 0));
        r.runner.tick();
        assert_eq!(r.host.starts(), 1);
        assert_eq!(r.store.last_run("a").unwrap().trigger, RunTrigger::Scheduled);
    }

    #[test]
    fn gives_up_after_busy_limit() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(3, 9, 0, 0)))]);
        r.host.busy.store(true, Ordering::SeqCst);
        r.runner.tick();
        r.host.set_now(at(4, 9, 29, 0));
        r.runner.tick();
        assert!(r.runner.waiting("a"));
        assert!(r.store.runs("a", 10).is_empty());
        r.host.set_now(at(4, 9, 31, 0));
        r.runner.tick();
        assert!(!r.runner.waiting("a"));
        assert_eq!(r.host.starts(), 0);
        let rec = r.store.last_run("a").unwrap();
        assert_eq!(rec.outcome, RunOutcome::Failed { reason: "Burrowser was busy with another job.".into() });
        assert!(rec.ended_at.is_some());
    }

    #[test]
    fn a_run_during_the_first_engine_download_says_so() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        r.host.engine_downloading.store(true, Ordering::SeqCst);
        let id = r.runner.run_now("a", RunTrigger::Manual).unwrap();
        assert_eq!(r.host.starts(), 0);
        let rec = r.store.last_run("a").unwrap();
        assert_eq!(rec.id, id);
        assert_eq!(
            rec.outcome,
            RunOutcome::Failed { reason: "Burrowser is still downloading its browser engine. Try again in a minute.".into() }
        );
        assert!(r.runner.current().is_none());
        // once it is ready, the next run starts
        r.host.engine_downloading.store(false, Ordering::SeqCst);
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        assert_eq!(r.host.starts(), 1);
    }

    #[test]
    fn missing_identity_fails_with_reason() {
        let mut t = daily("a", 9, Some(at(4, 9, 0, 0)));
        t.scope = ChatScope::Identities { ids: vec!["gone".into()] };
        let r = rig(at(4, 9, 0, 30), vec![t]);
        let id = r.runner.run_now("a", RunTrigger::Manual).unwrap();
        assert_eq!(r.host.starts(), 0);
        let rec = r.store.last_run("a").unwrap();
        assert_eq!(rec.id, id);
        assert_eq!(
            rec.outcome,
            RunOutcome::Failed { reason: "The profiles you picked no longer exist. Pick other profiles for this task.".into() }
        );
        assert!(r.runner.current().is_none());
    }

    #[test]
    fn outcome_written() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        assert_eq!(r.runner.current(), Some(("a".to_string(), Some("run0".to_string()))));
        r.host.finish(0, &[done(true, Some("Checked 3 messages."), None)]);
        let rec = r.store.last_run("a").unwrap();
        assert_eq!(rec.outcome, RunOutcome::Done);
        assert_eq!(rec.trigger, RunTrigger::Manual);
        assert_eq!(rec.summary.as_deref(), Some("Checked 3 messages."));
        assert_eq!(rec.agent_session.as_deref(), Some("sess-9"));
        assert!(rec.ended_at.is_some());
        assert!(r.runner.current().is_none());
        assert_eq!(*r.host.notified.lock().unwrap(), [("Task a".to_string(), RunOutcome::Done)]);
    }

    #[test]
    fn needs_you_from_a_handoff_in_an_identity_the_run_opened() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        // opened from inside start, before the run id is known
        *r.host.open_early.lock().unwrap() = Some("Work".into());
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        let notice = HandoffNotice {
            session_id: "s1".into(),
            identity: "w".into(),
            identity_name: "Work".into(),
            kind: HandoffKind::Login,
            host: "linkedin.com".into(),
            note: None,
        };
        r.runner.on_core_event(&CoreEvent::HandoffStarted { notice: notice.clone() });
        *r.host.handoff.lock().unwrap() = Some(notice);
        r.host.finish(0, &[done(true, Some("Needs a sign-in."), None)]);
        let rec = r.store.last_run("a").unwrap();
        assert_eq!(
            rec.outcome,
            RunOutcome::NeedsYou { kind: "login".into(), identity: "Work".into(), site: Some("linkedin.com".into()), note: None, permission: None }
        );
        // the browser stays open for the person
        assert!(r.host.closed.lock().unwrap().is_empty());
    }

    #[test]
    fn continue_uses_session() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        let mut rec = RunRecord {
            id: "r1".into(),
            task_id: "a".into(),
            trigger: RunTrigger::Scheduled,
            started_at: 1,
            ended_at: Some(2),
            outcome: RunOutcome::NeedsYou { kind: "login".into(), identity: "Work".into(), site: None, note: None, permission: None },
            summary: None,
            agent_session: Some("sess-1".into()),
            cost_usd: None,
            agent: None,
            downloads: Vec::new(),
        };
        r.store.append_run(&rec).unwrap();
        rec.id = "r2".into();
        rec.outcome = RunOutcome::Done;
        r.store.append_run(&rec).unwrap();
        assert_eq!(r.runner.continue_run("a", "r2").unwrap_err().code, "invalid_params");
        assert_eq!(r.runner.continue_run("a", "zz").unwrap_err().code, "not_found");
        let id = r.runner.continue_run("a", "r1").unwrap();
        assert_eq!(r.host.starts(), 1);
        {
            let s = r.host.started.lock().unwrap();
            assert_eq!(s[0].resume.as_deref(), Some("sess-1"));
            assert_eq!(s[0].task_prompt, CONTINUE_PROMPT);
        }
        let last = r.store.last_run("a").unwrap();
        assert_eq!(last.id, id);
        assert_eq!(last.trigger, RunTrigger::Continue);
    }

    #[test]
    fn delete_while_running_stops_first() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        assert!(r.runner.stop("a"));
        assert_eq!(*r.host.stopped.lock().unwrap(), ["run0"]);
        r.store.delete("a").unwrap();
        r.host.finish(0, &[done(false, None, Some("Stopped"))]);
        assert!(r.store.runs("a", 10).is_empty());
        assert!(r.runner.current().is_none());
        assert!(!r.runner.stop("a"));
    }

    #[test]
    fn stopping_a_queued_task_drops_it() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0))), daily("b", 9, Some(at(4, 9, 0, 0)))]);
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        r.runner.run_now("b", RunTrigger::Manual).unwrap();
        assert!(r.runner.stop("b"));
        assert!(!r.runner.waiting("b"));
        r.host.finish(0, &[done(true, None, None)]);
        assert_eq!(r.host.starts(), 1);
    }

    #[test]
    fn nothing_starts_after_shutdown() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0))), daily("b", 9, Some(at(4, 9, 0, 0)))]);
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        r.runner.run_now("b", RunTrigger::Manual).unwrap();
        r.runner.shutdown();
        assert!(!r.runner.waiting("b"));
        // the quit path stops the run; it ends normally
        r.host.finish(0, &[done(false, None, Some("Stopped"))]);
        assert_eq!(r.host.starts(), 1);
        assert_eq!(r.store.last_run("a").unwrap().outcome, RunOutcome::Failed { reason: tr_in("en", STALE_RUNNING_REASON, &[]) });
        // no notification while quitting, and the core closes the browsers itself
        assert!(r.host.notified.lock().unwrap().is_empty());
        assert!(r.host.closed.lock().unwrap().is_empty());
        assert!(r.store.runs("b", 10).is_empty());
        // ticks and runs by hand do nothing either
        r.store.upsert(daily("c", 9, Some(at(3, 9, 0, 0)))).unwrap();
        r.runner.tick();
        assert_eq!(r.runner.run_now("c", RunTrigger::Manual).unwrap_err().code, "closing");
        assert_eq!(r.host.starts(), 1);
        assert!(!r.runner.waiting("c"));
        assert!(r.runner.current().is_none());
    }

    #[test]
    fn stop_while_the_run_is_still_starting() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        let weak = Arc::downgrade(&r.runner);
        *r.host.hook.lock().unwrap() = Some(Box::new(move |_, _| {
            assert!(weak.upgrade().unwrap().stop("a"));
        }));
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        // stopped as soon as start returned the run id
        assert_eq!(*r.host.stopped.lock().unwrap(), ["run0"]);
    }

    #[test]
    fn a_start_error_fails_the_running_record() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0))), daily("b", 9, Some(at(4, 9, 0, 0)))]);
        *r.host.fail_next.lock().unwrap() = Some("Claude is not installed on this computer.".into());
        let id = r.runner.run_now("a", RunTrigger::Manual).unwrap();
        let rec = r.store.last_run("a").unwrap();
        assert_eq!(rec.id, id);
        assert_eq!(rec.outcome, RunOutcome::Failed { reason: "Claude is not installed on this computer.".into() });
        assert!(rec.ended_at.is_some());
        assert_eq!(r.store.runs("a", 10).len(), 1);
        assert!(r.runner.current().is_none());
        // the runner is free for the next one
        r.runner.run_now("b", RunTrigger::Manual).unwrap();
        assert_eq!(r.host.starts(), 1);
    }

    #[test]
    fn a_run_that_ends_before_start_returns() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        *r.host.hook.lock().unwrap() = Some(Box::new(|obs, run_id| {
            obs.event(run_id, &done(true, Some("Quick."), None));
            obs.ended(run_id);
        }));
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        let rec = r.store.last_run("a").unwrap();
        assert_eq!(rec.outcome, RunOutcome::Done);
        assert_eq!(rec.summary.as_deref(), Some("Quick."));
        assert!(r.runner.current().is_none());
        assert!(!r.runner.waiting("a"));
    }

    #[test]
    fn running_from_pick_up_and_the_ui_hears_when_the_run_id_is_known() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        let weak = Arc::downgrade(&r.runner);
        let seen = Arc::new(Mutex::new(None));
        let s2 = seen.clone();
        *r.host.hook.lock().unwrap() = Some(Box::new(move |_, _| {
            *s2.lock().unwrap() = weak.upgrade().unwrap().current();
        }));
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        // while it was being started it was already the current task, without a run id
        assert_eq!(*seen.lock().unwrap(), Some(("a".to_string(), None)));
        assert_eq!(r.runner.current(), Some(("a".to_string(), Some("run0".to_string()))));
        let log = r.host.log.lock().unwrap().clone();
        let started = log.iter().position(|l| l == "start run0").unwrap();
        assert!(log[started + 1..].contains(&"changed a".to_string()), "{log:?}");
    }

    #[test]
    fn a_run_closes_the_browsers_it_opened_unless_it_needs_you() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        *r.host.open_early.lock().unwrap() = Some("Work".into());
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        r.host.finish(0, &[done(true, Some("ok"), None)]);
        assert_eq!(*r.host.closed.lock().unwrap(), [vec!["Work".to_string()]]);
        // failed runs close too
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        r.host.finish(1, &[done(false, None, Some("boom"))]);
        assert_eq!(r.host.closed.lock().unwrap().len(), 2);
        // a run that opened nothing closes nothing
        *r.host.open_early.lock().unwrap() = None;
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        r.host.finish(2, &[done(true, None, None)]);
        assert_eq!(r.host.closed.lock().unwrap().len(), 2);
    }

    #[test]
    fn signed_out_writes_needs_you_without_starting_the_agent() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(3, 9, 0, 0)))]);
        r.host.signed_in.store(false, Ordering::SeqCst);
        r.runner.tick();
        assert_eq!(r.host.starts(), 0);
        assert!(r.runner.current().is_none());
        let rec = r.store.last_run("a").unwrap();
        let signin = RunOutcome::NeedsYou { kind: SIGNIN_KIND.into(), identity: String::new(), site: None, note: None, permission: None };
        assert_eq!(rec.outcome, signin);
        assert!(rec.ended_at.is_some() && rec.agent_session.is_none());
        assert_eq!(*r.host.notified.lock().unwrap(), [("Task a".to_string(), signin)]);
        // signed in again, Continue starts a fresh run with the full instruction
        r.host.signed_in.store(true, Ordering::SeqCst);
        let id = r.runner.continue_run("a", &rec.id).unwrap();
        assert_eq!(r.host.starts(), 1);
        {
            let s = r.host.started.lock().unwrap();
            assert_eq!(s[0].resume, None);
            assert!(s[0].task_prompt.starts_with(TASK_PREAMBLE));
        }
        let last = r.store.last_run("a").unwrap();
        assert_eq!((last.id, last.trigger), (id, RunTrigger::Continue));
    }

    #[test]
    fn continue_refuses_when_the_agent_changed_and_ends_the_handoff() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        let mut rec = RunRecord {
            id: "r1".into(),
            task_id: "a".into(),
            trigger: RunTrigger::Scheduled,
            started_at: 1,
            ended_at: Some(2),
            outcome: RunOutcome::NeedsYou { kind: "captcha".into(), identity: "Work".into(), site: None, note: None, permission: None },
            summary: None,
            agent_session: Some("sess-1".into()),
            cost_usd: None,
            agent: Some(AgentId::Codex),
            downloads: Vec::new(),
        };
        r.store.append_run(&rec).unwrap();
        let e = r.runner.continue_run("a", "r1").unwrap_err();
        assert_eq!((e.code.as_str(), e.message.as_str()), ("invalid_params", tr_in("en", AGENT_CHANGED, &[]).as_str()));
        assert_eq!(r.host.starts(), 0);
        // same agent, and the handoff on Work is still open: it is ended as done first
        rec.id = "r2".into();
        rec.agent = Some(AgentId::Claude);
        r.store.append_run(&rec).unwrap();
        *r.host.handoff.lock().unwrap() = Some(HandoffNotice {
            session_id: "s1".into(),
            identity: "w".into(),
            identity_name: "work".into(),
            kind: HandoffKind::Captcha,
            host: "x.com".into(),
            note: None,
        });
        r.runner.continue_run("a", "r2").unwrap();
        assert_eq!(*r.host.handoffs_done.lock().unwrap(), 1);
        assert_eq!(r.host.starts(), 1);
    }

    #[test]
    fn a_handoff_on_another_identity_is_left_alone_on_continue() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        let rec = RunRecord {
            id: "r1".into(),
            task_id: "a".into(),
            trigger: RunTrigger::Scheduled,
            started_at: 1,
            ended_at: Some(2),
            outcome: RunOutcome::NeedsYou { kind: "login".into(), identity: "Work".into(), site: None, note: None, permission: None },
            summary: None,
            agent_session: Some("sess-1".into()),
            cost_usd: None,
            agent: None,
            downloads: Vec::new(),
        };
        r.store.append_run(&rec).unwrap();
        *r.host.handoff.lock().unwrap() = Some(HandoffNotice {
            session_id: "s9".into(),
            identity: "s".into(),
            identity_name: "Shop".into(),
            kind: HandoffKind::Payment,
            host: "shop.com".into(),
            note: None,
        });
        r.runner.continue_run("a", "r1").unwrap();
        assert_eq!(*r.host.handoffs_done.lock().unwrap(), 0);
    }

    #[test]
    fn re_enabling_or_rescheduling_does_not_run_or_miss_right_away() {
        // paused since three days, its 9:00 slot passed an hour ago
        let mut t = daily("a", 9, Some(at(1, 9, 0, 0)));
        t.enabled = false;
        let r = rig(at(4, 10, 0, 0), vec![t.clone()]);
        let mut on = t.clone();
        on.enabled = true;
        crate::tasks::restart_due(&t, &mut on, at(4, 10, 0, 0).timestamp_millis());
        r.store.upsert(on.clone()).unwrap();
        r.runner.tick();
        assert_eq!(r.host.starts(), 0);
        assert!(r.store.runs("a", 10).is_empty());
        // moved to 8:00, which also passed today
        let mut moved = on.clone();
        moved.schedule = Schedule::Daily { at: HhMm { h: 8, m: 0 } };
        crate::tasks::restart_due(&on, &mut moved, at(4, 10, 0, 0).timestamp_millis());
        r.store.upsert(moved).unwrap();
        r.runner.tick();
        assert_eq!(r.host.starts(), 0);
        assert!(r.store.runs("a", 10).is_empty());
        // tomorrow at 8:00 it runs on time
        r.host.set_now(at(5, 8, 0, 20));
        r.runner.tick();
        assert_eq!(r.host.starts(), 1);
        assert_eq!(r.store.last_run("a").unwrap().trigger, RunTrigger::Scheduled);
    }

    fn bash(id: &str, command: &str) -> PermissionRequest {
        PermissionRequest { id: id.into(), tool: "Bash".into(), input: json!({ "command": command }) }
    }

    fn away() -> PermissionAnswer {
        PermissionAnswer::Deny { message: PERMISSION_DENY.into() }
    }

    fn permission_outcome(req: &PermissionRequest) -> RunOutcome {
        RunOutcome::NeedsYou {
            kind: PERMISSION_KIND.into(),
            identity: String::new(),
            site: None,
            note: Some(crate::task_copy::describe(crate::i18n::lang(), req)),
            permission: Some(req.clone()),
        }
    }

    /// Runs task "a" until it stops on `req`; returns its record id.
    async fn stop_on(r: &Rig, n: usize, req: &PermissionRequest) -> String {
        let run = format!("run{n}");
        assert_eq!(r.host.approvals.ask(&run, req.clone()).await, away());
        r.host.until_stopped(&run);
        r.host.finish(n, &[ChatEvent::Init { session_id: Some("sess-p".into()), model: None, mcp_ok: None }, done(false, None, Some("Stopped"))]);
        r.store.last_run("a").unwrap().id
    }

    #[tokio::test]
    async fn a_permission_request_ends_the_run_as_needs_you() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0))), daily("b", 9, Some(at(4, 9, 0, 0)))]);
        *r.host.open_early.lock().unwrap() = Some("Work".into());
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        r.runner.run_now("b", RunTrigger::Manual).unwrap();
        let req = bash("t1", "ls ~/Documents");
        assert_eq!(r.host.approvals.ask("run0", req.clone()).await, away());
        // a second request while it stops is declined the same way and does not replace the first
        assert_eq!(r.host.approvals.ask("run0", bash("t2", "rm -rf /tmp/x")).await, away());
        r.host.until_stopped("run0");
        assert_eq!(*r.host.stopped.lock().unwrap(), ["run0"]);
        // the stop makes the agent end as "Stopped"; the outcome stays NeedsYou
        r.host.finish(0, &[ChatEvent::Init { session_id: Some("sess-p".into()), model: None, mcp_ok: None }, done(false, None, Some("Stopped"))]);
        let rec = r.store.runs("a", 10).into_iter().next().unwrap();
        assert_eq!(rec.outcome, permission_outcome(&req));
        assert_eq!(rec.agent_session.as_deref(), Some("sess-9"));
        assert!(matches!(&rec.outcome, RunOutcome::NeedsYou { note: Some(n), .. } if n == "Claude wants to run: ls ~/Documents"));
        assert!(r.host.notified.lock().unwrap().contains(&("Task a".to_string(), permission_outcome(&req))));
        // nothing in the browser waits for the person: it is closed, and the queue moves on
        assert_eq!(*r.host.closed.lock().unwrap(), [vec!["Work".to_string()]]);
        assert_eq!(r.host.starts(), 2);
        assert_eq!(r.runner.current().unwrap().0, "b");
    }

    #[tokio::test]
    async fn a_run_that_ends_by_itself_after_the_request_still_needs_you() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        r.runner.permission_grace_ms.store(100, Ordering::SeqCst);
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        let req = bash("t1", "ls");
        assert_eq!(r.host.approvals.ask("run0", req.clone()).await, away());
        r.host.finish(0, &[done(true, Some("Stopped as asked."), None)]);
        assert_eq!(r.store.last_run("a").unwrap().outcome, permission_outcome(&req));
        // the late stop finds the run gone and stops nothing
        std::thread::sleep(std::time::Duration::from_millis(250));
        assert!(r.host.stopped.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn allowing_resumes_the_session_and_pre_approves_only_that_request() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        let req = bash("t1", "ls ~/Documents");
        let rec_id = stop_on(&r, 0, &req).await;
        let id = r.runner.continue_run("a", &rec_id).unwrap();
        assert_eq!(r.host.starts(), 2);
        {
            let s = r.host.started.lock().unwrap();
            assert_eq!(s[1].resume.as_deref(), Some("sess-9"));
            assert_eq!(s[1].task_prompt, PERMISSION_CONTINUE_PROMPT);
            // if the session is gone, a fresh one gets the whole task, as a new run would
            assert_eq!(s[1].fresh_prompt.as_deref(), Some(s[0].task_prompt.as_str()));
            assert_eq!(s[0].fresh_prompt, None);
        }
        assert_eq!(*r.host.pre_approved.lock().unwrap(), [("run1".to_string(), req.clone())]);
        let last = r.store.last_run("a").unwrap();
        assert_eq!((last.id, last.trigger), (id, RunTrigger::Continue));
        // the agent asks again with a new tool_use id: allowed without anyone asked
        assert_eq!(r.host.approvals.ask("run1", bash("t9", "ls ~/Documents")).await, PermissionAnswer::Allow);
        // the same tool with another input still needs the person
        assert_eq!(r.host.approvals.ask("run1", bash("t10", "ls ~/Desktop")).await, away());
        // and so does the same request a second time
        assert_eq!(r.host.approvals.ask("run1", bash("t11", "ls ~/Documents")).await, away());
    }

    #[tokio::test]
    async fn declining_fails_the_run_with_the_request() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        let req = bash("t1", "ls ~/Documents");
        let rec_id = stop_on(&r, 0, &req).await;
        let before = r.store.last_run("a").unwrap();
        r.runner.decline("a", &rec_id).unwrap();
        let rec = r.store.last_run("a").unwrap();
        assert_eq!(rec.outcome, RunOutcome::Failed { reason: "You declined: Claude wants to run: ls ~/Documents".into() });
        assert_eq!((rec.ended_at, rec.agent_session), (before.ended_at, before.agent_session.clone()));
        assert!(r.host.log.lock().unwrap().last().is_some_and(|l| l == "changed a"));
        // nothing started, and it can't be declined or continued again
        assert_eq!(r.host.starts(), 1);
        assert_eq!(r.runner.decline("a", &rec_id).unwrap_err().code, "invalid_params");
        assert_eq!(r.runner.continue_run("a", &rec_id).unwrap_err().code, "invalid_params");
        assert_eq!(r.runner.decline("a", "zz").unwrap_err().code, "not_found");
        assert_eq!(r.runner.decline("nope", &rec_id).unwrap_err().code, "not_found");
        // only a permission request can be declined
        let mut login = before.clone();
        login.id = "r-login".into();
        login.outcome = RunOutcome::NeedsYou { kind: "login".into(), identity: "Work".into(), site: None, note: None, permission: None };
        r.store.append_run(&login).unwrap();
        assert_eq!(r.runner.decline("a", "r-login").unwrap_err().code, "invalid_params");
    }

    #[tokio::test]
    async fn the_request_survives_a_restart() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        let req = PermissionRequest {
            id: "t1".into(),
            tool: "Edit".into(),
            input: json!({ "file_path": "/Users/me/notes/a.md", "old_string": "x", "new_string": "y" }),
        };
        let rec_id = stop_on(&r, 0, &req).await;
        // Burrowser restarts
        let store = Arc::new(TaskStore::open(r._dir.path(), "proj"));
        let rec = store.last_run("a").unwrap();
        assert_eq!(rec.outcome, permission_outcome(&req));
        let host = FakeHost::new(at(4, 10, 0, 0));
        let runner = TaskRunner::new(host.clone(), store);
        runner.continue_run("a", &rec_id).unwrap();
        assert_eq!(host.started.lock().unwrap()[0].resume.as_deref(), Some("sess-9"));
        assert_eq!(*host.pre_approved.lock().unwrap(), [("run0".to_string(), req)]);
    }

    #[tokio::test]
    async fn pre_approval_matches_exactly() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        let cmd = r#"cp "/Users/me/我的 项目/a b.txt" '/tmp/x y/'"#;
        r.host.approvals.pre_approve("run0", bash("t0", cmd));
        for other in [
            r#"cp "/Users/me/我的 项目/a b.txt"  '/tmp/x y/'"#,
            r#"cp '/Users/me/我的 项目/a b.txt' '/tmp/x y/'"#,
            r#"cp "/Users/me/我的项目/a b.txt" '/tmp/x y/'"#,
            r#"cp "/Users/me/我的 项目/a b.txt" '/tmp/x y/' "#,
        ] {
            assert_eq!(r.host.approvals.ask("run0", bash("t1", other)).await, away(), "{other}");
        }
        // another tool with the same input is not it either
        let mut edit = bash("t2", cmd);
        edit.tool = "Write".into();
        assert_eq!(r.host.approvals.ask("run0", edit).await, away());
        assert_eq!(r.host.approvals.ask("run0", bash("t3", cmd)).await, PermissionAnswer::Allow);
    }

    #[tokio::test]
    async fn allowing_twice_is_refused() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        let req = bash("t1", "ls ~/Documents");
        let rec_id = stop_on(&r, 0, &req).await;
        r.runner.continue_run("a", &rec_id).unwrap();
        // the record keeps its note, not the request
        let rec = r.store.runs("a", 10).into_iter().find(|x| x.id == rec_id).unwrap();
        assert!(matches!(&rec.outcome, RunOutcome::NeedsYou { kind, note: Some(_), permission: None, .. } if kind == PERMISSION_KIND));
        // once the resumed run is over, Allow again is refused and starts nothing
        r.host.finish(1, &[done(true, Some("ok"), None)]);
        let e = r.runner.continue_run("a", &rec_id).unwrap_err();
        assert_eq!((e.code.as_str(), e.message.as_str()), ("invalid_params", tr_in("en", ALREADY_ANSWERED, &[]).as_str()));
        assert_eq!(r.host.starts(), 2);
        assert_eq!(r.host.pre_approved.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn declining_after_allow_is_refused() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        let req = bash("t1", "ls ~/Documents");
        let rec_id = stop_on(&r, 0, &req).await;
        r.runner.continue_run("a", &rec_id).unwrap();
        let e = r.runner.decline("a", &rec_id).unwrap_err();
        assert_eq!((e.code.as_str(), e.message.as_str()), ("invalid_params", tr_in("en", ALREADY_ANSWERED, &[]).as_str()));
        let rec = r.store.runs("a", 10).into_iter().find(|x| x.id == rec_id).unwrap();
        assert!(matches!(rec.outcome, RunOutcome::NeedsYou { .. }));
    }

    #[tokio::test]
    async fn the_request_stays_answerable_until_the_resumed_run_has_started() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        let req = bash("t1", "ls ~/Documents");
        let rec_id = stop_on(&r, 0, &req).await;
        let still_open = |r: &Rig| {
            let rec = r.store.runs("a", 10).into_iter().find(|x| x.id == rec_id).unwrap();
            matches!(rec.outcome, RunOutcome::NeedsYou { permission: Some(ref p), .. } if *p == req)
        };
        // the resumed run fails to start: the person can allow again
        *r.host.fail_next.lock().unwrap() = Some("Claude Code is not installed".into());
        r.runner.continue_run("a", &rec_id).unwrap();
        assert_eq!(r.host.starts(), 1);
        assert!(still_open(&r));
        // queued while the app is busy: still open, and a decline drops the queued run
        r.host.busy.store(true, Ordering::SeqCst);
        r.runner.continue_run("a", &rec_id).unwrap();
        assert!(r.runner.waiting("a"));
        assert!(still_open(&r));
        r.runner.decline("a", &rec_id).unwrap();
        assert!(!r.runner.waiting("a"));
        r.host.busy.store(false, Ordering::SeqCst);
        r.runner.tick();
        assert_eq!(r.host.starts(), 1);
        assert!(r.host.pre_approved.lock().unwrap().is_empty());
    }

    /// The request is compared after it went to disk and back: numbers and nested objects
    /// whose keys come in another order still match (serde_json maps compare by content).
    #[tokio::test]
    async fn pre_approval_matches_after_a_disk_round_trip() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0)))]);
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        let stored: serde_json::Value =
            serde_json::from_str(r#"{"command":"sleep 5","timeout":120000,"opts":{"b":[1,{"y":2,"x":1}],"a":true}}"#).unwrap();
        let req = PermissionRequest { id: "t1".into(), tool: "Bash".into(), input: stored };
        let rec_id = stop_on(&r, 0, &req).await;
        let store = Arc::new(TaskStore::open(r._dir.path(), "proj"));
        let host = FakeHost::new(at(4, 10, 0, 0));
        let runner = TaskRunner::new(host.clone(), store);
        runner.continue_run("a", &rec_id).unwrap();
        // the agent sends the same call again, keys in its own order
        let again: serde_json::Value =
            serde_json::from_str(r#"{"opts":{"a":true,"b":[1,{"x":1,"y":2}]},"timeout":120000,"command":"sleep 5"}"#).unwrap();
        let asked = PermissionRequest { id: "t9".into(), tool: "Bash".into(), input: again };
        assert_eq!(host.approvals.ask("run0", asked).await, PermissionAnswer::Allow);
    }

    #[tokio::test]
    async fn allowing_while_the_task_runs_keeps_the_request() {
        let r = rig(at(4, 9, 0, 30), vec![daily("a", 9, Some(at(4, 9, 0, 0))), daily("b", 9, Some(at(4, 9, 0, 0)))]);
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        let req = bash("t1", "ls ~/Documents");
        let rec_id = stop_on(&r, 0, &req).await;
        let still_open = |r: &Rig| {
            let rec = r.store.runs("a", 10).into_iter().find(|x| x.id == rec_id).unwrap();
            matches!(rec.outcome, RunOutcome::NeedsYou { permission: Some(ref p), .. } if *p == req)
        };
        // another run of the task is going
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        let e = r.runner.continue_run("a", &rec_id).unwrap_err();
        assert_eq!((e.code.as_str(), e.message.as_str()), ("invalid_params", tr_in("en", TASK_BUSY, &[]).as_str()));
        assert!(still_open(&r));
        // or waiting behind another task
        r.host.finish(1, &[done(true, None, None)]);
        r.runner.run_now("b", RunTrigger::Manual).unwrap();
        r.runner.run_now("a", RunTrigger::Manual).unwrap();
        assert!(r.runner.waiting("a"));
        assert_eq!(r.runner.continue_run("a", &rec_id).unwrap_err().message, tr_in("en", TASK_BUSY, &[]));
        assert!(still_open(&r));
        r.host.finish(2, &[done(true, None, None)]);
        r.host.finish(3, &[done(true, None, None)]);
        // nothing runs now: Allow works and resumes with the request pre-approved
        r.runner.continue_run("a", &rec_id).unwrap();
        assert!(!still_open(&r));
        assert_eq!(r.host.started.lock().unwrap()[4].task_prompt, PERMISSION_CONTINUE_PROMPT);
        assert_eq!(*r.host.pre_approved.lock().unwrap(), [("run4".to_string(), req.clone())]);
    }
}
