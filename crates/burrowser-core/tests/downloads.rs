// Browser downloads: the folder follows whoever used the browser last (a run's project, or the
// default project for the person and external agents), and finished downloads are reported with
// the path Chromium wrote. Driven against a fake browser on the debugging pipe.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use burrowser_core::cdp::{CdpConnection, CdpEvent, CdpSession};
use burrowser_core::downloads::{watch, DownloadDirFn, DownloadMailboxes, DownloadTracker, DownloadUser};
use burrowser_core::DownloadState;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

type Calls = Arc<Mutex<Vec<(String, Value)>>>;

/// A browser end of the pipe that answers `{}` to everything and records each command.
fn fake() -> (Arc<CdpConnection>, Calls) {
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let (our_r, our_w) = tokio::io::split(ours);
    let conn = CdpConnection::from_pipe(our_r, our_w);
    let (their_r, mut their_w) = tokio::io::split(theirs);
    let calls: Calls = Arc::default();
    let log = calls.clone();
    tokio::spawn(async move {
        let mut r = BufReader::new(their_r);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            if r.read_until(0, &mut buf).await.unwrap_or(0) == 0 {
                break;
            }
            buf.pop();
            let m: Value = serde_json::from_slice(&buf).unwrap();
            log.lock().unwrap().push((m["method"].as_str().unwrap().to_string(), m["params"].clone()));
            let mut out = json!({ "id": m["id"], "result": {} }).to_string().into_bytes();
            out.push(0);
            if their_w.write_all(&out).await.is_err() {
                break;
            }
        }
    });
    (conn, calls)
}

fn behaviors(calls: &Calls) -> Vec<Value> {
    calls.lock().unwrap().iter().filter(|(m, _)| m == "Browser.setDownloadBehavior").map(|(_, p)| p.clone()).collect()
}

/// Run keys to project folders; anything else (the person, external agents) is the default one.
fn resolver(root: &Path, runs: &[(&str, &str)]) -> DownloadDirFn {
    let map: HashMap<String, PathBuf> = runs.iter().map(|(k, p)| (k.to_string(), root.join(p).join("downloads"))).collect();
    let default = root.join("Burrowser").join("downloads");
    Arc::new(move |run: Option<&str>| Some(run.and_then(|r| map.get(r).cloned()).unwrap_or_else(|| default.clone())))
}

fn tracker(conn: &Arc<CdpConnection>, dir_for: DownloadDirFn) -> DownloadTracker {
    DownloadTracker::new(Arc::new(CdpSession::browser(conn.clone())), dir_for)
}

fn event(method: &str, params: Value) -> CdpEvent {
    CdpEvent { method: method.into(), params, session_id: None }
}

fn begin(guid: &str, name: &str) -> CdpEvent {
    event("Browser.downloadWillBegin", json!({ "frameId": "F", "guid": guid, "url": "https://shop.test/f", "suggestedFilename": name }))
}

fn progress(guid: &str, state: &str, file_path: Option<&str>) -> CdpEvent {
    let mut p = json!({ "guid": guid, "totalBytes": 10, "receivedBytes": 10, "state": state });
    if let Some(f) = file_path {
        p["filePath"] = json!(f);
    }
    event("Browser.downloadProgress", p)
}

fn run(key: &str) -> DownloadUser {
    DownloadUser::Run(key.into())
}

/// What Chromium leaves in the folder under `allowAndName`: the file named by its guid.
fn landed(dir: &Path, guid: &str, body: &str) {
    std::fs::write(dir.join(guid), body).unwrap();
}

fn behavior(dir: &Path) -> Value {
    json!({ "behavior": "allowAndName", "downloadPath": dir.to_str().unwrap(), "eventsEnabled": true })
}

fn files(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

#[tokio::test]
async fn the_download_dir_follows_the_run_that_last_used_the_browser() {
    let root = tempfile::tempdir().unwrap();
    let (conn, calls) = fake();
    let t = tracker(&conn, resolver(root.path(), &[("run-a", "alpha"), ("run-b", "beta")]));

    t.used_by(run("run-a")).await.unwrap();
    // the same run again: nothing to change
    t.used_by(run("run-a")).await.unwrap();
    t.used_by(run("run-b")).await.unwrap();
    t.used_by(run("run-b")).await.unwrap();

    let alpha = root.path().join("alpha").join("downloads");
    let beta = root.path().join("beta").join("downloads");
    assert_eq!(behaviors(&calls), vec![behavior(&alpha), behavior(&beta)]);
    // the folder exists before the browser is told about it
    assert!(alpha.is_dir() && beta.is_dir());

    // a download that began while run-b used the browser is run-b's, in beta, whoever uses the
    // browser when it finishes
    assert!(t.event(&begin("g1", "report.csv")).await.is_none());
    t.used_by(run("run-a")).await.unwrap();
    landed(&beta, "g1", "1,2");
    let done = t.event(&progress("g1", "completed", None)).await.expect("a finished download");
    assert_eq!(done.user, run("run-b"));
    assert_eq!(done.user.run(), Some("run-b"));
    assert_eq!(done.user.mailbox().as_deref(), Some("run:run-b"));
    // renamed from its guid to the name the site gave it
    assert_eq!(done.path, beta.join("report.csv"));
    assert_eq!(done.state, DownloadState::Completed);
    assert_eq!(files(&beta), ["report.csv"]);
    assert_eq!(std::fs::read_to_string(&done.path).unwrap(), "1,2");
    // reported once
    assert!(t.event(&progress("g1", "completed", None)).await.is_none());
}

#[tokio::test]
async fn a_person_opened_browser_downloads_to_the_default_project() {
    let root = tempfile::tempdir().unwrap();
    let (conn, calls) = fake();
    let t = tracker(&conn, resolver(root.path(), &[("run-a", "alpha")]));
    let default = root.path().join("Burrowser").join("downloads");

    t.used_by(DownloadUser::Person).await.unwrap();
    assert_eq!(behaviors(&calls), vec![behavior(&default)]);
    t.event(&begin("g1", "a.pdf")).await;
    assert!(t.event(&progress("g1", "inProgress", None)).await.is_none(), "only the end is reported");
    landed(&default, "g1", "pdf");
    // Chromium's own path of the guid file is used when it gives one
    let done = t.event(&progress("g1", "completed", Some(default.join("g1").to_str().unwrap()))).await.unwrap();
    assert_eq!(done.user, DownloadUser::Person);
    assert_eq!(done.user.run(), None);
    assert_eq!(done.user.mailbox(), None);
    assert_eq!(done.path, default.join("a.pdf"));

    // an external agent (main token) also uses the default project: no new command, but the
    // download is that caller's
    t.used_by(DownloadUser::Caller("session:abc".into())).await.unwrap();
    assert_eq!(behaviors(&calls).len(), 1);
    t.event(&begin("g2", "b.zip")).await;
    // a canceled download leaves nothing behind
    landed(&default, "g2", "partial");
    landed(&default, "g2.crdownload", "partial");
    let gone = t.event(&progress("g2", "canceled", None)).await.unwrap();
    assert_eq!(gone.user, DownloadUser::Caller("session:abc".into()));
    assert_eq!(gone.user.mailbox().as_deref(), Some("caller:session:abc"));
    assert_eq!(gone.state, DownloadState::Canceled);
    assert_eq!(gone.path, default.join("b.zip"));
    assert_eq!(files(&default), ["a.pdf"]);

    // the run takes the browser over
    t.used_by(run("run-a")).await.unwrap();
    assert_eq!(behaviors(&calls).len(), 2);
    // events of page targets are not the browser's download events
    let mut other = begin("g3", "c.txt");
    other.session_id = Some("S1".into());
    t.event(&other).await;
    assert!(t.event(&progress("g3", "completed", None)).await.is_none());
}

#[tokio::test]
async fn the_same_name_twice_gives_two_files_and_nothing_is_overwritten() {
    let root = tempfile::tempdir().unwrap();
    let (conn, _calls) = fake();
    let t = tracker(&conn, resolver(root.path(), &[]));
    t.used_by(DownloadUser::Person).await.unwrap();
    let dir = root.path().join("Burrowser").join("downloads");
    // a file the person already has there
    std::fs::write(dir.join("invoice.pdf"), "mine").unwrap();
    for (guid, body) in [("g1", "one"), ("g2", "two"), ("g3", "three")] {
        t.event(&begin(guid, "invoice.pdf")).await;
        landed(&dir, guid, body);
        t.event(&progress(guid, "completed", None)).await.unwrap();
    }
    assert_eq!(files(&dir), ["invoice (1).pdf", "invoice (2).pdf", "invoice (3).pdf", "invoice.pdf"]);
    assert_eq!(std::fs::read_to_string(dir.join("invoice.pdf")).unwrap(), "mine");
    assert_eq!(std::fs::read_to_string(dir.join("invoice (3).pdf")).unwrap(), "three");
    // without an extension
    t.event(&begin("g4", "README")).await;
    landed(&dir, "g4", "a");
    t.event(&begin("g5", "README")).await;
    landed(&dir, "g5", "b");
    assert_eq!(t.event(&progress("g4", "completed", None)).await.unwrap().path, dir.join("README"));
    assert_eq!(t.event(&progress("g5", "completed", None)).await.unwrap().path, dir.join("README (1)"));
}

#[tokio::test]
async fn a_suggested_name_cannot_leave_the_downloads_folder() {
    let root = tempfile::tempdir().unwrap();
    let (conn, _calls) = fake();
    let t = tracker(&conn, resolver(root.path(), &[]));
    t.used_by(DownloadUser::Person).await.unwrap();
    let dir = root.path().join("Burrowser").join("downloads");
    for (guid, name, want) in [
        ("g1", "../../evil.sh", "evil.sh"),
        ("g2", "..\\..\\win.bat", "win.bat"),
        ("g3", "..", "download"),
        ("g4", "", "download (1)"),
        ("g5", "/etc/passwd", "passwd"),
        ("g6", ".hidden", "hidden"),
    ] {
        t.event(&begin(guid, name)).await;
        landed(&dir, guid, "x");
        let done = t.event(&progress(guid, "completed", None)).await.unwrap();
        assert_eq!(done.path, dir.join(want), "{name:?}");
    }
    assert!(!root.path().join("evil.sh").exists());
    assert!(!root.path().join("Burrowser").join("evil.sh").exists());
}

#[tokio::test]
async fn download_paths_with_unicode_and_spaces_are_passed_as_is() {
    let root = tempfile::tempdir().unwrap();
    let (conn, calls) = fake();
    let folder = "My Project \u{9879}\u{76ee} \u{1f431}";
    let t = tracker(&conn, resolver(root.path(), &[("run-u", folder)]));
    t.used_by(run("run-u")).await.unwrap();
    let dir = root.path().join(folder).join("downloads");
    assert_eq!(behaviors(&calls)[0]["downloadPath"], json!(dir.to_str().unwrap()));
    assert!(dir.is_dir());

    let name = "Q3 r\u{e9}sum\u{e9} \u{62a5}\u{544a}.pdf";
    t.event(&begin("g1", name)).await;
    landed(&dir, "g1", "a");
    let done = t.event(&progress("g1", "completed", None)).await.unwrap();
    assert_eq!(done.path, dir.join(name));
    t.event(&begin("g2", name)).await;
    landed(&dir, "g2", "b");
    let done = t.event(&progress("g2", "completed", Some(dir.join("g2").to_str().unwrap()))).await.unwrap();
    assert_eq!(done.path, dir.join("Q3 r\u{e9}sum\u{e9} \u{62a5}\u{544a} (1).pdf"));
}

#[tokio::test]
async fn a_folder_that_cannot_be_set_is_an_error_and_tried_again_next_time() {
    let root = tempfile::tempdir().unwrap();
    // a file where the downloads folder should be
    std::fs::create_dir_all(root.path().join("Burrowser")).unwrap();
    std::fs::write(root.path().join("Burrowser").join("downloads"), b"x").unwrap();
    let (conn, calls) = fake();
    let t = tracker(&conn, resolver(root.path(), &[]));
    assert!(t.used_by(DownloadUser::Person).await.is_err());
    assert!(behaviors(&calls).is_empty());
    std::fs::remove_file(root.path().join("Burrowser").join("downloads")).unwrap();
    t.used_by(DownloadUser::Person).await.unwrap();
    assert_eq!(behaviors(&calls).len(), 1);
}

#[tokio::test]
async fn a_resolver_without_an_answer_leaves_the_folder_alone() {
    let (conn, calls) = fake();
    let none: DownloadDirFn = Arc::new(|_| None);
    let t = tracker(&conn, none);
    t.used_by(DownloadUser::Person).await.unwrap();
    assert!(behaviors(&calls).is_empty());
    // no folder was set, so nothing is known about where a download went
    t.event(&begin("g1", "a.txt")).await;
    assert!(t.event(&progress("g1", "completed", None)).await.is_none());
}

#[test]
fn runs_and_main_token_callers_never_see_each_others_downloads() {
    // current-protocol clients are stateless: every Claude Code has the caller key
    // "stateless:claude-code", whether it is a run or connected with the main token
    let key = "stateless:claude-code";
    let m = DownloadMailboxes::default();
    let (a, b, ext) = (PathBuf::from("/p/a/downloads/a.pdf"), PathBuf::from("/p/b/downloads/b.pdf"), PathBuf::from("/d/downloads/x.pdf"));
    m.deliver(&DownloadUser::Run("run-1".into()), a.clone());
    m.deliver(&DownloadUser::Run("run-2".into()), b.clone());
    m.deliver(&DownloadUser::Caller(key.into()), ext.clone());
    m.deliver(&DownloadUser::Person, PathBuf::from("/d/downloads/mine.pdf"));
    assert_eq!(m.take(Some("run-2"), key), vec![b]);
    assert_eq!(m.take(None, key), vec![ext]);
    assert_eq!(m.take(Some("run-3"), key), Vec::<PathBuf>::new());
    assert_eq!(m.take(Some("run-1"), key), vec![a]);
    // taken once; the person's is nobody's
    assert!(m.take(Some("run-1"), key).is_empty() && m.take(None, key).is_empty() && m.take(None, "").is_empty());
    // a caller key that looks like a run key is still a caller's
    m.deliver(&DownloadUser::Caller("run:run-1".into()), PathBuf::from("/x"));
    assert!(m.take(Some("run-1"), "anything").is_empty());
}

#[tokio::test]
async fn the_watcher_reports_downloads_and_ends_when_the_browser_connection_closes() {
    let root = tempfile::tempdir().unwrap();
    let (conn, _calls) = fake();
    let t = Arc::new(tracker(&conn, resolver(root.path(), &[])));
    t.used_by(DownloadUser::Person).await.unwrap();
    let got = Arc::new(Mutex::new(Vec::new()));
    let g = got.clone();
    let task = watch(t.clone(), &conn, move |d| g.lock().unwrap().push(d.path), |_| {});
    // the tracker keeps the connection alive; only its closing ends the watcher
    conn.close();
    tokio::time::timeout(std::time::Duration::from_secs(2), task).await.expect("the watcher ended").unwrap();
    assert!(got.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_download_that_begins_during_a_switch_counts_in_the_new_folder() {
    let root = tempfile::tempdir().unwrap();
    // a browser that is slow to take the new folder
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let (our_r, our_w) = tokio::io::split(ours);
    let conn = CdpConnection::from_pipe(our_r, our_w);
    let (their_r, mut their_w) = tokio::io::split(theirs);
    tokio::spawn(async move {
        let mut r = BufReader::new(their_r);
        let mut buf = Vec::new();
        while r.read_until(0, &mut buf).await.unwrap_or(0) > 0 {
            buf.pop();
            let m: Value = serde_json::from_slice(&buf).unwrap();
            buf.clear();
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let mut out = json!({ "id": m["id"], "result": {} }).to_string().into_bytes();
            out.push(0);
            let _ = their_w.write_all(&out).await;
        }
    });
    let t = Arc::new(tracker(&conn, resolver(root.path(), &[("run-a", "alpha")])));
    let alpha = root.path().join("alpha").join("downloads");
    let switching = {
        let t = t.clone();
        tokio::spawn(async move { t.used_by(run("run-a")).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    t.event(&begin("g1", "a.txt")).await;
    switching.await.unwrap().unwrap();
    landed(&alpha, "g1", "x");
    let done = t.event(&progress("g1", "completed", None)).await.unwrap();
    assert_eq!(done.user, run("run-a"));
    assert_eq!(done.path, alpha.join("a.txt"));
}
