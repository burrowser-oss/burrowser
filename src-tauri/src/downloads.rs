//! Browser downloads in projects. The core asks where a browser's downloads go, by the run key of
//! its latest user; a run's go to `downloads/` in the run's project, everyone else's (the person,
//! agents on the main token) to `downloads/` in the default project. A download a run started is
//! shown in that run's conversation, or kept in its task run record.

use crate::core_api::{CoreEvent, DownloadState};
use crate::shell::Shell;
use burrowser_agents::ChatEvent;
use burrowser_core::downloads::DownloadDirFn;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, Weak};

/// The folder downloads go to inside a project.
pub const DOWNLOADS: &str = "downloads";

/// Answers the core's question. Made before the core; the shell is set once it exists (until
/// then there is no answer and browsers keep their folder).
#[derive(Default)]
pub struct DownloadDirs(OnceLock<Weak<Shell>>);

impl DownloadDirs {
    pub fn set_shell(&self, shell: Weak<Shell>) {
        let _ = self.0.set(shell);
    }

    pub fn resolver(self: &Arc<Self>) -> DownloadDirFn {
        let me = self.clone();
        Arc::new(move |run: Option<&str>| me.resolve(run))
    }

    fn resolve(&self, run_key: Option<&str>) -> Option<PathBuf> {
        let shell = self.0.get()?.upgrade()?;
        let default = shell.projects.default_project().path;
        let keys = shell.run_keys.lock().unwrap().clone();
        let projects = shell.run_projects.lock().unwrap();
        Some(dir_for(run_key, &keys, &projects, &default))
    }
}

/// `downloads/` of the project of the run with this key (run key -> run id -> project folder),
/// or of `default` for no run, a run Burrowser does not know, or a project whose folder is gone
/// (it is not made again just for a download).
pub fn dir_for(run_key: Option<&str>, keys: &HashMap<String, String>, run_projects: &HashMap<String, PathBuf>, default: &Path) -> PathBuf {
    let project = run_key
        .and_then(|k| keys.get(k))
        .and_then(|run| run_projects.get(run))
        .filter(|p| p.is_dir())
        .map(PathBuf::as_path)
        .unwrap_or(default);
    project.join(DOWNLOADS)
}

/// The run id a finished download is for: completed ones of a run Burrowser knows.
pub fn run_of(ev: &CoreEvent, keys: &HashMap<String, String>) -> Option<(String, String)> {
    match ev {
        CoreEvent::Download { run: Some(key), path, state: DownloadState::Completed, .. } => {
            keys.get(key).map(|run| (run.clone(), path.clone()))
        }
        _ => None,
    }
}

/// Shows a download in the conversation of the run that started it and tells a task run.
pub fn on_core_event(shell: &Shell, ev: &CoreEvent) {
    let keys = shell.run_keys.lock().unwrap().clone();
    let Some((run_id, path)) = run_of(ev, &keys) else { return };
    let chat = ChatEvent::Download { path };
    crate::chat::emit_chat(&shell.app, &run_id, &chat);
    if let Some(r) = shell.runner.get() {
        r.on_chat_event(&run_id, &chat);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn maps(root: &Path) -> (HashMap<String, String>, HashMap<String, PathBuf>) {
        let keys = [("k1", "r1"), ("k2", "r2"), ("k3", "r3")].iter().map(|(k, r)| (k.to_string(), r.to_string())).collect();
        let alpha = root.join("My Project \u{9879}\u{76ee}");
        std::fs::create_dir_all(&alpha).unwrap();
        let projects = [("r1", alpha), ("r2", root.join("gone"))].into_iter().map(|(r, p)| (r.to_string(), p)).collect();
        (keys, projects)
    }

    #[test]
    fn a_runs_downloads_go_to_its_project_and_everyone_elses_to_the_default() {
        let root = tempfile::tempdir().unwrap();
        let default = root.path().join("Burrowser");
        let (keys, projects) = maps(root.path());
        assert_eq!(dir_for(Some("k1"), &keys, &projects, &default), root.path().join("My Project \u{9879}\u{76ee}").join("downloads"));
        // the person or an external agent
        assert_eq!(dir_for(None, &keys, &projects, &default), default.join("downloads"));
        // a project folder that is gone, a run without a project, a key nobody knows
        assert_eq!(dir_for(Some("k2"), &keys, &projects, &default), default.join("downloads"));
        assert_eq!(dir_for(Some("k3"), &keys, &projects, &default), default.join("downloads"));
        assert_eq!(dir_for(Some("nope"), &keys, &projects, &default), default.join("downloads"));
    }

    #[test]
    fn only_completed_downloads_of_known_runs_reach_a_conversation() {
        let root = tempfile::tempdir().unwrap();
        let (keys, _) = maps(root.path());
        let ev = |run: Option<&str>, state| CoreEvent::Download {
            session_id: "s".into(),
            run: run.map(str::to_string),
            path: "/p/a b \u{9879}.pdf".into(),
            state,
        };
        assert_eq!(run_of(&ev(Some("k1"), DownloadState::Completed), &keys), Some(("r1".into(), "/p/a b \u{9879}.pdf".into())));
        assert_eq!(run_of(&ev(Some("k1"), DownloadState::Canceled), &keys), None);
        assert_eq!(run_of(&ev(Some("nope"), DownloadState::Completed), &keys), None);
        assert_eq!(run_of(&ev(None, DownloadState::Completed), &keys), None);
    }
}
