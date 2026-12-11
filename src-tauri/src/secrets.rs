//! The account API key lives in the OS keychain (macOS Keychain, Windows Credential Manager,
//! Secret Service on Linux), never in a plain file.
//!
//! Debug builds use a 0600 file in the data directory instead (`dev-secrets.json`), unless
//! BURROWSER_SECRETS=keychain. macOS ties a keychain item's access list to the code signature,
//! and every dev rebuild gets a new ad-hoc signature, so the keychain would ask for the login
//! password after each rebuild. Release builds always use the keychain.

use crate::core_api::CoreError;

const SERVICE: &str = "Burrowser";
const ACCOUNT: &str = "api-key";

/// Why a backend call failed: no entry, or anything else (with the message).
enum Fail {
    Missing,
    Other(String),
}

fn use_file_store() -> bool {
    cfg!(debug_assertions) && std::env::var("BURROWSER_SECRETS").as_deref() != Ok("keychain")
}

fn get_raw(account: &str) -> Result<String, Fail> {
    if use_file_store() {
        return dev_file::get(account).ok_or(Fail::Missing);
    }
    keyring::Entry::new(SERVICE, account).and_then(|e| e.get_password()).map_err(|e| match e {
        keyring::Error::NoEntry => Fail::Missing,
        e => Fail::Other(e.to_string()),
    })
}

fn set_raw(account: &str, value: &str) -> Result<(), String> {
    if use_file_store() {
        return dev_file::set(account, Some(value));
    }
    keyring::Entry::new(SERVICE, account).and_then(|e| e.set_password(value)).map_err(|e| e.to_string())
}

fn delete_raw(account: &str) -> Result<(), String> {
    if use_file_store() {
        return dev_file::set(account, None);
    }
    match keyring::Entry::new(SERVICE, account).and_then(|e| e.delete_credential()) {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// Debug-build stand-in for the keychain: one JSON object in a 0600 file.
mod dev_file {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    static LOCK: Mutex<()> = Mutex::new(());

    fn path() -> std::path::PathBuf {
        crate::token::data_dir().join("dev-secrets.json")
    }

    fn read() -> BTreeMap<String, String> {
        std::fs::read_to_string(path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn get(account: &str) -> Option<String> {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        read().remove(account)
    }

    pub fn set(account: &str, value: Option<&str>) -> Result<(), String> {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut map = read();
        match value {
            Some(v) => map.insert(account.to_string(), v.to_string()),
            None => map.remove(account),
        };
        let file = path();
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = file.with_extension("json.tmp");
        let body = serde_json::to_string(&map).map_err(|e| e.to_string())?;
        write_private(&tmp, body.as_bytes()).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &file).map_err(|e| e.to_string())
    }

    #[cfg(unix)]
    fn write_private(p: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(p)?;
        f.write_all(bytes)
    }

    #[cfg(not(unix))]
    fn write_private(p: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
        std::fs::write(p, bytes)
    }
}

pub fn load_key() -> Option<String> {
    // debug builds only: a development key that never touches the keychain
    #[cfg(debug_assertions)]
    if let Some(k) = std::env::var("BURROWSER_DEV_API_KEY").ok().filter(|k| !k.is_empty()) {
        return Some(k);
    }
    get_raw(ACCOUNT).ok().filter(|k| !k.is_empty())
}

pub fn store_key(key: &str) -> Result<(), String> {
    set_raw(ACCOUNT, key).map_err(|e| crate::i18n::tr("err.keychain.saveKey", &[("detail", &e.to_string())]))
}

pub fn clear_key() {
    let _ = delete_raw(ACCOUNT);
}

/// Core secrets live under their own keychain account names ("secret:<key>"), so no core key can
/// ever be the account API key's entry ("api-key").
pub fn secret_account(key: &str) -> String {
    format!("secret:{key}")
}

/// Per-identity secret keys: "identity:<id>:<name>". The shell removes these when an identity is
/// deleted (the keychain cannot list entries by prefix, so the names are known here).
pub const IDENTITY_SECRET_NAMES: &[&str] = &["proxy-password"];

pub fn identity_secret_key(id: &str, name: &str) -> String {
    format!("identity:{id}:{name}")
}

/// Deletes every known secret of a deleted identity. Failures are logged, not returned: the
/// identity is already gone.
pub fn forget_identity(store: &dyn crate::core_api::SecretStore, id: &str) {
    for name in IDENTITY_SECRET_NAMES {
        if let Err(e) = store.delete(&identity_secret_key(id, name)) {
            log::warn!("could not remove a secret of a deleted identity: {}", e.message);
        }
    }
}

/// Core secrets (proxy passwords) in the keychain, one entry per key.
pub struct KeychainSecrets;

impl crate::core_api::SecretStore for KeychainSecrets {
    fn get(&self, key: &str) -> Result<Option<String>, CoreError> {
        match get_raw(&secret_account(key)) {
            Ok(v) => Ok(Some(v).filter(|v| !v.is_empty())),
            Err(Fail::Missing) => Ok(None),
            // i18n-ignore: read when a browser starts, so it can reach the agent
            Err(Fail::Other(e)) => Err(CoreError::with_code("keychain", format!("Burrowser could not read the system keychain: {e}"))),
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<(), CoreError> {
        set_raw(&secret_account(key), value)
            .map_err(|e| CoreError::with_code("keychain", crate::i18n::tr("err.keychain.savePassword", &[("detail", &e.to_string())])))
    }

    fn delete(&self, key: &str) -> Result<(), CoreError> {
        delete_raw(&secret_account(key))
            .map_err(|e| CoreError::with_code("keychain", crate::i18n::tr("err.keychain.update", &[("detail", &e.to_string())])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core_api::{CoreError, SecretStore};
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Mem(Mutex<HashMap<String, String>>);
    impl SecretStore for Mem {
        fn get(&self, k: &str) -> Result<Option<String>, CoreError> {
            Ok(self.0.lock().unwrap().get(k).cloned())
        }
        fn set(&self, k: &str, v: &str) -> Result<(), CoreError> {
            self.0.lock().unwrap().insert(k.into(), v.into());
            Ok(())
        }
        fn delete(&self, k: &str) -> Result<(), CoreError> {
            self.0.lock().unwrap().remove(k);
            Ok(())
        }
    }

    #[test]
    fn core_secrets_never_share_the_api_key_entry() {
        assert_ne!(secret_account(ACCOUNT), ACCOUNT);
        assert!(secret_account("api-key").starts_with("secret:"));
    }

    #[test]
    fn a_deleted_identity_loses_its_secrets_only() {
        let m = Mem::default();
        m.set(&identity_secret_key("work", "proxy-password"), "pw").unwrap();
        m.set(&identity_secret_key("shop", "proxy-password"), "pw2").unwrap();
        forget_identity(&m, "work");
        assert!(m.get(&identity_secret_key("work", "proxy-password")).unwrap().is_none());
        assert!(m.get(&identity_secret_key("shop", "proxy-password")).unwrap().is_some());
    }
}
