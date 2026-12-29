//! Personas. persona.json version 1 (this module's [`Persona`]) is the host-consistent persona
//! every profile had before devices could be chosen; it keeps producing exactly the fp-config
//! it always did, so a profile's fingerprint never changes unless the person asks for a new
//! one. Version 2 (`engine::persona_v2`) is the device-based persona new profiles get;
//! [`StoredPersona`] reads either and [`persona_for_device`] makes a version 2 one.
//!
//! Version 1: an identity looks like this very machine (same OS, screen, cores
//! and memory); what makes identities different from each other is a per-identity seed for the
//! kernel's seed-based noise (canvas, audio, DOMRect). Time zone and languages follow the
//! identity's exit (its proxy, or this computer's connection; see `engine::geo`), and this
//! computer's settings when the exit is not known; the WebRTC address follows a proxy's exit.
//! Only keys documented by the kernel (its fp-config example) are written, plus
//! `webrtc.publicIp` (read by the kernel in passthrough mode).
use std::path::Path;

use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::engine::devices::{DeviceError, DeviceOs, DeviceSources};
use crate::engine::persona_v2::{self, DesktopOs, DeviceType, Hardware, PersonaInit, PersonaV2, ThreadEntropy};
use crate::engine::profiles::now_ms;
use crate::error::{CoreError, Result};
use crate::types::{Device, DeviceOrigin, ExitGeo, GeoSource};

/// persona.json version 1; never changes after creation. Only read (and made by tests and
/// `generate`): new profiles get version 2.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Persona {
    pub version: u32,
    pub seed: String,
    pub canvas_seed: String,
    pub audio_seed: String,
    pub domrect_seed: String,
    pub created_at: i64,
}

fn hex16() -> String {
    format!("{:016x}", rand::rng().random::<u64>())
}

impl Persona {
    pub fn generate() -> Self {
        Persona {
            version: 1,
            seed: hex16(),
            canvas_seed: hex16(),
            audio_seed: hex16(),
            domrect_seed: hex16(),
            created_at: now_ms(),
        }
    }

    /// Loads the identity's persona, creating it on first use. A file that does not parse is
    /// reported as `CorruptPersona` and left alone: replacing it changes the identity's
    /// fingerprint, so only `regenerate` (an explicit user action) does that.
    pub fn load_or_create(path: &Path) -> Result<Persona> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|e| CoreError::CorruptPersona(format!("{}: {e}", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::regenerate(path),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes a new persona (new seeds) in place of any existing one.
    pub fn regenerate(path: &Path) -> Result<Persona> {
        let p = Persona::generate();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&p)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(p)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostOs {
    Mac,
    Windows,
    Linux,
}

impl HostOs {
    /// The system this Burrowser runs on.
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            HostOs::Mac
        } else if cfg!(windows) {
            HostOs::Windows
        } else {
            HostOs::Linux
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScreenFacts {
    pub width: u32,
    pub height: u32,
    pub avail_width: u32,
    pub avail_height: u32,
    pub device_pixel_ratio: f64,
}

/// What this machine really is. `None` means "unknown here": the key is left out and the
/// kernel reports the real value itself.
#[derive(Debug, Clone, PartialEq)]
pub struct HostFacts {
    pub os: HostOs,
    pub arch: String,
    pub cores: u32,
    pub memory_bytes: Option<u64>,
    pub screen: Option<ScreenFacts>,
    pub timezone: Option<String>,
    pub locale: Option<String>,
}

impl HostFacts {
    pub fn detect() -> Self {
        HostFacts {
            os: HostOs::current(),
            arch: std::env::consts::ARCH.to_string(),
            cores: std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(0),
            memory_bytes: host::memory_bytes(),
            screen: host::primary_screen(),
            timezone: iana_time_zone::get_timezone().ok().filter(|t| !t.is_empty()),
            locale: sys_locale::get_locale().and_then(|l| normalize_locale(&l)),
        }
    }
}

/// navigator.platform of a real Chrome on this OS.
pub fn navigator_platform(os: HostOs, arch: &str) -> String {
    match os {
        HostOs::Mac => "MacIntel".into(),
        HostOs::Windows => "Win32".into(),
        HostOs::Linux => format!("Linux {}", if arch == "aarch64" { "aarch64" } else { "x86_64" }),
    }
}

/// navigator.deviceMemory as the 158 kernel reports it (blink ApproximatedDeviceMemory):
/// the nearest power of two in MiB, ties rounding down, clamped to [2, 32] GiB on desktop.
pub fn device_memory_gb(bytes: u64) -> f64 {
    let mb = (bytes / (1024 * 1024)).max(1);
    let lower = 1u64 << (63 - mb.leading_zeros());
    let upper = lower << 1;
    let mb_pow2 = if mb - lower <= upper - mb { lower } else { upper };
    (mb_pow2 as f64 / 1024.0).clamp(2.0, 32.0)
}

/// OS locale ("zh-Hans-CN", "en_US.UTF-8") to a navigator.language value ("zh-CN", "en-US").
pub fn normalize_locale(raw: &str) -> Option<String> {
    let base = raw.split(['.', '@']).next()?.replace('_', "-");
    if base.is_empty() || base == "C" || base == "POSIX" {
        return None;
    }
    let mut parts = base.split('-').filter(|p| !p.is_empty());
    let lang = parts.next()?.to_ascii_lowercase();
    if !lang.chars().all(|c| c.is_ascii_alphabetic()) || !(2..=3).contains(&lang.len()) {
        return None;
    }
    let mut script = None;
    let mut region = None;
    for p in parts {
        if p.len() == 4 && script.is_none() && region.is_none() {
            script = Some(p.to_ascii_lowercase());
        } else if (p.len() == 2 && p.chars().all(|c| c.is_ascii_alphabetic()))
            || (p.len() == 3 && p.chars().all(|c| c.is_ascii_digit()))
        {
            region = Some(p.to_ascii_uppercase());
            break;
        }
    }
    if region.is_none() && lang == "zh" {
        region = match script.as_deref() {
            Some("hant") => Some("TW".into()),
            _ => Some("CN".into()),
        };
    }
    Some(match region {
        Some(r) => format!("{lang}-{r}"),
        None => lang,
    })
}

/// navigator.languages for a language: the tag and its base language, like Chrome's defaults.
pub fn languages_for(language: &str) -> Vec<String> {
    let base = language.split('-').next().unwrap_or(language).to_string();
    if base == language {
        vec![language.to_string()]
    } else {
        vec![language.to_string(), base]
    }
}

/// The fp-config written before every launch: persona seeds + current host facts, with the time
/// zone and languages of `exit` when it is known (field names as the SDK's personaToFpConfig
/// writes them: `timezone`, `navigator.language`/`languages`). Only when the exit is a proxy's
/// (`via_proxy`) is `webrtc` `{mode: "passthrough", publicIp}` written: the kernel then drops UDP
/// that would bypass the proxy and shows `publicIp` in WebRTC candidates. Without a proxy that
/// mode would turn all WebRTC UDP off (calls fail), and the kernel's default ("public": only the
/// public interface, mDNS for local addresses) already shows the real exit, so `webrtc` is left
/// out.
pub fn build_fp_config(p: &Persona, host: &HostFacts, label: &str, exit: Option<&ExitGeo>, via_proxy: bool) -> Value {
    let mut nav = Map::new();
    nav.insert("platform".into(), json!(navigator_platform(host.os, &host.arch)));
    let exit_languages = exit.map(|e| e.languages.as_slice()).filter(|l| !l.is_empty());
    let languages = match exit_languages {
        // A lone "pt-PT" gets its base language after it, as Chrome lists them.
        Some([one]) => Some(languages_for(one)),
        Some(list) => Some(list.to_vec()),
        None => host.locale.as_deref().map(languages_for),
    };
    if let Some(list) = languages {
        nav.insert("language".into(), json!(list[0]));
        nav.insert("languages".into(), json!(list));
    }
    if host.cores > 0 {
        nav.insert("hardwareConcurrency".into(), json!(host.cores));
    }
    if let Some(b) = host.memory_bytes {
        nav.insert("deviceMemory".into(), json!(device_memory_gb(b)));
    }

    let mut c = Map::new();
    c.insert("version".into(), json!(1));
    c.insert("seed".into(), json!(p.seed));
    c.insert("label".into(), json!(label));
    if let Some(tz) = exit.map(|e| &e.timezone).or(host.timezone.as_ref()) {
        c.insert("timezone".into(), json!(tz));
    }
    c.insert("navigator".into(), Value::Object(nav));
    if let Some(s) = &host.screen {
        c.insert(
            "screen".into(),
            json!({
                "width": s.width,
                "height": s.height,
                "availWidth": s.avail_width,
                "availHeight": s.avail_height,
                "devicePixelRatio": s.device_pixel_ratio,
            }),
        );
    }
    c.insert("canvas".into(), json!({ "seed": p.canvas_seed }));
    c.insert("audio".into(), json!({ "seed": p.audio_seed }));
    c.insert("domrect".into(), json!({ "seed": p.domrect_seed }));
    if let Some(e) = exit.filter(|_| via_proxy) {
        c.insert("webrtc".into(), json!({ "mode": "passthrough", "publicIp": e.ip }));
    }
    Value::Object(c)
}

#[cfg(target_os = "macos")]
mod host {
    use super::ScreenFacts;

    pub fn memory_bytes() -> Option<u64> {
        let mut v: u64 = 0;
        let mut len = std::mem::size_of::<u64>();
        let name = c"hw.memsize";
        // SAFETY: valid NUL-terminated name and an out buffer of the reported size.
        let rc = unsafe { libc::sysctlbyname(name.as_ptr(), (&mut v as *mut u64).cast(), &mut len, std::ptr::null_mut(), 0) };
        (rc == 0 && v > 0).then_some(v)
    }

    /// Primary display (the one with the menu bar) in points; avail = visibleFrame
    /// (menu bar and Dock excluded), which is what Chrome reports as screen.avail*.
    pub fn primary_screen() -> Option<ScreenFacts> {
        let js = r#"ObjC.import("AppKit"); const s = $.NSScreen.screens.objectAtIndex(0);
            const f = s.frame, v = s.visibleFrame;
            JSON.stringify({ w: f.size.width, h: f.size.height, aw: v.size.width, ah: v.size.height, dpr: s.backingScaleFactor })"#;
        let out = std::process::Command::new("/usr/bin/osascript").args(["-l", "JavaScript", "-e", js]).output().ok()?;
        if !out.status.success() {
            return None;
        }
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
        let n = |k: &str| v.get(k).and_then(serde_json::Value::as_f64);
        Some(ScreenFacts {
            width: n("w")?.round() as u32,
            height: n("h")?.round() as u32,
            avail_width: n("aw")?.round() as u32,
            avail_height: n("ah")?.round() as u32,
            device_pixel_ratio: n("dpr")?,
        })
        .filter(|s| s.width > 0 && s.height > 0)
    }
}

#[cfg(windows)]
mod host {
    use super::ScreenFacts;
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SystemParametersInfoW, SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA,
    };

    pub fn memory_bytes() -> Option<u64> {
        // SAFETY: MEMORYSTATUSEX is plain data; dwLength is set as the API requires.
        unsafe {
            let mut m: MEMORYSTATUSEX = std::mem::zeroed();
            m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            (GlobalMemoryStatusEx(&mut m) != 0).then_some(m.ullTotalPhys)
        }
    }

    /// Primary monitor and its work area, converted to DIPs like Chrome's screen.* values.
    /// Assumes a DPI-aware process (system or per-monitor), where these APIs return physical pixels.
    pub fn primary_screen() -> Option<ScreenFacts> {
        // SAFETY: plain Win32 queries with a valid out pointer.
        unsafe {
            let w = GetSystemMetrics(SM_CXSCREEN);
            let h = GetSystemMetrics(SM_CYSCREEN);
            let mut wa: RECT = std::mem::zeroed();
            if w <= 0 || h <= 0 || SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut wa as *mut RECT).cast(), 0) == 0 {
                return None;
            }
            let dpi = GetDpiForSystem();
            let scale = if dpi > 0 { f64::from(dpi) / 96.0 } else { 1.0 };
            let dip = |v: i32| (f64::from(v) / scale).round() as u32;
            Some(ScreenFacts {
                width: dip(w),
                height: dip(h),
                avail_width: dip(wa.right - wa.left),
                avail_height: dip(wa.bottom - wa.top),
                device_pixel_ratio: scale,
            })
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod host {
    use super::ScreenFacts;

    pub fn memory_bytes() -> Option<u64> {
        let text = std::fs::read_to_string("/proc/meminfo").ok()?;
        let line = text.lines().find(|l| l.starts_with("MemTotal:"))?;
        let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024)
    }

    /// Left to the kernel (X11/Wayland geometry differs per setup); the kernel reports the real screen.
    pub fn primary_screen() -> Option<ScreenFacts> {
        None
    }
}

/// The summary the identity page shows, from the fp-config a launch would use. The browser
/// version, the device label and note, where the time zone and language come from, and the
/// values the kernel takes from this computer are filled in by the caller.
pub fn persona_summary(cfg: &Value) -> crate::types::PersonaSummary {
    let nav = &cfg["navigator"];
    let android = nav.pointer("/uaData/platform").and_then(Value::as_str) == Some("Android") || cfg.pointer("/device/type").and_then(Value::as_str) == Some("android");
    let os = match nav["platform"].as_str().unwrap_or("") {
        _ if android => "Android",
        "MacIntel" => "macOS",
        "Win32" => "Windows",
        _ => "Linux",
    };
    let screen = match (cfg.pointer("/screen/width").and_then(|v| v.as_u64()), cfg.pointer("/screen/height").and_then(|v| v.as_u64())) {
        (Some(w), Some(h)) => Some(format!("{w}x{h}")),
        _ => None,
    };
    crate::types::PersonaSummary {
        os: os.into(),
        browser_version: None,
        screen,
        language: nav["language"].as_str().map(str::to_string),
        timezone: cfg["timezone"].as_str().map(str::to_string),
        hardware_concurrency: nav["hardwareConcurrency"].as_u64().unwrap_or(0) as u32,
        device_memory_gb: nav["deviceMemory"].as_f64(),
        geo_source: GeoSource::Computer,
        geo_place: None,
        device: String::new(),
        gpu: cfg.pointer("/webgl/unmaskedRenderer").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string),
        ua_major: nav["userAgent"].as_str().and_then(persona_v2::ua_major),
        device_note: None,
        device_id: Default::default(),
        device_origin: None,
    }
}

/// A profile's persona.json, either version.
#[derive(Debug, Clone, PartialEq)]
pub enum StoredPersona {
    V1(Persona),
    V2(Box<PersonaV2>),
}

impl StoredPersona {
    /// The persona.json text as either version. A file that does not parse, or a version this
    /// Burrowser does not know, is `CorruptPersona` (left alone: replacing it would change the
    /// profile's fingerprint).
    pub fn parse(text: &str, path: &Path) -> Result<StoredPersona> {
        let bad = |e: String| CoreError::CorruptPersona(format!("{}: {e}", path.display()));
        let v: Value = serde_json::from_str(text).map_err(|e| bad(e.to_string()))?;
        match v.get("version").and_then(Value::as_u64) {
            Some(1) => serde_json::from_value(v).map(StoredPersona::V1).map_err(|e| bad(e.to_string())),
            Some(2) => serde_json::from_value(v).map(|p| StoredPersona::V2(Box::new(p))).map_err(|e| bad(e.to_string())),
            Some(n) => Err(bad(format!("version {n} was made by a newer Burrowser"))),
            None => Err(bad("no version".into())),
        }
    }

    /// None when the profile has no persona yet.
    pub fn read(path: &Path) -> Result<Option<StoredPersona>> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text, path).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes it in place of any existing one (atomically).
    pub fn write(&self, path: &Path) -> Result<()> {
        let bytes = match self {
            StoredPersona::V1(p) => serde_json::to_vec_pretty(p)?,
            StoredPersona::V2(p) => serde_json::to_vec_pretty(p)?,
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn version(&self) -> u32 {
        match self {
            StoredPersona::V1(_) => 1,
            StoredPersona::V2(_) => persona_v2::PERSONA_V2,
        }
    }

    pub fn is_android(&self) -> bool {
        matches!(self, StoredPersona::V2(p) if p.is_android())
    }

    /// The fp-config of a launch: version 1 exactly as before ([`build_fp_config`]); version 2
    /// with the kernel's Chrome major (`chrome_major`, when known).
    pub fn fp_config(&self, host: &HostFacts, label: &str, exit: Option<&ExitGeo>, via_proxy: bool, chrome_major: Option<u32>) -> Value {
        match self {
            StoredPersona::V1(p) => build_fp_config(p, host, label, exit, via_proxy),
            StoredPersona::V2(p) => persona_v2::build_fp_config_v2(p, host, label, exit, via_proxy, chrome_major),
        }
    }

    /// The persona as it should be on this computer. "Same as this computer" follows the
    /// computer: brought over from another system it becomes this one's, keeping its seeds.
    /// Everything else stays as it is. Also says whether it changed.
    pub fn settled_on(self, device: Device, host: HostOs) -> (StoredPersona, bool) {
        let StoredPersona::V2(p) = &self else { return (self, false) };
        let claims = match (p.is_mac(), p.is_linux_host()) {
            (true, _) => HostOs::Mac,
            (_, true) => HostOs::Linux,
            _ => HostOs::Windows,
        };
        if device != Device::Host || claims == host {
            return (self, false);
        }
        let mut n = host_persona(host, p.chrome_major);
        n.seed = p.seed.clone();
        n.canvas_seed = p.canvas_seed.clone();
        n.audio_seed = p.audio_seed.clone();
        n.domrect_seed = p.domrect_seed.clone();
        n.created_at = p.created_at;
        (StoredPersona::V2(Box::new(n)), true)
    }

    /// Where the device came from (version 2 Windows and Android personas).
    pub fn device_origin(&self) -> Option<DeviceOrigin> {
        match self {
            StoredPersona::V2(p) => p.device_origin,
            StoredPersona::V1(_) => None,
        }
    }

    /// The Android model, for the device label.
    pub fn android_model(&self) -> Option<&str> {
        match self {
            StoredPersona::V2(p) if p.is_android() => p.android_model.as_deref(),
            _ => None,
        }
    }

    /// What still comes from this computer when the persona claims another system (the rules
    /// of the SDK's `personaHostWarnings`, plus any desktop persona on another system: fonts
    /// and the GPU's rendering are this computer's). None for version 1, which is this
    /// computer.
    pub fn device_note(&self, host: HostOs) -> Option<String> {
        let StoredPersona::V2(p) = self else { return None };
        let claimed = if p.is_android() {
            None
        } else if p.is_mac() {
            Some(HostOs::Mac)
        } else if p.is_linux_host() {
            Some(HostOs::Linux)
        } else {
            Some(HostOs::Windows)
        };
        if claimed == Some(host) {
            return None;
        }
        Some(match claimed {
            None => "This profile looks like an Android phone. Fonts and some graphics details still come from this computer.".into(),
            Some(HostOs::Windows) => "This profile looks like a Windows PC. Fonts and some graphics details still come from this computer.".into(),
            Some(HostOs::Mac) => "This profile looks like a Mac. Its screen, hardware, fonts and graphics still come from this computer.".into(),
            Some(HostOs::Linux) => "This profile looks like a Linux computer. Its screen, hardware, fonts and graphics still come from this computer.".into(),
        })
    }
}

/// The version 2 persona init for a device choice on this computer. `device` comes from the
/// sources for Windows (none: a Windows PC made up from common hardware) and Android.
fn init_for(device: Device, host: HostOs) -> PersonaInit {
    match device {
        Device::Host => match host {
            HostOs::Mac => PersonaInit { os: Some(DesktopOs::Macos), ..Default::default() },
            HostOs::Windows => PersonaInit { hardware: Some(Hardware::Host), ..Default::default() },
            HostOs::Linux => PersonaInit { os: Some(DesktopOs::Linux), ..Default::default() },
        },
        Device::Mac => PersonaInit { os: Some(DesktopOs::Macos), ..Default::default() },
        Device::Windows => PersonaInit::default(),
        Device::Android => PersonaInit { device_type: Some(DeviceType::Android), ..Default::default() },
    }
}

/// The devices a new profile can be on this computer. A Mac is offered only on a Mac: elsewhere
/// the kernel would still answer with this computer's graphics, fonts and client hints, which
/// no Mac has. Android needs a kernel that can present a phone.
pub fn device_choices_for(host: HostOs, android_capable: bool) -> Vec<Device> {
    let mut list = vec![Device::Host, Device::Windows];
    if host == HostOs::Mac {
        list.push(Device::Mac);
    }
    if android_capable {
        list.push(Device::Android);
    }
    list
}

/// Refuses a device [`device_choices_for`] does not offer, saying why.
pub fn device_allowed(device: Device, host: HostOs, android_capable: bool) -> Result<()> {
    match device {
        Device::Mac if host != HostOs::Mac => Err(CoreError::DeviceUnavailable(
            "A Mac profile can be made only on a Mac: on this computer sites would still see its own graphics and fonts. Choose Windows PC or Same as this computer.".into(),
        )),
        Device::Android if !android_capable => Err(CoreError::DeviceUnavailable(
            "This browser engine can't present an Android phone. Update the engine in Settings, then try again.".into(),
        )),
        _ => Ok(()),
    }
}

/// A version 2 "Same as this computer" persona, made without asking any device source (for a
/// profile that has no persona yet).
pub fn host_persona(host: HostOs, chrome_major: u32) -> PersonaV2 {
    persona_v2::generate_persona(chrome_major, &chrome_major.to_string(), init_for(Device::Host, host), &mut ThreadEntropy)
}

/// A new version 2 persona for `device`. Windows and Android ask the device library first
/// (`sources`); its failure is returned for the log next to the persona. Android without any
/// row (library and built-in table) is `DeviceUnavailable`, never an invented phone. Where the
/// device came from is kept in the persona (`deviceOrigin`).
pub async fn persona_for_device(device: Device, host: HostOs, chrome_major: u32, sources: &DeviceSources) -> Result<(PersonaV2, Option<DeviceError>)> {
    let mut init = init_for(device, host);
    let mut library_error = None;
    let mut origin = None;
    let os = match device {
        Device::Windows => Some(DeviceOs::Windows),
        Device::Android => Some(DeviceOs::Android),
        _ => None,
    };
    if let Some(os) = os {
        let picked = sources.pick(os).await;
        library_error = picked.library_error;
        match (picked.device, os) {
            (Ok(d), _) => {
                origin = Some(d.origin);
                init.device = Some(d);
            }
            // No Windows rows built in: a Windows PC from common hardware, as the SDK makes it.
            (Err(_), DeviceOs::Windows) => origin = Some(DeviceOrigin::Generated),
            (Err(e), DeviceOs::Android) => {
                let why = library_error.as_ref().map_or_else(|| e.to_string(), |l| format!("{l}; {e}"));
                return Err(CoreError::DeviceUnavailable(format!("Couldn't get an Android phone for this profile ({why}). Try again in a moment.")));
            }
        }
    }
    let mut p = persona_v2::generate_persona(chrome_major, &chrome_major.to_string(), init, &mut ThreadEntropy);
    p.device_origin = origin;
    Ok((p, library_error))
}
