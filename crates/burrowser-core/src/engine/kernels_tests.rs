use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

// ---------- tiny local HTTP server ----------

#[derive(Debug, Clone)]
pub(crate) struct Req {
    pub(crate) path: String,
    pub(crate) range: Option<String>,
}

#[derive(Default)]
pub(crate) struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// Advertise the full length but send only this many body bytes, then close.
    cut_after: Option<usize>,
}

impl Resp {
    pub(crate) fn ok(body: Vec<u8>) -> Resp {
        Resp { status: 200, body, ..Default::default() }
    }
    pub(crate) fn status(status: u16) -> Resp {
        Resp { status, ..Default::default() }
    }
    fn redirect(to: &str) -> Resp {
        Resp { status: 302, headers: vec![("Location".into(), to.into())], ..Default::default() }
    }
    /// Honors `Range: bytes=N-` with a 206, otherwise a 200.
    fn ranged(data: &[u8], range: Option<&str>) -> Resp {
        let start = range.and_then(|r| r.strip_prefix("bytes=")).and_then(|r| r.trim_end_matches('-').parse::<usize>().ok());
        match start {
            Some(s) if s < data.len() => Resp {
                status: 206,
                headers: vec![("Content-Range".into(), format!("bytes {}-{}/{}", s, data.len() - 1, data.len()))],
                body: data[s..].to_vec(),
                cut_after: None,
            },
            Some(_) => Resp::status(416),
            None => Resp::ok(data.to_vec()),
        }
    }
}

type Handler = Arc<dyn Fn(&Req) -> Resp + Send + Sync>;

pub(crate) struct Server {
    pub(crate) base: String,
    hits: Arc<Mutex<Vec<Req>>>,
}

impl Server {
    pub(crate) async fn start(handler: impl Fn(&Req) -> Resp + Send + Sync + 'static) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let hits: Arc<Mutex<Vec<Req>>> = Arc::default();
        let handler: Handler = Arc::new(handler);
        let h2 = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { return };
                let handler = handler.clone();
                let hits = h2.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match sock.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let text = String::from_utf8_lossy(&buf).to_string();
                    let mut lines = text.lines();
                    let target = lines.next().unwrap_or("").split(' ').nth(1).unwrap_or("/").to_string();
                    let path = target.split('?').next().unwrap_or("/").to_string();
                    let range = lines
                        .filter_map(|l| l.split_once(':'))
                        .find(|(k, _)| k.trim().eq_ignore_ascii_case("range"))
                        .map(|(_, v)| v.trim().to_string());
                    let req = Req { path, range };
                    hits.lock().unwrap().push(req.clone());
                    let resp = handler(&req);
                    let mut head = format!("HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n", resp.status, resp.body.len());
                    for (k, v) in &resp.headers {
                        head.push_str(&format!("{k}: {v}\r\n"));
                    }
                    head.push_str("\r\n");
                    let _ = sock.write_all(head.as_bytes()).await;
                    let body = match resp.cut_after {
                        Some(n) => &resp.body[..n.min(resp.body.len())],
                        None => &resp.body[..],
                    };
                    let _ = sock.write_all(body).await;
                    let _ = sock.flush().await;
                    if resp.cut_after.is_some() {
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });
        Server { base, hits }
    }

    pub(crate) fn hits(&self) -> Vec<Req> {
        self.hits.lock().unwrap().clone()
    }

    pub(crate) fn hits_for(&self, path: &str) -> usize {
        self.hits().iter().filter(|r| r.path == path).count()
    }
}

// ---------- fixtures ----------

pub(crate) fn manifest_json(rows: &[(&str, &str, &str, &str)]) -> Vec<u8> {
    // (version, platform, download_url, build)
    let versions: Vec<serde_json::Value> = rows
        .iter()
        .map(|(v, p, u, b)| {
            serde_json::json!({
                "version": v, "label": format!("Chrome {v}"), "platform": p,
                "download_url": u, "exe_rel_path": Platform::current().unwrap().default_exe_rel_path(), "build": b,
            })
        })
        .collect();
    serde_json::to_vec(&serde_json::json!({ "versions": versions })).unwrap()
}

pub(crate) fn zip_bytes(entries: &[(&str, &[u8], Option<u32>)]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data, mode) in entries {
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(mode.unwrap_or(0o644));
        if name.ends_with('/') {
            w.add_directory(name.to_string(), opts).unwrap();
        } else {
            w.start_file(name.to_string(), opts).unwrap();
            w.write_all(data).unwrap();
        }
    }
    w.finish().unwrap().into_inner()
}

/// Symlinks plus files; entries are written in the given order.
fn zip_with_links(entries: &[(&str, Option<&str>)]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    for (name, link) in entries {
        match link {
            Some(t) => w.add_symlink(*name, *t, opts).unwrap(),
            None => {
                w.start_file(*name, opts).unwrap();
                w.write_all(b"x").unwrap();
            }
        }
    }
    w.finish().unwrap().into_inner()
}

fn zip_with_symlink(link: &str, target: &str) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    w.start_file("ok.txt", opts).unwrap();
    w.write_all(b"ok").unwrap();
    w.add_symlink(link, target, opts).unwrap();
    w.finish().unwrap().into_inner()
}

/// A kernel zip for this machine. On macOS a real ad-hoc signed bundle packed with ditto, so
/// `codesign --verify --deep --strict` passes; `tamper` breaks its seal after signing.
pub(crate) fn kernel_zip(tamper: bool) -> Vec<u8> {
    #[cfg(target_os = "macos")]
    {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Chromium.app");
        let contents = app.join("Contents");
        std::fs::create_dir_all(contents.join("MacOS")).unwrap();
        std::fs::create_dir_all(contents.join("Resources")).unwrap();
        std::fs::copy("/usr/bin/true", contents.join("MacOS/Chromium")).unwrap();
        std::fs::write(
            contents.join("Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>Chromium</string>
<key>CFBundleIdentifier</key><string>com.example.kernel-fixture</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
"#,
        )
        .unwrap();
        std::fs::write(contents.join("Resources/data.txt"), "data").unwrap();
        std::os::unix::fs::symlink("data.txt", contents.join("Resources/alias.txt")).unwrap();
        let st = std::process::Command::new("/usr/bin/codesign").args(["-f", "-s", "-"]).arg(&app).output().unwrap();
        assert!(st.status.success(), "codesign: {}", String::from_utf8_lossy(&st.stderr));
        if tamper {
            std::fs::write(contents.join("Resources/data.txt"), "changed").unwrap();
        }
        let out = dir.path().join("k.zip");
        let st = std::process::Command::new("/usr/bin/ditto").args(["-c", "-k", "--keepParent"]).arg(&app).arg(&out).status().unwrap();
        assert!(st.success());
        std::fs::read(out).unwrap()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = tamper;
        let exe = Platform::current().unwrap().default_exe_rel_path();
        zip_bytes(&[("lib/", b"", None), ("lib/res.pak", b"resources", None), (exe, b"binary", Some(0o755))])
    }
}

pub(crate) fn plat() -> Platform {
    Platform::current().unwrap()
}

pub(crate) fn store(data: &Path, base: &str) -> KernelStore {
    KernelStore::with_platform(data, DistConfig::with_base(base).unwrap(), plat())
}

pub(crate) fn release(version: &str, build: &str, url: &str) -> KernelRelease {
    KernelRelease {
        version: version.into(),
        build: build.into(),
        label: format!("Chrome {version}"),
        download_url: url.into(),
        exe_rel_path: plat().default_exe_rel_path().into(),
    }
}

fn nothing_installed(data: &Path, s: &KernelStore, r: &KernelRelease) {
    assert!(s.installed().is_empty());
    assert!(!data.join("kernels").join(r.id()).exists());
    let staging = data.join("kernels/.staging");
    assert!(!staging.join(r.id()).exists());
}

// ---------- tests ----------

#[test]
fn platform_mapping() {
    assert_eq!(platform_for("macos", "aarch64"), Some(Platform::MacUniversal));
    assert_eq!(platform_for("macos", "x86_64"), Some(Platform::MacUniversal));
    assert_eq!(platform_for("windows", "x86_64"), Some(Platform::Win64));
    assert_eq!(platform_for("linux", "x86_64"), Some(Platform::Linux64));
    assert_eq!(platform_for("linux", "aarch64"), Some(Platform::LinuxArm64));
    assert_eq!(platform_for("freebsd", "x86_64"), None);
}

#[test]
fn parses_manifest_and_picks_platform() {
    let json = r#"{"versions":[
        {"version":"157.0.7000.10","platform":"mac-universal","download_url":"m157.zip","exe_rel_path":"Chromium.app/Contents/MacOS/Chromium","build":"2026-10-01"},
        {"version":"158.0.8127.37","label":"Chrome 158","platform":"mac-universal","download_url":"m158a.zip","exe_rel_path":"Chromium.app/Contents/MacOS/Chromium","build":"2026-11-01"},
        {"version":"158.0.8127.37","label":"Chrome 158","platform":"mac-universal","download_url":"m158b.zip","exe_rel_path":"Chromium.app/Contents/MacOS/Chromium","build":"2026-11-20"},
        {"version":"158.0.8127.9","platform":"mac-universal","download_url":"m158old.zip","build":"2026-12-01"},
        {"version":"158.0.8127.37","platform":"win64","download_url":"w158.zip","exe_rel_path":"chrome.exe","build":"2026-11-20"},
        {"version":"158.0.8127.37","platform":"linux64","download_url":"l158.zip","build":"2026-11-20"},
        {"version":"158.0.8127.37","platform":"linuxarm64","download_url":"a158.zip","build":"2026-11-20"},
        {"version":"159.0.1.1","platform":"android","download_url":"x.zip","build":"b"},
        {"version":"../../etc","platform":"win64","download_url":"bad.zip","build":"b"},
        {"version":"158.0.1.1","platform":"win64","download_url":"bad2.zip","build":"../x"},
        {"version":"158.0.1.2","platform":"win64","download_url":"bad3.zip","exe_rel_path":"../chrome.exe","build":"b"}
    ]}"#;
    let with_bom = format!("\u{feff}{json}");

    let mac = KernelCatalog::parse(with_bom.as_bytes(), Platform::MacUniversal).unwrap();
    let ids: Vec<String> = mac.releases().iter().map(|r| r.id()).collect();
    assert_eq!(ids, ["158.0.8127.37-2026-11-20", "158.0.8127.37-2026-11-01", "158.0.8127.9-2026-12-01", "157.0.7000.10-2026-10-01"]);
    let newest = mac.newest().unwrap();
    assert_eq!(newest.download_url, "m158b.zip");
    assert_eq!(newest.label, "Chrome 158");
    assert_eq!(mac.newest_for_major(158).unwrap().id(), "158.0.8127.37-2026-11-20");
    assert_eq!(mac.newest_for_major(157).unwrap().download_url, "m157.zip");
    assert!(mac.newest_for_major(150).is_none());
    // Missing exe_rel_path falls back to the platform default; missing label to "Chrome <major>".
    let old = mac.releases().iter().find(|r| r.download_url == "m158old.zip").unwrap();
    assert_eq!(old.exe_rel_path, "Chromium.app/Contents/MacOS/Chromium");
    assert_eq!(old.label, "Chrome 158");
    assert_eq!(old.major(), 158);

    let win = KernelCatalog::parse(json.as_bytes(), Platform::Win64).unwrap();
    assert_eq!(win.releases().len(), 1, "unsafe version, build and exe path rows are skipped");
    assert_eq!(win.newest().unwrap().download_url, "w158.zip");
    assert_eq!(win.newest().unwrap().exe_rel_path, "chrome.exe");
    let lin = KernelCatalog::parse(json.as_bytes(), Platform::Linux64).unwrap();
    assert_eq!(lin.newest().unwrap().download_url, "l158.zip");
    assert_eq!(lin.newest().unwrap().exe_rel_path, "chrome");
    let arm = KernelCatalog::parse(json.as_bytes(), Platform::LinuxArm64).unwrap();
    assert_eq!(arm.newest().unwrap().download_url, "a158.zip");

    assert!(KernelCatalog::parse(b"not json", Platform::Win64).is_err());
    assert!(KernelCatalog::parse(br#"{"versions":[]}"#, Platform::Win64).unwrap().newest().is_none());
}

#[tokio::test]
async fn caches_manifest_with_ttl() {
    let fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let f2 = fail.clone();
    let p = plat().manifest_key();
    let body = manifest_json(&[("158.0.1.1", p, "k.zip", "b1")]);
    let srv = Server::start(move |r| {
        if f2.load(Ordering::SeqCst) {
            return Resp::status(500);
        }
        match r.path.as_str() {
            "/fp-browser-versions.json" => Resp::ok(body.clone()),
            _ => Resp::status(404),
        }
    })
    .await;
    let data = tempfile::tempdir().unwrap();
    let s = store(data.path(), &srv.base);

    let c1 = s.catalog(false).await.unwrap();
    assert_eq!(c1.newest().unwrap().id(), "158.0.1.1-b1");
    let c2 = s.catalog(false).await.unwrap();
    assert_eq!(c2.newest().unwrap().id(), "158.0.1.1-b1");
    assert_eq!(srv.hits_for("/fp-browser-versions.json"), 1, "second call within an hour uses the cache");

    // A forced check always asks the server.
    s.catalog(true).await.unwrap();
    assert_eq!(srv.hits_for("/fp-browser-versions.json"), 2);

    // Expired cache: asks again; on failure the stale cache still answers.
    s.age_catalog_cache_for_test(MANIFEST_TTL + std::time::Duration::from_secs(5));
    fail.store(true, Ordering::SeqCst);
    let c3 = s.catalog(false).await.unwrap();
    assert_eq!(c3.newest().unwrap().id(), "158.0.1.1-b1");
    assert_eq!(srv.hits().len(), 3);

    // No cache and no server: KernelCatalogUnavailable.
    let empty = tempfile::tempdir().unwrap();
    let s2 = store(empty.path(), &srv.base);
    match s2.catalog(false).await {
        Err(KernelError::KernelCatalogUnavailable(_)) => {}
        other => panic!("expected KernelCatalogUnavailable, got {other:?}"),
    }
}

#[tokio::test]
async fn partial_download_is_never_active() {
    let zip = kernel_zip(false);
    let first = Arc::new(AtomicUsize::new(0));
    let (z2, f2) = (zip.clone(), first.clone());
    let srv = Server::start(move |r| {
        if r.path != "/k.zip" {
            return Resp::status(404);
        }
        if f2.fetch_add(1, Ordering::SeqCst) == 0 {
            // First attempt: the connection drops halfway.
            return Resp { cut_after: Some(z2.len() / 2), ..Resp::ok(z2.clone()) };
        }
        Resp::ranged(&z2, r.range.as_deref())
    })
    .await;
    let data = tempfile::tempdir().unwrap();
    let s = store(data.path(), &srv.base);
    let r = release("158.0.1.1", "b1", "k.zip");

    let err = s.install(&r, |_, _| {}).await.unwrap_err();
    assert!(matches!(err, KernelError::Download(_)), "{err:?}");
    let partial = data.path().join("kernels/.partial/158.0.1.1-b1.zip");
    let got = std::fs::metadata(&partial).unwrap().len();
    assert!(got > 0 && (got as usize) < zip.len(), "partial keeps {got} bytes");
    nothing_installed(data.path(), &s, &r);

    let mut seen: Vec<(u64, Option<u64>)> = Vec::new();
    let k = s.install(&r, |done, total| seen.push((done, total))).await.unwrap();
    let ranges: Vec<Option<String>> = srv.hits().into_iter().map(|h| h.range).collect();
    assert_eq!(ranges[0], None);
    assert_eq!(ranges[1], Some(format!("bytes={got}-")), "second attempt resumes");
    assert_eq!(seen.last().unwrap(), &(zip.len() as u64, Some(zip.len() as u64)));
    assert!(seen.first().unwrap().0 > got);
    assert_eq!(k.id, "158.0.1.1-b1");
    assert!(!partial.exists(), "partial removed after install");
    assert_eq!(s.installed().len(), 1);
    assert!(s.exe_path(&k).is_file());
}

#[tokio::test]
async fn resume_restarts_when_server_ignores_range() {
    let zip = kernel_zip(false);
    let z2 = zip.clone();
    let srv = Server::start(move |_| Resp::ok(z2.clone())).await;
    let data = tempfile::tempdir().unwrap();
    let s = store(data.path(), &srv.base);
    let r = release("158.0.1.1", "b1", "k.zip");
    let partial = data.path().join("kernels/.partial/158.0.1.1-b1.zip");
    std::fs::create_dir_all(partial.parent().unwrap()).unwrap();
    std::fs::write(&partial, b"garbage that is not the start of the zip").unwrap();

    s.install(&r, |_, _| {}).await.unwrap();
    assert!(srv.hits()[0].range.is_some());
    assert_eq!(s.installed().len(), 1);
    assert!(!partial.exists());
}

#[tokio::test]
async fn rejects_foreign_host() {
    let other = Server::start(|_| Resp::ok(kernel_zip(false))).await;
    let other_url = format!("{}/k.zip", other.base);
    let o2 = other_url.clone();
    let zip = kernel_zip(false);
    let srv = Server::start(move |r| match r.path.as_str() {
        "/bounce.zip" => Resp::redirect(&o2),
        "/local-bounce.zip" => Resp::redirect("/real/k.zip"),
        "/real/k.zip" => Resp::ok(zip.clone()),
        _ => Resp::status(404),
    })
    .await;
    let data = tempfile::tempdir().unwrap();
    let s = store(data.path(), &srv.base);

    for url in ["https://evil.example.com/k.zip", other_url.as_str(), "//evil.example.com/k.zip"] {
        let r = release("158.0.1.1", "b1", url);
        let err = s.install(&r, |_, _| {}).await.unwrap_err();
        assert!(matches!(err, KernelError::Dist(DistError::ForeignHost(_))), "{url}: {err:?}");
        nothing_installed(data.path(), &s, &r);
        assert!(!data.path().join("kernels/.partial/158.0.1.1-b1.zip").exists());
    }

    // A redirect to another host is refused before anything is fetched from it.
    let r = release("158.0.1.2", "b1", "bounce.zip");
    let err = s.install(&r, |_, _| {}).await.unwrap_err();
    assert!(matches!(err, KernelError::Dist(DistError::ForeignHost(_))), "{err:?}");
    assert!(err.to_string().contains("not on the download host"));
    nothing_installed(data.path(), &s, &r);
    assert!(other.hits().is_empty());

    // A redirect on the same host is followed, even outside the original path.
    let r = release("158.0.1.3", "b1", "local-bounce.zip");
    s.install(&r, |_, _| {}).await.unwrap();
    assert_eq!(s.installed().len(), 1);
}

#[tokio::test]
async fn rejects_zip_slip() {
    let evil = zip_bytes(&[("ok.txt", b"ok", None), ("../escaped.txt", b"x", None)]);
    let srv = Server::start(move |_| Resp::ok(evil.clone())).await;
    let data = tempfile::tempdir().unwrap();
    let s = store(data.path(), &srv.base);
    let r = release("158.0.1.1", "b1", "k.zip");
    let err = s.install(&r, |_, _| {}).await.unwrap_err();
    assert!(matches!(err, KernelError::UnsafeEntry(_)), "{err:?}");
    nothing_installed(data.path(), &s, &r);
    assert!(!data.path().join("kernels/.staging/escaped.txt").exists());
    assert!(!data.path().join("kernels/escaped.txt").exists());
    assert!(!data.path().join("kernels/.partial/158.0.1.1-b1.zip").exists(), "a bad archive is not resumed");

    // The extractor itself, on every OS.
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("dotdot", zip_bytes(&[("a/../../x.txt", b"x", None)])),
        ("absolute", zip_bytes(&[("/tmp/burrowser-slip.txt", b"x", None)])),
        ("backslash", zip_bytes(&[("..\\x.txt", b"x", None)])),
        ("symlink out", zip_with_symlink("link", "../../outside")),
        ("symlink abs", zip_with_symlink("link", "/etc")),
        // Each link looks inside on its own, but later ones resolve through earlier ones.
        ("chained links", zip_with_links(&[("a/b/l", Some("../..")), ("a/b/l/e", Some("../..")), ("a/b/l/e/n/m/link", Some("x"))])),
        // Same, listed in the other order.
        ("link under link", zip_with_links(&[("a/b/l/e/link", Some("x")), ("a/b/l", Some("../.."))])),
        // A file under a link path.
        ("file under link", zip_with_links(&[("a/b/l", Some("..")), ("a/b/l/x.txt", None)])),
    ];
    for (what, bytes) in cases {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("k.zip");
        std::fs::write(&zip_path, bytes).unwrap();
        let dest = dir.path().join("out");
        std::fs::create_dir_all(&dest).unwrap();
        let err = extract_with_zip_crate(&zip_path, &dest, MAX_UNPACKED_BYTES).unwrap_err();
        assert!(matches!(err, KernelError::UnsafeEntry(_)), "{what}: {err:?}");
        let err = scan_zip(&zip_path, MAX_UNPACKED_BYTES).unwrap_err();
        assert!(matches!(err, KernelError::UnsafeEntry(_)), "{what}: {err:?}");
        assert!(!dir.path().join("x.txt").exists());
        assert!(std::fs::symlink_metadata(dest.join("link")).is_err(), "{what}");
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0, "{what}: nothing written");
        let mut around: Vec<String> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        around.sort();
        assert_eq!(around, ["k.zip", "out"], "{what}: nothing outside");
    }

    // An inside symlink is fine.
    #[cfg(unix)]
    {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("k.zip");
        std::fs::write(&zip_path, zip_with_symlink("sub/link", "../ok.txt")).unwrap();
        let dest = dir.path().join("out");
        std::fs::create_dir_all(&dest).unwrap();
        extract_with_zip_crate(&zip_path, &dest, MAX_UNPACKED_BYTES).unwrap();
        assert_eq!(std::fs::read(dest.join("sub/link")).unwrap(), b"ok");
    }
}

#[test]
fn caps_unpacked_size() {
    let dir = tempfile::tempdir().unwrap();
    let zip_path = dir.path().join("k.zip");
    std::fs::write(&zip_path, zip_bytes(&[("a.bin", &[0u8; 4096], None)])).unwrap();
    let dest = dir.path().join("out");
    std::fs::create_dir_all(&dest).unwrap();
    assert!(matches!(scan_zip(&zip_path, 1000), Err(KernelError::TooLarge(_))));
    assert!(matches!(extract_with_zip_crate(&zip_path, &dest, 1000), Err(KernelError::TooLarge(_))));
    extract_with_zip_crate(&zip_path, &dest, 8192).unwrap();
    assert_eq!(MAX_UNPACKED_BYTES, 4 * 1024 * 1024 * 1024);
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn verifies_mac_bundle_signature() {
    let bad = kernel_zip(true);
    let srv = Server::start(move |_| Resp::ok(bad.clone())).await;
    let data = tempfile::tempdir().unwrap();
    let s = store(data.path(), &srv.base);
    let r = release("158.0.1.1", "b1", "k.zip");
    let err = s.install(&r, |_, _| {}).await.unwrap_err();
    assert!(matches!(err, KernelError::Signature { .. }), "{err:?}");
    nothing_installed(data.path(), &s, &r);
    assert!(std::fs::read_dir(data.path().join("kernels/.staging")).map(|d| d.count() == 0).unwrap_or(true));
}

#[tokio::test]
async fn install_is_atomic() {
    let zip = kernel_zip(false);
    let srv = Server::start(move |_| Resp::ok(zip.clone())).await;
    let data = tempfile::tempdir().unwrap();
    let s = store(data.path(), &srv.base);
    let r = release("158.0.8127.37", "2026-11-20", "k.zip");

    // A leftover staging dir and a stray final dir from a crash do not leak into the result.
    let kernels = data.path().join("kernels");
    std::fs::create_dir_all(kernels.join(".staging").join(r.id())).unwrap();
    std::fs::write(kernels.join(".staging").join(r.id()).join("junk"), b"x").unwrap();
    std::fs::create_dir_all(kernels.join(r.id())).unwrap();
    std::fs::write(kernels.join(r.id()).join("junk"), b"x").unwrap();
    assert!(s.installed().is_empty(), "a directory not in installed.json is not installed");

    let k = s.install(&r, |_, _| {}).await.unwrap();
    let final_dir = kernels.join("158.0.8127.37-2026-11-20");
    assert_eq!(s.kernel_dir(&k), final_dir);
    assert!(final_dir.join(&r.exe_rel_path).is_file());
    assert!(!final_dir.join("junk").exists());
    assert!(!kernels.join(".staging").join(r.id()).exists());

    let index: serde_json::Value = serde_json::from_slice(&std::fs::read(kernels.join("installed.json")).unwrap()).unwrap();
    let row = &index["kernels"][0];
    assert_eq!(row["id"], "158.0.8127.37-2026-11-20");
    assert_eq!(row["version"], "158.0.8127.37");
    assert_eq!(row["build"], "2026-11-20");
    assert_eq!(row["exeRelPath"], r.exe_rel_path.as_str());
    assert_eq!(row["platform"], plat().manifest_key());

    // Installing again is a no-op; a second build sits beside the first.
    s.install(&r, |_, _| {}).await.unwrap();
    assert_eq!(srv.hits().len(), 1);
    let r2 = release("158.0.8127.37", "2026-11-21", "k.zip");
    s.install(&r2, |_, _| {}).await.unwrap();
    let ids: Vec<String> = s.installed().into_iter().map(|k| k.id).collect();
    assert_eq!(ids, ["158.0.8127.37-2026-11-20", "158.0.8127.37-2026-11-21"]);

    // An entry whose directory vanished is not reported.
    std::fs::remove_dir_all(&final_dir).unwrap();
    assert_eq!(s.installed().len(), 1);

    #[cfg(target_os = "macos")]
    {
        let app = kernels.join(r2.id()).join("Chromium.app");
        assert!(std::fs::symlink_metadata(app.join("Contents/Resources/alias.txt")).unwrap().file_type().is_symlink());
        let st = std::process::Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(&app).status().unwrap();
        assert!(st.success());
    }
}

#[tokio::test]
async fn concurrent_installs_download_once() {
    let zip = kernel_zip(false);
    let srv = Server::start(move |_| Resp::ok(zip.clone())).await;
    let data = tempfile::tempdir().unwrap();
    let s = Arc::new(store(data.path(), &srv.base));
    let r = release("158.0.1.1", "b1", "k.zip");
    let (a, b) = tokio::join!(s.install(&r, |_, _| {}), s.install(&r, |_, _| {}));
    a.unwrap();
    b.unwrap();
    assert_eq!(srv.hits().len(), 1);
    assert_eq!(s.installed().len(), 1);
}

fn fake_kernel(s: &KernelStore, version: &str, build: &str) -> InstalledKernel {
    let k = InstalledKernel {
        id: release(version, build, "k.zip").id(),
        version: version.into(),
        build: build.into(),
        label: format!("Chrome {version}"),
        platform: plat().manifest_key().into(),
        exe_rel_path: plat().default_exe_rel_path().into(),
        installed_at: 1,
    };
    let exe = s.exe_path(&k);
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(exe, b"kernel").unwrap();
    k
}

#[test]
fn index_is_locked_across_processes() {
    // Two stores on one data dir stand in for two processes: each has its own in-process mutex,
    // so only the OS file lock keeps their read-modify-write cycles apart.
    let data = tempfile::tempdir().unwrap();
    let stores = [Arc::new(store(data.path(), "http://127.0.0.1:9")), Arc::new(store(data.path(), "http://127.0.0.1:9"))];
    let threads: Vec<_> = (0..16)
        .map(|i| {
            let s = stores[i % 2].clone();
            std::thread::spawn(move || {
                let k = fake_kernel(&s, &format!("158.0.{i}.1"), "b1");
                s.with_index(|ix| {
                    let before = ix.kernels.len();
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    ix.kernels.push(k);
                    assert_eq!(ix.kernels.len(), before + 1);
                })
                .unwrap();
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(stores[0].installed().len(), 16, "no update was lost");
    let leftovers: Vec<_> = std::fs::read_dir(data.path().join("kernels"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty());
}

#[test]
fn corrupt_index_is_kept_and_rebuilt() {
    let data = tempfile::tempdir().unwrap();
    let s = store(data.path(), "http://127.0.0.1:9");
    let a = fake_kernel(&s, "158.0.1.1", "2026-11-20");
    let b = fake_kernel(&s, "159.0.1.1", "");
    s.record_installed(&a).unwrap();
    let kernels = data.path().join("kernels");
    // Not kernels: no executable, an unsafe name, work dirs.
    std::fs::create_dir_all(kernels.join("158.0.9.9-b1")).unwrap();
    std::fs::create_dir_all(kernels.join("not a kernel")).unwrap();
    std::fs::create_dir_all(kernels.join(".staging/158.0.7.7-b1")).unwrap();
    std::fs::write(kernels.join("installed.json"), b"{\"kernels\": [ truncated").unwrap();

    let mut got: Vec<String> = s.installed().into_iter().map(|k| k.id).collect();
    got.sort();
    assert_eq!(got, [a.id.clone(), b.id.clone()]);
    let rebuilt = s.installed().into_iter().find(|k| k.id == a.id).unwrap();
    assert_eq!((rebuilt.version.as_str(), rebuilt.build.as_str()), ("158.0.1.1", "2026-11-20"));
    let rebuilt = s.installed().into_iter().find(|k| k.id == b.id).unwrap();
    assert_eq!((b.id.as_str(), rebuilt.version.as_str(), rebuilt.build.as_str()), ("159.0.1.1", "159.0.1.1", ""));
    let kept: Vec<_> = std::fs::read_dir(&kernels)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("installed.json.corrupt-"))
        .collect();
    assert_eq!(kept.len(), 1, "the damaged file is kept, not overwritten");
    assert_eq!(std::fs::read(kept[0].path()).unwrap(), b"{\"kernels\": [ truncated");
    let fresh: serde_json::Value = serde_json::from_slice(&std::fs::read(kernels.join("installed.json")).unwrap()).unwrap();
    assert_eq!(fresh["kernels"].as_array().unwrap().len(), 2);
}

#[cfg(unix)]
#[test]
fn unreadable_index_is_an_error_and_left_alone() {
    use std::os::unix::fs::PermissionsExt;
    let data = tempfile::tempdir().unwrap();
    let s = store(data.path(), "http://127.0.0.1:9");
    let file = data.path().join("kernels/installed.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"{}").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&file).is_ok() {
        return; // running as root
    }
    assert!(matches!(s.with_index(|_| ()), Err(KernelError::Io(_))));
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"{}");
}
