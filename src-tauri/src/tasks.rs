//! Persistent store for scheduled tasks and their run records.
//!
//! `tasks.json` holds the task array. `task-runs/<task_id>.jsonl` holds one run record per
//! line, oldest first, trimmed to [`MAX_RUNS_KEPT`]. Every write goes to a `.tmp` file that is
//! then renamed over the target, so a crash never leaves a half written file.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use burrowser_agents::AgentId;
use burrowser_core::mcp::PermissionRequest;
use serde::{Deserialize, Serialize};

use crate::chat::ChatScope;
use crate::i18n::tr;
use crate::schedule::Schedule;
use crate::shell::CmdError;

/// Most run records kept per task.
pub const MAX_RUNS_KEPT: usize = 50;
/// Most tasks the store holds.
pub const MAX_TASKS: usize = 100;
const MAX_NAME_CHARS: usize = 60;
const MAX_PROMPT_CHARS: usize = 8000;
/// Key of why a run that was going when Burrowser quit did not finish (worded when stored).
pub const STALE_RUNNING_REASON: &str = "err.task.staleRunning";

/// A scheduled agent run. Times are Unix milliseconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub agent: AgentId,
    pub scope: ChatScope,
    pub schedule: Schedule,
    pub enabled: bool,
    pub notify_done: bool,
    pub created_at: i64,
    /// The latest due time already handled, so it is not run twice.
    pub last_due: Option<i64>,
    /// The project the task runs in. Empty only in files written before projects existed;
    /// [`TaskStore::open`] fills it in.
    #[serde(default)]
    pub project_id: String,
}

/// Why a run started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunTrigger {
    Scheduled,
    CatchUp,
    Manual,
    Continue,
}

/// How a run ended, or `Running` while it has not.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RunOutcome {
    Running,
    Done,
    NeedsYou {
        kind: String,
        identity: String,
        site: Option<String>,
        /// What the agent said it needs (its request_human note), if it said anything.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        /// For kind "permission": the request the person has to allow or decline.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permission: Option<PermissionRequest>,
    },
    Failed { reason: String },
    Stopped,
    Missed,
}

/// One execution of a task. Times are Unix milliseconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRecord {
    pub id: String,
    pub task_id: String,
    pub trigger: RunTrigger,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub outcome: RunOutcome,
    pub summary: Option<String>,
    pub agent_session: Option<String>,
    pub cost_usd: Option<f64>,
    /// The agent that ran it; None in records written before this was kept.
    #[serde(default)]
    pub agent: Option<AgentId>,
    /// Files the browser downloaded for this run (absolute paths), oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub downloads: Vec<String>,
}

/// An edit that changes the schedule, or switches a paused task back on, counts from `now_ms`:
/// the edit itself never makes a slot due (a catch-up run) or missed.
pub fn restart_due(old: &Task, edited: &mut Task, now_ms: i64) {
    if old.schedule != edited.schedule || (!old.enabled && edited.enabled) {
        edited.last_due = Some(now_ms.max(old.last_due.unwrap_or(0)));
    }
}

/// `key` takes the error as `{detail}`.
fn io_err(key: &str, e: impl std::fmt::Display) -> CmdError {
    CmdError::new("io", tr(key, &[("detail", &e.to_string())]))
}

fn invalid(key: &str, vars: &[(&str, &str)]) -> CmdError {
    CmdError::new("invalid_params", tr(key, vars))
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Write `bytes` to `path` through a sibling `.tmp` file and a rename.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), CmdError> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut f = fs::File::create(&tmp).map_err(|e| io_err("err.task.write", e))?;
    f.write_all(bytes).map_err(|e| io_err("err.task.write", e))?;
    f.sync_all().map_err(|e| io_err("err.task.write", e))?;
    drop(f);
    fs::rename(&tmp, path).map_err(|e| io_err("err.task.write", e))
}

fn validate(task: &Task) -> Result<(), CmdError> {
    let name = task.name.trim().chars().count();
    if name == 0 {
        return Err(invalid("err.task.noName", &[]));
    }
    if name > MAX_NAME_CHARS {
        return Err(invalid("err.task.nameTooLong", &[("max", &MAX_NAME_CHARS.to_string())]));
    }
    let prompt = task.prompt.trim().chars().count();
    if prompt == 0 {
        return Err(invalid("err.task.noPrompt", &[]));
    }
    if prompt > MAX_PROMPT_CHARS {
        return Err(invalid("err.task.promptTooLong", &[("max", &MAX_PROMPT_CHARS.to_string())]));
    }
    Ok(())
}

/// Disk store for tasks and runs. Share it with `Arc`.
pub struct TaskStore {
    dir: PathBuf,
    tasks: Mutex<Vec<Task>>,
}

impl TaskStore {
    /// Open the store in `dir`. A corrupt `tasks.json` is renamed to
    /// `tasks.json.broken-<unix millis>` and the store starts empty. Runs left `Running` by a
    /// previous process become `Failed` and are written back at once. Tasks without a project
    /// move to `default_project` and are written back too.
    pub fn open(dir: &Path, default_project: &str) -> TaskStore {
        let _ = fs::create_dir_all(dir);
        let path = dir.join("tasks.json");
        let mut tasks = match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Vec<Task>>(&bytes) {
                Ok(t) => t,
                Err(e) => {
                    let broken = dir.join(format!("tasks.json.broken-{}", now_ms()));
                    log::warn!("tasks.json is unreadable ({e}); keeping it as {}", broken.display());
                    let _ = fs::rename(&path, &broken);
                    Vec::new()
                }
            },
            Err(_) => Vec::new(),
        };
        let mut moved = false;
        for t in tasks.iter_mut().filter(|t| t.project_id.is_empty()) {
            t.project_id = default_project.to_string();
            moved = true;
        }
        let store = TaskStore { dir: dir.to_path_buf(), tasks: Mutex::new(tasks) };
        if moved {
            let snapshot = store.lock().clone();
            if let Err(e) = store.save_tasks(&snapshot) {
                log::warn!("could not save tasks: {}", e.message);
            }
        }
        store.fix_stale_running();
        store
    }

    fn runs_dir(&self) -> PathBuf {
        self.dir.join("task-runs")
    }

    fn runs_path(&self, task_id: &str) -> PathBuf {
        let safe: String = task_id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        self.runs_dir().join(format!("{safe}.jsonl"))
    }

    fn read_runs(&self, task_id: &str) -> Vec<RunRecord> {
        let Ok(text) = fs::read_to_string(self.runs_path(task_id)) else {
            return Vec::new();
        };
        text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
    }

    fn write_runs(&self, task_id: &str, runs: &[RunRecord]) -> Result<(), CmdError> {
        fs::create_dir_all(self.runs_dir()).map_err(|e| io_err("err.task.write", e))?;
        let mut out = String::new();
        for r in runs {
            out.push_str(&serde_json::to_string(r).map_err(|e| io_err("err.task.write", e))?);
            out.push('\n');
        }
        write_atomic(&self.runs_path(task_id), out.as_bytes())
    }

    fn fix_stale_running(&self) {
        let Ok(entries) = fs::read_dir(self.runs_dir()) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else { continue };
            let mut runs: Vec<RunRecord> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
            let now = now_ms();
            let mut changed = false;
            for r in runs.iter_mut().filter(|r| r.outcome == RunOutcome::Running) {
                r.outcome = RunOutcome::Failed { reason: tr(STALE_RUNNING_REASON, &[]) };
                r.ended_at = Some(now);
                changed = true;
            }
            if changed {
                let task_id = runs[0].task_id.clone();
                if let Err(e) = self.write_runs(&task_id, &runs) {
                    log::warn!("could not repair stale runs: {}", e.message);
                }
            }
        }
    }

    fn save_tasks(&self, tasks: &[Task]) -> Result<(), CmdError> {
        let json = serde_json::to_vec_pretty(tasks).map_err(|e| io_err("err.task.write", e))?;
        write_atomic(&self.dir.join("tasks.json"), &json)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Task>> {
        self.tasks.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn list(&self) -> Vec<Task> {
        self.lock().clone()
    }

    pub fn get(&self, id: &str) -> Option<Task> {
        self.lock().iter().find(|t| t.id == id).cloned()
    }

    /// Insert or replace a task by id after validating it. The stored `last_due` is kept when
    /// the incoming one is missing or older, so an edit never makes a handled slot run again.
    pub fn upsert(&self, mut task: Task) -> Result<(), CmdError> {
        validate(&task)?;
        let mut tasks = self.lock();
        let mut next = tasks.clone();
        match next.iter_mut().find(|t| t.id == task.id) {
            Some(slot) => {
                if slot.last_due > task.last_due {
                    task.last_due = slot.last_due;
                }
                *slot = task;
            }
            None => {
                if next.len() >= MAX_TASKS {
                    return Err(invalid("err.task.tooMany", &[("max", &MAX_TASKS.to_string())]));
                }
                next.push(task);
            }
        }
        self.save_tasks(&next)?;
        *tasks = next;
        Ok(())
    }

    /// Sets only the task's `last_due`. An unknown id is `not_found`.
    pub fn set_last_due(&self, id: &str, ms: i64) -> Result<(), CmdError> {
        let mut tasks = self.lock();
        let mut next = tasks.clone();
        let Some(slot) = next.iter_mut().find(|t| t.id == id) else {
            return Err(CmdError::new("not_found", tr("err.task.gone", &[])));
        };
        slot.last_due = Some(ms);
        self.save_tasks(&next)?;
        *tasks = next;
        Ok(())
    }

    /// Moves every task of project `from` to project `to` (its project was removed); returns the
    /// ids of the moved tasks.
    pub fn move_project(&self, from: &str, to: &str) -> Result<Vec<String>, CmdError> {
        let mut tasks = self.lock();
        let mut next = tasks.clone();
        let mut moved = vec![];
        for t in next.iter_mut().filter(|t| t.project_id == from) {
            t.project_id = to.to_string();
            moved.push(t.id.clone());
        }
        if !moved.is_empty() {
            self.save_tasks(&next)?;
            *tasks = next;
        }
        Ok(moved)
    }

    /// Remove a task and its run records. An unknown id is not an error.
    pub fn delete(&self, id: &str) -> Result<(), CmdError> {
        let mut tasks = self.lock();
        let next: Vec<Task> = tasks.iter().filter(|t| t.id != id).cloned().collect();
        self.save_tasks(&next)?;
        *tasks = next;
        match fs::remove_file(self.runs_path(id)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_err("err.task.deleteRuns", e)),
        }
    }

    /// Add a run, dropping the oldest records beyond [`MAX_RUNS_KEPT`].
    pub fn append_run(&self, run: &RunRecord) -> Result<(), CmdError> {
        let _guard = self.lock();
        let mut runs = self.read_runs(&run.task_id);
        runs.push(run.clone());
        if runs.len() > MAX_RUNS_KEPT {
            let drop = runs.len() - MAX_RUNS_KEPT;
            runs.drain(..drop);
        }
        self.write_runs(&run.task_id, &runs)
    }

    /// Replace the stored record that has the same id as `run`.
    pub fn update_run(&self, run: &RunRecord) -> Result<(), CmdError> {
        let _guard = self.lock();
        let mut runs = self.read_runs(&run.task_id);
        let Some(slot) = runs.iter_mut().find(|r| r.id == run.id) else {
            return Err(CmdError::new("not_found", tr("err.run.gone", &[])));
        };
        *slot = run.clone();
        self.write_runs(&run.task_id, &runs)
    }

    /// The newest `limit` runs of a task, newest first.
    pub fn runs(&self, task_id: &str, limit: usize) -> Vec<RunRecord> {
        let _guard = self.lock();
        self.read_runs(task_id).into_iter().rev().take(limit).collect()
    }

    pub fn last_run(&self, task_id: &str) -> Option<RunRecord> {
        self.runs(task_id, 1).into_iter().next()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str) -> Task {
        Task {
            id: id.into(),
            name: format!("Task {id}"),
            prompt: "Check the inbox".into(),
            agent: AgentId::Claude,
            scope: ChatScope::Group { name: "work".into() },
            schedule: Schedule::Manual,
            enabled: true,
            notify_done: false,
            created_at: 1,
            last_due: None,
            project_id: "p1".into(),
        }
    }

    fn run(id: &str, task_id: &str, outcome: RunOutcome) -> RunRecord {
        RunRecord {
            id: id.into(),
            task_id: task_id.into(),
            trigger: RunTrigger::Manual,
            started_at: 10,
            ended_at: None,
            outcome,
            summary: None,
            agent_session: None,
            cost_usd: None,
            agent: None,
            downloads: Vec::new(),
        }
    }

    #[test]
    fn roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path(), "dp");
        let mut b = task("b");
        b.scope = ChatScope::Identities { ids: vec!["x".into()] };
        store.upsert(task("a")).unwrap();
        store.upsert(b).unwrap();
        let before = store.list();
        let again = TaskStore::open(dir.path(), "dp");
        assert_eq!(again.list(), before);
        assert_eq!(again.list().len(), 2);
        assert_eq!(again.get("a").unwrap().name, "Task a");
    }

    #[test]
    fn runs_newest_first_and_trimmed() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path(), "dp");
        for i in 0..55 {
            store.append_run(&run(&format!("r{i}"), "t", RunOutcome::Done)).unwrap();
        }
        let runs = store.runs("t", 100);
        assert_eq!(runs.len(), 50);
        assert_eq!(runs[0].id, "r54");
        assert_eq!(runs[49].id, "r5");
        assert_eq!(store.runs("t", 3).len(), 3);
    }

    #[test]
    fn update_run_replaces_by_id() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path(), "dp");
        let mut r = run("r1", "t", RunOutcome::Running);
        store.append_run(&r).unwrap();
        r.outcome = RunOutcome::Done;
        store.update_run(&r).unwrap();
        assert_eq!(store.last_run("t").unwrap().outcome, RunOutcome::Done);
        assert_eq!(store.runs("t", 10).len(), 1);
    }

    #[test]
    fn stale_running_becomes_failed() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path(), "dp");
        store.append_run(&run("r1", "t", RunOutcome::Running)).unwrap();
        drop(store);
        let store = TaskStore::open(dir.path(), "dp");
        let r = store.last_run("t").unwrap();
        assert_eq!(r.outcome, RunOutcome::Failed { reason: "Burrowser quit while this was running.".into() });
        assert!(r.ended_at.is_some());
        // Written back to disk, not just patched in memory.
        let text = fs::read_to_string(dir.path().join("task-runs/t.jsonl")).unwrap();
        assert!(text.contains("\"status\":\"failed\""));
    }

    #[test]
    fn corrupt_file_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("tasks.json"), "not json").unwrap();
        let store = TaskStore::open(dir.path(), "dp");
        assert!(store.list().is_empty());
        let broken: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("tasks.json.broken-"))
            .collect();
        assert_eq!(broken.len(), 1);
        assert_eq!(fs::read_to_string(broken[0].path()).unwrap(), "not json");
        assert!(!dir.path().join("tasks.json").exists());
    }

    #[test]
    fn delete_removes_runs() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path(), "dp");
        store.upsert(task("a")).unwrap();
        store.append_run(&run("r1", "a", RunOutcome::Done)).unwrap();
        store.delete("a").unwrap();
        assert!(store.get("a").is_none());
        assert!(store.runs("a", 10).is_empty());
        assert!(!dir.path().join("task-runs/a.jsonl").exists());
        assert!(TaskStore::open(dir.path(), "dp").list().is_empty());
    }

    #[test]
    fn validates_lengths() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path(), "dp");
        let mut t = task("a");
        t.name = "   ".into();
        assert_eq!(store.upsert(t).unwrap_err().code, "invalid_params");
        let mut t = task("a");
        t.name = "x".repeat(61);
        assert_eq!(store.upsert(t).unwrap_err().code, "invalid_params");
        let mut t = task("a");
        t.prompt = "".into();
        assert_eq!(store.upsert(t).unwrap_err().code, "invalid_params");
        let mut t = task("a");
        t.prompt = "y".repeat(8001);
        assert_eq!(store.upsert(t).unwrap_err().code, "invalid_params");
        let mut t = task("a");
        t.name = "n".repeat(60);
        t.prompt = "y".repeat(8000);
        store.upsert(t).unwrap();
        assert!(store.list().len() == 1);
    }

    #[test]
    fn caps_task_count() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path(), "dp");
        for i in 0..MAX_TASKS {
            store.upsert(task(&i.to_string())).unwrap();
        }
        assert_eq!(store.upsert(task("extra")).unwrap_err().code, "invalid_params");
        store.upsert(task("0")).unwrap();
    }

    #[test]
    fn set_last_due_changes_only_that_field() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path(), "dp");
        store.upsert(task("a")).unwrap();
        let mut edited = task("a");
        edited.name = "Edited".into();
        store.upsert(edited).unwrap();
        store.set_last_due("a", 500).unwrap();
        let a = TaskStore::open(dir.path(), "dp").get("a").unwrap();
        assert_eq!(a.name, "Edited");
        assert_eq!(a.last_due, Some(500));
        assert_eq!(store.set_last_due("zz", 1).unwrap_err().code, "not_found");
    }

    #[test]
    fn upsert_never_rewinds_last_due() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path(), "dp");
        store.upsert(task("a")).unwrap();
        store.set_last_due("a", 500).unwrap();
        // an edit made from an older copy
        let mut old = task("a");
        old.name = "Renamed".into();
        store.upsert(old.clone()).unwrap();
        assert_eq!(store.get("a").unwrap().last_due, Some(500));
        assert_eq!(store.get("a").unwrap().name, "Renamed");
        old.last_due = Some(100);
        store.upsert(old.clone()).unwrap();
        assert_eq!(store.get("a").unwrap().last_due, Some(500));
        old.last_due = Some(900);
        store.upsert(old).unwrap();
        assert_eq!(store.get("a").unwrap().last_due, Some(900));
    }

    #[test]
    fn outcome_wire_format() {
        let j = serde_json::to_string(&RunOutcome::NeedsYou { kind: "login".into(), identity: "i".into(), site: None, note: None, permission: None })
            .unwrap();
        assert!(j.contains("\"status\":\"needs_you\""));
        assert!(!j.contains("note"));
        let j = serde_json::to_string(&RunTrigger::CatchUp).unwrap();
        assert_eq!(j, "\"catch_up\"");
    }

    #[test]
    fn old_records_without_note_or_agent_still_read() {
        let line = r#"{"id":"r","taskId":"t","trigger":"manual","startedAt":1,"endedAt":2,"outcome":{"status":"needs_you","kind":"manual","identity":"Work","site":null},"summary":null,"agentSession":null,"costUsd":null}"#;
        let r: RunRecord = serde_json::from_str(line).unwrap();
        assert_eq!(r.outcome, RunOutcome::NeedsYou { kind: "manual".into(), identity: "Work".into(), site: None, note: None, permission: None });
        assert_eq!(r.agent, None);
        let mut r2 = r.clone();
        r2.outcome = RunOutcome::NeedsYou { kind: "manual".into(), identity: "Work".into(), site: None, note: Some("Pick a size".into()), permission: None };
        r2.agent = Some(AgentId::Claude);
        let back: RunRecord = serde_json::from_str(&serde_json::to_string(&r2).unwrap()).unwrap();
        assert_eq!(back, r2);
    }

    #[test]
    fn a_new_schedule_or_switching_back_on_counts_from_now() {
        let mut old = task("a");
        old.schedule = Schedule::Daily { at: crate::schedule::HhMm { h: 9, m: 0 } };
        old.last_due = Some(100);
        // only the name changed: the slot bookkeeping stays
        let mut e = old.clone();
        e.name = "Renamed".into();
        restart_due(&old, &mut e, 5000);
        assert_eq!(e.last_due, Some(100));
        // a new schedule
        let mut e = old.clone();
        e.schedule = Schedule::Daily { at: crate::schedule::HhMm { h: 10, m: 0 } };
        restart_due(&old, &mut e, 5000);
        assert_eq!(e.last_due, Some(5000));
        // paused, then switched back on
        old.enabled = false;
        let mut e = old.clone();
        e.enabled = true;
        restart_due(&old, &mut e, 5000);
        assert_eq!(e.last_due, Some(5000));
        // switched off: nothing to restart
        let mut on = old.clone();
        on.enabled = true;
        let mut e = on.clone();
        e.enabled = false;
        restart_due(&on, &mut e, 5000);
        assert_eq!(e.last_due, Some(100));
    }

    #[test]
    fn tasks_of_a_removed_project_move_to_another() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::open(dir.path(), "dp");
        store.upsert(task("a")).unwrap();
        store.upsert(task("b")).unwrap();
        let mut other = task("c");
        other.project_id = "p2".into();
        store.upsert(other).unwrap();
        assert_eq!(store.move_project("p1", "dp").unwrap(), vec!["a".to_string(), "b".to_string()]);
        assert_eq!(store.get("a").unwrap().project_id, "dp");
        assert_eq!(store.get("c").unwrap().project_id, "p2");
        assert!(TaskStore::open(dir.path(), "dp").list().iter().all(|t| t.project_id != "p1"), "written");
        assert!(store.move_project("p1", "dp").unwrap().is_empty());
    }

    #[test]
    fn old_tasks_move_to_the_default_project() {
        let dir = tempfile::tempdir().unwrap();
        let old = serde_json::json!([{
            "id": "a", "name": "Old", "prompt": "p", "agent": "claude",
            "scope": {"kind": "all"}, "schedule": serde_json::to_value(Schedule::Manual).unwrap(),
            "enabled": true, "notifyDone": false, "createdAt": 1, "lastDue": null
        }]);
        fs::write(dir.path().join("tasks.json"), serde_json::to_vec(&old).unwrap()).unwrap();
        let store = TaskStore::open(dir.path(), "dp");
        assert_eq!(store.get("a").unwrap().project_id, "dp");
        let written: serde_json::Value = serde_json::from_slice(&fs::read(dir.path().join("tasks.json")).unwrap()).unwrap();
        assert_eq!(written[0]["projectId"], "dp");
    }
}
