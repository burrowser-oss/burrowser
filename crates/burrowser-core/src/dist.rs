//! Distribution config: the one place that decides where kernels are downloaded from.
//! Everything is derived from a single base URL. App updates come from the account server
//! (see `updater::app_manifest_url` in the app).
use url::Url;

/// Base URL used when `BURROWSER_DOWNLOAD_BASE` is unset or empty.
pub const DEFAULT_DOWNLOAD_BASE: &str = "https://kernel.burrowser.com";
/// Environment variable that overrides the base URL (development and tests).
pub const DOWNLOAD_BASE_ENV: &str = "BURROWSER_DOWNLOAD_BASE";
const KERNEL_MANIFEST_PATH: &str = "fp-browser-versions.json";

#[derive(Debug, thiserror::Error)]
pub enum DistError {
    #[error("invalid download base {0:?}: {1}")]
    InvalidBase(String, String),
    #[error("invalid download url {0:?}: {1}")]
    InvalidUrl(String, String),
    #[error("download url {0} is not on the download host")]
    ForeignHost(String),
    #[error("download url {0} must use https")]
    InsecureScheme(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DistConfig {
    base: Url,
    kernel_manifest: Url,
}

fn is_local_host(url: &Url) -> bool {
    matches!(url.host_str(), Some("127.0.0.1") | Some("localhost"))
}

/// https always; plain http only for loopback so local test servers work.
fn check_scheme(url: &Url) -> Result<(), DistError> {
    match url.scheme() {
        "https" => Ok(()),
        "http" if is_local_host(url) => Ok(()),
        _ => Err(DistError::InsecureScheme(url.to_string())),
    }
}

impl DistConfig {
    /// Reads `BURROWSER_DOWNLOAD_BASE` from the process environment.
    pub fn from_env() -> Result<Self, DistError> {
        Self::from_env_value(std::env::var(DOWNLOAD_BASE_ENV).ok().as_deref())
    }

    /// `env_value` is the raw value of the env var; a missing or blank value means the default.
    pub fn from_env_value(env_value: Option<&str>) -> Result<Self, DistError> {
        let raw = env_value.map(str::trim).filter(|v| !v.is_empty()).unwrap_or(DEFAULT_DOWNLOAD_BASE);
        Self::with_base(raw)
    }

    pub fn with_base(base: &str) -> Result<Self, DistError> {
        let mut base_url = Url::parse(base).map_err(|e| DistError::InvalidBase(base.to_string(), e.to_string()))?;
        if base_url.host_str().is_none() {
            return Err(DistError::InvalidBase(base.to_string(), "missing host".into()));
        }
        check_scheme(&base_url)?;
        base_url.set_query(None);
        base_url.set_fragment(None);
        // A trailing slash makes `join` append under the base path instead of replacing its last segment.
        if !base_url.path().ends_with('/') {
            let path = format!("{}/", base_url.path());
            base_url.set_path(&path);
        }
        let join = |p: &str| base_url.join(p).map_err(|e| DistError::InvalidBase(base.to_string(), e.to_string()));
        Ok(Self { kernel_manifest: join(KERNEL_MANIFEST_PATH)?, base: base_url })
    }

    pub fn base(&self) -> &Url {
        &self.base
    }

    pub fn kernel_manifest(&self) -> &Url {
        &self.kernel_manifest
    }

    /// Turns a manifest entry into a download URL. A relative name is joined under the base;
    /// an absolute URL is accepted only when it has the base host (and port) and a safe scheme.
    pub fn resolve(&self, name: &str) -> Result<Url, DistError> {
        let name = name.trim();
        let invalid = |e: url::ParseError| DistError::InvalidUrl(name.to_string(), e.to_string());
        let url = match Url::parse(name) {
            Ok(abs) => abs,
            Err(url::ParseError::RelativeUrlWithoutBase) => {
                // A leading "//" would be a scheme-relative URL to another host.
                if name.starts_with("//") || name.starts_with('\\') {
                    return Err(DistError::ForeignHost(name.to_string()));
                }
                self.base.join(name).map_err(invalid)?
            }
            Err(e) => return Err(invalid(e)),
        };
        check_scheme(&url)?;
        if url.host_str() != self.base.host_str() || url.port_or_known_default() != self.base.port_or_known_default() {
            return Err(DistError::ForeignHost(url.to_string()));
        }
        Ok(url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_from_env_then_default() {
        let d = DistConfig::from_env_value(None).unwrap();
        assert_eq!(d.base().as_str(), "https://kernel.burrowser.com/");
        assert_eq!(DistConfig::from_env_value(Some("  ")).unwrap(), d);
        let e = DistConfig::from_env_value(Some("http://127.0.0.1:9000")).unwrap();
        assert_eq!(e.base().as_str(), "http://127.0.0.1:9000/");
        assert_eq!(e.kernel_manifest().as_str(), "http://127.0.0.1:9000/fp-browser-versions.json");
        assert_eq!(d.kernel_manifest().as_str(), "https://kernel.burrowser.com/fp-browser-versions.json");
        assert_eq!(DEFAULT_DOWNLOAD_BASE, "https://kernel.burrowser.com");
    }

    #[test]
    fn base_with_path_keeps_it() {
        let d = DistConfig::with_base("https://example.com/dl").unwrap();
        assert_eq!(d.kernel_manifest().as_str(), "https://example.com/dl/fp-browser-versions.json");
    }

    #[test]
    fn rejects_bad_base() {
        assert!(DistConfig::with_base("http://example.com").is_err());
        assert!(DistConfig::with_base("not a url").is_err());
        assert!(DistConfig::with_base("ftp://example.com").is_err());
        assert!(DistConfig::with_base("http://localhost:1234").is_ok());
    }

    #[test]
    fn resolves_relative_and_rejects_foreign() {
        let d = DistConfig::with_base("https://kernel.burrowser.com").unwrap();
        assert_eq!(
            d.resolve("engine-158-mac-universal.zip").unwrap().as_str(),
            "https://kernel.burrowser.com/engine-158-mac-universal.zip"
        );
        assert_eq!(
            d.resolve("https://kernel.burrowser.com/x/y.zip").unwrap().as_str(),
            "https://kernel.burrowser.com/x/y.zip"
        );
        assert!(matches!(d.resolve("https://evil.example.com/a.zip"), Err(DistError::ForeignHost(_))));
        assert!(matches!(d.resolve("//evil.example.com/a.zip"), Err(DistError::ForeignHost(_))));
        assert!(matches!(d.resolve("https://kernel.burrowser.com.evil.com/a.zip"), Err(DistError::ForeignHost(_))));
        assert!(matches!(d.resolve("http://kernel.burrowser.com/a.zip"), Err(DistError::InsecureScheme(_))));
        assert!(matches!(d.resolve("file:///etc/passwd"), Err(DistError::InsecureScheme(_))));
    }

    #[test]
    fn local_http_server_is_allowed() {
        let d = DistConfig::with_base("http://127.0.0.1:8123").unwrap();
        assert_eq!(d.resolve("a.zip").unwrap().as_str(), "http://127.0.0.1:8123/a.zip");
        assert!(d.resolve("http://127.0.0.1:9999/a.zip").is_err());
        assert!(d.resolve("http://localhost:8123/a.zip").is_err());
    }
}
