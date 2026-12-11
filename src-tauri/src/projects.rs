//! Persistent store for projects: folders that conversations and scheduled tasks belong to.
//!
//! `projects.json` holds the project array. The default project always exists and lives in
//! `~/Burrowser`. Only the folder's existence is ever checked, never its contents.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::i18n::tr;
use crate::shell::CmdError;
use crate::tasks::write_atomic;

const FILE_NAME: &str = "projects.json";
const DEFAULT_FOLDER: &str = "Burrowser";
const MAX_NAME_CHARS: usize = 80;

/// Text of the `AGENTS.md` written into every project made by [`ProjectStore::create`].
pub const AGENTS_TEMPLATE: &str = "\
# Project rules

This file is the rules of this project. Agents read it before they start. You can edit it.

## Folders

- Start one folder per piece of work, named `<topic>-<date>/`, for example `competitor-prices-2026-12-07/`.
- Inside it keep the parts apart: scripts in `scripts/`, raw data in `raw/`, analysis in `analysis/`, the report in `report/`.
- Never mix raw data with results. Raw data is not edited after it is saved.

## Downloads

- Files downloaded by the browser land in `downloads/`.
- Once a download is used, move it into the folder of the work it belongs to.
";

/// Event: the project list changed (no payload).
pub const EV_PROJECTS: &str = "bw://projects";

/// A project. Times are Unix milliseconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub created_at: i64,
    pub is_default: bool,
}

/// A project as the UI sees it; `missing` is true when its folder is gone.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectView {
    #[serde(flatten)]
    pub project: Project,
    pub missing: bool,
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

fn new_project(name: String, path: PathBuf, is_default: bool) -> Project {
    Project { id: uuid::Uuid::new_v4().simple().to_string(), name, path, created_at: now_ms(), is_default }
}

/// Whether the project's folder is there. The default project is never missing: its folder is
/// made again when it is gone.
fn present(p: &Project) -> bool {
    if p.path.is_dir() {
        return true;
    }
    p.is_default && fs::create_dir_all(&p.path).inspect_err(|e| log::warn!("could not create {}: {e}", p.path.display())).is_ok()
}

fn folder_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

fn clean_name(name: &str) -> Result<String, CmdError> {
    let name = name.trim();
    let n = name.chars().count();
    if n == 0 {
        return Err(invalid("err.project.noName", &[]));
    }
    if n > MAX_NAME_CHARS {
        return Err(invalid("err.project.nameTooLong", &[("max", &MAX_NAME_CHARS.to_string())]));
    }
    Ok(name.to_string())
}

fn canonical_dir(path: &Path) -> Result<PathBuf, CmdError> {
    let canon = fs::canonicalize(path)
        .map_err(|_| CmdError::new("not_found", tr("err.project.noFolder", &[("path", &path.display().to_string())])))?;
    if !canon.is_dir() {
        return Err(CmdError::new("not_found", tr("err.project.notFolder", &[("path", &path.display().to_string())])));
    }
    Ok(canon)
}

/// Disk store for projects.
pub struct ProjectStore {
    dir: PathBuf,
    projects: Mutex<Vec<Project>>,
}

impl ProjectStore {
    /// Open the store in `data_dir`. A corrupt `projects.json` is renamed to
    /// `projects.json.broken-<unix millis>` and the store starts empty. When there is no default
    /// project, `home/Burrowser` is made (the folder too, if missing) and written back.
    pub fn open(data_dir: &Path, home: &Path) -> ProjectStore {
        let _ = fs::create_dir_all(data_dir);
        let path = data_dir.join(FILE_NAME);
        let mut projects = match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Vec<Project>>(&bytes) {
                Ok(p) => p,
                Err(e) => {
                    let broken = data_dir.join(format!("{FILE_NAME}.broken-{}", now_ms()));
                    log::warn!("projects.json is unreadable ({e}); keeping it as {}", broken.display());
                    let _ = fs::rename(&path, &broken);
                    Vec::new()
                }
            },
            Err(_) => Vec::new(),
        };
        let mut changed = false;
        if !projects.iter().any(|p| p.is_default) {
            let folder = home.join(DEFAULT_FOLDER);
            if let Err(e) = fs::create_dir_all(&folder) {
                log::warn!("could not create {}: {e}", folder.display());
            }
            let folder = fs::canonicalize(&folder).unwrap_or(folder);
            projects.push(new_project(DEFAULT_FOLDER.to_string(), folder, true));
            changed = true;
        }
        let store = ProjectStore { dir: data_dir.to_path_buf(), projects: Mutex::new(projects) };
        if changed {
            let snapshot = store.lock().clone();
            if let Err(e) = store.save(&snapshot) {
                log::warn!("could not save projects: {}", e.message);
            }
        }
        store
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Project>> {
        self.projects.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn save(&self, projects: &[Project]) -> Result<(), CmdError> {
        let json = serde_json::to_vec_pretty(projects).map_err(|e| io_err("err.project.write", e))?;
        write_atomic(&self.dir.join(FILE_NAME), &json)
    }

    /// Default project first, the rest oldest first.
    pub fn list(&self) -> Vec<ProjectView> {
        let mut all = self.lock().clone();
        all.sort_by_key(|p| (!p.is_default, p.created_at));
        all.into_iter()
            .map(|project| {
                let missing = !present(&project);
                ProjectView { project, missing }
            })
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<Project> {
        self.lock().iter().find(|p| p.id == id).cloned()
    }

    pub fn default_project(&self) -> Project {
        let projects = self.lock();
        projects.iter().find(|p| p.is_default).or_else(|| projects.first()).cloned().expect("a default project always exists")
    }

    fn insert(&self, project: Project, skip_id: Option<&str>) -> Result<Project, CmdError> {
        let mut projects = self.lock();
        if projects.iter().any(|p| Some(p.id.as_str()) != skip_id && p.path == project.path) {
            return Err(CmdError::new("already_added", tr("err.project.alreadyAdded", &[])));
        }
        let mut next = projects.clone();
        next.push(project.clone());
        self.save(&next)?;
        *projects = next;
        Ok(project)
    }

    /// Add an existing folder as a project named after the folder.
    pub fn add(&self, path: &Path) -> Result<Project, CmdError> {
        let canon = canonical_dir(path)?;
        let name = clean_name(&folder_name(&canon)).unwrap_or_else(|_| "Project".to_string());
        self.insert(new_project(name, canon, false), None)
    }

    /// Make `parent/name`, write the `AGENTS.md` template into it and add it as a project.
    pub fn create(&self, name: &str, parent: &Path) -> Result<Project, CmdError> {
        let name = clean_name(name)?;
        if name == "." || name == ".." || name.contains(['/', '\\']) {
            return Err(invalid("err.project.slashes", &[]));
        }
        let parent = canonical_dir(parent)?;
        let folder = parent.join(&name);
        if folder.exists() {
            let empty = fs::read_dir(&folder).map(|mut d| d.next().is_none()).unwrap_or(false);
            if !empty {
                return Err(CmdError::new("already_exists", tr("err.project.notEmpty", &[("path", &folder.display().to_string())])));
            }
        }
        fs::create_dir_all(&folder).map_err(|e| io_err("err.project.createFolder", e))?;
        let canon = canonical_dir(&folder)?;
        if self.lock().iter().any(|p| p.path == canon) {
            return Err(CmdError::new("already_added", tr("err.project.alreadyAdded", &[])));
        }
        fs::write(canon.join("AGENTS.md"), AGENTS_TEMPLATE).map_err(|e| io_err("err.project.writeAgents", e))?;
        self.insert(new_project(name, canon, false), None)
    }

    fn update(&self, id: &str, edit: impl FnOnce(&mut Project) -> Result<(), CmdError>) -> Result<Project, CmdError> {
        let mut projects = self.lock();
        let mut next = projects.clone();
        let slot = next.iter_mut().find(|p| p.id == id).ok_or_else(|| CmdError::new("not_found", tr("err.project.gone", &[])))?;
        edit(slot)?;
        let updated = slot.clone();
        self.save(&next)?;
        *projects = next;
        Ok(updated)
    }

    pub fn rename(&self, id: &str, name: &str) -> Result<Project, CmdError> {
        let name = clean_name(name)?;
        self.update(id, |p| {
            p.name = name;
            Ok(())
        })
    }

    /// Point a project at another folder (it was moved). The name stays.
    pub fn relocate(&self, id: &str, path: &Path) -> Result<Project, CmdError> {
        let canon = canonical_dir(path)?;
        if self.lock().iter().any(|p| p.id != id && p.path == canon) {
            return Err(CmdError::new("already_added", tr("err.project.alreadyAdded", &[])));
        }
        self.update(id, |p| {
            p.path = canon;
            Ok(())
        })
    }

    /// Whether `remove` would forget this project: it exists and is not the default one.
    pub fn check_removable(&self, id: &str) -> Result<(), CmdError> {
        let Some(found) = self.get(id) else {
            return Err(CmdError::new("not_found", tr("err.project.gone", &[])));
        };
        if found.is_default {
            return Err(invalid("err.project.defaultRemove", &[]));
        }
        Ok(())
    }

    /// Forget a project. The folder is left alone. The default project cannot be removed.
    pub fn remove(&self, id: &str) -> Result<(), CmdError> {
        self.check_removable(id)?;
        let mut projects = self.lock();
        let next: Vec<Project> = projects.iter().filter(|p| p.id != id).cloned().collect();
        self.save(&next)?;
        *projects = next;
        Ok(())
    }

    /// `path` with links resolved, if it is inside a project folder: the only paths Burrowser
    /// shows in the file manager for a download.
    pub fn reveal_target(&self, path: &Path) -> Result<PathBuf, CmdError> {
        let outside = || CmdError::new("outside_projects", tr("err.project.outside", &[]));
        if !path.is_absolute() {
            return Err(outside());
        }
        let target = fs::canonicalize(path)
            .map_err(|_| CmdError::new("not_found", tr("err.file.gone", &[("path", &path.display().to_string())])))?;
        let roots: Vec<PathBuf> = self.lock().iter().map(|p| p.path.clone()).collect();
        // component-wise: a sibling folder whose name starts like a project's is not inside it
        if roots.iter().filter_map(|r| fs::canonicalize(r).ok()).any(|root| target.starts_with(&root)) {
            Ok(target)
        } else {
            Err(outside())
        }
    }

    /// The folder a run in this project works in.
    pub fn path_for_run(&self, id: &str) -> Result<PathBuf, CmdError> {
        let project = self.get(id).ok_or_else(|| CmdError::new("not_found", tr("err.project.gone", &[])))?;
        if !present(&project) {
            return Err(CmdError::new(
                "project_missing",
                tr("err.project.missing", &[("name", &project.name)]),
            ));
        }
        Ok(project.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open() -> (tempfile::TempDir, tempfile::TempDir, ProjectStore) {
        let data = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = ProjectStore::open(data.path(), home.path());
        (data, home, store)
    }

    #[test]
    fn first_open_creates_the_default_project() {
        let (_d, home, store) = open();
        let list = store.list();
        assert_eq!(list.len(), 1);
        assert!(list[0].project.is_default);
        assert!(!list[0].missing);
        assert_eq!(list[0].project.path, fs::canonicalize(home.path().join("Burrowser")).unwrap());
        assert!(home.path().join("Burrowser").is_dir());
    }

    #[test]
    fn reopen_keeps_projects_and_ids() {
        let (data, home, store) = open();
        let extra = tempfile::tempdir().unwrap();
        let added = store.add(extra.path()).unwrap();
        let before = store.list();
        drop(store);
        let again = ProjectStore::open(data.path(), home.path());
        assert_eq!(again.list(), before);
        assert_eq!(again.get(&added.id).unwrap(), added);
    }

    #[test]
    fn add_refuses_the_same_folder_twice() {
        let (_d, _h, store) = open();
        let extra = tempfile::tempdir().unwrap();
        store.add(extra.path()).unwrap();
        let again = extra.path().join(".").join("");
        let err = store.add(&again).unwrap_err();
        assert_eq!(err.code, "already_added");
        let err = store.add(&extra.path().join("nope")).unwrap_err();
        assert_eq!(err.code, "not_found");
    }

    #[test]
    fn create_writes_the_template() {
        let (_d, _h, store) = open();
        let parent = tempfile::tempdir().unwrap();
        let p = store.create("research", parent.path()).unwrap();
        let text = fs::read_to_string(parent.path().join("research").join("AGENTS.md")).unwrap();
        assert_eq!(text, AGENTS_TEMPLATE);
        assert_eq!(p.name, "research");
        assert_eq!(store.create("research", parent.path()).unwrap_err().code, "already_exists");
    }

    #[test]
    fn create_handles_unicode_and_spaces() {
        let (_d, _h, store) = open();
        let parent = tempfile::tempdir().unwrap();
        let p = store.create("我的 项目 🐱", parent.path()).unwrap();
        assert_eq!(p.name, "我的 项目 🐱");
        assert!(parent.path().join("我的 项目 🐱").join("AGENTS.md").is_file());
        assert!(store.path_for_run(&p.id).is_ok());
    }

    #[test]
    fn default_cannot_be_removed() {
        let (_d, _h, store) = open();
        let id = store.default_project().id;
        assert_eq!(store.remove(&id).unwrap_err().code, "invalid_params");
        assert_eq!(store.list().len(), 1);
    }

    #[test]
    fn remove_keeps_the_folder() {
        let (_d, _h, store) = open();
        let extra = tempfile::tempdir().unwrap();
        let p = store.add(extra.path()).unwrap();
        store.remove(&p.id).unwrap();
        assert!(store.get(&p.id).is_none());
        assert!(extra.path().is_dir());
    }

    #[test]
    fn missing_folder_is_reported() {
        let (_d, _h, store) = open();
        let parent = tempfile::tempdir().unwrap();
        let p = store.create("gone", parent.path()).unwrap();
        fs::remove_dir_all(parent.path().join("gone")).unwrap();
        let view = store.list().into_iter().find(|v| v.project.id == p.id).unwrap();
        assert!(view.missing);
        let err = store.path_for_run(&p.id).unwrap_err();
        assert_eq!(err.code, "project_missing");
        assert_eq!(err.message, "The folder of project \"gone\" is gone. Find it again or remove the project.");
        assert_eq!(store.path_for_run("nope").unwrap_err().code, "not_found");
    }

    #[test]
    fn a_missing_default_folder_is_made_again() {
        let (_d, _h, store) = open();
        let def = store.default_project();
        fs::remove_dir_all(&def.path).unwrap();
        let view = store.list().into_iter().find(|v| v.project.is_default).unwrap();
        assert!(!view.missing);
        assert!(def.path.is_dir());
        fs::remove_dir_all(&def.path).unwrap();
        assert_eq!(store.path_for_run(&def.id).unwrap(), def.path);
        assert!(def.path.is_dir());
    }

    #[test]
    fn broken_file_is_kept_aside() {
        let data = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        fs::write(data.path().join("projects.json"), b"{ not json").unwrap();
        let store = ProjectStore::open(data.path(), home.path());
        assert_eq!(store.list().len(), 1);
        let kept = fs::read_dir(data.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("projects.json.broken-"))
            .count();
        assert_eq!(kept, 1);
    }

    #[test]
    fn reveal_refuses_paths_outside_projects() {
        let (_d, home, store) = open();
        let parent = tempfile::tempdir().unwrap();
        let p = store.create("My Project \u{9879}\u{76ee}", parent.path()).unwrap();
        let downloads = p.path.join("downloads");
        fs::create_dir_all(&downloads).unwrap();
        let file = downloads.join("Q3 r\u{e9}sum\u{e9}.pdf");
        fs::write(&file, b"x").unwrap();
        assert_eq!(store.reveal_target(&file).unwrap(), fs::canonicalize(&file).unwrap());
        // the default project too, and a project folder itself
        let d = home.path().join("Burrowser").join("a.txt");
        fs::write(&d, b"x").unwrap();
        assert!(store.reveal_target(&d).is_ok());
        assert!(store.reveal_target(&p.path).is_ok());

        // outside every project, also through `..` or a link out of the project
        let outside = parent.path().join("secret.txt");
        fs::write(&outside, b"x").unwrap();
        assert_eq!(store.reveal_target(&outside).unwrap_err().code, "outside_projects");
        assert_eq!(store.reveal_target(&downloads.join("..").join("..").join("secret.txt")).unwrap_err().code, "outside_projects");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, downloads.join("link.txt")).unwrap();
            assert_eq!(store.reveal_target(&downloads.join("link.txt")).unwrap_err().code, "outside_projects");
        }
        // a sibling whose name only starts like the project
        let sibling = parent.path().join("My Project \u{9879}\u{76ee}2");
        fs::create_dir_all(&sibling).unwrap();
        assert_eq!(store.reveal_target(&sibling).unwrap_err().code, "outside_projects");
        // relative and missing paths
        assert_eq!(store.reveal_target(Path::new("downloads/a.txt")).unwrap_err().code, "outside_projects");
        assert_eq!(store.reveal_target(&downloads.join("gone.pdf")).unwrap_err().code, "not_found");
    }

    #[test]
    fn rename_and_relocate() {
        let (_d, _h, store) = open();
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let p = store.add(a.path()).unwrap();
        assert_eq!(store.rename(&p.id, " New ").unwrap().name, "New");
        assert_eq!(store.rename(&p.id, "  ").unwrap_err().code, "invalid_params");
        let moved = store.relocate(&p.id, b.path()).unwrap();
        assert_eq!(moved.path, fs::canonicalize(b.path()).unwrap());
        assert_eq!(store.relocate(&p.id, &store.default_project().path).unwrap_err().code, "already_added");
    }
}
