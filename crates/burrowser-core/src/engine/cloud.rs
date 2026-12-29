//! The cloud side of sync: what the account's server stores (one profile file per synced profile)
//! and the client for it. When and what to sync is decided in `core::sync`.
use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::engine::devices::AccountProvider;
use crate::engine::geo::usable_endpoint;

/// Largest profile file the server takes.
pub const MAX_ARCHIVE_BYTES: u64 = 100_000_000;
const API_TIMEOUT: Duration = Duration::from_secs(15);
/// For a whole upload or download.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(600);

/// Why a profile is not syncing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SyncProblem {
    #[error("Burrowser could not reach its server. It tries again the next time the profile is used.")]
    Offline,
    #[error("Sign in to Burrowser to sync profiles.")]
    SignedOut,
    #[error("This profile syncs with another Burrowser account.")]
    OtherAccount,
    #[error("Cloud sync needs a paid plan.")]
    PlanRequired,
    #[error("Every synced profile of your plan is in use. Remove one from sync or upgrade.")]
    LimitReached,
    #[error("This profile is too large to sync ({} MB; the limit is {} MB).", size.div_ceil(1_000_000), max / 1_000_000)]
    TooLarge { size: u64, max: u64 },
    #[error("{message}")]
    Other { message: String },
}

impl SyncProblem {
    pub fn other(message: impl Into<String>) -> Self {
        SyncProblem::Other { message: message.into() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncState {
    Off,
    Synced,
    /// Changed here since the last upload.
    Pending,
    /// An upload or download is running.
    Syncing,
    /// Changed here and on another computer; the person chooses.
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub state: SyncState,
    /// Unix milliseconds.
    pub synced_at: Option<i64>,
    /// What went wrong the last time, until a sync works.
    pub problem: Option<SyncProblem>,
}

/// Which copy a conflict keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncChoice {
    ThisComputer,
    Cloud,
}

/// A synced profile as the server lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudEntry {
    pub sync_id: String,
    pub name: String,
    /// None: registered, but nothing uploaded yet.
    pub size: Option<u64>,
    pub uploaded_at: Option<String>,
}

/// What the server holds for one profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudCopy {
    /// Removed from sync, here or on another computer.
    Gone,
    Empty,
    /// Changes with every upload of different content.
    Version(String),
}

/// The account's cloud.
#[async_trait]
pub trait SyncRemote: Send + Sync {
    /// Id of the signed-in account.
    async fn account(&self) -> Result<String, SyncProblem>;
    async fn list(&self) -> Result<Vec<CloudEntry>, SyncProblem>;
    async fn copy(&self, sync_id: &str) -> Result<CloudCopy, SyncProblem>;
    /// Adds the profile, or updates its name.
    async fn register(&self, sync_id: &str, name: &str) -> Result<(), SyncProblem>;
    /// Returns the version now stored.
    async fn upload(&self, sync_id: &str, file: &Path) -> Result<String, SyncProblem>;
    /// Returns the version written to `to`.
    async fn download(&self, sync_id: &str, to: &Path) -> Result<String, SyncProblem>;
    /// Removes the profile and its copy. Not being there is not an error.
    async fn remove(&self, sync_id: &str) -> Result<(), SyncProblem>;
    fn max_bytes(&self) -> u64 {
        MAX_ARCHIVE_BYTES
    }
}

/// The version the storage gives this content (its ETag: the MD5 of a single upload).
pub fn content_version(data: &[u8]) -> String {
    Md5::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// Burrowser's API and its storage over HTTPS. The API hands out short-lived storage addresses;
/// the account key goes to the API only.
pub struct CloudClient {
    account: AccountProvider,
    api: reqwest::Client,
    storage: reqwest::Client,
    /// The account id of the key asked about last.
    known: tokio::sync::Mutex<Option<(String, String, String)>>,
}

/// The parts of the answer about a stored copy.
struct Stored {
    url: String,
    version: String,
    size: u64,
}

impl CloudClient {
    pub fn new(account: AccountProvider) -> Self {
        let client = |timeout| reqwest::Client::builder().timeout(timeout).build().unwrap_or_default();
        CloudClient { account, api: client(API_TIMEOUT), storage: client(TRANSFER_TIMEOUT), known: Default::default() }
    }

    /// Server and key.
    async fn signed_in(&self) -> Result<(String, String), SyncProblem> {
        let account = self.account.clone();
        let a = tokio::task::spawn_blocking(move || account())
            .await
            .map_err(|e| SyncProblem::other(e.to_string()))?
            .ok_or(SyncProblem::SignedOut)?;
        let base = a.server.trim_end_matches('/').to_string();
        if !usable_endpoint(&base) {
            return Err(SyncProblem::other(format!("The server {base} is not HTTPS.")));
        }
        Ok((base, a.key))
    }

    /// Status and JSON body (null when there is none).
    async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<(u16, Value), SyncProblem> {
        let (base, key) = self.signed_in().await?;
        let mut req = self.api.request(method, format!("{base}/api/v1/{path}")).bearer_auth(key).header("Accept", "application/json");
        if let Some(b) = body {
            req = req.header("Content-Type", "application/json").body(b.to_string());
        }
        let res = req.send().await.map_err(|_| SyncProblem::Offline)?;
        let status = res.status().as_u16();
        let text = res.text().await.map_err(|_| SyncProblem::Offline)?;
        Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
    }

    /// The body of a success; anything else as a problem.
    async fn ask(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value, SyncProblem> {
        match self.call(method, path, body).await? {
            (200..=299, v) => Ok(v),
            (status, v) => Err(problem(status, &v)),
        }
    }

    async fn stored(&self, sync_id: &str) -> Result<Result<Stored, CloudCopy>, SyncProblem> {
        let (status, v) = self.call(reqwest::Method::GET, &format!("identities/{sync_id}/archive"), None).await?;
        match (status, v["error"]["code"].as_str()) {
            (404, Some("no_identity")) => return Ok(Err(CloudCopy::Gone)),
            (404, Some("no_archive")) => return Ok(Err(CloudCopy::Empty)),
            (200..=299, _) => {}
            _ => return Err(problem(status, &v)),
        }
        let version = v["version"].as_str().map(plain_etag).filter(|e| !e.is_empty()).ok_or_else(unreadable)?;
        let size = v["size"].as_u64().ok_or_else(unreadable)?;
        Ok(Ok(Stored { url: storage_url(&v["downloadUrl"])?, version, size }))
    }
}

fn unreadable() -> SyncProblem {
    SyncProblem::other("The Burrowser server sent an answer Burrowser could not read.")
}

fn problem(status: u16, body: &Value) -> SyncProblem {
    match (status, body["error"]["code"].as_str()) {
        (401, _) => SyncProblem::SignedOut,
        (_, Some("plan_required")) => SyncProblem::PlanRequired,
        (_, Some("identity_limit")) => SyncProblem::LimitReached,
        _ => SyncProblem::other(match body["error"]["message"].as_str() {
            Some(m) => m.to_string(),
            None => format!("The Burrowser server answered with status {status}."),
        }),
    }
}

/// The profile's cookies go here, so nothing but HTTPS (or this computer, in tests).
fn storage_url(v: &Value) -> Result<String, SyncProblem> {
    v.as_str().filter(|u| usable_endpoint(u)).map(str::to_string).ok_or_else(unreadable)
}

/// An ETag without the weak mark, the quotes and upper case.
fn plain_etag(e: &str) -> String {
    e.trim().trim_start_matches("W/").trim_matches('"').to_lowercase()
}

fn header_etag(res: &reqwest::Response) -> Option<String> {
    res.headers().get("etag").and_then(|v| v.to_str().ok()).map(plain_etag).filter(|e| !e.is_empty())
}

fn storage_status(res: &reqwest::Response) -> Result<(), SyncProblem> {
    if res.status().is_success() {
        return Ok(());
    }
    Err(SyncProblem::other(format!("The profile storage answered with status {}.", res.status().as_u16())))
}

#[async_trait]
impl SyncRemote for CloudClient {
    async fn account(&self) -> Result<String, SyncProblem> {
        let (base, key) = self.signed_in().await?;
        let mut known = self.known.lock().await;
        if let Some((b, k, id)) = known.as_ref() {
            if *b == base && *k == key {
                return Ok(id.clone());
            }
        }
        let id = self.ask(reqwest::Method::GET, "account", None).await?["user"]["id"].as_str().map(str::to_string).ok_or_else(unreadable)?;
        *known = Some((base, key, id.clone()));
        Ok(id)
    }

    async fn list(&self) -> Result<Vec<CloudEntry>, SyncProblem> {
        let v = self.ask(reqwest::Method::GET, "identities", None).await?;
        let entry = |i: &Value| {
            Some(CloudEntry {
                sync_id: i["clientId"].as_str()?.to_string(),
                name: i["name"].as_str()?.to_string(),
                size: i["archive"]["size"].as_u64(),
                uploaded_at: i["archive"]["uploadedAt"].as_str().map(str::to_string),
            })
        };
        Ok(v["identities"].as_array().ok_or_else(unreadable)?.iter().filter_map(entry).collect())
    }

    async fn copy(&self, sync_id: &str) -> Result<CloudCopy, SyncProblem> {
        Ok(match self.stored(sync_id).await? {
            Ok(s) => CloudCopy::Version(s.version),
            Err(none) => none,
        })
    }

    async fn register(&self, sync_id: &str, name: &str) -> Result<(), SyncProblem> {
        self.ask(reqwest::Method::PUT, &format!("identities/{sync_id}"), Some(serde_json::json!({ "name": name }))).await.map(|_| ())
    }

    async fn upload(&self, sync_id: &str, file: &Path) -> Result<String, SyncProblem> {
        let data = tokio::fs::read(file).await.map_err(|e| SyncProblem::other(e.to_string()))?;
        let mine = content_version(&data);
        let v = self.ask(reqwest::Method::POST, &format!("identities/{sync_id}/archive"), None).await?;
        let res = self.storage.put(storage_url(&v["uploadUrl"])?).body(data).send().await.map_err(|_| SyncProblem::Offline)?;
        storage_status(&res)?;
        let mine = header_etag(&res).unwrap_or(mine);
        match self.copy(sync_id).await? {
            CloudCopy::Version(v) if v == mine => Ok(v),
            _ => Err(SyncProblem::other("Another computer synced this profile at the same moment.")),
        }
    }

    async fn download(&self, sync_id: &str, to: &Path) -> Result<String, SyncProblem> {
        use tokio::io::AsyncWriteExt;
        let s = self.stored(sync_id).await?.map_err(|_| SyncProblem::other("This profile has no copy in the cloud yet."))?;
        let mut res = self.storage.get(&s.url).send().await.map_err(|_| SyncProblem::Offline)?;
        storage_status(&res)?;
        // What was really sent, should it have been replaced since the question.
        let version = header_etag(&res).unwrap_or_else(|| s.version.clone());
        let local = |e: std::io::Error| SyncProblem::other(e.to_string());
        let mut out = tokio::fs::File::create(to).await.map_err(local)?;
        let mut size = 0u64;
        while let Some(chunk) = res.chunk().await.map_err(|_| SyncProblem::Offline)? {
            size += chunk.len() as u64;
            if size > self.max_bytes() {
                return Err(SyncProblem::TooLarge { size, max: self.max_bytes() });
            }
            out.write_all(&chunk).await.map_err(local)?;
        }
        out.flush().await.map_err(local)?;
        if version == s.version && size != s.size {
            return Err(SyncProblem::Offline);
        }
        Ok(version)
    }

    async fn remove(&self, sync_id: &str) -> Result<(), SyncProblem> {
        match self.call(reqwest::Method::DELETE, &format!("identities/{sync_id}"), None).await? {
            (200..=299 | 404, _) => Ok(()),
            (status, v) => Err(problem(status, &v)),
        }
    }
}
