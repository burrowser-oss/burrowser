//! Cloud sync of profiles: one switch per profile, one file per profile in the account's cloud.
//!
//! - Before a profile opens, a newer cloud copy replaces the local one. No connection never stops
//!   an open.
//! - Once its browser process is gone, and shortly after a settings change, a changed profile is
//!   uploaded.
//! - A profile changed both here and elsewhere is a conflict: nothing is overwritten until the
//!   person picks a copy.
//!
//! `sync.json` in the profile directory keeps the state. It never goes into the profile file.
//! Locks: a sync holds the profile's sync lock and takes its open lock only to read or replace the
//! files, so a long upload does not hold up an open. An open holds the open lock and only tries
//! the sync lock.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{Core, Inner};
use crate::engine::cloud::{content_version, CloudCopy, CloudEntry, SyncChoice, SyncProblem, SyncRemote, SyncState, SyncStatus};
use crate::engine::import::{unpack_profile_data, ImportedProfile, MAX_UNPACKED};
use crate::engine::persona::StoredPersona;
use crate::engine::profiles::now_ms;
use crate::error::{CoreError, Result};
use crate::types::{CloudProfile, CoreEvent, IdentityInfo, LogLevel};

const STATE_FILE: &str = "sync.json";
/// Several settings are often changed in a row; they go up together.
const SETTLE: Duration = Duration::from_secs(2);
/// How often a profile whose upload failed is tried again.
const RETRY: Duration = Duration::from_secs(15 * 60);
/// An open waits this long to hear whether the cloud has a newer copy.
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SyncFile {
    /// The profile's id in the cloud. Local ids come from names and repeat between computers.
    sync_id: String,
    account: String,
    /// The cloud version this computer's copy is based on.
    base: Option<String>,
    /// The version being uploaded. Still here after a lost answer, so the copy that did arrive is
    /// recognized as this computer's own.
    uploading: Option<String>,
    /// Counts changes. Equal to `synced_revision` when there is nothing to upload.
    revision: u64,
    synced_revision: u64,
    synced_at: Option<i64>,
    conflict: bool,
    problem: Option<SyncProblem>,
}

impl SyncFile {
    fn new(sync_id: String, account: String) -> Self {
        SyncFile { sync_id, account, revision: 1, ..Default::default() }
    }
    fn changed(&self) -> bool {
        self.revision != self.synced_revision
    }
    fn is_own(&self, version: &str) -> bool {
        self.base.as_deref() == Some(version) || self.uploading.as_deref() == Some(version)
    }
    fn settled(&mut self, version: String, revision: u64) {
        self.base = Some(version);
        self.uploading = None;
        self.synced_revision = revision;
        self.synced_at = Some(now_ms());
        self.conflict = false;
        self.problem = None;
    }
}

/// A file in the profiles directory's `.sync`, deleted when dropped.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Marks a transfer as running for as long as it lives.
struct Transfer(Arc<Inner>, String);

impl Transfer {
    fn start(inner: &Arc<Inner>, id: &str) -> Self {
        inner.syncing.lock().unwrap().insert(id.to_string());
        inner.emit(CoreEvent::SyncChanged { identity: id.to_string() });
        Transfer(inner.clone(), id.to_string())
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.0.syncing.lock().unwrap().remove(&self.1);
        self.0.emit(CoreEvent::SyncChanged { identity: self.1.clone() });
    }
}

impl Inner {
    fn sync_path(&self, id: &str) -> PathBuf {
        self.profiles.dir(id).join(STATE_FILE)
    }

    /// None: the profile does not sync.
    fn sync_file(&self, id: &str) -> Option<SyncFile> {
        // An unknown id never reaches the file system.
        self.profiles.get(id).ok()?;
        serde_json::from_slice(&std::fs::read(self.sync_path(id)).ok()?).ok()
    }

    /// Changes the state of a profile that syncs; does nothing for one that does not (any more).
    fn update_sync(&self, id: &str, f: impl FnOnce(&mut SyncFile)) {
        let written = {
            let _one = self.sync_writes.lock().unwrap();
            let Some(mut s) = self.sync_file(id) else { return };
            f(&mut s);
            write_state(&self.sync_path(id), &s)
        };
        if let Err(e) = written {
            self.log(LogLevel::Warn, format!("could not save the sync state of {id}: {e}"));
        }
        self.emit(CoreEvent::SyncChanged { identity: id.to_string() });
    }

    fn forget_sync(&self, id: &str) {
        {
            let _one = self.sync_writes.lock().unwrap();
            let _ = std::fs::remove_file(self.sync_path(id));
        }
        self.emit(CoreEvent::SyncChanged { identity: id.to_string() });
    }

    fn scratch_dir(&self) -> PathBuf {
        self.cfg.profiles_dir.join(".sync")
    }

    fn scratch(&self) -> Result<Scratch> {
        std::fs::create_dir_all(self.scratch_dir())?;
        Ok(Scratch(self.scratch_dir().join(format!("{}.zip", uuid::Uuid::new_v4()))))
    }

    fn remote(&self) -> std::result::Result<Arc<dyn SyncRemote>, SyncProblem> {
        self.cfg.sync.clone().ok_or_else(|| SyncProblem::other("Cloud sync is not available."))
    }

    fn sync_lock(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.sync_locks.lock().unwrap().entry(id.to_string()).or_default().clone()
    }
}

/// Replaced as a whole, so an interrupted write leaves the old state.
fn write_state(path: &Path, s: &SyncFile) -> Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(s)?)?;
    Ok(std::fs::rename(&tmp, path)?)
}

impl Core {
    pub fn sync_status(&self, id: &str) -> SyncStatus {
        let Some(s) = self.inner.sync_file(id) else { return SyncStatus { state: SyncState::Off, synced_at: None, problem: None } };
        let state = if self.inner.syncing.lock().unwrap().contains(id) {
            SyncState::Syncing
        } else if s.conflict {
            SyncState::Conflict
        } else if s.changed() {
            SyncState::Pending
        } else {
            SyncState::Synced
        };
        SyncStatus { state, synced_at: s.synced_at, problem: s.problem }
    }

    /// Turns sync on and uploads the profile. When that fails sync stays off and nothing is left
    /// in the cloud. Refused while the profile is open.
    pub async fn sync_enable(&self, id: &str) -> Result<()> {
        let inner = &self.inner;
        let lock = inner.sync_lock(id);
        let _one = lock.lock().await;
        let name = inner.profiles.get(id)?.name;
        if inner.sync_file(id).is_some() {
            return Ok(());
        }
        if inner.running(id) {
            return Err(CoreError::IdentityInUse(id.to_string()));
        }
        let remote = inner.remote()?;
        let state = SyncFile::new(uuid::Uuid::new_v4().to_string(), remote.account().await?);
        remote.register(&state.sync_id, &name).await?;
        let r = match write_state(&inner.sync_path(id), &state) {
            Ok(()) => self.sync_once(id, None).await,
            Err(e) => Err(e),
        };
        if r.is_err() {
            inner.forget_sync(id);
            let _ = remote.remove(&state.sync_id).await;
        }
        r
    }

    /// Turns sync off everywhere: the cloud copy is removed, the profile stays on every computer
    /// that has it.
    pub async fn sync_disable(&self, id: &str) -> Result<()> {
        let inner = &self.inner;
        let lock = inner.sync_lock(id);
        let _one = lock.lock().await;
        let Some(s) = inner.sync_file(id) else { return Ok(()) };
        let remote = inner.remote()?;
        // Another account's list has no such profile; removing it there would only seem to work.
        if remote.account().await? != s.account {
            return Err(SyncProblem::OtherAccount.into());
        }
        remote.remove(&s.sync_id).await?;
        inner.forget_sync(id);
        Ok(())
    }

    /// Deletes the profile here and in the cloud. The cloud goes first: if that fails nothing is
    /// deleted. Other computers keep their profile, which stops syncing. Refused while it is open.
    pub async fn delete_identity_and_cloud_copy(&self, id: &str) -> Result<()> {
        if self.inner.running(id) {
            return Err(CoreError::IdentityInUse(id.to_string()));
        }
        self.sync_disable(id).await?;
        self.delete_identity(id)
    }

    /// Downloads a newer copy or uploads this one, whichever is due.
    pub async fn sync_now(&self, id: &str) -> Result<()> {
        let lock = self.inner.sync_lock(id);
        let _one = lock.lock().await;
        self.sync_once(id, None).await
    }

    /// Ends a conflict: the chosen copy replaces the other one.
    pub async fn sync_resolve(&self, id: &str, keep: SyncChoice) -> Result<()> {
        let lock = self.inner.sync_lock(id);
        let _one = lock.lock().await;
        self.sync_once(id, Some(keep)).await
    }

    /// The account's synced profiles, with the local id of those on this computer.
    pub async fn cloud_profiles(&self) -> Result<Vec<CloudProfile>> {
        let list = self.inner.remote()?.list().await?;
        let here = self.synced_here()?;
        Ok(list
            .into_iter()
            .map(|CloudEntry { sync_id, name, size, uploaded_at }| CloudProfile {
                local_id: here.iter().find(|(s, _)| *s == sync_id).map(|(_, id)| id.clone()),
                sync_id,
                name,
                size,
                uploaded_at,
            })
            .collect())
    }

    /// (cloud id, local id) of every profile here that syncs.
    fn synced_here(&self) -> Result<Vec<(String, String)>> {
        Ok(self.inner.profiles.list()?.into_iter().filter_map(|i| Some((self.inner.sync_file(&i.id)?.sync_id, i.id))).collect())
    }

    /// Puts a profile synced from another computer on this one.
    pub async fn sync_add(&self, sync_id: &str) -> Result<IdentityInfo> {
        let inner = &self.inner;
        let lock = inner.sync_lock(sync_id);
        let _one = lock.lock().await;
        if let Some((_, id)) = self.synced_here()?.into_iter().find(|(s, _)| s == sync_id) {
            return inner.profiles.get(&id);
        }
        let remote = inner.remote()?;
        let mut state = SyncFile::new(sync_id.to_string(), remote.account().await?);
        let file = inner.scratch()?;
        state.settled(remote.download(sync_id, &file.0).await?, state.revision);
        self.create_from_file(&file.0, move |dir| write_state(&dir.join(STATE_FILE), &state)).await
    }

    /// Removes a profile from the cloud, whether or not it is on this computer.
    pub async fn sync_remove(&self, sync_id: &str) -> Result<()> {
        match self.synced_here()?.into_iter().find(|(s, _)| s == sync_id) {
            Some((_, id)) => self.sync_disable(&id).await,
            None => Ok(self.inner.remote()?.remove(sync_id).await?),
        }
    }

    /// The profile's sync lock is held.
    async fn sync_once(&self, id: &str, keep: Option<SyncChoice>) -> Result<()> {
        let r = self.try_sync(id, keep).await;
        if let Err(e) = &r {
            let problem = match e {
                // Not a problem: it is uploaded when its browser closes.
                CoreError::IdentityInUse(_) => return r,
                CoreError::Sync(p) => p.clone(),
                e => SyncProblem::other(e.to_string()),
            };
            self.inner.update_sync(id, |s| s.problem = Some(problem));
        }
        r
    }

    async fn try_sync(&self, id: &str, keep: Option<SyncChoice>) -> Result<()> {
        let inner = &self.inner;
        let Some(s) = inner.sync_file(id) else { return Ok(()) };
        let remote = inner.remote()?;
        match self.check_cloud(remote.as_ref(), id, &s).await? {
            Cloud::Gone => return Ok(()),
            Cloud::Newer => match keep {
                Some(SyncChoice::ThisComputer) => {}
                Some(SyncChoice::Cloud) => return self.pull(remote.as_ref(), id, &s).await,
                None if s.changed() => {
                    inner.update_sync(id, |s| {
                        s.conflict = true;
                        s.problem = None;
                    });
                    return Ok(());
                }
                None => return self.pull(remote.as_ref(), id, &s).await,
            },
            Cloud::Own if !s.changed() => {
                inner.update_sync(id, |s| {
                    s.conflict = false;
                    s.problem = None;
                });
                return Ok(());
            }
            Cloud::Own => {}
        }
        self.push(remote.as_ref(), id).await
    }

    /// Compares with the cloud. A profile removed there stops syncing here and stays as it is.
    async fn check_cloud(&self, remote: &dyn SyncRemote, id: &str, s: &SyncFile) -> Result<Cloud> {
        if remote.account().await? != s.account {
            return Err(SyncProblem::OtherAccount.into());
        }
        Ok(match remote.copy(&s.sync_id).await? {
            CloudCopy::Gone => {
                self.inner.log(LogLevel::Info, format!("{id} was removed from sync; it stays on this computer"));
                self.inner.forget_sync(id);
                Cloud::Gone
            }
            CloudCopy::Empty => Cloud::Own,
            CloudCopy::Version(v) if s.is_own(&v) => Cloud::Own,
            CloudCopy::Version(_) => Cloud::Newer,
        })
    }

    async fn push(&self, remote: &dyn SyncRemote, id: &str) -> Result<()> {
        let inner = &self.inner;
        let file = inner.scratch()?;
        let (state, name) = {
            let lock = inner.open_lock(id);
            let _closed = lock.lock().await;
            // Read before packing: a change from here on is left for the next upload.
            let Some(state) = inner.sync_file(id) else { return Ok(()) };
            let name = inner.profiles.get(id)?.name;
            self.pack_closed(id, &file.0).await?;
            (state, name)
        };
        let _busy = Transfer::start(inner, id);
        let path = file.0.clone();
        let max = remote.max_bytes();
        let version = tokio::task::spawn_blocking(move || -> Result<String> {
            let size = std::fs::metadata(&path)?.len();
            if size > max {
                return Err(SyncProblem::TooLarge { size, max }.into());
            }
            Ok(content_version(&std::fs::read(&path)?))
        })
        .await
        .map_err(|e| CoreError::Other(e.to_string()))??;
        inner.update_sync(id, |s| s.uploading = Some(version));
        remote.register(&state.sync_id, &name).await?;
        let stored = remote.upload(&state.sync_id, &file.0).await?;
        let mut again = false;
        inner.update_sync(id, |s| {
            s.settled(stored, state.revision);
            again = s.changed();
        });
        if again {
            self.schedule_sync(id, SETTLE);
        }
        Ok(())
    }

    async fn pull(&self, remote: &dyn SyncRemote, id: &str, s: &SyncFile) -> Result<()> {
        let lock = self.inner.open_lock(id);
        let _closed = lock.lock().await;
        self.pull_closed(remote, id, s).await
    }

    /// Replaces the profile with the cloud copy. The open lock is held.
    async fn pull_closed(&self, remote: &dyn SyncRemote, id: &str, s: &SyncFile) -> Result<()> {
        let inner = &self.inner;
        if inner.running(id) {
            return Err(CoreError::IdentityInUse(id.to_string()));
        }
        let _busy = Transfer::start(inner, id);
        let file = inner.scratch()?;
        let version = remote.download(&s.sync_id, &file.0).await?;
        // A setting changed since this was decided would be lost.
        let changed = || inner.sync_file(id).is_none_or(|now| now.revision != s.revision);
        let (imported, persona, mut archive) = self.read_profile_file(&file.0).await?;
        if changed() {
            return Err(SyncProblem::other("The profile changed while its newer copy was downloading.").into());
        }
        let (i, ident) = (inner.clone(), id.to_string());
        tokio::task::spawn_blocking(move || {
            i.profiles.replace_with(&ident, imported.init, i.cfg.secrets.as_ref(), &persona, |dir| unpack_profile_data(&mut archive, dir, MAX_UNPACKED))
        })
        .await
        .map_err(|e| CoreError::Other(e.to_string()))??;
        inner.update_sync(id, |now| now.settled(version, s.revision));
        Ok(())
    }

    /// Called with the open lock held, right before a launch: fetches a newer copy when there is
    /// one, then counts the session as a change. Problems are noted on the profile; the open goes
    /// on with the copy that is here.
    pub(super) async fn sync_before_open(&self, id: &str) {
        let inner = &self.inner;
        let Some(s) = inner.sync_file(id) else { return };
        // A sync that is running has just compared with the cloud.
        if let (Ok(remote), Ok(_one)) = (inner.remote(), inner.sync_lock(id).try_lock_owned()) {
            let checked = match tokio::time::timeout(CHECK_TIMEOUT, self.check_cloud(remote.as_ref(), id, &s)).await {
                Ok(r) => r,
                Err(_) => Err(SyncProblem::Offline.into()),
            };
            let r = match checked {
                Ok(Cloud::Newer) if s.changed() => {
                    inner.update_sync(id, |s| s.conflict = true);
                    Ok(())
                }
                Ok(Cloud::Newer) => self.pull_closed(remote.as_ref(), id, &s).await,
                Ok(_) => Ok(()),
                Err(e) => Err(e),
            };
            if let Err(e) = r {
                inner.log(LogLevel::Warn, format!("opening {id} without checking for a newer synced copy: {e}"));
                let problem = match e {
                    CoreError::Sync(p) => p,
                    e => SyncProblem::other(e.to_string()),
                };
                inner.update_sync(id, |s| s.problem = Some(problem));
            }
        }
        inner.update_sync(id, |s| s.revision += 1);
    }

    /// A setting of the profile changed.
    pub(super) fn sync_changed(&self, id: &str) {
        if self.inner.sync_file(id).is_some() {
            self.inner.update_sync(id, |s| s.revision += 1);
            self.schedule_sync(id, SETTLE);
        }
    }

    /// Uploads in the background when there is something to upload. A failure is noted on the
    /// profile, which stays pending until the next occasion.
    pub(super) fn schedule_sync(&self, id: &str, after: Duration) {
        if self.inner.cfg.sync.is_none() || !self.inner.sync_file(id).is_some_and(|s| s.changed()) {
            return;
        }
        let (weak, id) = (Arc::downgrade(&self.inner), id.to_string());
        // Settings change on threads that are not the runtime's.
        self.inner.runtime.spawn(async move {
            tokio::time::sleep(after).await;
            let Some(inner) = weak.upgrade() else { return };
            let core = Core { inner };
            let lock = core.inner.sync_lock(&id);
            let _one = lock.lock().await;
            if core.inner.sync_file(&id).is_some_and(|s| s.changed()) {
                let _ = core.sync_once(&id, None).await;
            }
        });
    }

    /// At start: drops files of interrupted transfers. Then, and every `RETRY` from there on,
    /// uploads what an earlier try did not.
    pub(super) fn resume_sync(&self) {
        if self.inner.cfg.sync.is_none() {
            return;
        }
        let _ = std::fs::remove_dir_all(self.inner.scratch_dir());
        let weak = Arc::downgrade(&self.inner);
        self.inner.runtime.spawn(async move {
            while let Some(inner) = weak.upgrade() {
                let core = Core { inner };
                for i in core.inner.profiles.list().unwrap_or_default() {
                    core.schedule_sync(&i.id, SETTLE);
                }
                drop(core);
                tokio::time::sleep(RETRY).await;
            }
        });
    }
}

enum Cloud {
    Gone,
    /// The copy this computer has, or nothing yet.
    Own,
    Newer,
}

/// A profile file ready to become a profile on this computer.
pub(super) type ReadProfile = (ImportedProfile, StoredPersona, zip::ZipArchive<std::fs::File>);
