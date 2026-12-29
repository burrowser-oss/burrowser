use serde::{Serialize, Serializer};

/// Every failure the core reports. Serialized as its display string so the shell can show it.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("unknown session: {0}")]
    UnknownSession(String),
    #[error("unknown profile: {0}")]
    UnknownIdentity(String),
    #[error("profile {0} is open; close it first")]
    IdentityInUse(String),
    #[error("the profile's fingerprint file is damaged ({0}); regenerate it to give the profile a new fingerprint")]
    CorruptPersona(String),
    #[error("invalid profile name: {0}")]
    InvalidName(String),
    #[error("browser kernel not found at {0}")]
    KernelNotFound(String),
    /// The first browser engine download is still running (or just failed and will be retried).
    /// Retryable; the message is shown as is.
    #[error("{0}")]
    EngineDownloading(String),
    #[error("browser license rejected: {0}")]
    LicenseRejected(String),
    #[error("concurrent browser limit reached: {0}")]
    ConcurrencyLimit(String),
    #[error("browser did not start in time: {0}")]
    StartupTimeout(String),
    #[error("browser exited during startup: {0}")]
    StartupCrash(String),
    #[error("no browser license: {0}")]
    NoLicense(String),
    /// Nobody is signed in to Burrowser, and the person did not sign in when asked (dismissed
    /// or timed out). The message is shown to the agent as is.
    #[error("{0}")]
    SignInRequired(String),
    #[error("CDP error: {0}")]
    Cdp(String),
    #[error("timed out: {0}")]
    Timeout(String),
    #[error("{0}")]
    Page(String),
    #[error("{0}")]
    Handoff(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    InvalidInput(String),
    #[error("not supported: {0}")]
    Unsupported(String),
    #[error("{0}")]
    WindowBusy(String),
    /// A run token asked for an identity outside its scope. The message names the allowed ones.
    #[error("{0}")]
    OutOfScope(String),
    /// A profile with a proxy was not opened because the proxy could not be used (unreachable,
    /// login refused, no answer). The message names the profile and is shown as is.
    #[error("{0}")]
    ProxyUnreachable(String),
    /// A profile with a proxy was not opened because the proxy's location could not be looked
    /// up (the proxy itself works). The message is shown as is.
    #[error("{0}")]
    GeoLookupFailed(String),
    /// The device asked for cannot be had: no row from the device library or the built-in
    /// table, or a kernel without the mobile patches for an Android phone. Shown as is.
    #[error("{0}")]
    DeviceUnavailable(String),
    #[error("{0}")]
    Sync(#[from] crate::engine::cloud::SyncProblem),
    #[error("HTTP error: {0}")]
    Http(String),
    #[error("{0}")]
    Other(String),
}

/// Same variant and message. I/O and JSON errors keep their kind and text, not their source.
impl Clone for CoreError {
    fn clone(&self) -> Self {
        use CoreError::*;
        match self {
            UnknownSession(m) => UnknownSession(m.clone()),
            UnknownIdentity(m) => UnknownIdentity(m.clone()),
            IdentityInUse(m) => IdentityInUse(m.clone()),
            CorruptPersona(m) => CorruptPersona(m.clone()),
            InvalidName(m) => InvalidName(m.clone()),
            KernelNotFound(m) => KernelNotFound(m.clone()),
            EngineDownloading(m) => EngineDownloading(m.clone()),
            LicenseRejected(m) => LicenseRejected(m.clone()),
            ConcurrencyLimit(m) => ConcurrencyLimit(m.clone()),
            StartupTimeout(m) => StartupTimeout(m.clone()),
            StartupCrash(m) => StartupCrash(m.clone()),
            NoLicense(m) => NoLicense(m.clone()),
            SignInRequired(m) => SignInRequired(m.clone()),
            Cdp(m) => Cdp(m.clone()),
            Timeout(m) => Timeout(m.clone()),
            Page(m) => Page(m.clone()),
            Handoff(m) => Handoff(m.clone()),
            Io(e) => Io(std::io::Error::new(e.kind(), e.to_string())),
            Json(e) => Json(<serde_json::Error as serde::de::Error>::custom(e.to_string())),
            Sync(p) => Sync(p.clone()),
            InvalidInput(m) => InvalidInput(m.clone()),
            Unsupported(m) => Unsupported(m.clone()),
            WindowBusy(m) => WindowBusy(m.clone()),
            OutOfScope(m) => OutOfScope(m.clone()),
            ProxyUnreachable(m) => ProxyUnreachable(m.clone()),
            GeoLookupFailed(m) => GeoLookupFailed(m.clone()),
            DeviceUnavailable(m) => DeviceUnavailable(m.clone()),
            Http(m) => Http(m.clone()),
            Other(m) => Other(m.clone()),
        }
    }
}

impl Serialize for CoreError {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

pub type Result<T, E = CoreError> = std::result::Result<T, E>;
