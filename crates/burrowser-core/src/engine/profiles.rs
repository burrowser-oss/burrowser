//! Identities on disk: `<root>/<id>/{identity.json, persona.json, fp-config.json, user-data/}`.
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::engine::persona::{host_persona, HostOs, StoredPersona};
use crate::error::{CoreError, Result};
use crate::secrets::SecretStore;
use crate::types::{Device, IdentityInfo, ProfileInit, ProxyConfig, ProxyScheme};

const META: &str = "identity.json";
const MAX_SLUG: usize = 40;
pub const MAX_NAME: usize = 64;
/// Longest group name, in characters.
pub const MAX_GROUP: usize = 40;
/// Most groups one identity can be in.
pub const MAX_GROUPS: usize = 20;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    name: String,
    created_at: i64,
    #[serde(default)]
    last_used_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proxy: Option<StoredProxy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    start_url: Option<String>,
    /// Missing in files written before groups existed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    groups: Vec<String>,
    /// Missing in files written before devices existed: this computer.
    #[serde(default)]
    device: Device,
}

/// The proxy as kept in identity.json: the user name, never the password (that is in the
/// secret store under [`proxy_secret_key`]).
#[derive(Serialize, Deserialize, Clone)]
struct StoredProxy {
    scheme: ProxyScheme,
    host: String,
    port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    username: Option<String>,
}

/// Where an identity's proxy password is kept in the [`SecretStore`].
pub fn proxy_secret_key(id: &str) -> String {
    format!("proxy:{id}")
}

/// Longest user name or password: the SOCKS5 sub-negotiation (RFC 1929) has one length byte,
/// and the kernel sends no credentials at all past it.
const MAX_CREDENTIAL: usize = 255;

/// Checks a proxy for `--proxy-server` and returns it with the host normalised (lowercase
/// ASCII domain, canonical IPv4, IPv6 without brackets) and empty credentials dropped.
///
/// Credentials go inline (`scheme://user:pass@host:port`, the kernel reads them
/// literally, no percent-decoding), so they are limited to what that value can carry: printable
/// ASCII (the kernel reads the switch as ASCII and drops a non-ASCII value, which would mean no
/// proxy at all), no whitespace, none of the rule separators `;` `,` `=`, no `:` in the user
/// name (user and password split on the first one), at most 255 bytes each, and a password only
/// with a user name. Errors never repeat the password.
pub fn normalize_proxy(p: &ProxyConfig) -> Result<ProxyConfig> {
    if p.port == 0 {
        return Err(CoreError::InvalidInput("proxy port must be 1-65535".into()));
    }
    let host = normalize_proxy_host(&p.host).ok_or_else(|| CoreError::InvalidInput("invalid proxy host".into()))?;
    let username = p.username.as_deref().map(str::trim).filter(|u| !u.is_empty()).map(str::to_string);
    let password = p.password.clone().filter(|pw| !pw.is_empty());
    if let Some(u) = &username {
        if !credential_ok(u) || u.contains(':') {
            return Err(CoreError::InvalidInput(
                "the proxy user name can have at most 255 letters, digits and symbols, without spaces or : ; , =".into(),
            ));
        }
    }
    if let Some(pw) = &password {
        if username.is_none() {
            return Err(CoreError::InvalidInput("enter the proxy user name that goes with the password".into()));
        }
        if !credential_ok(pw) {
            return Err(CoreError::InvalidInput(
                "the proxy password can have at most 255 letters, digits and symbols, without spaces or ; , =".into(),
            ));
        }
    }
    Ok(ProxyConfig { scheme: p.scheme, host, port: p.port, username, password })
}

fn credential_ok(s: &str) -> bool {
    s.len() <= MAX_CREDENTIAL && s.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b';' | b',' | b'='))
}

/// The `--proxy-server` value: `scheme://[user[:password]@]host:port`.
pub fn inline_server(p: &ProxyConfig) -> String {
    let plain = p.server();
    let Some(user) = p.username.as_deref() else { return plain };
    let auth = match p.password.as_deref() {
        Some(pw) => format!("{user}:{pw}"),
        None => user.to_string(),
    };
    let scheme = p.scheme.as_str();
    format!("{scheme}://{auth}@{}", &plain[scheme.len() + 3..])
}

/// A domain, an IPv4 address or an IPv6 address (with or without one pair of brackets).
/// Anything else is refused: percent-encoding, ports, paths, user info, list separators.
fn normalize_proxy_host(raw: &str) -> Option<String> {
    let h = raw.trim();
    if h.is_empty() || h.len() > 253 {
        return None;
    }
    let inner = h.strip_prefix('[').and_then(|x| x.strip_suffix(']')).unwrap_or(h);
    if inner.contains(':') {
        return inner.parse::<std::net::Ipv6Addr>().ok().map(|a| a.to_string());
    }
    if h.chars().any(|c| matches!(c, '%' | '[' | ']') || c.is_whitespace() || c.is_control()) {
        return None;
    }
    match url::Host::parse(h).ok()? {
        url::Host::Ipv4(a) => Some(a.to_string()),
        url::Host::Ipv6(a) => Some(a.to_string()),
        url::Host::Domain(d) => {
            let ok = !d.is_empty()
                && d.split('.').all(|l| !l.is_empty() && l.len() <= 63)
                && d.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_');
            ok.then_some(d)
        }
    }
}

/// Start pages must be http or https.
pub fn validate_start_url(u: &str) -> Result<String> {
    let parsed = url::Url::parse(u.trim()).map_err(|e| CoreError::InvalidInput(format!("invalid start URL {u:?}: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(CoreError::InvalidInput(format!("start URL must be http or https: {u}")));
    }
    Ok(parsed.to_string())
}

/// A checked init: name, proxy, start page, groups.
type CheckedInit = (String, Option<ProxyConfig>, Option<String>, Vec<String>);

/// The name, proxy, start page and groups of a new profile, checked and normalized.
fn checked_init(init: &ProfileInit) -> Result<CheckedInit> {
    let name = valid_name(&init.name)?;
    let proxy = init.proxy.as_ref().map(normalize_proxy).transpose()?;
    let start_url = match init.start_url.as_deref().filter(|u| !u.trim().is_empty()) {
        Some(u) => Some(validate_start_url(u)?),
        None => None,
    };
    let groups = normalize_groups(&init.groups)?;
    Ok((name, proxy, start_url, groups))
}

/// Total size of the regular files under `dir` (symlinks are not followed). Blocking.
pub fn dir_size(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                stack.push(e.path());
            } else if ft.is_file() {
                total += e.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    total
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Lowercase ASCII letters and digits joined by '-', at most 40 chars; "identity" when nothing is left.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(c.to_ascii_lowercase());
        } else {
            dash = true;
        }
    }
    out.truncate(MAX_SLUG);
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() {
        "identity".into()
    } else {
        out
    }
}

fn valid_name(name: &str) -> Result<String> {
    let n = name.trim();
    if n.is_empty() || n.chars().count() > MAX_NAME || n.chars().any(char::is_control) {
        return Err(CoreError::InvalidName(name.to_string()));
    }
    Ok(n.to_string())
}

/// Trims each group name, drops empty ones and repeats (case-insensitive, the first spelling
/// wins) and checks length, control characters and count.
pub fn normalize_groups(groups: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for g in groups {
        let g = g.trim();
        if g.is_empty() {
            continue;
        }
        if g.chars().count() > MAX_GROUP || g.chars().any(char::is_control) {
            return Err(CoreError::InvalidInput(format!("group names are 1-{MAX_GROUP} characters without line breaks: {g:?}")));
        }
        if !out.iter().any(|o| o.to_lowercase() == g.to_lowercase()) {
            out.push(g.to_string());
        }
    }
    if out.len() > MAX_GROUPS {
        return Err(CoreError::InvalidInput(format!("a profile can be in at most {MAX_GROUPS} groups")));
    }
    Ok(out)
}

/// Every group used by these identities, once each (case-insensitive), sorted by name.
pub fn all_groups(identities: &[IdentityInfo]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for g in identities.iter().flat_map(|i| i.groups.iter()) {
        if !out.iter().any(|o| o.to_lowercase() == g.to_lowercase()) {
            out.push(g.clone());
        }
    }
    out.sort_by_key(|g| g.to_lowercase());
    out
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_SLUG + 8 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[derive(Clone)]
pub struct Profiles {
    root: PathBuf,
}

impl Profiles {
    pub fn new(root: PathBuf) -> Self {
        Profiles { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn dir(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }

    pub fn user_data_dir(&self, id: &str) -> PathBuf {
        self.dir(id).join("user-data")
    }

    pub fn persona_path(&self, id: &str) -> PathBuf {
        self.dir(id).join("persona.json")
    }

    pub fn fp_config_path(&self, id: &str) -> PathBuf {
        self.dir(id).join("fp-config.json")
    }

    /// The profile's passkeys. The engine creates the file with the first one.
    pub fn passkeys_path(&self, id: &str) -> PathBuf {
        self.dir(id).join(crate::engine::import::PASSKEYS_ENTRY)
    }

    /// The last known exit (see `engine::geo::CachedExit`).
    pub fn exit_cache_path(&self, id: &str) -> PathBuf {
        self.dir(id).join("exit-geo.json")
    }

    /// The profile's persona; one made by name only (an agent's) and not opened yet gets this
    /// computer's here.
    pub fn persona_or_host(&self, id: &str, chrome_major: u32) -> Result<StoredPersona> {
        let path = self.persona_path(id);
        if let Some(p) = StoredPersona::read(&path)? {
            return Ok(p);
        }
        let p = StoredPersona::V2(Box::new(host_persona(HostOs::current(), chrome_major)));
        p.write(&path)?;
        Ok(p)
    }

    fn read_meta(&self, id: &str) -> Result<Meta> {
        if !valid_id(id) {
            return Err(CoreError::UnknownIdentity(id.to_string()));
        }
        let path = self.dir(id).join(META);
        let text = std::fs::read_to_string(&path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => CoreError::UnknownIdentity(id.to_string()),
            _ => CoreError::Io(e),
        })?;
        Ok(serde_json::from_str(&text)?)
    }

    /// Writes identity.json through a temp file of its own (unique per call), then renames it
    /// over the old one, so a reader sees the old file or the new one, never a partial one.
    fn write_meta(&self, id: &str, meta: &Meta) -> Result<()> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let path = self.dir(id).join(META);
        let tmp = self.dir(id).join(format!("{META}.{}-{}.tmp", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
        let written = std::fs::write(&tmp, serde_json::to_vec_pretty(meta)?).and_then(|_| std::fs::rename(&tmp, &path));
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        Ok(written?)
    }

    /// Read-modify-write of one identity's identity.json. Changes to the same identity run one
    /// at a time (across every `Profiles` in this process), so none is lost to a concurrent one.
    fn update<T>(&self, id: &str, f: impl FnOnce(&mut Meta) -> Result<T>) -> Result<T> {
        type Locks = std::sync::Mutex<std::collections::HashMap<PathBuf, std::sync::Arc<std::sync::Mutex<()>>>>;
        static LOCKS: std::sync::OnceLock<Locks> = std::sync::OnceLock::new();
        let lock = LOCKS
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(self.dir(id))
            .or_default()
            .clone();
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = self.read_meta(id)?;
        let out = f(&mut m)?;
        self.write_meta(id, &m)?;
        Ok(out)
    }

    fn info(id: &str, m: Meta) -> IdentityInfo {
        IdentityInfo { id: id.to_string(), name: m.name, created_at: m.created_at, last_used_at: m.last_used_at, groups: m.groups }
    }

    pub fn get(&self, id: &str) -> Result<IdentityInfo> {
        Ok(Self::info(id, self.read_meta(id)?))
    }

    /// All identities, oldest first. Directories without identity.json are skipped.
    pub fn list(&self) -> Result<Vec<IdentityInfo>> {
        let rd = match std::fs::read_dir(&self.root) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e.into()),
        };
        let mut out = Vec::new();
        for entry in rd.flatten() {
            let Some(id) = entry.file_name().to_str().map(str::to_string) else { continue };
            if let Ok(m) = self.read_meta(&id) {
                out.push(Self::info(&id, m));
            }
        }
        out.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    /// A profile with default settings (see [`ProfileInit::named`]).
    pub fn create(&self, name: &str) -> Result<IdentityInfo> {
        let meta = Meta { name: valid_name(name)?, created_at: now_ms(), last_used_at: None, proxy: None, start_url: None, groups: vec![], device: Device::Host };
        let id = self.reserve_dir(&meta.name)?;
        self.finish_create(&id, meta)
    }

    /// A profile with its settings, in one step. Everything is checked first (name, proxy and
    /// its credentials, start page, groups); when anything is refused nothing is created. The
    /// password goes to `secrets` before identity.json is written, so the profile never shows
    /// up without it; if the secret store fails, the new directory is removed again.
    pub fn create_with(&self, init: ProfileInit, secrets: &dyn SecretStore) -> Result<IdentityInfo> {
        self.create_with_persona(init, secrets, None)
    }

    /// Checks every setting of a new profile without writing anything.
    pub fn validate_init(&self, init: &ProfileInit) -> Result<()> {
        checked_init(init).map(|_| ())
    }

    /// Like [`Profiles::create_with`], with the profile's persona.json written before it
    /// appears (a profile is never listed without the fingerprint it was made with).
    pub fn create_with_persona(&self, init: ProfileInit, secrets: &dyn SecretStore, persona: Option<&StoredPersona>) -> Result<IdentityInfo> {
        let (name, proxy, start_url, groups) = checked_init(&init)?;

        let id = self.reserve_dir(&name)?;
        if let Some(p) = persona {
            if let Err(e) = p.write(&self.persona_path(&id)) {
                let _ = std::fs::remove_dir_all(self.dir(&id));
                return Err(e);
            }
        }
        let key = proxy_secret_key(&id);
        // A user name without a password must not pick up one left behind under this id.
        let stored = match proxy.as_ref() {
            Some(ProxyConfig { username: Some(_), password: Some(pw), .. }) => secrets.set(&key, pw),
            Some(ProxyConfig { username: Some(_), password: None, .. }) => secrets.delete(&key),
            _ => Ok(()),
        };
        if let Err(e) = stored {
            let _ = std::fs::remove_dir_all(self.dir(&id));
            return Err(e);
        }
        let proxy = proxy.map(|n| StoredProxy { scheme: n.scheme, host: n.host, port: n.port, username: n.username });
        let wrote_secret = proxy.as_ref().is_some_and(|p| p.username.is_some());
        let meta = Meta { name, created_at: now_ms(), last_used_at: None, proxy, start_url, groups, device: init.device };
        self.finish_create(&id, meta).inspect_err(|_| {
            if wrote_secret {
                let _ = secrets.delete(&key);
            }
        })
    }

    /// Like [`Profiles::create_with_persona`] for an import: after persona.json is written,
    /// `fill` puts the profile's files (browser data) into its directory, then the proxy password
    /// is stored and identity.json written. When any step fails the directory and the stored
    /// password are removed again, so a refused file leaves nothing behind.
    pub fn create_imported(
        &self,
        init: ProfileInit,
        secrets: &dyn SecretStore,
        persona: &StoredPersona,
        fill: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<IdentityInfo> {
        let (name, proxy, start_url, groups) = checked_init(&init)?;
        let id = self.reserve_dir(&name)?;
        let dir = self.dir(&id);
        if let Err(e) = persona.write(&self.persona_path(&id)).and_then(|_| fill(&dir)) {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
        let key = proxy_secret_key(&id);
        let stored = match proxy.as_ref() {
            Some(ProxyConfig { username: Some(_), password: Some(pw), .. }) => secrets.set(&key, pw),
            Some(ProxyConfig { username: Some(_), password: None, .. }) => secrets.delete(&key),
            _ => Ok(()),
        };
        if let Err(e) = stored {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
        let proxy = proxy.map(|n| StoredProxy { scheme: n.scheme, host: n.host, port: n.port, username: n.username });
        let wrote_secret = proxy.as_ref().is_some_and(|p| p.username.is_some());
        let meta = Meta { name, created_at: now_ms(), last_used_at: None, proxy, start_url, groups, device: init.device };
        self.finish_create(&id, meta).inspect_err(|_| {
            if wrote_secret {
                let _ = secrets.delete(&key);
            }
        })
    }

    /// Replaces an existing profile's name, groups, proxy, start page, fingerprint, browser data
    /// and passkeys with an imported one's. Everything is unpacked aside first, so a damaged file
    /// changes nothing. The caller makes sure the profile is not running. Blocking.
    pub fn replace_with(
        &self,
        id: &str,
        init: ProfileInit,
        secrets: &dyn SecretStore,
        persona: &StoredPersona,
        fill: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<()> {
        self.read_meta(id)?;
        let (name, proxy, start_url, groups) = checked_init(&init)?;
        // The name makes `sweep_clear_leftovers` remove it after a crash.
        let aside = self.dir(id).join(format!("user-data.clearing-incoming-{}", now_ms()));
        let swapped = std::fs::create_dir(&aside)
            .map_err(CoreError::from)
            .and_then(|_| fill(&aside))
            .and_then(|_| self.swap_in(id, &aside, persona));
        let _ = std::fs::remove_dir_all(&aside);
        swapped?;
        self.set_proxy(id, proxy, secrets)?;
        self.update(id, |m| {
            m.name = name;
            m.start_url = start_url;
            m.groups = groups;
            m.device = init.device;
            Ok(())
        })
    }

    /// Puts the browser data and passkeys unpacked in `new` in place, then the persona. When a
    /// step fails, what was there before is put back.
    fn swap_in(&self, id: &str, new: &Path, persona: &StoredPersona) -> Result<()> {
        let parts = [("user-data", self.user_data_dir(id)), (crate::engine::import::PASSKEYS_ENTRY, self.passkeys_path(id))];
        let old = new.join("replaced");
        std::fs::create_dir(&old)?;
        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut step = |from: PathBuf, to: PathBuf| -> std::io::Result<()> {
            if from.exists() {
                std::fs::rename(&from, &to)?;
                moved.push((from, to));
            }
            Ok(())
        };
        let mut swap = || -> std::io::Result<()> {
            for (name, live) in &parts {
                step(live.clone(), old.join(name))?;
                step(new.join(name), live.clone())?;
            }
            Ok(())
        };
        let r = swap().map_err(CoreError::from).and_then(|_| persona.write(&self.persona_path(id)));
        if r.is_err() {
            for (from, to) in moved.iter().rev() {
                let _ = std::fs::rename(to, from);
            }
        }
        r
    }

    /// Makes an empty directory with a fresh id from the name ("work", "work-2", ...).
    fn reserve_dir(&self, name: &str) -> Result<String> {
        std::fs::create_dir_all(&self.root)?;
        let base = slugify(name);
        let mut n = 1;
        loop {
            let id = if n == 1 { base.clone() } else { format!("{base}-{n}") };
            match std::fs::create_dir(self.dir(&id)) {
                Ok(()) => return Ok(id),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Writes identity.json into a reserved directory; removes the directory when that fails.
    fn finish_create(&self, id: &str, meta: Meta) -> Result<IdentityInfo> {
        if let Err(e) = self.write_meta(id, &meta) {
            let _ = std::fs::remove_dir_all(self.dir(id));
            return Err(e);
        }
        Ok(Self::info(id, meta))
    }

    /// The device the profile presents to sites.
    pub fn device(&self, id: &str) -> Result<Device> {
        Ok(self.read_meta(id)?.device)
    }

    /// The MCP lookup: an identity by exact name, else by id, else a new one with that name.
    /// Names come first because agents use the names people gave; ids are slugs and can equal
    /// another identity's name ("Alice" has id "alice", which may also be a name).
    pub fn resolve_or_create(&self, name_or_id: &str) -> Result<IdentityInfo> {
        let wanted = name_or_id.trim();
        if let Some(i) = self.list()?.into_iter().find(|i| i.name == wanted) {
            return Ok(i);
        }
        if let Ok(i) = self.get(name_or_id) {
            return Ok(i);
        }
        self.create(name_or_id)
    }

    pub fn rename(&self, id: &str, name: &str) -> Result<()> {
        let name = valid_name(name)?;
        self.update(id, |m| {
            m.name = name;
            Ok(())
        })
    }

    /// Replaces the identity's groups; returns them as stored (see [`normalize_groups`]).
    pub fn set_groups(&self, id: &str, groups: &[String]) -> Result<Vec<String>> {
        let groups = normalize_groups(groups)?;
        self.update(id, |m| {
            m.groups = groups;
            Ok(m.groups.clone())
        })
    }

    pub fn touch(&self, id: &str) -> Result<()> {
        self.update(id, |m| {
            m.last_used_at = Some(now_ms());
            Ok(())
        })
    }

    /// Proxy (user name, never the password) and start URL.
    pub fn settings(&self, id: &str) -> Result<(Option<ProxyConfig>, Option<String>)> {
        let m = self.read_meta(id)?;
        let proxy = m.proxy.map(|p| ProxyConfig { scheme: p.scheme, host: p.host, port: p.port, username: p.username, password: None });
        Ok((proxy, m.start_url))
    }

    /// The `--proxy-server` value for a launch, credentials inline (the password from
    /// `secrets`). A stored proxy that no longer passes the checks (identity.json edited by
    /// hand) is an error: the browser never starts without its proxy. A user name whose
    /// password is missing from the store goes without one (the proxy then refuses it).
    pub fn launch_proxy(&self, id: &str, secrets: &dyn SecretStore) -> Result<Option<String>> {
        Ok(self.launch_proxy_config(id, secrets)?.as_ref().map(inline_server))
    }

    /// The proxy a launch uses, checked, with its password from `secrets`.
    pub fn launch_proxy_config(&self, id: &str, secrets: &dyn SecretStore) -> Result<Option<ProxyConfig>> {
        let Some(mut p) = self.settings(id)?.0 else { return Ok(None) };
        if p.username.is_some() {
            p.password = secrets.get(&proxy_secret_key(id))?;
        }
        Ok(Some(normalize_proxy(&p)?))
    }

    /// Saves the proxy: the user name in identity.json, the password in `secrets` (a proxy
    /// without one, or no proxy, deletes the saved one). Nothing changes when it is refused.
    pub fn set_proxy(&self, id: &str, proxy: Option<ProxyConfig>, secrets: &dyn SecretStore) -> Result<()> {
        let proxy = proxy.as_ref().map(normalize_proxy).transpose()?;
        self.update(id, |m| {
            let key = proxy_secret_key(id);
            match proxy.as_ref().and_then(|p| p.password.as_deref()) {
                Some(pw) => secrets.set(&key, pw)?,
                None => secrets.delete(&key)?,
            }
            m.proxy = proxy.map(|n| StoredProxy { scheme: n.scheme, host: n.host, port: n.port, username: n.username });
            Ok(())
        })
    }

    pub fn set_start_url(&self, id: &str, url: Option<String>) -> Result<()> {
        self.update(id, |m| {
            m.start_url = match url.filter(|u| !u.trim().is_empty()) {
                Some(u) => Some(validate_start_url(&u)?),
                None => None,
            };
            Ok(())
        })
    }

    /// Empties the browser data (cookies, storage, history, cache) and keeps identity.json,
    /// persona.json and the rest of the identity. The data directory is first renamed aside, so
    /// a crash leaves either the old data or none; either way the identity opens. Leftovers of
    /// an interrupted clear are removed here too. Blocking; the caller makes sure the identity
    /// is not running.
    pub fn clear_user_data(&self, id: &str) -> Result<()> {
        self.read_meta(id)?;
        let dir = self.dir(id);
        let data = self.user_data_dir(id);
        if data.exists() {
            let aside = dir.join(format!("user-data.clearing-{}", now_ms()));
            std::fs::rename(&data, &aside)?;
        }
        self.sweep_clear_leftovers(id)
    }

    /// Removes `user-data.clearing-*` directories left by an interrupted clear. Tries every one;
    /// the first failure is returned. Blocking.
    pub fn sweep_clear_leftovers(&self, id: &str) -> Result<()> {
        let dir = self.dir(id);
        let Ok(rd) = std::fs::read_dir(&dir) else { return Ok(()) };
        let mut first = None;
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().starts_with("user-data.clearing-") {
                match std::fs::remove_dir_all(e.path()) {
                    Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                        first.get_or_insert(err);
                    }
                    _ => {}
                }
            }
        }
        first.map_or(Ok(()), |e| Err(e.into()))
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        self.read_meta(id)?;
        std::fs::remove_dir_all(self.dir(id))?;
        Ok(())
    }
}
