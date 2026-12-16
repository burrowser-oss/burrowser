//! The person's login-shell PATH. An app started from Finder, the Dock or the Start menu gets a
//! minimal PATH, so agents installed through nvm, mise, asdf, pnpm or bun are either not found
//! or (for `#!/usr/bin/env node` scripts) found but unable to start. On macOS and Linux the
//! PATH is read once from the login shell, cached, and refreshed on demand. Windows never
//! probes a shell.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const START: &str = "<<BWPATH_START>>";
const END: &str = "<<BWPATH_END>>";

/// Pulls the PATH text out of shell output, ignoring whatever rc files print around it.
pub fn parse_marked_path(out: &str) -> Option<String> {
    let start = out.rfind(START)? + START.len();
    let len = out[start..].find(END)?;
    let text = out[start..start + len].trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Splits a PATH string, keeping absolute entries only.
pub fn split_path(text: &str) -> Vec<PathBuf> {
    text.split(':').filter(|s| !s.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute()).collect()
}

/// `first` then `second`, each entry once, order kept.
pub fn merge_paths(first: &[PathBuf], second: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::with_capacity(first.len() + second.len());
    for p in first.iter().chain(second) {
        if !out.contains(p) {
            out.push(p.clone());
        }
    }
    out
}

/// The current process PATH as a list.
pub fn process_path() -> Vec<PathBuf> {
    std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default()
}

/// The PATH an agent child gets: login PATH merged with the current one, preceded by the folder
/// of the resolved binary (so a `node` installed beside the agent wins over a system one).
pub fn child_path(bin: &Path, login: &[PathBuf], current: &[PathBuf]) -> Option<OsString> {
    let mut first: Vec<PathBuf> = vec![];
    if let Some(dir) = bin.parent().filter(|d| d.is_absolute()) {
        first.push(dir.to_path_buf());
    }
    first.extend(login.iter().cloned());
    std::env::join_paths(merge_paths(&first, current)).ok()
}

/// Source of the raw PATH text, faked in tests.
pub type ProbeFn = Box<dyn Fn() -> Option<String> + Send + Sync>;

/// A lazily filled, refreshable cache of the login-shell PATH.
pub struct LoginPath {
    probe: ProbeFn,
    cached: Mutex<Option<Vec<PathBuf>>>,
}

impl std::fmt::Debug for LoginPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LoginPath")
    }
}

impl LoginPath {
    pub fn new(probe: ProbeFn) -> Self {
        Self { probe, cached: Mutex::new(None) }
    }

    fn run(&self) -> Vec<PathBuf> {
        // the probe blocks for up to a few seconds; on a multi-thread Tokio runtime let the
        // runtime move its other tasks off this worker meanwhile
        let probe = || (self.probe)();
        let raw = match tokio::runtime::Handle::try_current() {
            Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => tokio::task::block_in_place(probe),
            _ => probe(),
        };
        match raw.map(|t| split_path(&t)).filter(|v| !v.is_empty()) {
            Some(v) => v,
            None => process_path(),
        }
    }

    /// The cached PATH; probes the shell on first use. Falls back to the current PATH.
    pub fn get(&self) -> Vec<PathBuf> {
        let mut g = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        g.get_or_insert_with(|| self.run()).clone()
    }

    /// Probes again (the person may have just installed an agent) and returns the new PATH.
    pub fn refresh(&self) -> Vec<PathBuf> {
        let mut g = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        let v = self.run();
        *g = Some(v.clone());
        v
    }
}

/// The process-wide instance. `None` on Windows.
pub fn system() -> Option<&'static LoginPath> {
    static SYSTEM: OnceLock<Option<LoginPath>> = OnceLock::new();
    SYSTEM
        .get_or_init(|| if cfg!(windows) { None } else { Some(LoginPath::new(Box::new(|| shell_probe(std::time::Duration::from_secs(3))))) })
        .as_ref()
}

/// Runs the login shell once to print its PATH. The command is a constant; nothing from the
/// person or the network is ever passed to the shell.
#[cfg(unix)]
pub fn shell_probe(timeout: std::time::Duration) -> Option<String> {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let shell = std::env::var("SHELL").ok().filter(|s| Path::new(s).is_absolute()).unwrap_or_else(|| {
        if cfg!(target_os = "macos") { "/bin/zsh".into() } else { "/bin/sh".into() }
    });
    let script = format!("printf '{START}%s{END}' \"$PATH\"");
    let mut child = Command::new(shell)
        .args(["-ilc", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        // own group: an interactive shell must not grab or signal our terminal
        .process_group(0)
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let pgid = child.id() as i32;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // stop at the end marker: a background job started by an rc file can hold the pipe
        // open long after the PATH has been printed
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        while let Ok(n) = stdout.read(&mut chunk) {
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.windows(END.len()).any(|w| w == END.as_bytes()) {
                break;
            }
        }
        let _ = tx.send(buf);
    });
    let got = rx.recv_timeout(timeout);
    // the shell and everything it started (rc files, background jobs), on every way out
    unsafe {
        libc::kill(-pgid, libc::SIGKILL);
    }
    let _ = child.wait();
    parse_marked_path(&String::from_utf8_lossy(&got.ok()?))
}

#[cfg(not(unix))]
pub fn shell_probe(_timeout: std::time::Duration) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    // both shell tests set $SHELL
    #[cfg(unix)]
    static SHELL_LOCK: Mutex<()> = Mutex::new(());

    fn pb(v: &[&str]) -> Vec<PathBuf> {
        v.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn marker_parsing_ignores_rc_noise() {
        let out = format!("Welcome!\nnvm: using v22\n{START}/a/bin:/b/bin{END}\nbye\n");
        assert_eq!(parse_marked_path(&out).as_deref(), Some("/a/bin:/b/bin"));
        // a banner that echoes the start marker earlier does not win
        let out = format!("{START}junk\n{START}/x{END}");
        assert_eq!(parse_marked_path(&out).as_deref(), Some("/x"));
        assert_eq!(parse_marked_path("no markers"), None);
        assert_eq!(parse_marked_path(&format!("{START}{END}")), None);
        assert_eq!(parse_marked_path(&format!("{START}/a")), None);
    }

    #[cfg(unix)]
    #[test]
    fn split_drops_empty_and_relative_entries() {
        assert_eq!(split_path("/a::rel/b:/c:"), pb(&["/a", "/c"]));
    }

    #[test]
    fn merge_dedups_and_keeps_order() {
        assert_eq!(merge_paths(&pb(&["/a", "/b"]), &pb(&["/b", "/c", "/a", "/d"])), pb(&["/a", "/b", "/c", "/d"]));
    }

    #[cfg(unix)]
    #[test]
    fn child_path_puts_the_binary_folder_first_without_duplicates() {
        let p = child_path(Path::new("/n/bin/claude"), &pb(&["/l", "/n/bin"]), &pb(&["/usr/bin", "/l"])).unwrap();
        let parts: Vec<PathBuf> = std::env::split_paths(&p).collect();
        assert_eq!(parts, pb(&["/n/bin", "/l", "/usr/bin"]));
    }

    fn counting(results: Vec<Option<&'static str>>) -> (LoginPath, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let lp = LoginPath::new(Box::new(move || {
            let i = c.fetch_add(1, Ordering::SeqCst);
            results.get(i).copied().flatten().map(str::to_string)
        }));
        (lp, calls)
    }

    #[cfg(unix)]
    #[test]
    fn get_probes_once_and_refresh_probes_again() {
        let (lp, calls) = counting(vec![Some("/one"), Some("/two")]);
        assert_eq!(lp.get(), pb(&["/one"]));
        assert_eq!(lp.get(), pb(&["/one"]));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(lp.refresh(), pb(&["/two"]));
        assert_eq!(lp.get(), pb(&["/two"]));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_failed_probe_falls_back_to_the_current_path() {
        let (lp, _) = counting(vec![None]);
        assert_eq!(lp.get(), process_path());
    }

    #[cfg(unix)]
    #[test]
    fn shell_probe_times_out_instead_of_hanging() {
        let _g = SHELL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let sh = crate::run::tests_support::fake_bin(dir.path(), "slowsh", "sleep 30");
        // no other test reads SHELL; it is restored below
        let key = "SHELL";
        let old = std::env::var_os(key);
        std::env::set_var(key, &sh);
        let t = std::time::Instant::now();
        let r = shell_probe(std::time::Duration::from_millis(300));
        match old {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
        assert_eq!(r, None);
        assert!(t.elapsed() < std::time::Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[test]
    fn a_background_job_from_an_rc_file_neither_delays_nor_survives_the_probe() {
        let _g = SHELL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("bg.pid");
        let body = format!("sleep 20 &\necho $! > '{}'\nprintf '{START}/rc/bin:/usr/bin{END}'", pidfile.display());
        let sh = crate::run::tests_support::fake_bin(dir.path(), "rcsh", &body);
        let old = std::env::var_os("SHELL");
        std::env::set_var("SHELL", &sh);
        let t = std::time::Instant::now();
        let r = shell_probe(std::time::Duration::from_secs(10));
        match old {
            Some(v) => std::env::set_var("SHELL", v),
            None => std::env::remove_var("SHELL"),
        }
        assert_eq!(r.as_deref(), Some("/rc/bin:/usr/bin"));
        assert!(t.elapsed() < std::time::Duration::from_secs(5), "waited for the background job");
        let pid: i32 = std::fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        // the stray job was killed with the group (kill 0 fails once it is gone)
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "background job survived");
    }
}
