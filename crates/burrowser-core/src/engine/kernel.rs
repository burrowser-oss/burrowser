//! Where the fingerprint kernel lives.
use std::path::PathBuf;

pub const KERNEL_ENV: &str = "BURROWSER_KERNEL";

/// Development default: the local v158 package build.
pub fn default_kernel_path() -> PathBuf {
    let home = dirs::home_dir().unwrap_or_default();
    if cfg!(target_os = "macos") {
        home.join("chromium-build/v158/pkg/Chromium.app/Contents/MacOS/Chromium")
    } else if cfg!(windows) {
        PathBuf::from("C:\\burrowser-engine\\chrome.exe")
    } else {
        home.join("chromium-build/pkg/chrome")
    }
}

/// Env `BURROWSER_KERNEL` (non-empty) overrides the configured path, which overrides the default.
pub fn resolve_kernel_path(configured: Option<PathBuf>, env: Option<String>) -> PathBuf {
    if let Some(e) = env.filter(|e| !e.trim().is_empty()) {
        return PathBuf::from(e);
    }
    configured.unwrap_or_else(default_kernel_path)
}

/// Resolution against the real environment.
pub fn kernel_path(configured: Option<PathBuf>) -> PathBuf {
    resolve_kernel_path(configured, std::env::var(KERNEL_ENV).ok())
}

/// What the last launch learned about a kernel, cached in `<data dir>/kernel.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KernelCache {
    pub path: String,
    pub version: Option<String>,
    pub supports_presence: Option<bool>,
}

impl KernelCache {
    pub fn load(file: &std::path::Path) -> Option<KernelCache> {
        serde_json::from_slice(&std::fs::read(file).ok()?).ok()
    }

    pub fn save(&self, file: &std::path::Path) -> std::io::Result<()> {
        if let Some(d) = file.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = file.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).unwrap_or_default())?;
        std::fs::rename(tmp, file)
    }
}

/// "Chrome/158.0.8127.37" (Browser.getVersion `product`) to "158.0.8127.37".
pub fn version_from_product(product: &str) -> Option<String> {
    let v = product.rsplit('/').next()?.trim();
    (!v.is_empty() && v.chars().next()?.is_ascii_digit()).then(|| v.to_string())
}

/// macOS: `CFBundleShortVersionString` from the app bundle around the binary
/// (`X.app/Contents/MacOS/X` -> `X.app/Contents/Info.plist`, XML plist). None elsewhere or when
/// the plist is binary or missing.
pub fn bundle_version(binary: &std::path::Path) -> Option<String> {
    let plist = binary.parent()?.parent()?.join("Info.plist");
    let text = std::fs::read_to_string(plist).ok()?;
    let at = text.find("<key>CFBundleShortVersionString</key>")?;
    let rest = &text[at..];
    let start = rest.find("<string>")? + "<string>".len();
    let end = rest[start..].find("</string>")?;
    let v = rest[start..start + end].trim();
    (!v.is_empty()).then(|| v.to_string())
}

/// Kernel status: path and presence on disk, version from the bundle (macOS) or the cache of
/// the last launch, presence support from the cache. Cache entries for another path are ignored.
pub fn kernel_status(path: &std::path::Path, cache: Option<KernelCache>) -> crate::types::KernelStatus {
    let p = path.display().to_string();
    let cache = cache.filter(|c| c.path == p);
    crate::types::KernelStatus {
        found: path.is_file(),
        version: bundle_version(path).or_else(|| cache.as_ref().and_then(|c| c.version.clone())),
        supports_presence: cache.and_then(|c| c.supports_presence),
        path: p,
    }
}
