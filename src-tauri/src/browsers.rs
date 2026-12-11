//! Browser management as the UI sees it: identity detail without secrets, proxy edits that
//! keep a stored password unless the person types a new one, thumbnails as data URLs.

pub use crate::core_api::ProxyView;
use crate::core_api::{CoreError, Device, IdentityDetail, PersonaSummary, ProfileInit, ProxyConfig, ProxyScheme, SiteInfo};
use crate::state::tone_of;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityDetailView {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub groups: Vec<String>,
    pub tone: u8,
    pub persona: PersonaSummary,
    pub proxy: Option<ProxyView>,
    pub start_url: Option<String>,
    pub disk_bytes: u64,
    pub signed_in_sites: Vec<SiteInfo>,
    pub sites_known: bool,
}

pub fn detail_view(d: IdentityDetail) -> IdentityDetailView {
    let mut sites = d.signed_in_sites;
    sites.sort_by(|a, b| b.last_seen.unwrap_or(0).cmp(&a.last_seen.unwrap_or(0)).then(a.site.cmp(&b.site)));
    IdentityDetailView {
        tone: tone_of(&d.info.id),
        id: d.info.id,
        name: d.info.name,
        created_at: d.info.created_at,
        last_used_at: d.info.last_used_at,
        groups: d.info.groups,
        persona: d.persona,
        proxy: d.proxy,
        start_url: d.start_url,
        disk_bytes: d.disk_bytes,
        signed_in_sites: sites,
        sites_known: d.sites_known,
    }
}

/// A proxy as the form sends it. `password`: None keeps the stored one, "" removes it. `Debug`
/// never prints the password.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyInput {
    pub scheme: ProxyScheme,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl std::fmt::Debug for ProxyInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyInput")
            .field("scheme", &self.scheme)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &burrowser_core::redacted(self.password.as_deref()))
            .finish()
    }
}

/// Like [`resolve_proxy_input`], reading the saved password only when the form keeps it (a user name
/// and an untouched password field). A failed read is returned as an error, so the edit or test
/// stops instead of going on without the password (which would delete it on save).
pub fn resolve_proxy_reading(
    i: ProxyInput,
    read_saved: impl FnOnce() -> Result<Option<String>, CoreError>,
) -> Result<ProxyConfig, CoreError> {
    let keeps = i.password.is_none() && i.username.as_deref().is_some_and(|u| !u.trim().is_empty());
    let saved = if keeps {
        read_saved().map_err(|e| {
            CoreError::with_code("keychain", crate::i18n::tr("err.keychain.proxyPassword", &[("detail", &e.message)]))
        })?
    } else {
        None
    };
    Ok(resolve_proxy_input(i, saved))
}

/// One proxy from the form, the saved password filling in an untouched password field.
pub fn resolve_proxy_input(i: ProxyInput, saved_password: Option<String>) -> ProxyConfig {
    let username = i.username.map(|u| u.trim().to_string()).filter(|u| !u.is_empty());
    let password = match (&username, i.password) {
        (None, _) => None,
        (Some(_), Some(p)) => Some(p).filter(|p| !p.is_empty()),
        (Some(_), None) => saved_password,
    };
    ProxyConfig { scheme: i.scheme, host: i.host.trim().to_string(), port: i.port, username, password }
}

/// The "New profile" dialog's settings. There is no saved password yet, so an empty or missing
/// password field means none.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewProfileInput {
    pub name: String,
    #[serde(default)]
    pub device: Device,
    #[serde(default)]
    pub proxy: Option<ProxyInput>,
    #[serde(default)]
    pub start_url: Option<String>,
    #[serde(default)]
    pub groups: Vec<String>,
}

impl From<NewProfileInput> for ProfileInit {
    fn from(i: NewProfileInput) -> Self {
        ProfileInit { name: i.name, device: i.device, proxy: i.proxy.map(|p| resolve_proxy_input(p, None)), start_url: i.start_url, groups: i.groups }
    }
}

pub fn jpeg_data_url(bytes: &[u8]) -> String {
    use base64::Engine;
    format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core_api::IdentityInfo;

    fn current() -> Option<String> {
        Some("old".into())
    }
    fn saved() -> Option<ProxyView> {
        Some(ProxyView { scheme: ProxyScheme::Http, host: "a".into(), port: 1, username: Some("me".into()), has_password: true, password_unreadable: false })
    }
    fn input(user: Option<&str>, pw: Option<&str>) -> Option<ProxyInput> {
        Some(ProxyInput { scheme: ProxyScheme::Socks5, host: " b ".into(), port: 2, username: user.map(Into::into), password: pw.map(Into::into) })
    }

    #[test]
    fn a_new_profile_from_the_dialog() {
        let i: NewProfileInput = serde_json::from_value(serde_json::json!({
            "name": "Work",
            "device": "host",
            "proxy": { "scheme": "socks5", "host": " p ", "port": 1080, "username": "me", "password": "pw" },
            "startUrl": "https://example.com",
            "groups": ["Jobs"]
        }))
        .unwrap();
        let init = ProfileInit::from(i);
        let p = init.proxy.as_ref().unwrap();
        assert_eq!((p.host.as_str(), p.username.as_deref(), p.password.as_deref()), ("p", Some("me"), Some("pw")));
        assert_eq!((init.device, init.start_url.as_deref(), init.groups.len()), (Device::Host, Some("https://example.com"), 1));
        // A name alone is a profile with default settings.
        let plain: NewProfileInput = serde_json::from_value(serde_json::json!({ "name": "Shop" })).unwrap();
        assert_eq!(ProfileInit::from(plain), ProfileInit::from("Shop"));
        // Every device the dialog offers, and nothing else: an unknown one is refused rather
        // than quietly made a different one.
        for (s, d) in [("host", Device::Host), ("windows", Device::Windows), ("mac", Device::Mac), ("android", Device::Android)] {
            let i: NewProfileInput = serde_json::from_value(serde_json::json!({ "name": "X", "device": s })).unwrap();
            assert_eq!(ProfileInit::from(i).device, d);
        }
        assert!(serde_json::from_value::<NewProfileInput>(serde_json::json!({ "name": "X", "device": "iphone" })).is_err());
    }

    #[test]
    fn proxy_edits_keep_replace_or_drop_the_password() {
        let r = |i: Option<ProxyInput>| resolve_proxy_input(i.unwrap(), current());
        assert_eq!(r(input(Some("me"), None)).password.as_deref(), Some("old"));
        assert_eq!(r(input(Some("me"), Some("new"))).password.as_deref(), Some("new"));
        assert_eq!(r(input(Some("me"), Some(""))).password, None);
        // no username, no password
        let p = r(input(Some("  "), None));
        assert_eq!((p.username, p.password, p.host.as_str()), (None, None, "b"));
    }

    #[test]
    fn an_unreadable_keychain_stops_the_edit_instead_of_dropping_the_password() {
        let locked = || Err(CoreError::with_code("keychain", "Burrowser could not read the system keychain: locked"));
        let e = resolve_proxy_reading(input(Some("me"), None).unwrap(), locked).unwrap_err();
        assert_eq!(e.code, "keychain");
        assert!(e.message.contains("couldn't read the saved proxy password"), "{}", e.message);
        // No read needed: a new password, a removed one, no user name, no proxy.
        let unused = || -> Result<Option<String>, CoreError> { panic!("read when not needed") };
        assert_eq!(resolve_proxy_reading(input(Some("me"), Some("new")).unwrap(), unused).unwrap().password.as_deref(), Some("new"));
        assert_eq!(resolve_proxy_reading(input(Some("me"), Some("")).unwrap(), unused).unwrap().password, None);
        assert_eq!(resolve_proxy_reading(input(None, None).unwrap(), unused).unwrap().username, None);
        // A readable keychain fills in the saved password.
        assert_eq!(resolve_proxy_reading(input(Some("me"), None).unwrap(), || Ok(current())).unwrap().password.as_deref(), Some("old"));
    }

    #[test]
    fn the_detail_view_never_carries_the_password() {
        let d = IdentityDetail {
            info: IdentityInfo { id: "i".into(), name: "Work".into(), created_at: 1, last_used_at: None, groups: vec![] },
            persona: crate::fake_core::host_persona(),
            proxy: saved(),
            start_url: None,
            disk_bytes: 5,
            signed_in_sites: vec![
                SiteInfo { site: "b.example".into(), cookie_count: 1, last_seen: Some(1) },
                SiteInfo { site: "a.example".into(), cookie_count: 1, last_seen: Some(9) },
            ],
            sites_known: true,
        };
        let v = detail_view(d);
        let json = serde_json::to_string(&v).unwrap();
        assert!(json.contains("\"hasPassword\":true") && !json.contains("\"password\""));
        assert_eq!(v.signed_in_sites[0].site, "a.example");
    }

    #[test]
    fn thumbnails_become_data_urls() {
        assert_eq!(jpeg_data_url(&[0xff, 0xd8]), "data:image/jpeg;base64,/9g=");
    }

    #[test]
    fn debug_output_redacts_proxy_passwords() {
        let cfg = ProxyConfig { scheme: ProxyScheme::Http, host: "h".into(), port: 1, username: Some("me".into()), password: Some("s3cretPW".into()) };
        let inp = input(Some("me"), Some("s3cretPW")).unwrap();
        let new = NewProfileInput { name: "n".into(), device: Device::Host, proxy: Some(inp.clone()), start_url: None, groups: vec![] };
        let init = ProfileInit { name: "n".into(), device: Device::Host, proxy: Some(cfg.clone()), start_url: None, groups: vec![] };
        for s in [format!("{cfg:?}"), format!("{inp:?}"), format!("{new:?}"), format!("{init:?}")] {
            assert!(!s.contains("s3cretPW") && s.contains("password: <redacted>"), "{s}");
        }
        let none = format!("{:?}", input(None, None).unwrap());
        assert!(none.contains("password: <none>"), "{none}");
    }
}
