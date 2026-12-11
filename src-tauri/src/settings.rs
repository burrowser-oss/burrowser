//! Small persisted settings (server URL, last known account for offline display).

use crate::account::{AccountInfo, DEFAULT_SERVER};
use crate::i18n::tr;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub server_url: String,
    /// Shown while the server cannot be reached.
    pub account_cache: Option<AccountInfo>,
    /// The person finished first-run onboarding.
    pub onboarded: bool,
    /// Download newer browser engines in the background and switch to them at the next launch.
    pub kernel_auto_update: bool,
    /// Download Burrowser updates in the background (installed when the person restarts or quits).
    pub app_auto_update: bool,
    /// "system" or a language code (see `i18n::LANGS`).
    pub language: String,
    /// Set by `load` when a stored server was refused; the stored key must not be used.
    #[serde(skip)]
    pub server_reset: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { server_url: DEFAULT_SERVER.into(), account_cache: None, onboarded: false, kernel_auto_update: true, app_auto_update: true, language: "system".into(), server_reset: false }
    }
}

pub fn settings_path(dir: &Path) -> PathBuf {
    dir.join("settings.json")
}

pub fn load(dir: &Path) -> Settings {
    load_with(dir, || {})
}

/// Like `load`; on a server reset `drop_key` runs first (it removes the old key), then the
/// reset is saved at once, so a quick save or quit cannot bring the old server back.
pub fn load_with(dir: &Path, drop_key: impl FnOnce()) -> Settings {
    let s: Settings = std::fs::read_to_string(settings_path(dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let s = revalidate(s);
    if s.server_reset {
        drop_key();
        let _ = save(dir, &s);
    }
    s
}

/// Settings from older builds may hold a server this build refuses (plain http to another
/// computer). Such a server is reset to the default and `server_reset` asks for a new sign-in.
pub fn revalidate(mut s: Settings) -> Settings {
    if s.language != "system" && !crate::i18n::LANGS.contains(&s.language.as_str()) {
        s.language = "system".into();
    }
    match normalize_server(&s.server_url) {
        Ok(url) => s.server_url = url,
        Err(_) => {
            s.server_url = DEFAULT_SERVER.into();
            s.account_cache = None;
            s.server_reset = true;
        }
    }
    s
}

pub fn save(dir: &Path, s: &Settings) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(settings_path(dir), serde_json::to_string_pretty(s).unwrap_or_default())
}

/// The account server: https anywhere, plain http only on this computer (127.0.0.1, ::1,
/// localhost), because the API key travels in every request. Trims a trailing slash.
pub fn normalize_server(raw: &str) -> Result<String, String> {
    let t = raw.trim().trim_end_matches('/');
    let full = || tr("err.server.fullAddress", &[]);
    let u = url::Url::parse(t).map_err(|_| full())?;
    if u.host().is_none() {
        return Err(full());
    }
    match u.scheme() {
        "https" => Ok(t.to_string()),
        "http" if is_loopback(&u) => Ok(t.to_string()),
        "http" => Err(tr("err.server.httpsElsewhere", &[])),
        _ => Err(full()),
    }
}

/// 127.0.0.0/8, ::1 or localhost.
pub fn is_loopback(u: &url::Url) -> bool {
    match u.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

/// Links Burrowser may open in the person's browser: https, or http on this computer.
pub fn external_url(raw: &str) -> Result<url::Url, String> {
    let u = url::Url::parse(raw.trim()).map_err(|_| tr("err.link.notAddress", &[]))?;
    match u.scheme() {
        "https" if u.host().is_some() => Ok(u),
        "http" if is_loopback(&u) => Ok(u),
        _ => Err(tr("err.link.httpsOnly", &[])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_defaults() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()), Settings::default());
        let s = Settings { server_url: "https://burrowser.com".into(), account_cache: None, onboarded: true, kernel_auto_update: false, app_auto_update: false, language: "system".into(), server_reset: false };
        save(dir.path(), &s).unwrap();
        assert_eq!(load(dir.path()), s);
        // Settings from before the engine update switch keep updating automatically.
        std::fs::write(settings_path(dir.path()), r#"{"serverUrl":"https://burrowser.com","onboarded":true}"#).unwrap();
        assert!(load(dir.path()).kernel_auto_update);
        assert!(load(dir.path()).app_auto_update);
    }

    #[test]
    fn normalizes_server_urls() {
        assert_eq!(normalize_server(" https://burrowser.com/ ").unwrap(), "https://burrowser.com");
        assert_eq!(normalize_server("http://127.0.0.1:8787").unwrap(), "http://127.0.0.1:8787");
        assert!(normalize_server("burrowser.com").is_err());
        assert!(normalize_server("ftp://x").is_err());
        assert_eq!(normalize_server("http://localhost:8787/").unwrap(), "http://localhost:8787");
        assert!(normalize_server("http://[::1]:8787").is_ok());
        assert!(normalize_server("http://burrowser.com").is_err());
        assert!(normalize_server("http://192.168.1.4:8787").is_err());
    }

    #[test]
    fn a_stored_remote_http_server_is_reset_and_requires_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            settings_path(dir.path()),
            r#"{"serverUrl":"http://burrowser.example","onboarded":true,"accountCache":{"user":{"id":"u","email":"a@b.c"},"plan":{"name":"Free","maxConcurrentBrowsers":1}}}"#,
        )
        .unwrap();
        let dropped = std::cell::Cell::new(false);
        let s = load_with(dir.path(), || dropped.set(true));
        assert!(dropped.get());
        assert_eq!(s.server_url, DEFAULT_SERVER);
        assert!(s.server_reset);
        // the reset is on disk before anything else runs
        let disk = std::fs::read_to_string(settings_path(dir.path())).unwrap();
        assert!(disk.contains(DEFAULT_SERVER) && !disk.contains("burrowser.example") && !disk.contains("accountCache\": {"));
        assert!(s.account_cache.is_none());
        assert!(s.onboarded);
        std::fs::write(settings_path(dir.path()), r#"{"serverUrl":"https://burrowser.com/"}"#).unwrap();
        let s = load(dir.path());
        assert_eq!(s.server_url, "https://burrowser.com");
        assert!(!s.server_reset);
    }

    #[test]
    fn only_https_or_local_http_links_open() {
        assert!(external_url("https://code.claude.com/docs").is_ok());
        assert!(external_url("http://127.0.0.1:8787/register").is_ok());
        assert!(external_url("http://evil.example/").is_err());
        assert!(external_url("file:///etc/passwd").is_err());
        assert!(external_url("javascript:alert(1)").is_err());
        assert!(external_url("burrowser://signin?key=x").is_err());
        assert!(external_url("not a url").is_err());
    }

    #[test]
    fn old_or_bad_language_setting_means_system() {
        let s: Settings = serde_json::from_str(r#"{"serverUrl":"https://x.example","onboarded":true}"#).unwrap();
        assert_eq!(s.language, "system");
        assert!(s.onboarded);
        let bad: Settings = serde_json::from_str(r#"{"language":"xx"}"#).unwrap();
        assert_eq!(revalidate(bad).language, "system");
        let good: Settings = serde_json::from_str(r#"{"language":"de"}"#).unwrap();
        assert_eq!(revalidate(good).language, "de");
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(settings_path(dir.path()), r#"{"language":"xx"}"#).unwrap();
        assert_eq!(load(dir.path()).language, "system");
    }
}
