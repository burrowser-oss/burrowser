//! Which managed kernel a browser uses: the active one, a downloaded update waiting for the
//! next launch, the previous one to fall back to, a version the person pinned, versions that
//! failed to start, and which installed kernels may be deleted.
//!
//! The policy is plain functions over [`Selection`] (stored in `installed.json`, next to the
//! list of installed kernels, under the same lock), so it is tested without a clock, a network
//! or a browser. [`KernelManager`] applies it to a [`KernelStore`] and counts which kernels
//! running browsers use. Timers (first check, daily check) live in the shell.
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::dist::DistConfig;
use crate::engine::kernels::{version_key, InstalledKernel, KernelCatalog, KernelError, KernelRelease, KernelStore};
use crate::engine::profiles::now_ms;

/// Oldest kernel major version this app works with. 158 is the line the app is built and
/// tested against: the presence and live view behavior, device memory
/// and focus quirks in persona.rs and cdp/page.rs were measured on it. Older majors in the
/// manifest (149 to 157) are never chosen.
pub const MIN_KERNEL_MAJOR: u64 = 158;
/// When the shell runs the first update check after Burrowser starts.
pub const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);
/// How often the shell checks for a newer kernel after that.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// Consecutive startup failures of a newly activated kernel that send browsers back to the
/// previous one.
pub const FALLBACK_AFTER_FAILURES: u32 = 2;

/// Kernel selection state, stored in `installed.json` under `selection`. Ids are
/// `<version>-<build>` directory names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Selection {
    /// What the next browser launches with.
    pub active: Option<String>,
    /// The active one before the last switch; kept on disk to fall back to.
    pub previous: Option<String>,
    /// Downloaded, becomes active at the next launch when no browser is open.
    pub pending: Option<String>,
    /// Chosen by the person in Settings; updates are downloaded but not switched to.
    pub pinned: Option<String>,
    /// The newest update downloaded while a version is pinned, kept on disk so unpinning
    /// switches to it without another download.
    pub update_ready: Option<String>,
    /// Failed to start after an update; never chosen automatically again.
    pub bad: Vec<String>,
    /// Consecutive startup failures of `active` before its first successful start.
    pub startup_failures: u32,
    /// `active` started a browser at least once since it became active.
    pub active_proven: bool,
    /// Unix ms of the last finished update check.
    pub last_checked_at: Option<i64>,
    /// The last automatic fallback, for Settings to explain.
    pub last_fallback: Option<Fallback>,
}

/// Browsers went back from `from` (now marked bad) to `to`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Fallback {
    pub from: String,
    pub to: String,
    /// Unix ms.
    pub at: i64,
}

/// What happens to a kernel the update check downloaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterInstall {
    /// Nothing usable was active: use it right away.
    Activate,
    /// Switch to it at the next launch when no browser is open.
    Pending,
    /// A version is pinned: keep it on disk only.
    Keep,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdatePlan {
    pub release: KernelRelease,
    pub then: AfterInstall,
}

/// How a launch on a managed kernel went, as far as the kernel is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchOutcome {
    Started,
    /// `StartupCrash` or `StartupTimeout`.
    StartupFailed,
}

// ---------- policy ----------

fn find<'a>(installed: &'a [InstalledKernel], id: &str) -> Option<&'a InstalledKernel> {
    installed.iter().find(|k| k.id == id)
}

/// Whether this app may launch the kernel at all.
pub fn allowed(k: &InstalledKernel) -> bool {
    k.major() >= MIN_KERNEL_MAJOR
}

fn usable<'a>(installed: &'a [InstalledKernel], id: Option<&str>) -> Option<&'a InstalledKernel> {
    id.and_then(|id| find(installed, id)).filter(|k| allowed(k))
}

fn order(version: &str, build: &str) -> (Vec<u64>, String) {
    (version_key(version), build.to_string())
}

/// Makes `pending` active when no browser is open; the old active becomes `previous`. A pending
/// kernel that is no longer installed or allowed is dropped. Returns true when it switched.
pub fn promote_pending(sel: &mut Selection, installed: &[InstalledKernel], browsers_open: bool) -> bool {
    let Some(p) = sel.pending.clone() else { return false };
    if usable(installed, Some(&p)).is_none() {
        sel.pending = None;
        return false;
    }
    if browsers_open {
        return false;
    }
    sel.pending = None;
    if sel.active.as_deref() == Some(p.as_str()) {
        return false;
    }
    sel.previous = sel.active.replace(p);
    sel.startup_failures = 0;
    sel.active_proven = false;
    true
}

/// The kernel to launch. `active` when it is installed and allowed; otherwise the pinned one,
/// then the newest installed allowed one that did not fail, which then becomes active.
pub fn ensure_active(sel: &mut Selection, installed: &[InstalledKernel]) -> Option<String> {
    if let Some(a) = usable(installed, sel.active.as_deref()) {
        return Some(a.id.clone());
    }
    let pick = usable(installed, sel.pinned.as_deref())
        .or_else(|| {
            installed
                .iter()
                .filter(|k| allowed(k) && !sel.bad.contains(&k.id))
                .max_by(|a, b| order(&a.version, &a.build).cmp(&order(&b.version, &b.build)))
        })
        .map(|k| k.id.clone());
    if sel.active != pick {
        sel.active = pick.clone();
        sel.startup_failures = 0;
        sel.active_proven = false;
        if sel.previous == pick {
            sel.previous = None;
        }
    }
    pick
}

/// Records a launch on kernel `id`. A kernel that has not started a browser since it became
/// active and fails to start [`FALLBACK_AFTER_FAILURES`] times in a row is marked bad and the
/// previous kernel becomes active again. Launches on another id than `active` are ignored.
pub fn record_launch(
    sel: &mut Selection,
    installed: &[InstalledKernel],
    id: &str,
    outcome: LaunchOutcome,
    now: i64,
) -> Option<Fallback> {
    if sel.active.as_deref() != Some(id) {
        return None;
    }
    match outcome {
        LaunchOutcome::Started => {
            sel.startup_failures = 0;
            sel.active_proven = true;
            None
        }
        LaunchOutcome::StartupFailed if sel.active_proven => None,
        LaunchOutcome::StartupFailed => {
            sel.startup_failures += 1;
            if sel.startup_failures < FALLBACK_AFTER_FAILURES {
                return None;
            }
            let to = usable(installed, sel.previous.as_deref()).filter(|k| k.id != id)?.id.clone();
            if !sel.bad.iter().any(|b| b == id) {
                sel.bad.push(id.to_string());
            }
            for slot in [&mut sel.pending, &mut sel.pinned, &mut sel.update_ready] {
                if slot.as_deref() == Some(id) {
                    *slot = None;
                }
            }
            sel.active = Some(to.clone());
            sel.previous = None;
            sel.startup_failures = 0;
            // It ran browsers before the switch.
            sel.active_proven = true;
            let fb = Fallback { from: id.to_string(), to, at: now };
            sel.last_fallback = Some(fb.clone());
            Some(fb)
        }
    }
}

/// What the update check should download, if anything. The newest catalog release for this
/// platform that is allowed and did not fail is the target. Without a usable active kernel it is
/// installed and used right away, whatever `auto_update` says (Burrowser cannot open a browser
/// otherwise). With one, nothing happens when `auto_update` is off or the target is not newer
/// than the pending or active kernel; a pinned version means download only.
pub fn plan_update(
    sel: &Selection,
    catalog: &KernelCatalog,
    installed: &[InstalledKernel],
    auto_update: bool,
) -> Option<UpdatePlan> {
    let target = catalog.releases().iter().find(|r| r.major() >= MIN_KERNEL_MAJOR && !sel.bad.contains(&r.id()))?;
    let Some(active) = usable(installed, sel.active.as_deref()) else {
        return Some(UpdatePlan { release: target.clone(), then: AfterInstall::Activate });
    };
    if !auto_update {
        return None;
    }
    let current = usable(installed, sel.pending.as_deref()).unwrap_or(active);
    if order(&target.version, &target.build) <= order(&current.version, &current.build) {
        return None;
    }
    if sel.pinned.is_some() {
        if find(installed, &target.id()).is_some() {
            return None;
        }
        return Some(UpdatePlan { release: target.clone(), then: AfterInstall::Keep });
    }
    Some(UpdatePlan { release: target.clone(), then: AfterInstall::Pending })
}

/// Applies the plan's follow-up once kernel `id` is installed.
pub fn after_install(sel: &mut Selection, installed: &[InstalledKernel], id: &str, then: AfterInstall) {
    match then {
        AfterInstall::Activate => {
            if usable(installed, sel.active.as_deref()).is_none() {
                sel.active = Some(id.to_string());
                sel.startup_failures = 0;
                sel.active_proven = false;
            }
        }
        AfterInstall::Pending => {
            if sel.active.as_deref() != Some(id) {
                sel.pending = Some(id.to_string());
            }
            sel.update_ready = None;
        }
        AfterInstall::Keep => sel.update_ready = Some(id.to_string()),
    }
}

/// Settings "Use this version": pins `id` (it must be installed and allowed) and switches to it
/// at the next launch when no browser is open. A version that failed before may be chosen by
/// hand. `None` unpins; the next update check picks the newest again.
pub fn use_version(sel: &mut Selection, installed: &[InstalledKernel], id: Option<&str>) -> Result<(), KernelError> {
    let Some(id) = id else {
        sel.pinned = None;
        return Ok(());
    };
    let k = find(installed, id).ok_or_else(|| KernelError::NotInstalled(id.to_string()))?;
    if !allowed(k) {
        return Err(KernelError::TooOld { version: k.version.clone(), min: MIN_KERNEL_MAJOR });
    }
    sel.pinned = Some(id.to_string());
    sel.bad.retain(|b| b != id);
    sel.pending = (sel.active.as_deref() != Some(id)).then(|| id.to_string());
    Ok(())
}

/// Installed kernels to delete: all but the active, previous, pending and pinned ones (and an
/// update downloaded while pinned), skipping those a running browser uses.
pub fn plan_cleanup(sel: &Selection, installed_ids: &[String], in_use: &HashSet<String>) -> Vec<String> {
    let keep: HashSet<&str> = [&sel.active, &sel.previous, &sel.pending, &sel.pinned, &sel.update_ready]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect();
    installed_ids.iter().filter(|id| !keep.contains(id.as_str()) && !in_use.contains(*id)).cloned().collect()
}

/// Whether Settings may delete `id`: never the kernel the next browser launches with, nor one a
/// running browser uses. `installed` is every listed kernel, present or not.
pub fn check_remove(sel: &Selection, installed: &[InstalledKernel], id: &str, in_use: &HashSet<String>) -> Result<(), KernelError> {
    if find(installed, id).is_none() {
        return Err(KernelError::NotInstalled(id.to_string()));
    }
    let mut s = sel.clone();
    if ensure_active(&mut s, installed).as_deref() == Some(id) {
        return Err(KernelError::ActiveKernel(id.to_string()));
    }
    if in_use.contains(id) {
        return Err(KernelError::KernelInUse(id.to_string()));
    }
    Ok(())
}

/// Drops `id` from every selection slot that names it (after it was deleted).
pub fn forget(sel: &mut Selection, id: &str) {
    for slot in [&mut sel.previous, &mut sel.pending, &mut sel.pinned, &mut sel.update_ready] {
        if slot.as_deref() == Some(id) {
            *slot = None;
        }
    }
}

// ---------- manager ----------

/// Applies the policy to the kernels on disk and tracks which kernels running browsers use.
pub struct KernelManager {
    store: KernelStore,
    /// Kernel id -> browsers launched (or launching) on it.
    uses: Mutex<HashMap<String, usize>>,
    /// One update check at a time.
    checking: tokio::sync::Mutex<()>,
    /// Downloads running while no usable kernel is installed (the first install).
    first_installs: std::sync::atomic::AtomicUsize,
    /// Woken when a first install ends, well or not.
    first_done: tokio::sync::Notify,
}

/// Marks a first install in flight while held: browser opens wait for it to drop.
pub struct FirstInstall<'a>(&'a KernelManager);

impl Drop for FirstInstall<'_> {
    fn drop(&mut self) {
        self.0.first_installs.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        self.0.first_done.notify_waiters();
    }
}

/// How long a browser open waits for the first kernel download, like the wait for sign-in.
pub const FIRST_INSTALL_WAIT: Duration = Duration::from_secs(600);

/// A browser's claim on a kernel: the kernel is not deleted and no pending kernel is switched to
/// while any lease is held. Dropping it releases the claim.
pub struct KernelLease {
    pub kernel: InstalledKernel,
    pub exe: PathBuf,
    /// Taking this lease switched to a pending kernel.
    pub promoted: bool,
    manager: Weak<KernelManager>,
}

impl std::fmt::Debug for KernelLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KernelLease").field("kernel", &self.kernel.id).field("exe", &self.exe).finish()
    }
}

impl Drop for KernelLease {
    fn drop(&mut self) {
        if let Some(m) = self.manager.upgrade() {
            let mut uses = m.uses.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = uses.get_mut(&self.kernel.id) {
                *n -= 1;
                if *n == 0 {
                    uses.remove(&self.kernel.id);
                }
            }
        }
    }
}

/// What an update check did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckOutcome {
    /// The kernel it installed, and what was done with it.
    pub installed: Option<(InstalledKernel, AfterInstall)>,
    /// Kernel ids it deleted.
    pub removed: Vec<String>,
}

impl KernelManager {
    pub fn new(store: KernelStore) -> Arc<Self> {
        Arc::new(Self {
            store,
            uses: Mutex::default(),
            checking: tokio::sync::Mutex::new(()),
            first_installs: Default::default(),
            first_done: tokio::sync::Notify::new(),
        })
    }

    /// Counts a first install (no usable kernel yet) until the guard drops. None when a usable
    /// kernel is installed. The update check and `install_version` take it themselves.
    pub fn first_install(&self) -> Option<FirstInstall<'_>> {
        if self.active().is_some() {
            return None;
        }
        self.first_installs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some(FirstInstall(self))
    }

    /// Whether the first kernel is downloading now (no usable kernel is installed yet).
    pub fn first_install_running(&self) -> bool {
        self.first_installs.load(std::sync::atomic::Ordering::SeqCst) > 0
    }

    /// Waits up to `budget` for running first installs to end. True when none runs any more
    /// (it may still have failed: the caller looks for a kernel), false when the budget ran out.
    pub async fn wait_first_install(&self, budget: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + budget;
        loop {
            let woken = self.first_done.notified();
            tokio::pin!(woken);
            // registered before the check, so an end in between is not missed
            woken.as_mut().enable();
            if !self.first_install_running() {
                return true;
            }
            if tokio::time::timeout_at(deadline, woken).await.is_err() {
                return !self.first_install_running();
            }
        }
    }

    pub fn store(&self) -> &KernelStore {
        &self.store
    }

    pub fn selection(&self) -> Result<Selection, KernelError> {
        self.store.with_index(|ix| ix.selection.clone())
    }

    /// The kernel the next launch would use when no update is pending, without changing anything.
    pub fn active(&self) -> Option<InstalledKernel> {
        self.store
            .with_index(|ix| {
                let installed = self.store.present(&ix.kernels);
                let mut sel = ix.selection.clone();
                ensure_active(&mut sel, &installed).and_then(|id| find(&installed, &id).cloned())
            })
            .ok()
            .flatten()
    }

    /// Kernel ids running (or launching) browsers use.
    pub fn in_use(&self) -> HashSet<String> {
        self.uses.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect()
    }

    /// The kernel for a new browser. Switches to a pending kernel first when no browser is open.
    pub fn lease(self: &Arc<Self>) -> Result<KernelLease, KernelError> {
        let mut uses = self.uses.lock().unwrap_or_else(|e| e.into_inner());
        let open = !uses.is_empty();
        let (picked, promoted) = self.store.with_index(|ix| {
            let installed = self.store.present(&ix.kernels);
            let promoted = promote_pending(&mut ix.selection, &installed, open);
            let picked = ensure_active(&mut ix.selection, &installed).and_then(|id| find(&installed, &id).cloned());
            (picked, promoted)
        })?;
        let kernel = picked.ok_or(KernelError::NoKernel)?;
        *uses.entry(kernel.id.clone()).or_default() += 1;
        Ok(KernelLease { exe: self.store.exe_path(&kernel), kernel, promoted, manager: Arc::downgrade(self) })
    }

    /// See [`record_launch`].
    pub fn record_launch(&self, id: &str, outcome: LaunchOutcome) -> Result<Option<Fallback>, KernelError> {
        self.store.with_index(|ix| {
            let installed = self.store.present(&ix.kernels);
            record_launch(&mut ix.selection, &installed, id, outcome, now_ms())
        })
    }

    /// See [`use_version`].
    pub fn use_version(&self, id: Option<&str>) -> Result<(), KernelError> {
        self.store.with_index(|ix| {
            let installed = self.store.present(&ix.kernels);
            use_version(&mut ix.selection, &installed, id)
        })?
    }

    /// Settings "Remove": deletes one kernel, refused by [`check_remove`]. Blocking file system
    /// work. The dir is moved to `.trash/` first; it leaves `installed.json` only once moved.
    pub fn remove(&self, id: &str) -> Result<(), KernelError> {
        // Held so no lease picks the kernel between the check and its removal.
        let uses = self.uses.lock().unwrap_or_else(|e| e.into_inner());
        let in_use: HashSet<String> = uses.keys().cloned().collect();
        self.store.with_index(|ix| {
            let present = self.store.present(&ix.kernels);
            if ix.kernels.iter().any(|k| k.id == id) && !present.iter().any(|k| k.id == id) {
                // Listed but its files are gone: only the entry is left to drop.
                return Ok(());
            }
            check_remove(&ix.selection, &present, id, &in_use)
        })??;
        self.store.trash_kernel_dir(id)?;
        self.store.with_index(|ix| {
            ix.kernels.retain(|k| k.id != id);
            forget(&mut ix.selection, id);
        })?;
        drop(uses);
        self.store.empty_trash();
        Ok(())
    }

    /// Settings "Use this version" for a version not on disk yet: downloads catalog entry `id`
    /// (`<version>-<build>`) and pins it in the same index write that lists it, so a cleanup
    /// never sees it unwanted.
    pub async fn install_version<F>(&self, id: &str, on_progress: F) -> Result<InstalledKernel, KernelError>
    where
        F: FnMut(u64, Option<u64>) + Send,
    {
        let _first = self.first_install();
        let catalog = self.store.catalog(false).await?;
        let release = catalog.releases().iter().find(|r| r.id() == id).cloned().ok_or_else(|| KernelError::NotOffered(id.to_string()))?;
        if release.major() < MIN_KERNEL_MAJOR {
            return Err(KernelError::TooOld { version: release.version, min: MIN_KERNEL_MAJOR });
        }
        let mut pinned = Ok(());
        let k = self
            .store
            .install_then(&release, on_progress, |ix, k| {
                let installed = self.store.present(&ix.kernels);
                pinned = use_version(&mut ix.selection, &installed, Some(&k.id));
            })
            .await?;
        pinned.map(|_| k)
    }

    /// Deletes kernels [`plan_cleanup`] lets go. Blocking file system work. Each kernel dir is
    /// moved to `.trash/` first and only the moved ones leave `installed.json`: a dir that
    /// cannot be moved (on Windows, a file some process still holds) stays listed and is tried
    /// again by the next cleanup. Returns the ids removed; the first failure, if any, after
    /// trying all of them.
    pub fn cleanup(&self) -> Result<Vec<String>, KernelError> {
        // Held so no lease picks a kernel between the plan and its removal from the index.
        let uses = self.uses.lock().unwrap_or_else(|e| e.into_inner());
        let in_use: HashSet<String> = uses.keys().cloned().collect();
        let planned = self.store.with_index(|ix| {
            let ids: Vec<String> = ix.kernels.iter().map(|k| k.id.clone()).collect();
            plan_cleanup(&ix.selection, &ids, &in_use)
        })?;
        let mut moved = Vec::new();
        let mut failed = None;
        for id in planned {
            match self.store.trash_kernel_dir(&id) {
                Ok(()) => moved.push(id),
                Err(e) => failed = failed.or(Some(e)),
            }
        }
        let unlisted = self.store.with_index(|ix| ix.kernels.retain(|k| !moved.contains(&k.id)));
        drop(uses);
        // The slow part, outside the lock.
        self.store.empty_trash();
        unlisted?;
        match failed {
            Some(e) => Err(e.into()),
            None => Ok(moved),
        }
    }

    /// Fetches the catalog (from the cache within its TTL unless `force`), installs what
    /// [`plan_update`] asks for, records the check time and deletes kernels no longer kept.
    pub async fn check_for_updates<F>(
        self: &Arc<Self>,
        auto_update: bool,
        force: bool,
        on_progress: F,
    ) -> Result<CheckOutcome, KernelError>
    where
        F: FnMut(u64, Option<u64>) + Send,
    {
        let _one = self.checking.lock().await;
        let _first = self.first_install();
        let catalog = self.store.catalog(force).await?;
        let plan = self.store.with_index(|ix| {
            let installed = self.store.present(&ix.kernels);
            plan_update(&ix.selection, &catalog, &installed, auto_update)
        })?;
        let mut outcome = CheckOutcome::default();
        if let Some(plan) = plan {
            // The selection change lands in the same write that lists the kernel, so a cleanup
            // (a browser closing) never sees it installed but unwanted.
            let then = plan.then;
            let k = self
                .store
                .install_then(&plan.release, on_progress, |ix, k| {
                    let installed = self.store.present(&ix.kernels);
                    after_install(&mut ix.selection, &installed, &k.id, then);
                })
                .await?;
            outcome.installed = Some((k, plan.then));
        }
        self.store.with_index(|ix| ix.selection.last_checked_at = Some(now_ms()))?;
        let me = self.clone();
        outcome.removed = tokio::task::spawn_blocking(move || me.cleanup())
            .await
            .map_err(|e| KernelError::Io(std::io::Error::other(e)))??;
        Ok(outcome)
    }
}

/// The executable of the kernel the next launch would use, read from `<data_dir>/kernels`
/// without a network or a manager (for status lines).
pub fn active_exe(data_dir: &std::path::Path) -> Option<PathBuf> {
    let store = KernelStore::new(data_dir, DistConfig::from_env_value(None).ok()?).ok()?;
    let m = KernelManager::new(store);
    let k = m.active()?;
    Some(m.store.exe_path(&k))
}

#[cfg(test)]
#[path = "kernel_manager_tests.rs"]
mod tests;
