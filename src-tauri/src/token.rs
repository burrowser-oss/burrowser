//! The MCP bearer token file, shared with every agent config Burrowser writes.
//! Lives at `<data dir>/Burrowser/mcp-token`: 64 hex characters, mode 0600.

use std::path::{Path, PathBuf};

const TOKEN_FILE: &str = "mcp-token";

/// `~/Library/Application Support/Burrowser`, `%APPDATA%\Burrowser`, `~/.config/Burrowser`.
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("BURROWSER_DATA_DIR") {
        return PathBuf::from(d);
    }
    let base = if cfg!(target_os = "linux") { dirs::config_dir() } else { dirs::data_dir() };
    base.unwrap_or_else(std::env::temp_dir).join("Burrowser")
}

fn valid(t: &str) -> bool {
    t.len() == 64 && t.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(unix)]
fn restrict(p: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict(_p: &Path) -> std::io::Result<()> {
    Ok(())
}

/// The token the app wrote, when it has been started once.
pub fn read_token(dir: &Path) -> Option<String> {
    let t = std::fs::read_to_string(dir.join(TOKEN_FILE)).ok()?.trim().to_string();
    valid(&t).then_some(t)
}

/// Reads `<dir>/mcp-token`, or writes a new 32-byte hex token there if missing or malformed.
pub fn load_or_create_token(dir: &Path) -> std::io::Result<String> {
    let file = dir.join(TOKEN_FILE);
    if let Ok(existing) = std::fs::read_to_string(&file) {
        let t = existing.trim();
        if valid(t) {
            restrict(&file)?;
            return Ok(t.to_string());
        }
    }
    std::fs::create_dir_all(dir)?;
    let bytes: [u8; 32] = rand::random();
    let token = hex::encode(bytes);
    write_private(&file, &format!("{token}\n"))?;
    Ok(token)
}

/// Writes a file that is 0600 from its first byte (unix) and appears whole: a temporary file is
/// created with the final mode, synced, then renamed over the target.
fn write_private(file: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = file.with_extension(format!("tmp-{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let written = (|| {
        let mut f = o.open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, file)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn mode(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn creates_a_hex_token_and_reuses_it() {
        let dir = tempfile::tempdir().unwrap();
        let t1 = load_or_create_token(dir.path()).unwrap();
        assert!(valid(&t1));
        let file = dir.path().join(TOKEN_FILE);
        assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), t1);
        #[cfg(unix)]
        assert_eq!(mode(&file), 0o600);
        assert_eq!(load_or_create_token(dir.path()).unwrap(), t1);
    }

    #[test]
    fn replaces_a_malformed_token_and_tightens_mode() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(TOKEN_FILE);
        std::fs::write(&file, "garbage").unwrap();
        let t = load_or_create_token(dir.path()).unwrap();
        assert!(valid(&t));
        #[cfg(unix)]
        assert_eq!(mode(&file), 0o600);
    }

    #[test]
    fn creates_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a/b");
        assert!(valid(&load_or_create_token(&nested).unwrap()));
    }

    #[test]
    fn validates_shape() {
        assert!(valid(&"a".repeat(64)));
        assert!(!valid(&"A".repeat(64)));
        assert!(!valid(&"a".repeat(63)));
        assert!(!valid("zz"));
    }
}
