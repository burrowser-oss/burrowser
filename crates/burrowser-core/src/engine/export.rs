//! Profile files (`.fpprofile`), the writing half: packs a closed profile into one zip that
//! `engine::import` reads back. Cloud sync uploads the same file, so what an export takes along
//! and what sync takes along cannot drift apart.
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Map, Value};
use zip::write::SimpleFileOptions;

use crate::engine::import::{BURROWSER_SECTION, FORMAT_ID, MANIFEST_ENTRY, PASSKEYS_ENTRY, USER_DATA_PREFIX};
use crate::engine::persona::StoredPersona;
use crate::error::{CoreError, Result};
use crate::types::{Device, ProxyConfig};

/// Never packed, at any depth: caches, crash reports and data the browser downloads again.
/// `File System` is the origin private file system: sites keep large temporary files there.
const SKIP_DIRS: &[&str] = &[
    "Cache", "Code Cache", "GPUCache", "ShaderCache", "GrShaderCache", "DawnCache", "DawnGraphiteCache", "DawnWebGPUCache",
    "GraphiteDawnCache", "CacheStorage", "ScriptCache", "Crashpad", "Crash Reports", "component_crx_cache", "extensions_crx_cache",
    "Safe Browsing", "Subresource Filter", "OptimizationGuidePredictionModels", "BrowserMetrics", "File System",
];
/// Components the browser downloads again. Only directly in the data directory: the names are
/// not reserved deeper down, where a site's or an extension's own data may use them.
const SKIP_ROOT_DIRS: &[&str] = &[
    "OptGuideOnDeviceModel", "SODA", "SODALanguagePacks", "screen_ai", "TranslateKit", "WasmTtsEngine", "OnDeviceHeadSuggestModel",
    "CertificateRevocation",
];
const SKIP_FILES: &[&str] = &["lockfile", "LOCK", "fp-api-log.jsonl", "chrome-debug.log", "BrowserMetrics-spare.pma"];
/// Large IndexedDB values (cached media and scripts). The `.leveldb` next to it is packed.
const IDB_BLOB_SUFFIX: &str = ".indexeddb.blob";

/// Another program (a virus scanner, a backup) can hold a file for a moment.
const READ_TRIES: u32 = 4;
const READ_RETRY: Duration = Duration::from_millis(150);

/// Everything of a profile that is not a file in its directory.
pub struct ExportedSettings {
    pub name: String,
    pub groups: Vec<String>,
    pub device: Device,
    /// With its password: the profile has to work on the other computer.
    pub proxy: Option<ProxyConfig>,
    pub start_url: Option<String>,
    pub persona: StoredPersona,
}

/// Packs the profile in `profile_dir` into `out`. The profile must be closed. Written next to
/// `out` first, so a failure leaves an existing `out` alone. Blocking.
pub fn write_profile_file(profile_dir: &Path, settings: &ExportedSettings, out: &Path) -> Result<()> {
    let mut part = out.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let done = pack(profile_dir, settings, &part).and_then(|_| Ok(std::fs::rename(&part, out)?));
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

/// The file holds sign-ins, so only its owner may read it.
fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)
}

fn zip_error(e: zip::result::ZipError) -> CoreError {
    match e {
        zip::result::ZipError::Io(e) => CoreError::Io(e),
        e => CoreError::Other(format!("could not write the profile file: {e}")),
    }
}

fn pack(profile_dir: &Path, settings: &ExportedSettings, to: &Path) -> Result<()> {
    let mut zip = zip::ZipWriter::new(create_private(to)?);
    let opts = SimpleFileOptions::default();
    zip.start_file(MANIFEST_ENTRY, opts).map_err(zip_error)?;
    zip.write_all(&serde_json::to_vec_pretty(&manifest(settings)?)?)?;

    let passkeys = profile_dir.join(PASSKEYS_ENTRY);
    if passkeys.is_file() {
        add_file(&mut zip, &passkeys, PASSKEYS_ENTRY)?;
    }
    let data = profile_dir.join("user-data");
    if data.is_dir() {
        add_dir(&mut zip, &data, USER_DATA_PREFIX, true)?;
    }
    zip.finish().map_err(zip_error)?.sync_all()?;
    Ok(())
}

/// `prefix` ends with '/'. Symlinks are not followed. A file that cannot be read fails the whole
/// archive: one without its cookies would sign the other computer out.
fn add_dir<W: Write + Seek>(zip: &mut zip::ZipWriter<W>, dir: &Path, prefix: &str, root: bool) -> Result<()> {
    let mut entries = std::fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let kind = e.file_type()?;
        if kind.is_dir() {
            if SKIP_DIRS.contains(&name.as_str()) || name.ends_with(IDB_BLOB_SUFFIX) || (root && SKIP_ROOT_DIRS.contains(&name.as_str())) {
                continue;
            }
            add_dir(zip, &e.path(), &format!("{prefix}{name}/"), false)?;
        } else if kind.is_file() {
            if SKIP_FILES.contains(&name.as_str()) || name.starts_with("Singleton") {
                continue;
            }
            add_file(zip, &e.path(), &format!("{prefix}{name}"))?;
        }
    }
    Ok(())
}

fn add_file<W: Write + Seek>(zip: &mut zip::ZipWriter<W>, path: &Path, entry: &str) -> Result<()> {
    let mut file = open_retrying(path).map_err(|e| CoreError::Io(std::io::Error::new(e.kind(), format!("{entry}: {e}"))))?;
    let large = file.metadata()?.len() >= u32::MAX as u64;
    zip.start_file(entry, SimpleFileOptions::default().large_file(large)).map_err(zip_error)?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        zip.write_all(&buf[..n])?;
    }
}

fn open_retrying(path: &Path) -> std::io::Result<std::fs::File> {
    let mut tries = 1;
    loop {
        match std::fs::File::open(path) {
            Err(e) if tries < READ_TRIES && e.kind() != std::io::ErrorKind::NotFound => {
                tries += 1;
                std::thread::sleep(READ_RETRY);
            }
            r => return r,
        }
    }
}

/// The shared format's fields, plus a section of Burrowser's own for what they cannot hold: the
/// exact persona, the device choice and the start page.
fn manifest(s: &ExportedSettings) -> Result<Value> {
    let mut profile = json!({
        "name": s.name,
        "persona": shared_persona(&s.persona)?,
        "webauthn_capture": true,
    });
    if let Some(p) = &s.proxy {
        profile["proxy"] = json!({ "raw": proxy_url(p) });
    }
    let own = match &s.persona {
        StoredPersona::V1(p) => serde_json::to_value(p)?,
        StoredPersona::V2(p) => serde_json::to_value(p)?,
    };
    let mut m = json!({ "format": FORMAT_ID, "version": 2, "profile": profile });
    m[BURROWSER_SECTION] = json!({ "tags": s.groups, "device": s.device, "start_url": s.start_url, "persona": own });
    Ok(m)
}

/// The persona with the shared format's field names.
fn shared_persona(p: &StoredPersona) -> Result<Value> {
    let v = match p {
        StoredPersona::V1(p) => {
            return Ok(json!({
                "seed": p.seed, "canvas_seed": p.canvas_seed, "audio_seed": p.audio_seed, "domrect_seed": p.domrect_seed, "hardware": "host",
            }))
        }
        StoredPersona::V2(p) => serde_json::to_value(p)?,
    };
    const OWN: &[&str] = &["version", "kernelVersion", "languagesPending", "capturedWebgpu", "deviceOrigin", "createdAt"];
    let mut out = Map::new();
    for (k, v) in v.as_object().into_iter().flatten().filter(|(k, _)| !OWN.contains(&k.as_str())) {
        let v = match (k.as_str(), v.as_object()) {
            ("captured", Some(o)) => Value::Object(o.iter().map(|(k, v)| (snake(k), v.clone())).collect()),
            _ => v.clone(),
        };
        out.insert(snake(k), v);
    }
    Ok(Value::Object(out))
}

fn snake(camel: &str) -> String {
    let mut out = String::new();
    for c in camel.chars() {
        if c.is_ascii_uppercase() {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// `scheme://user:password@host:port`, the credentials percent-encoded.
fn proxy_url(p: &ProxyConfig) -> String {
    let plain = p.server();
    let Some(user) = p.username.as_deref() else { return plain };
    let (scheme, rest) = plain.split_once("://").unwrap_or(("http", &plain));
    match p.password.as_deref() {
        Some(pw) => format!("{scheme}://{}:{}@{rest}", encode(user), encode(pw)),
        None => format!("{scheme}://{}@{rest}", encode(user)),
    }
}

fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}
