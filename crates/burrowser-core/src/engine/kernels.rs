//! Managed kernels: the remote manifest, download (resumable), extraction and verification.
//!
//! Layout under `<data dir>/kernels/`:
//! - `<version>-<build>/` one installed kernel, only ever created by renaming a verified staging dir
//! - `installed.json` the installed kernels; a directory not listed here is not installed
//! - `.partial/<version>-<build>.zip` a download in progress, resumed with Range
//! - `.staging/<version>-<build>/` extraction in progress
//! - `.<version>-<build>.lock` held while one process installs that kernel
//! - `catalog-cache.json` the last good manifest, reused for an hour and when offline
//! - `.index.lock` held (OS file lock) while one process reads or rewrites `installed.json`
//! - `.trash/` kernels being deleted; a dir is renamed here first so a half-deleted kernel never
//!   sits under its own name
//!
//! Selection, updates and removal live in `kernel_manager`.
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::header::{CACHE_CONTROL, CONTENT_RANGE, LOCATION, PRAGMA, RANGE};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use url::Url;

use crate::dist::{DistConfig, DistError};
use crate::engine::kernel_manager::Selection;

/// How long a fetched manifest is reused without asking the server again.
pub const MANIFEST_TTL: Duration = Duration::from_secs(60 * 60);
/// Largest total size an archive may unpack to. Kernels are about 0.5 to 1 GiB unpacked.
pub const MAX_UNPACKED_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Silence on a download connection that ends it. Not a cap on the whole transfer.
pub const KERNEL_STALL: Duration = Duration::from_secs(60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: usize = 5;
const LOCK_STALE: Duration = Duration::from_secs(60);
const LOCK_HEARTBEAT: Duration = Duration::from_secs(5);
const LOCK_POLL: Duration = Duration::from_millis(250);
const LOCK_MAX_WAIT: Duration = Duration::from_secs(30 * 60);
const MAX_SYMLINK_TARGET: u64 = 4096;

const KERNELS_DIR: &str = "kernels";
const INSTALLED_FILE: &str = "installed.json";
const CATALOG_CACHE_FILE: &str = "catalog-cache.json";
const PARTIAL_DIR: &str = ".partial";
const STAGING_DIR: &str = ".staging";
const TRASH_DIR: &str = ".trash";
const INDEX_LOCK_FILE: &str = ".index.lock";

#[derive(Debug, thiserror::Error)]
pub enum KernelError {
    #[error("the list of browser engine versions is unavailable: {0}")]
    KernelCatalogUnavailable(String),
    #[error(transparent)]
    Dist(#[from] DistError),
    #[error("could not download the browser engine: {0}")]
    Download(String),
    #[error("refusing to extract {0:?}: the entry points outside the engine folder; the download is damaged or tampered with")]
    UnsafeEntry(String),
    #[error("the browser engine archive unpacks to more than the allowed size ({0} bytes)")]
    TooLarge(u64),
    #[error("the browser engine archive is damaged: {0}")]
    Archive(String),
    #[error("invalid browser engine entry: {0}")]
    InvalidRelease(String),
    #[error("the browser engine was downloaded but {exe} is missing after extraction; on Windows this usually means antivirus quarantined it, so add an exclusion for {dir} and try again")]
    ExeMissing { exe: String, dir: String },
    #[error("browser engine signature check failed for {path}: {detail}")]
    Signature { path: String, detail: String },
    #[error("timed out waiting for another Burrowser process to install browser engine {0}")]
    LockTimeout(String),
    #[error("this computer's platform has no browser engine builds")]
    UnsupportedPlatform,
    #[error("no browser engine is installed yet")]
    NoKernel,
    #[error("browser engine {0} is not installed")]
    NotInstalled(String),
    #[error("browser engine {version} is too old for this version of Burrowser (it needs Chrome {min} or newer)")]
    TooOld { version: String, min: u64 },
    #[error("browser engine {0} is not offered for this computer")]
    NotOffered(String),
    #[error("browser engine {0} is the one Burrowser uses now")]
    ActiveKernel(String),
    #[error("a browser is still running on browser engine {0}")]
    KernelInUse(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

// ---------- platform ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Platform {
    MacUniversal,
    Win64,
    Linux64,
    LinuxArm64,
}

/// Maps `std::env::consts::{OS, ARCH}` to a manifest platform.
pub fn platform_for(os: &str, arch: &str) -> Option<Platform> {
    match (os, arch) {
        ("macos", _) => Some(Platform::MacUniversal),
        ("windows", _) => Some(Platform::Win64),
        ("linux", "aarch64") => Some(Platform::LinuxArm64),
        ("linux", _) => Some(Platform::Linux64),
        _ => None,
    }
}

impl Platform {
    pub fn current() -> Option<Platform> {
        platform_for(std::env::consts::OS, std::env::consts::ARCH)
    }

    /// The `platform` value in the manifest.
    pub fn manifest_key(self) -> &'static str {
        match self {
            Platform::MacUniversal => "mac-universal",
            Platform::Win64 => "win64",
            Platform::Linux64 => "linux64",
            Platform::LinuxArm64 => "linuxarm64",
        }
    }

    pub fn default_exe_rel_path(self) -> &'static str {
        match self {
            Platform::MacUniversal => "Chromium.app/Contents/MacOS/Chromium",
            Platform::Win64 => "chrome.exe",
            Platform::Linux64 | Platform::LinuxArm64 => "chrome",
        }
    }

    fn is_linux(self) -> bool {
        matches!(self, Platform::Linux64 | Platform::LinuxArm64)
    }
}

// ---------- manifest ----------

/// One downloadable kernel for one platform, identified by version and build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KernelRelease {
    pub version: String,
    pub build: String,
    pub label: String,
    /// As written in the manifest: usually a file name relative to the download base.
    pub download_url: String,
    /// Executable path inside the unpacked kernel, with `/` separators.
    pub exe_rel_path: String,
}

impl KernelRelease {
    /// Directory name and identity: `<version>-<build>`, or just the version without a build.
    pub fn id(&self) -> String {
        if self.build.is_empty() {
            self.version.clone()
        } else {
            format!("{}-{}", self.version, self.build)
        }
    }

    pub fn major(&self) -> u64 {
        version_key(&self.version).first().copied().unwrap_or(0)
    }

    fn validate(&self) -> Result<(), KernelError> {
        if !valid_version(&self.version) || !valid_build(&self.build) {
            return Err(KernelError::InvalidRelease(format!("{} {}", self.version, self.build)));
        }
        rel_components(&self.exe_rel_path).map_err(|_| KernelError::InvalidRelease(self.exe_rel_path.clone()))?;
        Ok(())
    }
}

#[derive(Deserialize)]
struct ManifestFile {
    #[serde(default)]
    versions: Vec<ManifestRow>,
}

#[derive(Deserialize)]
struct ManifestRow {
    #[serde(default)]
    version: String,
    label: Option<String>,
    #[serde(default)]
    platform: String,
    #[serde(default)]
    download_url: String,
    exe_rel_path: Option<String>,
    build: Option<String>,
}

/// The manifest rows for one platform, newest first.
#[derive(Debug, Clone, Default)]
pub struct KernelCatalog {
    releases: Vec<KernelRelease>,
}

impl KernelCatalog {
    /// Keeps rows for `platform` whose version, build and executable path are safe to use as
    /// paths, sorted by full version then build, newest first. Duplicate ids keep the first row.
    pub fn parse(bytes: &[u8], platform: Platform) -> Result<KernelCatalog, KernelError> {
        let bytes = bytes.strip_prefix("\u{feff}".as_bytes()).unwrap_or(bytes);
        let file: ManifestFile =
            serde_json::from_slice(bytes).map_err(|e| KernelError::KernelCatalogUnavailable(format!("bad manifest: {e}")))?;
        let mut releases: Vec<KernelRelease> = file
            .versions
            .into_iter()
            .filter(|r| r.platform == platform.manifest_key() && !r.download_url.trim().is_empty())
            .filter_map(|r| {
                let version = r.version.trim().to_string();
                let rel = KernelRelease {
                    label: r.label.filter(|l| !l.trim().is_empty()).unwrap_or_else(|| {
                        format!("Chrome {}", version.split('.').next().unwrap_or(""))
                    }),
                    build: r.build.unwrap_or_default().trim().to_string(),
                    download_url: r.download_url.trim().to_string(),
                    exe_rel_path: r.exe_rel_path.unwrap_or_else(|| platform.default_exe_rel_path().to_string()),
                    version,
                };
                rel.validate().ok().map(|_| rel)
            })
            .collect();
        releases.sort_by(|a, b| {
            version_key(&b.version).cmp(&version_key(&a.version)).then_with(|| b.build.cmp(&a.build))
        });
        let mut seen = std::collections::HashSet::new();
        releases.retain(|r| seen.insert(r.id()));
        Ok(KernelCatalog { releases })
    }

    pub fn releases(&self) -> &[KernelRelease] {
        &self.releases
    }

    pub fn newest(&self) -> Option<&KernelRelease> {
        self.releases.first()
    }

    pub fn newest_for_major(&self, major: u64) -> Option<&KernelRelease> {
        self.releases.iter().find(|r| r.major() == major)
    }
}

pub fn version_key(v: &str) -> Vec<u64> {
    v.split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

fn valid_version(v: &str) -> bool {
    !v.is_empty() && v.len() <= 64 && v.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn valid_build(b: &str) -> bool {
    b.len() <= 64 && !b.starts_with('.') && b.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

// ---------- installed index ----------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledKernel {
    pub id: String,
    pub version: String,
    pub build: String,
    pub label: String,
    /// Manifest platform key, for example `mac-universal`.
    pub platform: String,
    pub exe_rel_path: String,
    pub installed_at: i64,
}

impl InstalledKernel {
    pub fn major(&self) -> u64 {
        version_key(&self.version).first().copied().unwrap_or(0)
    }
}

/// Contents of `installed.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledIndex {
    #[serde(default)]
    pub kernels: Vec<InstalledKernel>,
    /// Which kernel browsers use, see `kernel_manager`.
    #[serde(default)]
    pub selection: Selection,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogCache {
    /// Unix seconds.
    fetched_at: u64,
    body: String,
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Writes a sibling temp file with a name no other writer uses, then renames it over `file`.
fn write_json_atomic<T: Serialize>(file: &Path, value: &T) -> std::io::Result<()> {
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tag: u64 = rand::random();
    let tmp = file.with_extension(format!("json.{}-{tag:x}.tmp", std::process::id()));
    let written = std::fs::write(&tmp, serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?)
        .and_then(|_| std::fs::rename(&tmp, file));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

// ---------- store ----------

/// Kernels on disk under `<data dir>/kernels/`, fetched from the configured download base.
pub struct KernelStore {
    root: PathBuf,
    dist: DistConfig,
    platform: Platform,
    http: reqwest::Client,
    /// Serializes access to `installed.json` within this process (the OS file lock on
    /// `.index.lock` does the same across processes).
    index_lock: Mutex<()>,
    /// Tests: runs after every `installed.json` write, outside the lock.
    #[cfg(test)]
    pub(crate) on_index_written: Mutex<Option<std::sync::Arc<dyn Fn() + Send + Sync>>>,
    /// Tests: kernel ids whose move to `.trash/` fails, like a dir Windows holds open.
    #[cfg(test)]
    pub(crate) fail_trash: Mutex<std::collections::HashSet<String>>,
}

impl KernelStore {
    /// `data_dir` is Burrowser's data root (the parent of the profiles dir).
    pub fn new(data_dir: &Path, dist: DistConfig) -> Result<Self, KernelError> {
        let platform = Platform::current().ok_or(KernelError::UnsupportedPlatform)?;
        Ok(Self::with_platform(data_dir, dist, platform))
    }

    pub fn with_platform(data_dir: &Path, dist: DistConfig, platform: Platform) -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(KERNEL_STALL)
            .build()
            .expect("reqwest client with static settings");
        Self {
            root: data_dir.join(KERNELS_DIR),
            dist,
            platform,
            http,
            index_lock: Mutex::new(()),
            #[cfg(test)]
            on_index_written: Mutex::new(None),
            #[cfg(test)]
            fail_trash: Mutex::default(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn platform(&self) -> Platform {
        self.platform
    }

    pub fn kernel_dir(&self, k: &InstalledKernel) -> PathBuf {
        self.root.join(&k.id)
    }

    pub fn exe_path(&self, k: &InstalledKernel) -> PathBuf {
        let mut p = self.kernel_dir(k);
        for c in rel_components(&k.exe_rel_path).unwrap_or_default() {
            p.push(c);
        }
        p
    }

    fn partial_path(&self, id: &str) -> PathBuf {
        self.root.join(PARTIAL_DIR).join(format!("{id}.zip"))
    }

    fn staging_path(&self, id: &str) -> PathBuf {
        self.root.join(STAGING_DIR).join(id)
    }

    /// Ported from the SDK's `kernelLockPath`.
    fn lock_path(&self, id: &str) -> PathBuf {
        self.root.join(format!(".{id}.lock"))
    }

    // ----- catalog -----

    /// The manifest for this platform. Within `MANIFEST_TTL` of the last fetch the cache answers
    /// without a request unless `force`; when the request fails any cached copy answers.
    pub async fn catalog(&self, force: bool) -> Result<KernelCatalog, KernelError> {
        let cache = self.load_catalog_cache();
        if let Some(c) = &cache {
            let now = unix_now();
            if !force && c.fetched_at <= now && now - c.fetched_at < MANIFEST_TTL.as_secs() {
                if let Ok(cat) = KernelCatalog::parse(c.body.as_bytes(), self.platform) {
                    return Ok(cat);
                }
            }
        }
        let fetched = async {
            let body = self.fetch_manifest().await?;
            let cat = KernelCatalog::parse(body.as_bytes(), self.platform)?;
            Ok::<_, KernelError>((body, cat))
        }
        .await;
        match fetched {
            Ok((body, cat)) => {
                let _ = write_json_atomic(&self.root.join(CATALOG_CACHE_FILE), &CatalogCache { fetched_at: unix_now(), body });
                Ok(cat)
            }
            Err(e) => cache
                .and_then(|c| KernelCatalog::parse(c.body.as_bytes(), self.platform).ok())
                .ok_or_else(|| match e {
                    KernelError::KernelCatalogUnavailable(m) => KernelError::KernelCatalogUnavailable(m),
                    other => KernelError::KernelCatalogUnavailable(other.to_string()),
                }),
        }
    }

    fn load_catalog_cache(&self) -> Option<CatalogCache> {
        serde_json::from_slice(&std::fs::read(self.root.join(CATALOG_CACHE_FILE)).ok()?).ok()
    }

    #[cfg(test)]
    fn age_catalog_cache_for_test(&self, by: Duration) {
        let mut c = self.load_catalog_cache().unwrap();
        c.fetched_at -= by.as_secs();
        write_json_atomic(&self.root.join(CATALOG_CACHE_FILE), &c).unwrap();
    }

    async fn fetch_manifest(&self) -> Result<String, KernelError> {
        let url = cache_bust(self.dist.kernel_manifest().clone());
        let resp = self.get_checked(url, None).await?;
        if resp.status() != StatusCode::OK {
            return Err(KernelError::KernelCatalogUnavailable(format!("HTTP {}", resp.status().as_u16())));
        }
        resp.text().await.map_err(|e| KernelError::KernelCatalogUnavailable(e.to_string()))
    }

    /// GET that follows redirects by hand, checking every hop against the download host.
    async fn get_checked(&self, url: Url, range_from: Option<u64>) -> Result<reqwest::Response, KernelError> {
        let mut current = url;
        for _ in 0..=MAX_REDIRECTS {
            let mut req = self.http.get(current.clone()).header(CACHE_CONTROL, "no-cache").header(PRAGMA, "no-cache");
            if let Some(n) = range_from {
                req = req.header(RANGE, format!("bytes={n}-"));
            }
            let resp = req.send().await.map_err(|e| KernelError::Download(e.to_string()))?;
            if !resp.status().is_redirection() {
                return Ok(resp);
            }
            let loc = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| KernelError::Download(format!("redirect without a location from {current}")))?;
            let next = current.join(loc).map_err(|e| KernelError::Download(format!("bad redirect {loc:?}: {e}")))?;
            current = self.dist.resolve(next.as_str())?;
        }
        Err(KernelError::Download(format!("too many redirects from {current}")))
    }

    // ----- download -----

    /// The release's download URL after the host check, with a cache buster.
    fn download_url(&self, r: &KernelRelease) -> Result<Url, KernelError> {
        Ok(cache_bust(self.dist.resolve(&r.download_url)?))
    }

    /// Downloads the release zip to `.partial/<id>.zip`, resuming a previous partial file with
    /// Range when the server honors it. `on_progress(bytes, total)` counts the whole file.
    /// The partial file is kept on failure so the next attempt can resume.
    pub async fn download<F>(&self, r: &KernelRelease, mut on_progress: F) -> Result<PathBuf, KernelError>
    where
        F: FnMut(u64, Option<u64>) + Send,
    {
        r.validate()?;
        let partial = self.partial_path(&r.id());
        tokio::fs::create_dir_all(partial.parent().expect("partial has a parent")).await?;
        let mut restarted = false;
        loop {
            let url = self.download_url(r)?;
            let have = tokio::fs::metadata(&partial).await.map(|m| m.len()).unwrap_or(0);
            let resp = self.get_checked(url.clone(), (have > 0).then_some(have)).await?;
            let status = resp.status();
            let resume = have > 0 && status == StatusCode::PARTIAL_CONTENT && content_range_start(&resp) == Some(have);
            if !resume && status != StatusCode::OK {
                if have > 0 && !restarted {
                    // 416 or a range we did not ask for: drop the partial file and start over once.
                    restarted = true;
                    tokio::fs::remove_file(&partial).await?;
                    continue;
                }
                return Err(KernelError::Download(format!("HTTP {} from {}", status.as_u16(), strip_query(&url))));
            }
            let mut done = if resume { have } else { 0 };
            let total = resp.content_length().map(|n| n + done);
            let mut file = tokio::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .append(resume)
                .truncate(!resume)
                .open(&partial)
                .await?;
            let mut resp = resp;
            loop {
                let chunk = resp.chunk().await.map_err(|e| KernelError::Download(e.to_string()));
                let chunk = match chunk {
                    Ok(Some(c)) => c,
                    Ok(None) => break,
                    Err(e) => {
                        let _ = file.flush().await;
                        return Err(e);
                    }
                };
                file.write_all(&chunk).await?;
                done += chunk.len() as u64;
                on_progress(done, total);
            }
            file.flush().await?;
            file.sync_all().await?;
            if let Some(t) = total {
                if done != t {
                    return Err(KernelError::Download(format!("got {done} of {t} bytes")));
                }
            }
            return Ok(partial);
        }
    }

    // ----- install -----

    /// Kernels listed in `installed.json` whose executable is present. Empty when the index
    /// cannot be read.
    pub fn installed(&self) -> Vec<InstalledKernel> {
        self.with_index(|ix| self.present(&ix.kernels)).unwrap_or_default()
    }

    /// The entries whose directory name is safe and whose executable is present.
    pub(crate) fn present(&self, kernels: &[InstalledKernel]) -> Vec<InstalledKernel> {
        kernels
            .iter()
            .filter(|k| valid_dir_name(&k.id) && rel_components(&k.exe_rel_path).is_ok() && self.exe_path(k).is_file())
            .cloned()
            .collect()
    }

    /// Runs `f` on `installed.json` while holding the index lock (in this process and, through an
    /// OS file lock, across processes) and writes it back atomically when `f` changed it.
    pub(crate) fn with_index<R>(&self, f: impl FnOnce(&mut InstalledIndex) -> R) -> Result<R, KernelError> {
        let _guard = self.index_lock.lock().unwrap_or_else(|e| e.into_inner());
        std::fs::create_dir_all(&self.root)?;
        let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(self.root.join(INDEX_LOCK_FILE))?;
        lock.lock()?; // released when `lock` is closed, also when the process dies
        let mut index = self.load_index_locked()?;
        let before = index.clone();
        let r = f(&mut index);
        let changed = index != before;
        if changed {
            write_json_atomic(&self.root.join(INSTALLED_FILE), &index)?;
        }
        drop(lock);
        drop(_guard);
        #[cfg(test)]
        if changed {
            let hook = self.on_index_written.lock().unwrap().clone();
            if let Some(h) = hook {
                h();
            }
        }
        Ok(r)
    }

    /// The index under the lock. A file that cannot be read is an error and is left alone. A file
    /// that does not parse is kept as `installed.json.corrupt-<ms>` and the index is rebuilt from
    /// the kernel directories (see `rebuild_index`), so a damaged file never leaves Burrowser
    /// without its kernels and is never silently overwritten.
    fn load_index_locked(&self) -> Result<InstalledIndex, KernelError> {
        let file = self.root.join(INSTALLED_FILE);
        let bytes = match std::fs::read(&file) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(InstalledIndex::default()),
            Err(e) => return Err(e.into()),
        };
        if let Ok(index) = serde_json::from_slice(&bytes) {
            return Ok(index);
        }
        let kept = self.root.join(format!("{INSTALLED_FILE}.corrupt-{}", crate::engine::profiles::now_ms()));
        std::fs::rename(&file, &kept)?;
        let index = self.rebuild_index();
        write_json_atomic(&file, &index)?;
        Ok(index)
    }

    /// Lists the kernel directories again. Only verified staging dirs are ever renamed to
    /// `<id>/` and deletions go through `.trash/`, so a directory with a safe id whose executable
    /// exists is a complete kernel. The executable path comes from the cached manifest when it
    /// lists the id, else the platform default. The selection starts empty (the newest kernel
    /// is chosen again).
    fn rebuild_index(&self) -> InstalledIndex {
        let catalog = self.load_catalog_cache().and_then(|c| KernelCatalog::parse(c.body.as_bytes(), self.platform).ok());
        let mut kernels = Vec::new();
        for entry in std::fs::read_dir(&self.root).into_iter().flatten().flatten() {
            let Some(id) = entry.file_name().to_str().map(str::to_string) else { continue };
            if !valid_dir_name(&id) || !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let (version, build) = id.split_once('-').map(|(v, b)| (v.to_string(), b.to_string())).unwrap_or((id.clone(), String::new()));
            if !valid_version(&version) || !valid_build(&build) {
                continue;
            }
            let known = catalog.as_ref().and_then(|c| c.releases().iter().find(|r| r.id() == id).cloned());
            let k = InstalledKernel {
                label: known.as_ref().map(|r| r.label.clone()).unwrap_or_else(|| format!("Chrome {}", version.split('.').next().unwrap_or(""))),
                exe_rel_path: known.map(|r| r.exe_rel_path).unwrap_or_else(|| self.platform.default_exe_rel_path().to_string()),
                platform: self.platform.manifest_key().to_string(),
                installed_at: crate::engine::profiles::now_ms(),
                id,
                version,
                build,
            };
            if self.exe_path(&k).is_file() {
                kernels.push(k);
            }
        }
        kernels.sort_by(|a, b| a.id.cmp(&b.id));
        InstalledIndex { kernels, selection: Selection::default() }
    }

    #[cfg(test)]
    pub(crate) fn record_installed(&self, k: &InstalledKernel) -> Result<(), KernelError> {
        self.with_index(|index| {
            index.kernels.retain(|e| e.id != k.id);
            index.kernels.push(k.clone());
        })
    }

    /// Renames `<id>/` into `.trash/`: instant, so the id is gone at once. `empty_trash` deletes
    /// it (and finishes deletions that were interrupted).
    pub(crate) fn trash_kernel_dir(&self, id: &str) -> std::io::Result<()> {
        if !valid_dir_name(id) {
            return Ok(());
        }
        #[cfg(test)]
        if self.fail_trash.lock().unwrap().contains(id) {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "held open"));
        }
        move_to_trash(&self.root.join(id), &self.root.join(TRASH_DIR))
    }

    /// Deletes whatever is left in `.trash/`.
    pub(crate) fn empty_trash(&self) {
        for entry in std::fs::read_dir(self.root.join(TRASH_DIR)).into_iter().flatten().flatten() {
            let _ = std::fs::remove_dir_all(entry.path()).or_else(|_| std::fs::remove_file(entry.path()));
        }
    }

    /// Downloads, extracts to `.staging/<id>`, verifies, then renames to `<id>/` and records it in
    /// `installed.json`. Nothing is listed as installed until all of that succeeded. Returns the
    /// existing entry when the release is already installed.
    pub async fn install<F>(&self, r: &KernelRelease, on_progress: F) -> Result<InstalledKernel, KernelError>
    where
        F: FnMut(u64, Option<u64>) + Send,
    {
        self.install_then(r, on_progress, |_, _| {}).await
    }

    /// `install`, and `then` runs on the index in the same locked write that lists the kernel
    /// (or, when it was already installed, in one locked write of its own). Selection changes
    /// made there are never seen apart from the kernel, so a cleanup in between cannot treat a
    /// fresh kernel as unwanted.
    pub async fn install_then<F, T>(&self, r: &KernelRelease, on_progress: F, then: T) -> Result<InstalledKernel, KernelError>
    where
        F: FnMut(u64, Option<u64>) + Send,
        T: FnOnce(&mut InstalledIndex, &InstalledKernel) + Send,
    {
        r.validate()?;
        let id = r.id();
        let mut then = Some(then);
        if let Some(k) = self.adopt_installed(&id, &mut then)? {
            return Ok(k);
        }
        // Before the lock and before any write: a refused source changes nothing on disk.
        self.download_url(r)?;
        let _lock = self.acquire_lock(&id).await?;
        if let Some(k) = self.adopt_installed(&id, &mut then)? {
            return Ok(k);
        }

        let zip = self.download(r, on_progress).await?;
        let staging = self.staging_path(&id);
        let (platform, exe_rel) = (self.platform, r.exe_rel_path.clone());
        let (zip2, staging2) = (zip.clone(), staging.clone());
        let unpacked = tokio::task::spawn_blocking(move || -> Result<(), KernelError> {
            if staging2.exists() {
                std::fs::remove_dir_all(&staging2)?;
            }
            std::fs::create_dir_all(&staging2)?;
            extract_kernel_zip(&zip2, &staging2)?;
            verify_kernel(&staging2, &exe_rel, platform)
        })
        .await
        .map_err(|e| KernelError::Io(std::io::Error::other(e)))?;
        if let Err(e) = unpacked {
            let _ = std::fs::remove_dir_all(&staging);
            // The archive itself is bad: resuming it would fail the same way.
            let _ = std::fs::remove_file(&zip);
            return Err(e);
        }

        let final_dir = self.root.join(&id);
        if let Err(e) = replace_dir(&staging, &final_dir, &self.root.join(TRASH_DIR)).await {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(e.into());
        }
        let entry = InstalledKernel {
            id: id.clone(),
            version: r.version.clone(),
            build: r.build.clone(),
            label: r.label.clone(),
            platform: self.platform.manifest_key().to_string(),
            exe_rel_path: r.exe_rel_path.clone(),
            installed_at: crate::engine::profiles::now_ms(),
        };
        self.with_index(|index| {
            index.kernels.retain(|e| e.id != entry.id);
            index.kernels.push(entry.clone());
            if let Some(t) = then.take() {
                t(index, &entry);
            }
        })?;
        // Only now: a crash before this point resumes from the zip instead of downloading again.
        let _ = std::fs::remove_file(&zip);
        Ok(entry)
    }

    /// The installed entry for `id`, running `then` on the index in the same locked write.
    fn adopt_installed<T>(&self, id: &str, then: &mut Option<T>) -> Result<Option<InstalledKernel>, KernelError>
    where
        T: FnOnce(&mut InstalledIndex, &InstalledKernel),
    {
        self.with_index(|ix| {
            let k = self.present(&ix.kernels).into_iter().find(|k| k.id == id)?;
            if let Some(t) = then.take() {
                t(ix, &k);
            }
            Some(k)
        })
    }

    /// One installer per kernel across processes; a lock untouched for `LOCK_STALE` is abandoned.
    async fn acquire_lock(&self, id: &str) -> Result<LockGuard, KernelError> {
        let path = self.lock_path(id);
        std::fs::create_dir_all(&self.root)?;
        let deadline = Instant::now() + LOCK_MAX_WAIT;
        loop {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    let _ = writeln!(f, "{}", std::process::id());
                    return Ok(LockGuard::new(path));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let age = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
                    // No age (released while we looked, unreadable, or a future mtime) counts as
                    // not stale: wait and try again, bounded by the deadline.
                    if age.is_some_and(|a| a > LOCK_STALE) {
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                    if Instant::now() > deadline {
                        return Err(KernelError::LockTimeout(id.to_string()));
                    }
                    tokio::time::sleep(LOCK_POLL).await;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
}

struct LockGuard {
    path: PathBuf,
    beat: tokio::task::JoinHandle<()>,
}

impl LockGuard {
    fn new(path: PathBuf) -> Self {
        let p = path.clone();
        let beat = tokio::spawn(async move {
            loop {
                tokio::time::sleep(LOCK_HEARTBEAT).await;
                if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&p) {
                    let _ = f.set_modified(SystemTime::now());
                }
            }
        });
        Self { path, beat }
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        self.beat.abort();
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Renames `dir` to a fresh name under `trash` (a no-op when `dir` does not exist).
fn move_to_trash(dir: &Path, trash: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(dir).is_err() {
        return Ok(());
    }
    std::fs::create_dir_all(trash)?;
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("kernel");
    let tag: u64 = rand::random();
    std::fs::rename(dir, trash.join(format!("{name}-{tag:x}")))
}

/// Replaces `to` (a leftover not listed in installed.json) with `from`. Retries the rename a few
/// times because antivirus on Windows briefly holds fresh binaries open.
async fn replace_dir(from: &Path, to: &Path, trash: &Path) -> std::io::Result<()> {
    if to.exists() {
        move_to_trash(to, trash)?;
        for entry in std::fs::read_dir(trash).into_iter().flatten().flatten() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    let mut last = None;
    for _ in 0..5 {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => last = Some(e),
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Err(last.expect("at least one attempt"))
}

/// Kernels keep fixed file names, so a rebuild could sit in a CDN edge cache.
fn cache_bust(mut url: Url) -> Url {
    let tag: u64 = rand::random();
    url.query_pairs_mut().append_pair("_cb", &format!("{tag:x}"));
    url
}

fn strip_query(url: &Url) -> String {
    let mut u = url.clone();
    u.set_query(None);
    u.to_string()
}

/// Start offset of a `Content-Range: bytes <start>-<end>/<total>` header.
fn content_range_start(resp: &reqwest::Response) -> Option<u64> {
    let v = resp.headers().get(CONTENT_RANGE)?.to_str().ok()?;
    v.trim().strip_prefix("bytes ")?.split('-').next()?.trim().parse().ok()
}

fn valid_dir_name(id: &str) -> bool {
    !id.is_empty() && !id.starts_with('.') && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

// ---------- archive ----------

/// Splits an archive or manifest path into safe components. Backslashes count as separators;
/// absolute paths, drive prefixes and `..` are rejected. Ported from the SDK's `resolveEntryPath`,
/// stricter: any `..` is refused, not only one that leaves the root.
fn rel_components(name: &str) -> Result<Vec<String>, KernelError> {
    let unsafe_entry = || KernelError::UnsafeEntry(name.to_string());
    let norm = name.replace('\\', "/");
    if norm.starts_with('/') || norm.contains('\0') {
        return Err(unsafe_entry());
    }
    let mut out = Vec::new();
    for c in norm.split('/') {
        match c {
            "" | "." => {}
            ".." => return Err(unsafe_entry()),
            c if c.contains(':') => return Err(unsafe_entry()),
            c => out.push(c.to_string()),
        }
    }
    Ok(out)
}

/// Joins safe components of an archive entry name under `dest`.
fn resolve_entry_path(dest: &Path, name: &str) -> Result<PathBuf, KernelError> {
    let mut p = dest.to_path_buf();
    for c in rel_components(name)? {
        p.push(c);
    }
    Ok(p)
}

/// True when a symlink at `link` (components under the root) pointing at `target` stays inside
/// the root, judged on the text alone.
fn link_target_inside(link: &[String], target: &str) -> bool {
    let norm = target.replace('\\', "/");
    if norm.is_empty() || norm.starts_with('/') || norm.contains('\0') {
        return false;
    }
    let mut stack: Vec<&str> = link[..link.len().saturating_sub(1)].iter().map(String::as_str).collect();
    for c in norm.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                if stack.pop().is_none() {
                    return false;
                }
            }
            c if c.contains(':') => return false,
            c => stack.push(c),
        }
    }
    true
}

fn is_symlink_mode(mode: Option<u32>) -> bool {
    mode.is_some_and(|m| m & 0o170000 == 0o120000)
}

fn open_zip(zip_path: &Path) -> Result<zip::ZipArchive<std::fs::File>, KernelError> {
    zip::ZipArchive::new(std::fs::File::open(zip_path)?).map_err(|e| KernelError::Archive(e.to_string()))
}

fn read_link_target(entry: &mut zip::read::ZipFile<'_, std::fs::File>) -> Result<String, KernelError> {
    let mut target = String::new();
    entry
        .take(MAX_SYMLINK_TARGET)
        .read_to_string(&mut target)
        .map_err(|e| KernelError::Archive(format!("{}: {e}", entry.name())))?;
    Ok(target)
}

/// Checks every entry before anything is written: safe names, symlinks that stay inside, and a
/// declared unpacked total within `max_bytes`.
pub fn scan_zip(zip_path: &Path, max_bytes: u64) -> Result<(), KernelError> {
    let mut archive = open_zip(zip_path)?;
    let mut total: u64 = 0;
    let mut paths: Vec<(String, Vec<String>)> = Vec::with_capacity(archive.len());
    let mut links: std::collections::HashSet<Vec<String>> = std::collections::HashSet::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| KernelError::Archive(e.to_string()))?;
        let name = entry.name().to_string();
        let comps = rel_components(&name)?;
        if is_symlink_mode(entry.unix_mode()) {
            let target = read_link_target(&mut entry)?;
            if comps.is_empty() || !link_target_inside(&comps, &target) {
                return Err(KernelError::UnsafeEntry(format!("{name} -> {target}")));
            }
            links.insert(comps.clone());
        }
        total = total.saturating_add(entry.size());
        if total > max_bytes {
            return Err(KernelError::TooLarge(total));
        }
        paths.push((name, comps));
    }
    // The lexical link check assumes no path component is itself a link. Make that true: no
    // entry (file, dir or link, in any order) may sit under a symlink entry's path.
    for (name, comps) in &paths {
        if (1..comps.len()).any(|n| links.contains(&comps[..n])) {
            return Err(KernelError::UnsafeEntry(name.clone()));
        }
    }
    Ok(())
}

/// Extracts with the zip crate: directories and files first, symlinks last so that no write
/// can pass through a link. Counts real bytes written against `max_bytes`, since the declared
/// sizes may lie. Ends with `check_tree`.
pub fn extract_with_zip_crate(zip_path: &Path, dest: &Path, max_bytes: u64) -> Result<(), KernelError> {
    scan_zip(zip_path, max_bytes)?;
    let mut archive = open_zip(zip_path)?;
    let mut written: u64 = 0;
    let mut links: Vec<(PathBuf, String)> = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| KernelError::Archive(e.to_string()))?;
        let name = entry.name().to_string();
        let target = resolve_entry_path(dest, &name)?;
        if is_symlink_mode(entry.unix_mode()) {
            links.push((target, read_link_target(&mut entry)?));
            continue;
        }
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = std::fs::File::create(&target)?;
        let remaining = max_bytes.saturating_sub(written);
        let n = std::io::copy(&mut (&mut entry).take(remaining.saturating_add(1)), &mut out)
            .map_err(|e| KernelError::Archive(format!("{name}: {e}")))?;
        written = written.saturating_add(n);
        if n > remaining {
            return Err(KernelError::TooLarge(written));
        }
        out.flush()?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            // Permission bits only: no setuid, setgid or sticky from a downloaded archive.
            let bits = mode & 0o777;
            if bits != 0 {
                std::fs::set_permissions(&target, std::fs::Permissions::from_mode(bits))?;
            }
        }
    }
    #[cfg(unix)]
    for (path, link_target) in links {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::os::unix::fs::symlink(&link_target, &path)?;
    }
    #[cfg(not(unix))]
    if let Some((path, link_target)) = links.first() {
        return Err(KernelError::Archive(format!("symbolic link {} -> {link_target} is not supported on this platform", path.display())));
    }
    check_tree(dest, max_bytes)
}

/// After extraction: every symlink must resolve inside `root` and real file sizes must stay
/// within `max_bytes`. Catches what a different zip reader (ditto) might have done differently.
fn check_tree(root: &Path, max_bytes: u64) -> Result<(), KernelError> {
    let canon_root = std::fs::canonicalize(root)?;
    let mut total: u64 = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                let rel = path.strip_prefix(root).unwrap_or(&path);
                let shown = rel.display().to_string();
                match std::fs::canonicalize(&path) {
                    Ok(real) if real.starts_with(&canon_root) => {}
                    Ok(_) => return Err(KernelError::UnsafeEntry(shown)),
                    Err(_) => {
                        // Dangling: harmless only if its text stays inside.
                        let comps: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect();
                        let target = std::fs::read_link(&path)?;
                        if !link_target_inside(&comps, &target.to_string_lossy()) {
                            return Err(KernelError::UnsafeEntry(shown));
                        }
                    }
                }
            } else if meta.is_dir() {
                stack.push(path);
            } else {
                total = total.saturating_add(meta.len());
                if total > max_bytes {
                    return Err(KernelError::TooLarge(total));
                }
            }
        }
    }
    Ok(())
}

/// Ported from the SDK's `extractKernelZip`. The archive is checked first; on macOS it is then
/// unpacked with `ditto`, because the bundle is packed with `ditto -c -k` and carries framework
/// symlinks and AppleDouble data a plain zip reader would turn into stray files that break the
/// code signature. Elsewhere the zip crate does it.
fn extract_kernel_zip(zip_path: &Path, dest: &Path) -> Result<(), KernelError> {
    scan_zip(zip_path, MAX_UNPACKED_BYTES)?;
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/usr/bin/ditto").arg("-x").arg("-k").arg(zip_path).arg(dest).output()?;
        if !out.status.success() {
            return Err(KernelError::Archive(format!("ditto: {}", String::from_utf8_lossy(&out.stderr).trim())));
        }
        check_tree(dest, MAX_UNPACKED_BYTES)
    }
    #[cfg(not(target_os = "macos"))]
    {
        extract_with_zip_crate(zip_path, dest, MAX_UNPACKED_BYTES)
    }
}

/// The executable must be a file; on Linux helper binaries get +x (ported `chmodKernelBinaries`);
/// on macOS the bundle signature must verify.
fn verify_kernel(dir: &Path, exe_rel_path: &str, platform: Platform) -> Result<(), KernelError> {
    let exe = resolve_entry_path(dir, exe_rel_path)?;
    if !exe.is_file() {
        return Err(KernelError::ExeMissing { exe: exe_rel_path.to_string(), dir: dir.display().to_string() });
    }
    if platform.is_linux() {
        chmod_kernel_binaries(exe.parent().unwrap_or(dir));
    }
    #[cfg(target_os = "macos")]
    {
        let app = rel_components(exe_rel_path)?.into_iter().next().unwrap_or_default();
        verify_darwin_bundle_signature(&dir.join(app))?;
    }
    Ok(())
}

#[cfg(unix)]
fn chmod_kernel_binaries(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if p.extension().is_none() && p.is_file() {
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755));
        }
    }
}

#[cfg(not(unix))]
fn chmod_kernel_binaries(_dir: &Path) {}

/// A broken seal kills the browser at launch with no useful error, so check right after unpacking.
#[cfg(target_os = "macos")]
fn verify_darwin_bundle_signature(app: &Path) -> Result<(), KernelError> {
    let out = std::process::Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(app).output()?;
    if out.status.success() {
        return Ok(());
    }
    let mut detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if detail.is_empty() {
        detail = format!("codesign exited {:?}", out.status.code());
    }
    Err(KernelError::Signature { path: app.display().to_string(), detail })
}

#[cfg(test)]
#[path = "kernels_tests.rs"]
pub(crate) mod tests;
