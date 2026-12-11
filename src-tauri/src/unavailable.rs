//! The core used when the real engine core did not start. It holds no data and refuses every
//! action with the reason, so the window can say what went wrong instead of showing anything
//! that looks real. FakeCore is never a fallback; it runs only with `BURROWSER_CORE=fake`.

use crate::core_api::*;
use async_trait::async_trait;
use tokio::sync::broadcast;

pub struct UnavailableCore {
    reason: String,
    mcp_url: String,
    events: broadcast::Sender<CoreEvent>,
}

impl UnavailableCore {
    pub fn new(reason: String, mcp_port: u16) -> Self {
        Self { reason, mcp_url: format!("http://127.0.0.1:{mcp_port}/mcp"), events: broadcast::channel(1).0 }
    }

    fn refuse<T>(&self) -> Result<T, CoreError> {
        Err(CoreError::with_code("engine_unavailable", crate::i18n::tr("err.engine.startFailed", &[("reason", &self.reason)])))
    }
}

/// Plain words for why the core did not start.
pub fn reason_for(lang: &str, err: &CoreError, port: u16) -> String {
    let m = err.message.to_ascii_lowercase();
    // macOS/Linux "Address already in use"; Windows os error 10048 (WSAEADDRINUSE),
    // "Only one usage of each socket address ... is normally permitted"
    if m.contains("address already in use")
        || m.contains("address in use")
        || m.contains("addrinuse")
        || m.contains("os error 10048")
        || m.contains("only one usage of each socket address")
    {
        return crate::i18n::tr_in(lang, "err.engine.reason.portInUse", &[("port", &port.to_string())]);
    }
    if err.code == "kernel_not_found" {
        return crate::i18n::tr_in(lang, "err.engine.reason.notFound", &[]);
    }
    err.message.clone()
}

#[async_trait]
impl CoreApi for UnavailableCore {
    fn kind(&self) -> &'static str {
        "unavailable"
    }
    fn start_error(&self) -> Option<String> {
        Some(self.reason.clone())
    }
    async fn shutdown(&self) {}
    async fn open_identity(&self, _: &str) -> Result<SessionInfo, CoreError> {
        self.refuse()
    }
    async fn close_identity(&self, _: &str) -> Result<(), CoreError> {
        self.refuse()
    }
    fn sessions(&self) -> Vec<SessionInfo> {
        vec![]
    }
    fn identities(&self) -> Result<Vec<IdentityInfo>, CoreError> {
        self.refuse()
    }
    async fn create_identity(&self, _: ProfileInit) -> Result<IdentityInfo, CoreError> {
        self.refuse()
    }
    async fn import_identity(&self, _: &std::path::Path) -> Result<IdentityInfo, CoreError> {
        self.refuse()
    }
    fn device_choices(&self) -> Vec<Device> {
        vec![Device::Host]
    }
    async fn new_fingerprint(&self, _: &str) -> Result<(), CoreError> {
        self.refuse()
    }
    fn rename_identity(&self, _: &str, _: &str) -> Result<(), CoreError> {
        self.refuse()
    }
    fn set_groups(&self, _: &str, _: &[String]) -> Result<IdentityInfo, CoreError> {
        self.refuse()
    }
    fn delete_identity(&self, _: &str) -> Result<(), CoreError> {
        self.refuse()
    }
    fn handoff_clicked(&self, _: &str) {}
    fn handoff_done(&self) {}
    fn active_handoff(&self) -> Option<HandoffNotice> {
        None
    }
    fn queued_handoffs(&self) -> usize {
        0
    }
    fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.events.subscribe()
    }
    fn mcp_url(&self) -> String {
        self.mcp_url.clone()
    }
    fn mcp_listening(&self) -> bool {
        false
    }
    async fn open_identity_for_person(&self, _: &str) -> Result<SessionInfo, CoreError> {
        self.refuse()
    }
    async fn show_window(&self, _: &str) -> Result<(), CoreError> {
        self.refuse()
    }
    async fn tuck_away(&self, _: &str) -> Result<(), CoreError> {
        self.refuse()
    }
    async fn thumbnail(&self, _: &str, _: u32) -> Result<Vec<u8>, CoreError> {
        self.refuse()
    }
    async fn identity_detail(&self, _: &str) -> Result<IdentityDetail, CoreError> {
        self.refuse()
    }
    fn proxy_password(&self, _: &str) -> Result<Option<String>, CoreError> {
        Ok(None)
    }
    fn set_proxy(&self, _: &str, _: Option<ProxyConfig>) -> Result<(), CoreError> {
        self.refuse()
    }
    async fn test_proxy(&self, _: ProxyConfig) -> Result<ProxyTestResult, CoreError> {
        self.refuse()
    }
    fn set_start_url(&self, _: &str, _: Option<String>) -> Result<(), CoreError> {
        self.refuse()
    }
    async fn clear_browsing_data(&self, _: &str) -> Result<(), CoreError> {
        self.refuse()
    }
    /// What this computer has, so Settings can still say where the engine was looked for.
    fn kernel_status(&self) -> KernelStatus {
        crate::fake_core::host_kernel_status()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_with_the_reason_and_holds_no_data() {
        let c = UnavailableCore::new("port 47800 is already in use by another program".into(), 47800);
        assert_eq!(c.kind(), "unavailable");
        assert!(!c.mcp_listening() && c.sessions().is_empty());
        let e = c.identities().unwrap_err();
        assert_eq!(e.code, "engine_unavailable");
        assert!(e.message.contains("port 47800"));
        assert_eq!(c.start_error().as_deref(), Some("port 47800 is already in use by another program"));
    }

    #[test]
    fn reasons_in_plain_words() {
        let busy = CoreError::with_code("io", "Address already in use (os error 48)");
        assert_eq!(reason_for("en", &busy, 47800), "port 47800 is already in use by another program");
        let win = CoreError::with_code("io", "Only one usage of each socket address (protocol/network address/port) is normally permitted. (os error 10048)");
        assert_eq!(reason_for("en", &win, 47800), "port 47800 is already in use by another program");
        let k = CoreError::with_code("kernel_not_found", "kernel not found at /x");
        assert_eq!(reason_for("en", &k, 47800), "the engine was not found");
    }
}
