//! Browser downloads. Each browser saves its downloads in the `downloads/` folder of whoever
//! used it last: a conversation run's project, or (the person, an agent on the main token) the
//! default project. The shell answers which folder that is ([`DownloadDirFn`]); this sets it
//! with `Browser.setDownloadBehavior` only when it changes, and turns the browser's download
//! events into finished downloads.
//!
//! Chromium's `allow` would save under the site's file name but overwrite a file that has it, so
//! `allowAndName` is used: the file lands under its download guid, and once complete it is
//! renamed here to the site's name (made safe, kept inside the folder), as `name (1).ext`,
//! `name (2).ext`, ... when that is taken. Nothing in the folder is ever overwritten.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::cdp::{CdpEvent, CdpSend};
use crate::error::{CoreError, Result};
use crate::types::DownloadState;

/// The downloads folder for a run key (None: the person or an external agent). None when the
/// shell cannot say; the browser then keeps the folder it has.
pub type DownloadDirFn = Arc<dyn Fn(Option<&str>) -> Option<PathBuf> + Send + Sync>;

/// Who used a browser last, so who a download is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadUser {
    /// The person opened or showed it.
    Person,
    /// A conversation or task run, by run key.
    Run(String),
    /// An agent on the main token, by caller key (`McpCaller::key`).
    Caller(String),
}

impl DownloadUser {
    /// The run key, for a run.
    pub fn run(&self) -> Option<&str> {
        match self {
            DownloadUser::Run(k) => Some(k),
            _ => None,
        }
    }

    /// Whose next tool result says where the download went: a run by its run key (its own token,
    /// so two runs of one agent never share), an agent on the main token by its caller key; never
    /// the person. The two kinds are kept apart.
    pub fn mailbox(&self) -> Option<String> {
        match self {
            DownloadUser::Run(k) => Some(mailbox_of(Some(k), "")),
            DownloadUser::Caller(c) => Some(mailbox_of(None, c)),
            DownloadUser::Person => None,
        }
    }
}

/// The mailbox of a tool call: its run key, else (main token) its caller key.
pub fn mailbox_of(run: Option<&str>, caller_key: &str) -> String {
    match run {
        Some(r) => format!("run:{r}"),
        None => format!("caller:{caller_key}"),
    }
}

/// Finished downloads of agents until their next tool result says where they went, by mailbox
/// (see [`DownloadUser::mailbox`]). Bounded: at most 20 paths per mailbox and 64 mailboxes
/// (the oldest go first), so agents that never call again do not pile up.
#[derive(Default)]
pub struct DownloadMailboxes(Mutex<Vec<(String, Vec<PathBuf>)>>);

const MAX_KEPT_DOWNLOADS: usize = 20;
const MAX_MAILBOXES: usize = 64;

impl DownloadMailboxes {
    /// Keeps a completed download for its user, when it is an agent.
    pub fn deliver(&self, user: &DownloadUser, path: PathBuf) {
        let Some(key) = user.mailbox() else { return };
        let mut all = self.0.lock().unwrap();
        let i = match all.iter().position(|(k, _)| *k == key) {
            Some(i) => i,
            None => {
                all.push((key, Vec::new()));
                all.len() - 1
            }
        };
        let list = &mut all[i].1;
        list.push(path);
        if list.len() > MAX_KEPT_DOWNLOADS {
            list.remove(0);
        }
        if all.len() > MAX_MAILBOXES {
            all.remove(0);
        }
    }

    /// Takes what is waiting for the tool call of run `run` (or of `caller_key` on the main token).
    pub fn take(&self, run: Option<&str>, caller_key: &str) -> Vec<PathBuf> {
        let key = mailbox_of(run, caller_key);
        let mut all = self.0.lock().unwrap();
        match all.iter().position(|(k, _)| *k == key) {
            Some(i) => all.remove(i).1,
            None => Vec::new(),
        }
    }
}

/// A download that completed or was canceled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishedDownload {
    pub user: DownloadUser,
    pub path: PathBuf,
    pub state: DownloadState,
}

struct Current {
    /// The folder the browser was last told; None until it accepted one.
    dir: Option<PathBuf>,
    user: DownloadUser,
}

struct Begun {
    dir: PathBuf,
    name: String,
    user: DownloadUser,
}

/// Downloads of one browser (its browser-level CDP connection).
pub struct DownloadTracker {
    send: Arc<dyn CdpSend>,
    dir_for: DownloadDirFn,
    /// One folder change at a time, so the browser and `current` agree.
    apply: tokio::sync::Mutex<()>,
    current: Mutex<Current>,
    /// Downloads in progress, by guid.
    begun: Mutex<HashMap<String, Begun>>,
}

impl DownloadTracker {
    pub fn new(send: Arc<dyn CdpSend>, dir_for: DownloadDirFn) -> Self {
        DownloadTracker {
            send,
            dir_for,
            apply: tokio::sync::Mutex::new(()),
            current: Mutex::new(Current { dir: None, user: DownloadUser::Person }),
            begun: Mutex::new(HashMap::new()),
        }
    }

    /// `user` uses the browser now: what it downloads from here on goes to its folder and is
    /// reported as its. The browser is told only when the folder changes. On an error the user
    /// still changes, and the folder is tried again at the next use.
    pub async fn used_by(&self, user: DownloadUser) -> Result<()> {
        let dir = (self.dir_for)(user.run());
        let _one = self.apply.lock().await;
        // a download that begins while the browser is told is already the new user's
        self.current.lock().unwrap().user = user;
        match dir {
            Some(d) => self.point(&d).await,
            None => Ok(()),
        }
    }

    /// Saves downloads in `dir` from now on (made if missing), keeping who they are for.
    pub async fn set_dir(&self, dir: &Path) -> Result<()> {
        let _one = self.apply.lock().await;
        self.point(dir).await
    }

    async fn point(&self, dir: &Path) -> Result<()> {
        if self.current.lock().unwrap().dir.as_deref() == Some(dir) {
            return Ok(());
        }
        let path = dir.to_str().ok_or_else(|| CoreError::InvalidInput(format!("the folder {} has a name the browser can't use", dir.display())))?;
        tokio::fs::create_dir_all(dir).await?;
        // recorded before the browser is told, so a download that begins meanwhile counts as in
        // the new folder (a completed one's own path decides in the end); put back on failure
        let before = self.current.lock().unwrap().dir.replace(dir.to_path_buf());
        let r = self
            .send
            .send("Browser.setDownloadBehavior", json!({ "behavior": "allowAndName", "downloadPath": path, "eventsEnabled": true }))
            .await;
        if let Err(e) = r {
            self.current.lock().unwrap().dir = before;
            return Err(e);
        }
        Ok(())
    }

    /// Reads one event of the browser connection; returns the download it finished, if any.
    /// A completed download is renamed from its guid to its own name first (see the module
    /// docs); a canceled one's partial files are removed. Events of page targets are ignored
    /// (download events come on the browser target).
    pub async fn event(&self, ev: &CdpEvent) -> Option<FinishedDownload> {
        if ev.session_id.is_some() {
            return None;
        }
        let p = &ev.params;
        let guid = p.get("guid").and_then(Value::as_str)?;
        // a guid is one plain file name in the folder, never a path
        if guid.is_empty() || guid.contains(['/', '\\']) || guid.starts_with('.') {
            return None;
        }
        match ev.method.as_str() {
            "Browser.downloadWillBegin" => {
                let cur = self.current.lock().unwrap();
                // events are on only once a folder was set
                let dir = cur.dir.clone()?;
                let name = p.get("suggestedFilename").and_then(Value::as_str).unwrap_or_default().to_string();
                let user = cur.user.clone();
                drop(cur);
                self.begun.lock().unwrap().insert(guid.to_string(), Begun { dir, name, user });
                None
            }
            "Browser.downloadProgress" => {
                let state = match p.get("state").and_then(Value::as_str)? {
                    "completed" => DownloadState::Completed,
                    "canceled" => DownloadState::Canceled,
                    _ => return None,
                };
                let b = self.begun.lock().unwrap().remove(guid)?;
                // where Chromium wrote it: its own word, else the guid in the folder
                let landed = p
                    .get("filePath")
                    .and_then(Value::as_str)
                    .filter(|f| !f.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| b.dir.join(guid));
                let name = safe_name(&b.name);
                // renamed next to where it landed
                let dir = landed.parent().map(Path::to_path_buf).unwrap_or_else(|| b.dir.clone());
                let guid = guid.to_string();
                let path = tokio::task::spawn_blocking(move || match state {
                    DownloadState::Completed => place(&landed, &dir, &name).unwrap_or(landed),
                    DownloadState::Canceled => {
                        let _ = std::fs::remove_file(&landed);
                        let _ = std::fs::remove_file(dir.join(format!("{guid}.crdownload")));
                        dir.join(&name)
                    }
                })
                .await
                .ok()?;
                Some(FinishedDownload { user: b.user, path, state })
            }
            _ => None,
        }
    }
}

/// The file name a site suggested, made safe to create in the downloads folder: its last path
/// part only, without control characters and leading dots; `download` when nothing is left.
pub fn safe_name(suggested: &str) -> String {
    let last = suggested.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim().trim_start_matches('.').trim();
    if clean.is_empty() {
        "download".into()
    } else {
        clean.to_string()
    }
}

/// `name` as `stem (n).ext` (`n` > 0), or as is for 0.
fn numbered(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_string();
    }
    let p = Path::new(name);
    match (p.file_stem().and_then(|s| s.to_str()), p.extension().and_then(|e| e.to_str())) {
        (Some(stem), Some(ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
        _ => format!("{name} ({n})"),
    }
}

/// Moves the finished file `from` to `dir/name`, or to the first `name (n)` not taken. A target
/// is claimed with a hard link (which fails when the name exists), so a file that appears in the
/// meantime is not overwritten; where links are not possible, an existence check and a rename.
fn place(from: &Path, dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    for n in 0..10_000 {
        let to = dir.join(numbered(name, n));
        match std::fs::hard_link(from, &to) {
            Ok(()) => {
                std::fs::remove_file(from)?;
                return Ok(to);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                if to.symlink_metadata().is_ok() {
                    continue;
                }
                std::fs::rename(from, &to)?;
                return Ok(to);
            }
        }
    }
    Err(std::io::Error::other("no free file name"))
}

/// Feeds the browser connection's events to `tracker` until the connection closes (the tracker
/// itself keeps the connection, so its event stream alone would never end). `on_done` gets each
/// finished download; `on_lag` how many events were missed when the reader fell behind.
pub fn watch(
    tracker: Arc<DownloadTracker>,
    conn: &crate::cdp::CdpConnection,
    on_done: impl Fn(FinishedDownload) + Send + 'static,
    on_lag: impl Fn(u64) + Send + 'static,
) -> tokio::task::JoinHandle<()> {
    let mut rx = conn.subscribe();
    let mut closed = conn.closed_signal();
    tokio::spawn(async move {
        loop {
            let ev = tokio::select! {
                r = rx.recv() => match r {
                    Ok(ev) => ev,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        on_lag(n);
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                _ = closed.wait_for(|c| *c) => break,
            };
            if let Some(done) = tracker.event(&ev).await {
                on_done(done);
            }
        }
    })
}
