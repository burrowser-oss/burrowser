//! Profile files (`.fpprofile`): the pure half of an import. Reads the archive's manifest.json
//! and maps it to Burrowser settings and a version 2 persona. Unpacking the archive and creating
//! the profile happen elsewhere; `parse_manifest` never touches disk and never keeps a proxy password.
//! `read_profile_file` and `unpack_profile_data` read and extract the archive.
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::engine::persona_v2::{
    generate_persona, normalize_kernel_version, with_kernel_version, CapturedFacts, DesktopOs, DeviceType, Hardware, PersonaInit,
    PersonaV2, ThreadEntropy,
};
use crate::engine::persona::StoredPersona;
use crate::engine::profiles::{normalize_groups, normalize_proxy, validate_start_url, MAX_NAME};
use crate::error::{CoreError, Result};
use crate::types::{Device, ProfileInit, ProxyConfig, ProxyScheme};

pub const FORMAT_ID: &str = "fp-launcher-profile";
pub const MANIFEST_ENTRY: &str = "manifest.json";
pub const PASSKEYS_ENTRY: &str = "passkeys.json";
/// Burrowser's own section of the manifest (see `engine::export`).
pub(crate) const BURROWSER_SECTION: &str = "burrowser";
/// Newest manifest version this code reads.
const MAX_VERSION: u64 = 2;
const DEFAULT_NAME: &str = "Imported profile";
/// Most bytes an import may unpack.
pub const MAX_UNPACKED: u64 = 4 * 1024 * 1024 * 1024;
pub(crate) const USER_DATA_PREFIX: &str = "user-data/";

/// What a manifest turns into: the settings for a new profile, its fingerprint, and notes about
/// anything in the file that Burrowser has no setting for.
#[derive(Debug, Clone)]
pub struct ImportedProfile {
    pub init: ProfileInit,
    pub persona: PersonaV2,
    /// The exact persona, when Burrowser wrote the file. Takes the place of `persona`.
    pub exact: Option<StoredPersona>,
    pub warnings: Vec<String>,
}

impl ImportedProfile {
    /// The persona to store.
    pub fn stored_persona(&self) -> StoredPersona {
        self.exact.clone().unwrap_or_else(|| StoredPersona::V2(Box::new(self.persona.clone())))
    }
}

/// What Burrowser adds to a file it writes. Parts it cannot read are left out, and the shared
/// fields are used instead.
#[derive(Default)]
struct OwnSection {
    device: Option<Device>,
    start_url: Option<String>,
    persona: Option<StoredPersona>,
}

fn own_section(root: &Value) -> OwnSection {
    let Some(s) = root.get(BURROWSER_SECTION) else { return OwnSection::default() };
    OwnSection {
        device: s.get("device").and_then(|d| serde_json::from_value(d.clone()).ok()),
        start_url: s.get("start_url").and_then(Value::as_str).and_then(|u| validate_start_url(u).ok()),
        persona: s.get("persona").and_then(|p| StoredPersona::parse(&p.to_string(), Path::new(MANIFEST_ENTRY)).ok()),
    }
}

#[derive(Deserialize, Default)]
struct Manifest {
    #[serde(default)]
    profile: Option<RawProfile>,
}

#[derive(Deserialize, Default)]
struct RawProfile {
    name: Option<String>,
    proxy: Option<RawProxy>,
    kernel_version: Option<Value>,
    persona: Option<RawPersona>,
    api_log: Option<Value>,
    canvas_noise: Option<Value>,
    webauthn_capture: Option<Value>,
}

#[derive(Deserialize, Default)]
struct RawProxy {
    raw: Option<String>,
}

#[derive(Deserialize, Default)]
struct RawPersona {
    seed: Option<String>,
    canvas_seed: Option<String>,
    audio_seed: Option<String>,
    domrect_seed: Option<String>,
    chrome_major: Option<u32>,
    ua: Option<String>,
    hardware_concurrency: Option<f64>,
    device_memory: Option<f64>,
    screen_w: Option<f64>,
    screen_h: Option<f64>,
    device_pixel_ratio: Option<f64>,
    gpu_vendor: Option<String>,
    gpu_renderer: Option<String>,
    languages: Option<Vec<String>>,
    timezone: Option<String>,
    captured_webgl: Option<Map<String, Value>>,
    device_type: Option<String>,
    os: Option<String>,
    hardware: Option<String>,
    host_screen: Option<bool>,
    android_model: Option<String>,
    android_os_major: Option<u32>,
    captured: Option<RawCaptured>,
}

/// `captured` as the file writes it (snake_case keys).
#[derive(Deserialize, Default)]
struct RawCaptured {
    platform: Option<String>,
    vendor: Option<String>,
    max_touch_points: Option<f64>,
    color_depth: Option<f64>,
    avail_w: Option<f64>,
    avail_h: Option<f64>,
    prefers_color_scheme: Option<String>,
    connection_effective_type: Option<String>,
    connection_rtt: Option<f64>,
    connection_downlink: Option<f64>,
    connection_type: Option<String>,
    connection_downlink_max: Option<f64>,
    ua_platform: Option<String>,
    ua_platform_version: Option<String>,
    ua_architecture: Option<String>,
    ua_bitness: Option<String>,
    ua_model: Option<String>,
    ua_mobile: Option<bool>,
    audio_sample_rate: Option<f64>,
    audio_max_channel_count: Option<f64>,
    fonts: Option<Vec<String>>,
    webgl_extensions: Option<Vec<String>>,
}

impl From<RawCaptured> for CapturedFacts {
    fn from(c: RawCaptured) -> Self {
        CapturedFacts {
            platform: c.platform,
            vendor: c.vendor,
            max_touch_points: c.max_touch_points,
            color_depth: c.color_depth,
            avail_w: c.avail_w,
            avail_h: c.avail_h,
            prefers_color_scheme: c.prefers_color_scheme,
            connection_effective_type: c.connection_effective_type,
            connection_rtt: c.connection_rtt,
            connection_downlink: c.connection_downlink,
            connection_type: c.connection_type,
            connection_downlink_max: c.connection_downlink_max,
            ua_platform: c.ua_platform,
            ua_platform_version: c.ua_platform_version,
            ua_architecture: c.ua_architecture,
            ua_bitness: c.ua_bitness,
            ua_model: c.ua_model,
            ua_mobile: c.ua_mobile,
            audio_sample_rate: c.audio_sample_rate,
            audio_max_channel_count: c.audio_max_channel_count,
            fonts: c.fonts,
            webgl_extensions: c.webgl_extensions,
        }
    }
}

fn bad(msg: impl Into<String>) -> CoreError {
    CoreError::InvalidInput(msg.into())
}

/// Parses manifest.json. `kernel_version` is the kernel this computer will launch: the persona's
/// Chrome major and user agent follow it.
pub fn parse_manifest(bytes: &[u8], kernel_version: &str) -> Result<ImportedProfile> {
    let text = std::str::from_utf8(bytes).map_err(|_| not_json())?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let root: Value = serde_json::from_str(text).map_err(|_| not_json())?;

    let format = root.get("format").and_then(Value::as_str);
    if format != Some(FORMAT_ID) {
        return Err(bad(format!("unsupported profile file format: {}", format.unwrap_or("unknown"))));
    }
    let version = root.get("version").and_then(Value::as_u64).unwrap_or(1);
    if version > MAX_VERSION {
        return Err(bad(format!("this profile file was made by a newer app (format v{version}); update Burrowser to import it")));
    }

    let manifest: Manifest = serde_json::from_value(root.clone()).map_err(|_| bad("this profile file has an unexpected layout"))?;
    let profile = manifest.profile.unwrap_or_default();
    let raw = profile.persona.ok_or_else(no_fingerprint)?;
    if [&raw.seed, &raw.canvas_seed, &raw.audio_seed, &raw.domrect_seed].iter().all(|s| s.as_deref().is_none_or(str::is_empty)) {
        return Err(no_fingerprint());
    }

    let mut warnings = Vec::new();
    if raw.host_screen == Some(true) {
        warnings.push("the profile followed the screen of the computer it was made on; Burrowser keeps the stored screen size".to_string());
    }
    if profile.api_log.as_ref().and_then(Value::as_str).is_some_and(|m| m != "off") {
        warnings.push("API logging is not imported; Burrowser has no such setting".to_string());
    }
    if profile.canvas_noise.is_some() {
        warnings.push("the canvas noise setting is not imported; Burrowser has no such setting".to_string());
    }
    if profile.webauthn_capture.as_ref().and_then(Value::as_bool) == Some(false) {
        warnings.push("the profile did not keep passkeys; Burrowser keeps new passkeys in the profile".to_string());
    }
    if profile.kernel_version.is_some() {
        warnings.push("the kernel version of the profile file is ignored; this computer's kernel is used".to_string());
    }

    let device = if raw.device_type.as_deref() == Some("android") {
        Device::Android
    } else if raw.os.as_deref() == Some("macos") {
        Device::Mac
    } else {
        Device::Windows
    };
    let persona = persona_from(raw, device, kernel_version)?;

    let proxy = match profile.proxy.and_then(|p| p.raw) {
        Some(r) => parse_proxy_url(&r)?,
        None => None,
    };
    let name: String = profile.name.unwrap_or_default().chars().filter(|c| !c.is_control()).collect();
    let name = name.trim();
    let name = if name.is_empty() { DEFAULT_NAME.to_string() } else { name.chars().take(MAX_NAME).collect::<String>() };
    let groups = groups_from(&root, &mut warnings);

    let own = own_section(&root);
    let device = own.device.unwrap_or(device);
    Ok(ImportedProfile { init: ProfileInit { name, device, proxy, start_url: own.start_url, groups }, persona, exact: own.persona, warnings })
}

fn not_json() -> CoreError {
    bad("this is not a profile file: manifest.json is not valid JSON")
}

fn no_fingerprint() -> CoreError {
    bad("this profile file has no fingerprint")
}

/// A generated base for the device, overwritten by every value the file has (SDK
/// `launcherPersonaToPersona`), then moved to this computer's kernel.
fn persona_from(raw: RawPersona, device: Device, kernel_version: &str) -> Result<PersonaV2> {
    let kernel = normalize_kernel_version(kernel_version);
    let major = kernel
        .parse::<u32>()
        .ok()
        .filter(|m| *m != 0)
        .or(raw.chrome_major.filter(|m| *m != 0))
        .ok_or_else(|| bad("the kernel version has no Chrome major"))?;
    let init = match device {
        Device::Android => PersonaInit { device_type: Some(DeviceType::Android), ..Default::default() },
        Device::Mac => PersonaInit { os: Some(DesktopOs::Macos), ..Default::default() },
        _ => PersonaInit::default(),
    };
    let mut p = generate_persona(major, kernel_version, init, &mut ThreadEntropy);

    let keep = |v: Option<String>, to: &mut String| {
        if let Some(v) = v.filter(|v| !v.is_empty()) {
            *to = v;
        }
    };
    keep(raw.seed, &mut p.seed);
    keep(raw.canvas_seed, &mut p.canvas_seed);
    keep(raw.audio_seed, &mut p.audio_seed);
    keep(raw.domrect_seed, &mut p.domrect_seed);
    keep(raw.ua, &mut p.ua);
    keep(raw.gpu_vendor, &mut p.gpu_vendor);
    keep(raw.gpu_renderer, &mut p.gpu_renderer);
    keep(raw.timezone, &mut p.timezone);
    if let Some(v) = raw.hardware_concurrency {
        p.hardware_concurrency = v;
    }
    if let Some(v) = raw.device_memory {
        p.device_memory = v;
    }
    if let Some(v) = raw.screen_w {
        p.screen_w = v;
    }
    if let Some(v) = raw.screen_h {
        p.screen_h = v;
    }
    if let Some(v) = raw.device_pixel_ratio {
        p.device_pixel_ratio = v;
    }
    if let Some(l) = raw.languages.filter(|l| !l.is_empty()) {
        p.languages = l;
        p.languages_pending = None;
    }
    // The generated base carries a built-in device's captured values; the file's own (or
    // none) replace them, and the file format never carries WebGPU.
    p.captured_webgl = raw.captured_webgl;
    p.captured_webgpu = None;
    match raw.hardware.as_deref() {
        Some("host") => p.hardware = Some(Hardware::Host),
        Some("generated") => p.hardware = Some(Hardware::Generated),
        _ => {}
    }
    p.android_model = raw.android_model;
    p.android_os_major = raw.android_os_major;
    p.captured = raw.captured.map(Into::into);
    with_kernel_version(&p, kernel_version).ok_or_else(|| bad("the kernel version has no Chrome major"))
}

/// The exporting app's group first, then its tags; what `normalize_groups` would refuse is
/// dropped one by one with a warning.
fn groups_from(root: &Value, warnings: &mut Vec<String>) -> Vec<String> {
    // The exporting app's own extras section, whatever it is named: the first other top-level
    // object that carries a group string or a tags array.
    let extra = root.as_object().and_then(|o| {
        o.iter()
            .filter(|(k, _)| !matches!(k.as_str(), "format" | "version" | "profile"))
            .map(|(_, v)| v)
            .find(|v| v.is_object() && (v.get("group").is_some_and(Value::is_string) || v.get("tags").is_some_and(Value::is_array)))
    });
    let mut candidates: Vec<String> = Vec::new();
    if let Some(g) = extra.and_then(|e| e.get("group")).and_then(Value::as_str) {
        candidates.push(g.to_string());
    }
    if let Some(tags) = extra.and_then(|e| e.get("tags")).and_then(Value::as_array) {
        candidates.extend(tags.iter().filter_map(Value::as_str).map(str::to_string));
    }
    let mut kept: Vec<String> = Vec::new();
    for c in candidates {
        let mut trial = kept.clone();
        trial.push(c.clone());
        match normalize_groups(&trial) {
            Ok(n) => kept = n,
            Err(e) => warnings.push(format!("group {c:?} was not imported: {e}")),
        }
    }
    kept
}

/// A proxy URL as the profile file writes it. `None` for an empty string. The credentials are
/// percent-decoded; the result is returned to the caller, never stored here.
pub fn parse_proxy_url(raw: &str) -> Result<Option<ProxyConfig>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let url = url::Url::parse(raw).map_err(|_| bad("this profile's proxy is not a valid address; the profile was not imported"))?;
    let scheme = match url.scheme() {
        "http" => ProxyScheme::Http,
        "https" => ProxyScheme::Https,
        "socks5" | "socks5h" => ProxyScheme::Socks5,
        other => return Err(bad(format!("this profile's proxy ({other}) is not supported; the profile was not imported"))),
    };
    let host = url.host_str().ok_or_else(|| bad("this profile's proxy has no host; the profile was not imported"))?.to_string();
    let port = url.port_or_known_default().ok_or_else(|| bad("this profile's proxy has no port; the profile was not imported"))?;
    let username = Some(percent_decode(url.username())?).filter(|u| !u.is_empty());
    let password = url.password().map(percent_decode).transpose()?;
    normalize_proxy(&ProxyConfig { scheme, host, port, username, password }).map(Some)
}

fn percent_decode(s: &str) -> Result<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok());
            match hex {
                Some(v) => {
                    out.push(v);
                    i += 3;
                    continue;
                }
                None => return Err(bad("this profile's proxy credentials are not valid; the profile was not imported")),
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).map_err(|_| bad("this profile's proxy credentials are not valid; the profile was not imported"))
}

fn not_a_profile() -> CoreError {
    bad("this is not a profile file")
}

fn open_archive(path: &Path) -> Result<zip::ZipArchive<std::fs::File>> {
    let file = std::fs::File::open(path)?;
    zip::ZipArchive::new(file).map_err(|_| not_a_profile())
}

fn read_manifest(archive: &mut zip::ZipArchive<std::fs::File>, kernel_version: &str) -> Result<ImportedProfile> {
    let mut bytes = Vec::new();
    {
        let mut entry = archive.by_name(MANIFEST_ENTRY).map_err(|_| not_a_profile())?;
        // A manifest is small; refuse a huge one instead of reading it all.
        entry.by_ref().take(16 * 1024 * 1024 + 1).read_to_end(&mut bytes).map_err(|_| not_a_profile())?;
    }
    if bytes.len() > 16 * 1024 * 1024 {
        return Err(bad("this profile file has an unexpected layout"));
    }
    parse_manifest(&bytes, kernel_version)
}

/// Opens a profile file and parses its manifest. Nothing is extracted.
pub fn read_profile_file(path: &Path, kernel_version: &str) -> Result<ImportedProfile> {
    read_manifest(&mut open_archive(path)?, kernel_version)
}

/// Opens a profile file: the archive (for [`unpack_profile_data`]) and its parsed manifest.
pub fn open_profile_file(path: &Path, kernel_version: &str) -> Result<(ImportedProfile, zip::ZipArchive<std::fs::File>)> {
    let mut archive = open_archive(path)?;
    let imported = read_manifest(&mut archive, kernel_version)?;
    Ok((imported, archive))
}

fn damaged() -> CoreError {
    bad("this profile file is damaged")
}

fn unsafe_path() -> CoreError {
    bad("this profile file is damaged (unsafe path inside)")
}

/// A relative path made only of normal components; `None` for anything that could leave the
/// directory it is joined to.
fn safe_relative(name: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in Path::new(name).components() {
        match c {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// Extracts `passkeys.json` and everything under `user-data/` into `profile_dir`; every other
/// entry is ignored. An entry whose path could leave `profile_dir` fails the whole import, as
/// does more than `max_bytes` of unpacked data.
pub fn unpack_profile_data(archive: &mut zip::ZipArchive<std::fs::File>, profile_dir: &Path, max_bytes: u64) -> Result<()> {
    let mut total: u64 = 0;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|_| damaged())?;
        let name = entry.name().replace('\\', "/");
        if name != PASSKEYS_ENTRY && !name.starts_with(USER_DATA_PREFIX) {
            continue;
        }
        if entry.enclosed_name().is_none() && !entry.name().contains('\\') {
            return Err(unsafe_path());
        }
        let rel = safe_relative(&name).ok_or_else(unsafe_path)?;
        let target = profile_dir.join(&rel);
        if !target.starts_with(profile_dir) {
            return Err(unsafe_path());
        }
        if entry.is_symlink() {
            continue;
        }
        if name.ends_with('/') || entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if total.saturating_add(entry.size()) > max_bytes {
            return Err(too_large());
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = std::fs::File::create(&target)?;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = entry.read(&mut buf).map_err(|_| damaged())?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > max_bytes {
                return Err(too_large());
            }
            out.write_all(&buf[..n])?;
        }
    }
    Ok(())
}

fn too_large() -> CoreError {
    bad("this profile file is too large to import")
}
