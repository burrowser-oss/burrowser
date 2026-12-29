//! Burrowser account API client (sign in with an API key) and the kernel license token cache.

use crate::i18n::tr;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::Mutex;

/// The account server before the person picks another: the website in release builds, the local
/// development server in debug builds.
#[cfg(not(debug_assertions))]
pub const DEFAULT_SERVER: &str = "https://burrowser.com";
#[cfg(debug_assertions)]
pub const DEFAULT_SERVER: &str = "http://127.0.0.1:8787";
/// Refresh the engine token this many seconds before it expires.
pub const REFRESH_MARGIN_SECS: i64 = 300;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: String,
    pub email: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub name: String,
    pub max_concurrent_browsers: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInfo {
    pub user: User,
    pub plan: Plan,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum AccountState {
    Out,
    In {
        account: AccountInfo,
        #[serde(skip_serializing_if = "std::ops::Not::not", default)]
        offline: bool,
    },
}

/// What a repeated account check means for the app (see [`after_check`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Checked {
    /// The state to show, when it differs from the current one.
    pub state: Option<AccountState>,
    /// The plan changed, so the cached engine license carries the old browser limit.
    pub new_plan: bool,
}

/// Compares the server's answer with the account the app is signed in to. An answer about
/// another account (signed out or switched while the check ran) changes nothing.
pub fn after_check(current: &AccountState, fresh: &AccountInfo) -> Checked {
    match current {
        AccountState::In { account, offline } if account.user.id == fresh.user.id => Checked {
            state: (*offline || account != fresh).then(|| AccountState::In { account: fresh.clone(), offline: false }),
            new_plan: account.plan != fresh.plan,
        },
        _ => Checked { state: None, new_plan: false },
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountError {
    /// invalid_key, network, server, signing_unavailable, not_signed_in
    pub code: String,
    pub message: String,
}

impl AccountError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into() }
    }
}

impl std::fmt::Display for AccountError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EngineToken {
    pub token: String,
    /// Unix seconds.
    pub expires_at: i64,
}

/// Trims, strips a pasted "Bearer " and checks the key shape (`bk_live_` + 32 hex) before any
/// request, so a mangled paste or link never reaches the server.
pub fn normalize_key(raw: &str) -> Result<String, AccountError> {
    let k = raw.trim();
    let k = k.strip_prefix("Bearer ").unwrap_or(k).trim();
    let ok = k
        .strip_prefix("bk_live_")
        .map(|h| h.len() == 32 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .unwrap_or(false);
    if !ok {
        return Err(AccountError::new("invalid_key", tr("err.account.badKey", &[])));
    }
    Ok(k.to_string())
}

/// Maps an HTTP status and JSON body from `GET /api/v1/account`.
pub fn parse_account(status: u16, body: &str) -> Result<AccountInfo, AccountError> {
    if status == 401 || status == 403 {
        return Err(AccountError::new("invalid_key", tr("err.account.keyRefused", &[])));
    }
    if !(200..300).contains(&status) {
        return Err(api_error(body, "server", &tr("err.account.status", &[("status", &status.to_string())])));
    }
    serde_json::from_str(body).map_err(|_| AccountError::new("server", tr("err.account.unreadable", &[])))
}

/// Maps an HTTP status and JSON body from `POST /api/v1/engine/token`. Its errors reach the
/// agent too (through the core's license error), so they stay English.
pub fn parse_engine_token(status: u16, body: &str) -> Result<EngineToken, AccountError> {
    if status == 401 || status == 403 {
        // i18n-ignore: reaches the agent
        return Err(AccountError::new("invalid_key", "Your sign-in has expired. Sign in to Burrowser again."));
    }
    if !(200..300).contains(&status) {
        return Err(api_error(body, "server", &format!("The Burrowser server answered with status {status}."))); // i18n-ignore: reaches the agent
    }
    let v: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| AccountError::new("server", "The Burrowser server sent an unreadable license."))?; // i18n-ignore: reaches the agent
    let token = v["token"].as_str().filter(|t| !t.is_empty());
    // expiresAt first (the documented field), then exp, then the token's own payload
    let exp = match &v["expiresAt"] {
        serde_json::Value::Number(n) => n.as_i64().map(|x| if x > 100_000_000_000 { x / 1000 } else { x }),
        serde_json::Value::String(s) => chrono::DateTime::parse_from_rfc3339(s).ok().map(|d| d.timestamp()),
        _ => None,
    }
    .or_else(|| v["exp"].as_i64())
    .or_else(|| token.and_then(payload_exp));
    match (token, exp) {
        (Some(t), Some(e)) => Ok(EngineToken { token: t.to_string(), expires_at: e }),
        _ => Err(AccountError::new("server", "The Burrowser server sent an incomplete license.")), // i18n-ignore: reaches the agent
    }
}

/// `exp` from a JWT-style token (`header.payload.sig`, payload base64url JSON). Used only
/// when the response carries no expiry of its own; the signature is the kernel's business.
pub fn payload_exp(token: &str) -> Option<i64> {
    use base64::Engine;
    let mut parts = token.split('.');
    let payload = match (parts.next(), parts.next()) {
        (Some(_), Some(p)) => p,
        _ => return None,
    };
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    serde_json::from_slice::<serde_json::Value>(&bytes).ok()?["exp"].as_i64()
}

fn api_error(body: &str, fallback_code: &str, fallback: &str) -> AccountError {
    #[derive(Deserialize)]
    struct E {
        error: Inner,
    }
    #[derive(Deserialize)]
    struct Inner {
        code: String,
        message: String,
    }
    match serde_json::from_str::<E>(body) {
        Ok(e) => AccountError { code: e.error.code, message: e.error.message },
        Err(_) => AccountError::new(fallback_code, fallback),
    }
}

/// HTTP client for the account API.
#[derive(Clone)]
pub struct AccountClient {
    http: reqwest::Client,
}

impl Default for AccountClient {
    fn default() -> Self {
        Self::new()
    }
}

impl AccountClient {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .user_agent(concat!("Burrowser/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("http client");
        Self { http }
    }

    fn url(base: &str, path: &str) -> String {
        format!("{}{}", base.trim_end_matches('/'), path)
    }

    /// For the person (the account check while signing in).
    fn net(base: &str, e: reqwest::Error) -> AccountError {
        AccountError::new("network", tr("err.account.unreachable", &[("server", base), ("detail", &e.to_string())]))
    }

    /// For the engine license, which reaches the agent too.
    fn net_en(base: &str, e: reqwest::Error) -> AccountError {
        // i18n-ignore: reaches the agent
        AccountError::new("network", format!("Burrowser could not reach {base}. Check your connection or the server address in Settings. ({e})"))
    }

    pub async fn account(&self, base: &str, key: &str) -> Result<AccountInfo, AccountError> {
        let res = self.http.get(Self::url(base, "/api/v1/account")).bearer_auth(key).send().await.map_err(|e| Self::net(base, e))?;
        let status = res.status().as_u16();
        let body = res.text().await.map_err(|e| Self::net(base, e))?;
        parse_account(status, &body)
    }

    pub async fn engine_token(&self, base: &str, key: &str) -> Result<EngineToken, AccountError> {
        let res = self
            .http
            .post(Self::url(base, "/api/v1/engine/token"))
            .bearer_auth(key)
            .send()
            .await
            .map_err(|e| Self::net_en(base, e))?;
        let status = res.status().as_u16();
        let body = res.text().await.map_err(|e| Self::net_en(base, e))?;
        parse_engine_token(status, &body)
    }
}

pub type Fetch = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<EngineToken, AccountError>> + Send>> + Send + Sync>;

/// Caches the kernel license token until [`REFRESH_MARGIN_SECS`] before it expires.
/// `FP_LICENSE` (dev override) wins over the account.
pub struct EngineTokenCache {
    fetch: Mutex<Option<Fetch>>,
    cached: Mutex<Option<EngineToken>>,
    env_override: Option<String>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// A fetch is set. Read without a lock by `source`; it never claims a fetch that is gone
    /// (cleared before the fetch goes, set after it arrives, both under the fetch lock).
    armed: std::sync::atomic::AtomicBool,
}

impl EngineTokenCache {
    pub fn new(env_override: Option<String>, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        Self { fetch: Mutex::new(None), cached: Mutex::new(None), env_override: env_override.filter(|s| !s.is_empty()), now, armed: Default::default() }
    }

    pub fn system(env_override: Option<String>) -> Self {
        Self::new(env_override, Arc::new(|| chrono::Utc::now().timestamp()))
    }

    /// Sets (or clears, on sign out) how a token is fetched. Clears the cache.
    pub async fn set_fetch(&self, fetch: Option<Fetch>) {
        use std::sync::atomic::Ordering;
        let mut f = self.fetch.lock().await;
        if fetch.is_none() {
            self.armed.store(false, Ordering::SeqCst);
        }
        *f = fetch;
        if f.is_some() {
            self.armed.store(true, Ordering::SeqCst);
        }
        drop(f);
        *self.cached.lock().await = None;
    }

    /// Forgets the cached token, so the next browser starts with a license for the current plan.
    pub async fn drop_cached(&self) {
        *self.cached.lock().await = None;
    }

    /// "env" (FP_LICENSE), "account" (signed in) or "none".
    pub fn source(&self) -> &'static str {
        if self.env_override.is_some() {
            "env"
        } else if self.armed.load(std::sync::atomic::Ordering::SeqCst) {
            "account"
        } else {
            "none"
        }
    }

    pub async fn token(&self) -> Result<String, AccountError> {
        if let Some(t) = &self.env_override {
            return Ok(t.clone());
        }
        let mut cached = self.cached.lock().await;
        if let Some(c) = cached.as_ref() {
            if (self.now)() < c.expires_at - REFRESH_MARGIN_SECS {
                return Ok(c.token.clone());
            }
        }
        let fetch = self.fetch.lock().await.clone().ok_or_else(|| {
            AccountError::new("not_signed_in", "Sign in to Burrowser to open profiles.") // i18n-ignore: reaches the agent
        })?;
        let fresh = fetch().await?;
        let token = fresh.token.clone();
        *cached = Some(fresh);
        Ok(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    #[test]
    fn normalizes_keys() {
        let k = format!("bk_live_{}", "a".repeat(32));
        assert_eq!(normalize_key(&format!("  {k}\n")).unwrap(), k);
        assert_eq!(normalize_key(&format!("Bearer {k}")).unwrap(), k);
        assert_eq!(normalize_key("").unwrap_err().code, "invalid_key");
        assert_eq!(normalize_key("bk_live_ abc").unwrap_err().code, "invalid_key");
        assert_eq!(normalize_key(&format!("bk_live_{}", "a".repeat(31))).unwrap_err().code, "invalid_key");
        assert_eq!(normalize_key(&format!("bk_live_{}", "g".repeat(32))).unwrap_err().code, "invalid_key");
        assert_eq!(normalize_key(&format!("bk_test_{}", "a".repeat(32))).unwrap_err().code, "invalid_key");
        assert!(normalize_key(&format!("bk_live_{}", "0123456789ABCDEFabcdef0123456789")).is_ok());
    }

    #[test]
    fn parses_an_account() {
        let a = parse_account(200, r#"{"user":{"id":"u1","email":"a@b.c"},"plan":{"name":"Free","maxConcurrentBrowsers":1}}"#).unwrap();
        assert_eq!(a.user.email, "a@b.c");
        assert_eq!(a.plan.max_concurrent_browsers, 1);
    }

    #[test]
    fn maps_account_errors() {
        let e = parse_account(401, r#"{"error":{"code":"invalid_key","message":"Unknown API key"}}"#).unwrap_err();
        assert_eq!(e.code, "invalid_key");
        assert_eq!(e.message, "Burrowser did not accept that key. Copy it again from your dashboard.");
        let e = parse_account(500, "<html>").unwrap_err();
        assert_eq!(e.code, "server");
        let e = parse_account(200, "{}").unwrap_err();
        assert_eq!(e.code, "server");
    }

    #[test]
    fn parses_engine_tokens_with_exp_or_iso() {
        let t = parse_engine_token(200, r#"{"token":"tk","expiresAt":"2026-12-04T10:00:00.000Z","exp":1,"mi":1}"#).unwrap();
        assert_eq!(t, EngineToken { token: "tk".into(), expires_at: 1796378400 }, "expiresAt wins over exp");
        let t = parse_engine_token(200, r#"{"token":"tk","exp":1796378400}"#).unwrap();
        assert_eq!(t.expires_at, 1796378400);
        let t = parse_engine_token(200, r#"{"token":"tk","expiresAt":"2026-12-04T10:00:00.000Z"}"#).unwrap();
        assert_eq!(t.expires_at, 1796378400);
        // no expiry in the body: read it from the token payload
        use base64::Engine;
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"exp":1796378400,"mi":1}"#);
        let body = format!(r#"{{"token":"h.{payload}.s"}}"#);
        assert_eq!(parse_engine_token(200, &body).unwrap().expires_at, 1796378400);
        assert!(parse_engine_token(200, r#"{"token":"opaque"}"#).is_err());
        let e = parse_engine_token(503, r#"{"error":{"code":"signing_unavailable","message":"x"}}"#).unwrap_err();
        assert_eq!(e.code, "signing_unavailable");
    }

    fn counting(now: Arc<AtomicI64>, calls: Arc<AtomicUsize>) -> Fetch {
        Arc::new(move || {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            let exp = now.load(Ordering::SeqCst) + 3600;
            Box::pin(async move { Ok(EngineToken { token: format!("t{n}"), expires_at: exp }) })
        })
    }

    #[tokio::test]
    async fn caches_until_five_minutes_before_expiry() {
        let now = Arc::new(AtomicI64::new(1_000_000));
        let calls = Arc::new(AtomicUsize::new(0));
        let n2 = now.clone();
        let cache = EngineTokenCache::new(None, Arc::new(move || n2.load(Ordering::SeqCst)));
        cache.set_fetch(Some(counting(now.clone(), calls.clone()))).await;
        assert_eq!(cache.token().await.unwrap(), "t0");
        now.fetch_add(3600 - 301, Ordering::SeqCst);
        assert_eq!(cache.token().await.unwrap(), "t0");
        now.fetch_add(1, Ordering::SeqCst);
        assert_eq!(cache.token().await.unwrap(), "t1");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn env_override_wins_and_needs_no_account() {
        let cache = EngineTokenCache::new(Some("dev-license".into()), Arc::new(|| 0));
        assert_eq!(cache.source(), "env");
        assert_eq!(cache.token().await.unwrap(), "dev-license");
    }

    #[tokio::test]
    async fn signed_out_has_no_token_and_sign_out_clears_the_cache() {
        let cache = EngineTokenCache::new(None, Arc::new(|| 0));
        assert_eq!(cache.source(), "none");
        assert_eq!(cache.token().await.unwrap_err().code, "not_signed_in");
        let calls = Arc::new(AtomicUsize::new(0));
        cache.set_fetch(Some(counting(Arc::new(AtomicI64::new(0)), calls.clone()))).await;
        cache.token().await.unwrap();
        cache.set_fetch(None).await;
        assert_eq!(cache.token().await.unwrap_err().code, "not_signed_in");
    }

    #[tokio::test]
    async fn fetch_errors_are_not_cached() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c2 = calls.clone();
        let fetch: Fetch = Arc::new(move || {
            let n = c2.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n == 0 {
                    Err(AccountError::new("network", "offline"))
                } else {
                    Ok(EngineToken { token: "ok".into(), expires_at: 99_999 })
                }
            })
        });
        let cache = EngineTokenCache::new(None, Arc::new(|| 0));
        cache.set_fetch(Some(fetch)).await;
        assert!(cache.token().await.is_err());
        assert_eq!(cache.token().await.unwrap(), "ok");
    }

    #[tokio::test]
    async fn a_dropped_token_is_fetched_again_and_stays_signed_in() {
        let calls = Arc::new(AtomicUsize::new(0));
        let cache = EngineTokenCache::new(None, Arc::new(|| 0));
        cache.set_fetch(Some(counting(Arc::new(AtomicI64::new(0)), calls.clone()))).await;
        assert_eq!(cache.token().await.unwrap(), "t0");
        cache.drop_cached().await;
        assert_eq!(cache.source(), "account");
        assert_eq!(cache.token().await.unwrap(), "t1");
    }

    fn info(id: &str, plan: &str, max: u32) -> AccountInfo {
        AccountInfo { user: User { id: id.into(), email: "a@b.c".into() }, plan: Plan { name: plan.into(), max_concurrent_browsers: max } }
    }

    #[test]
    fn a_plan_check_tells_what_changed() {
        let free = AccountState::In { account: info("u", "Free", 1), offline: false };
        let pro = info("u", "Pro", 20);
        assert_eq!(after_check(&free, &pro), Checked { state: Some(AccountState::In { account: pro.clone(), offline: false }), new_plan: true });
        assert_eq!(after_check(&free, &info("u", "Free", 1)), Checked { state: None, new_plan: false });
        // back online with the same plan: shown, but the license is still right
        let offline = AccountState::In { account: info("u", "Free", 1), offline: true };
        assert_eq!(after_check(&offline, &info("u", "Free", 1)), Checked { state: Some(free.clone()), new_plan: false });
        // signed out or switched account while the check ran: its answer is about someone else
        assert_eq!(after_check(&AccountState::Out, &pro), Checked { state: None, new_plan: false });
        assert_eq!(after_check(&free, &info("other", "Pro", 20)), Checked { state: None, new_plan: false });
    }
}
