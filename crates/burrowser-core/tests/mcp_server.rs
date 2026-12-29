// Port of test/mcp-server.test.ts, driven by a real MCP client (rmcp) over Streamable HTTP.
mod support;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use burrowser_core::detectors::PageSnapshot;
use burrowser_core::handoff::{HandoffReason, ProbeFn};
use burrowser_core::mcp::{
    find_identity, secrets_match, start_mcp_server, CloseOutcome, McpCaller, McpHandoff, McpIdentity, McpPage, McpServerHandle,
    McpServerOptions, McpSession, McpSessions, RunTokens,
};
use burrowser_core::mcp::{McpApprovals, PermissionAnswer, PermissionRequest};
use burrowser_core::{CoreError, HandoffKind, HandoffResult, Result};
use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use rmcp::model::{CallToolRequestParams, CallToolResult, ClientRequest, ProgressNotificationParam, Request, ServerResult};
use rmcp::service::{NotificationContext, PeerRequestOptions, RunningService};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::{ClientHandler, RoleClient, ServiceExt};
use serde_json::{json, Map, Value};

const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

// ---- fakes ----

struct FakePage {
    current: Mutex<String>,
    title_err: Mutex<Option<String>>,
    clicks: AtomicUsize,
    fills: AtomicUsize,
    log: Arc<Mutex<Vec<String>>>,
    /// Scripts run by `run_script`, which answers with `{ "ran": true }`.
    scripts: Mutex<Vec<String>>,
    /// Where `goto` ends up instead of the url asked for.
    redirect: Mutex<Option<String>>,
}

#[async_trait]
impl McpPage for FakePage {
    async fn run_script(&self, script: &str) -> Result<Value> {
        self.scripts.lock().unwrap().push(script.into());
        Ok(json!({ "ran": true }))
    }
    async fn url(&self) -> Result<String> {
        Ok(self.current.lock().unwrap().clone())
    }
    async fn title(&self) -> Result<String> {
        match self.title_err.lock().unwrap().clone() {
            Some(e) => Err(CoreError::Page(e)),
            None => Ok("Fake Title".into()),
        }
    }
    async fn goto(&self, url: &str) -> Result<()> {
        *self.current.lock().unwrap() = self.redirect.lock().unwrap().clone().unwrap_or_else(|| url.to_string());
        Ok(())
    }
    async fn goto_document(&self, url: &str) -> Result<()> {
        self.log.lock().unwrap().push("document".into());
        self.goto(url).await
    }
    async fn click(&self, _s: &str) -> Result<()> {
        self.clicks.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn fill(&self, _s: &str, _v: &str) -> Result<()> {
        self.fills.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn screenshot(&self) -> Result<Vec<u8>> {
        Ok(vec![0x89, 0x50, 0x4e, 0x47])
    }
    async fn inner_text(&self, _s: &str) -> Result<String> {
        Ok("x".repeat(9000))
    }
    async fn wait_for_load(&self, timeout: Duration) -> Result<()> {
        self.log.lock().unwrap().push(format!("load:{}", timeout.as_millis()));
        Ok(())
    }
    async fn snapshot(&self) -> Result<PageSnapshot> {
        Ok(PageSnapshot::default())
    }
    // "#post"-like selectors name posting controls, "#broken" cannot be read.
    async fn action_labels(&self, s: &str) -> Result<Vec<String>> {
        match s {
            "#post" => Ok(vec!["".into(), "Post".into()]),
            "#reply" => Ok(vec!["回复".into()]),
            "#broken" => Err(CoreError::Page("Execution context was destroyed".into())),
            _ => Ok(vec!["Next".into()]),
        }
    }
}

struct FakeSession {
    id: String,
    identity: String,
    identity_id: String,
    page: Arc<FakePage>,
    closers: Arc<Mutex<Vec<McpCaller>>>,
}

#[async_trait]
impl McpSession for FakeSession {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn identity(&self) -> String {
        self.identity.clone()
    }
    fn identity_id(&self) -> String {
        self.identity_id.clone()
    }
    fn page(&self) -> Arc<dyn McpPage> {
        self.page.clone()
    }
    async fn close(&self, caller: &McpCaller) -> Result<CloseOutcome> {
        self.closers.lock().unwrap().push(caller.clone());
        // Identities named "Person ..." stand for browsers the person opened.
        Ok(if self.identity.starts_with("Person") { CloseOutcome::Detached } else { CloseOutcome::Closed })
    }
}

#[derive(Default)]
struct FakeSessions {
    map: Mutex<HashMap<String, Arc<FakeSession>>>,
    log: Arc<Mutex<Vec<String>>>,
    clients: Mutex<Vec<Option<String>>>,
    released: Mutex<Vec<(String, Option<String>)>>,
    released_callers: Mutex<Vec<McpCaller>>,
    callers: Mutex<Vec<McpCaller>>,
    closers: Arc<Mutex<Vec<McpCaller>>>,
    /// Runs before an open (e.g. waiting for the person to sign in); an error fails the open.
    open_wait: Mutex<Option<OpenWait>>,
    /// What `identities()` returns.
    known: Mutex<Vec<McpIdentity>>,
    /// (session, run key) from `note_run`.
    runs: Mutex<Vec<(String, String)>>,
    /// (session, run key, caller key) from `note_user`.
    users: Mutex<Vec<(String, Option<String>, String)>>,
    /// Finished downloads waiting for a caller (by caller key).
    downloads: Mutex<HashMap<String, Vec<std::path::PathBuf>>>,
}

type OpenWait = Arc<dyn Fn() -> BoxFuture<'static, Result<()>> + Send + Sync>;

#[async_trait]
impl McpSessions for FakeSessions {
    fn identities(&self) -> Result<Vec<McpIdentity>> {
        Ok(self.known.lock().unwrap().clone())
    }
    async fn open(&self, identity: &str, caller: &McpCaller) -> Result<Arc<dyn McpSession>> {
        let wait = self.open_wait.lock().unwrap().clone();
        if let Some(w) = wait {
            w().await?;
        }
        self.clients.lock().unwrap().push(caller.client.clone());
        self.callers.lock().unwrap().push(caller.clone());
        let identity_id = find_identity(&self.known.lock().unwrap(), identity).map(|i| i.id.clone()).unwrap_or_else(|| identity.into());
        let mut map = self.map.lock().unwrap();
        let id = format!("s{}", map.len() + 1);
        let s = Arc::new(FakeSession {
            id: id.clone(),
            identity: identity.into(),
            identity_id,
            closers: self.closers.clone(),
            page: Arc::new(FakePage {
                current: Mutex::new("about:blank".into()),
                title_err: Mutex::new(None),
                clicks: AtomicUsize::new(0),
                fills: AtomicUsize::new(0),
                log: self.log.clone(), scripts: Default::default(), redirect: Default::default() 
            }),
        });
        map.insert(id, s.clone());
        Ok(s)
    }
    fn get(&self, id: &str) -> Result<Arc<dyn McpSession>> {
        self.map.lock().unwrap().get(id).cloned().map(|s| s as Arc<dyn McpSession>).ok_or_else(|| CoreError::UnknownSession(id.into()))
    }
    fn release(&self, session_id: &str, caller: &McpCaller) {
        self.released.lock().unwrap().push((session_id.into(), caller.client.clone()));
        self.released_callers.lock().unwrap().push(caller.clone());
    }
    fn note_run(&self, session_id: &str, run: &str) {
        self.runs.lock().unwrap().push((session_id.into(), run.into()));
    }
    async fn note_user(&self, session_id: &str, run: Option<&str>, caller: &McpCaller) {
        self.users.lock().unwrap().push((session_id.into(), run.map(str::to_string), caller.key()));
    }
    fn take_downloads(&self, caller: &McpCaller, run: Option<&str>) -> Vec<std::path::PathBuf> {
        self.downloads.lock().unwrap().remove(&burrowser_core::downloads::mailbox_of(run, &caller.key())).unwrap_or_default()
    }
}

impl FakeSessions {
    fn page(&self, id: &str) -> Arc<FakePage> {
        self.map.lock().unwrap()[id].page.clone()
    }
}

type RunImpl = Arc<dyn Fn() -> BoxFuture<'static, Result<HandoffResult>> + Send + Sync>;

struct FakeHandoff {
    calls: Mutex<Vec<(String, HandoffReason)>>,
    imp: Option<RunImpl>,
}

#[async_trait]
impl McpHandoff for FakeHandoff {
    async fn run(&self, session_id: &str, reason: HandoffReason) -> Result<HandoffResult> {
        self.calls.lock().unwrap().push((session_id.into(), reason));
        match &self.imp {
            Some(f) => f().await,
            None => Ok(HandoffResult::Resolved),
        }
    }
}

struct Deps {
    sessions: Arc<FakeSessions>,
    handoff: Arc<FakeHandoff>,
    probe_calls: Arc<AtomicUsize>,
    probe_rejects: Arc<AtomicUsize>,
    probe: ProbeFn,
    log: Arc<Mutex<Vec<String>>>,
}

fn setup(results: Vec<Option<HandoffKind>>, imp: Option<RunImpl>) -> Deps {
    let log = Arc::new(Mutex::new(Vec::new()));
    let sessions = Arc::new(FakeSessions { map: Mutex::new(HashMap::new()), log: log.clone(), clients: Mutex::new(vec![]), released: Mutex::new(vec![]), released_callers: Mutex::new(vec![]), callers: Mutex::new(vec![]), closers: Arc::default(), open_wait: Mutex::new(None), known: Mutex::new(vec![]), runs: Mutex::new(vec![]), users: Mutex::new(vec![]), downloads: Mutex::new(HashMap::new()) });
    let handoff = Arc::new(FakeHandoff { calls: Mutex::new(vec![]), imp });
    let results = Arc::new(Mutex::new(results));
    let probe_calls = Arc::new(AtomicUsize::new(0));
    let probe_rejects = Arc::new(AtomicUsize::new(0));
    let (pc, pr, lg) = (probe_calls.clone(), probe_rejects.clone(), log.clone());
    let probe: ProbeFn = Arc::new(move |_id: String| {
        pc.fetch_add(1, Ordering::SeqCst);
        lg.lock().unwrap().push("probe".into());
        if pr.load(Ordering::SeqCst) > 0 {
            pr.fetch_sub(1, Ordering::SeqCst);
            return async { Err(CoreError::Page("Execution context was destroyed".into())) }.boxed();
        }
        let mut q = results.lock().unwrap();
        let v = if q.len() > 1 { q.remove(0) } else { q.first().copied().flatten() };
        async move { Ok(v) }.boxed()
    });
    Deps { sessions, handoff, probe_calls, probe_rejects, probe, log }
}

async fn start(d: &Deps, progress_ms: Option<u64>) -> McpServerHandle {
    start_with_runs(d, progress_ms, Arc::new(RunTokens::default())).await
}

async fn start_with_runs(d: &Deps, progress_ms: Option<u64>, runs: Arc<RunTokens>) -> McpServerHandle {
    start_with_approvals(d, progress_ms, runs, None).await
}

async fn start_with_approvals(
    d: &Deps,
    progress_ms: Option<u64>,
    runs: Arc<RunTokens>,
    approvals: Option<Arc<dyn McpApprovals>>,
) -> McpServerHandle {
    let mut o = McpServerOptions::new(0, TOKEN.into(), d.sessions.clone(), d.handoff.clone());
    if let Some(a) = approvals {
        o.approvals = a;
    }
    o.run_tokens = runs;
    o.probe = Some(d.probe.clone());
    o.probe_retry_ms = 10;
    if let Some(p) = progress_ms {
        o.progress_ms = p;
    }
    start_mcp_server(o).await.unwrap()
}

#[derive(Clone, Default)]
struct TestClient {
    progress: Arc<Mutex<Vec<f64>>>,
}

impl ClientHandler for TestClient {
    fn get_info(&self) -> rmcp::model::ClientConfig {
        let mut i = rmcp::model::ClientConfig::default();
        i.client_info = rmcp::model::Implementation::new("test-agent", "1.0");
        i
    }

    async fn on_progress(&self, params: ProgressNotificationParam, _ctx: NotificationContext<RoleClient>) {
        self.progress.lock().unwrap().push(params.progress);
    }
}

async fn connect(url: &str) -> (RunningService<RoleClient, TestClient>, TestClient) {
    connect_as(url, TOKEN).await
}

async fn connect_as(url: &str, token: &str) -> (RunningService<RoleClient, TestClient>, TestClient) {
    let tc = TestClient::default();
    support::tls();
    let transport = StreamableHttpClientTransport::from_config(StreamableHttpClientTransportConfig::with_uri(url).auth_header(token));
    (tc.clone().serve(transport).await.unwrap(), tc)
}

fn call(name: &str, a: Value) -> CallToolRequestParams {
    let mut p = CallToolRequestParams::new(name.to_string());
    if let Value::Object(m) = a {
        p.arguments = Some(m);
    }
    p
}

fn body(r: &CallToolResult) -> Map<String, Value> {
    let text = r.content[0].as_text().expect("text content").text.clone();
    serde_json::from_str::<Value>(&text).unwrap().as_object().unwrap().clone()
}

async fn open(c: &RunningService<RoleClient, TestClient>, who: &str) -> String {
    let r = c.call_tool(call("open_profile", json!({ "profile": who }))).await.unwrap();
    body(&r)["sessionId"].as_str().unwrap().to_string()
}

const INIT_BODY: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"curl","version":"0"}}}"#;

async fn post(url: &str, auth: Option<&str>) -> reqwest::StatusCode {
    let mut rb = reqwest::Client::new()
        .post(url)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(INIT_BODY);
    if let Some(a) = auth {
        rb = rb.header("authorization", a);
    }
    rb.send().await.unwrap().status()
}

// ---- tests ----

#[tokio::test]
async fn rejects_requests_without_or_with_a_wrong_bearer_token_with_401() {
    let d = setup(vec![], None);
    let srv = start(&d, None).await;
    assert_eq!(post(&srv.url, None).await, 401);
    assert_eq!(post(&srv.url, Some(&format!("Bearer {}", "b".repeat(64)))).await, 401);
    assert_eq!(post(&srv.url, Some("Bearer x")).await, 401);
    assert_eq!(post(&srv.url, Some(&format!("Bearer {TOKEN}"))).await, 200);
    let r = reqwest::Client::new().post(&srv.url).send().await.unwrap();
    assert_eq!(r.headers().get("www-authenticate").unwrap(), "Bearer");
    srv.close().await;
}

#[tokio::test]
async fn other_paths_are_404_and_get_is_405_after_auth() {
    let d = setup(vec![], None);
    let srv = start(&d, None).await;
    let base = srv.url.trim_end_matches("/mcp").to_string();
    let c = reqwest::Client::new();
    assert_eq!(c.post(format!("{base}/other")).send().await.unwrap().status(), 404);
    assert_eq!(c.get(&srv.url).send().await.unwrap().status(), 401);
    let g = c.get(&srv.url).header("authorization", format!("Bearer {TOKEN}")).send().await.unwrap();
    assert_eq!(g.status(), 405);
    srv.close().await;
}

#[tokio::test]
async fn lists_exactly_its_tools() {
    let d = setup(vec![], None);
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let mut names: Vec<String> = c.list_all_tools().await.unwrap().into_iter().map(|t| t.name.to_string()).collect();
    names.sort();
    let mut want =
        vec!["click", "close_profile", "fill", "list_profiles", "navigate", "open_profile", "read_page", "request_human", "screenshot", "list_recipes", "run_recipe"];
    want.sort();
    assert_eq!(names, want);
    assert_eq!(c.peer_info().unwrap().server_info.as_ref().unwrap().name, "burrowser");
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn runs_a_handoff_once_when_navigate_lands_on_a_captcha() {
    let d = setup(vec![Some(HandoffKind::Captcha), None], None);
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let sid = open(&c, "alice").await;
    let r = c.call_tool(call("navigate", json!({ "sessionId": sid, "url": "https://shop.example.com/a" }))).await.unwrap();
    let calls = d.handoff.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, sid);
    assert_eq!(calls[0].1, HandoffReason { kind: HandoffKind::Captcha, host: "shop.example.com".into(), note: None });
    let b = body(&r);
    assert_eq!(b["handoff"], json!({ "kind": "captcha", "result": "resolved" }));
    assert_eq!(b["url"], "https://shop.example.com/a");
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn adds_a_login_hint_without_a_handoff() {
    let d = setup(vec![Some(HandoffKind::Login)], None);
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let sid = open(&c, "alice").await;
    let b = body(&c.call_tool(call("click", json!({ "sessionId": sid, "selector": "#go" }))).await.unwrap());
    assert!(d.handoff.calls.lock().unwrap().is_empty());
    assert_eq!(b["hint"], "login form detected; call request_human if you do not have credentials");
    assert!(b.get("handoff").is_none());
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn returns_an_mcp_error_result_when_the_handoff_fails_and_keeps_serving() {
    let imp: RunImpl = Arc::new(|| async { Err(CoreError::Handoff("boom".into())) }.boxed());
    let d = setup(vec![Some(HandoffKind::Payment)], Some(imp));
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let sid = open(&c, "alice").await;
    let r = c
        .call_tool(call("navigate", json!({ "sessionId": sid, "url": "https://shop.example.com/checkout" })))
        .await
        .unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(r.content[0].as_text().unwrap().text.contains("boom"));
    assert_eq!(c.list_all_tools().await.unwrap().len(), 11);
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn treats_a_failing_probe_as_no_detection_and_still_returns_the_action_result() {
    let d = setup(vec![], None);
    d.probe_rejects.store(2, Ordering::SeqCst);
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let sid = open(&c, "alice").await;
    let r = c.call_tool(call("navigate", json!({ "sessionId": sid, "url": "https://example.com/" }))).await.unwrap();
    assert_ne!(r.is_error, Some(true));
    assert_eq!(body(&r)["url"], "https://example.com/");
    assert!(d.handoff.calls.lock().unwrap().is_empty());
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn retries_a_failing_probe_once_and_still_detects_the_captcha() {
    let d = setup(vec![Some(HandoffKind::Captcha)], None);
    d.probe_rejects.store(1, Ordering::SeqCst);
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let sid = open(&c, "alice").await;
    let b = body(&c.call_tool(call("navigate", json!({ "sessionId": sid, "url": "https://x.example/" }))).await.unwrap());
    assert_eq!(d.probe_calls.load(Ordering::SeqCst), 2);
    assert_eq!(b["handoff"], json!({ "kind": "captcha", "result": "resolved" }));
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn waits_for_the_load_state_before_probing() {
    let d = setup(vec![], None);
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let sid = open(&c, "alice").await;
    c.call_tool(call("navigate", json!({ "sessionId": sid, "url": "https://x.example/" }))).await.unwrap();
    let log = d.log.lock().unwrap().clone();
    assert_eq!(log.first().map(String::as_str), Some("load:5000"));
    assert_eq!(log.get(1).map(String::as_str), Some("probe"));
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn returns_a_closed_handoff_as_a_normal_result_even_when_the_page_is_gone() {
    let closed: RunImpl = Arc::new(|| async { Ok(HandoffResult::Closed) }.boxed());
    let d = setup(vec![Some(HandoffKind::Captcha)], Some(closed.clone()));
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let sid = open(&c, "alice").await;
    *d.sessions.page(&sid).title_err.lock().unwrap() = Some("Target page, context or browser has been closed".into());
    let r = c.call_tool(call("navigate", json!({ "sessionId": sid, "url": "https://x.example/" }))).await.unwrap();
    assert_ne!(r.is_error, Some(true));
    assert_eq!(body(&r)["handoff"], json!({ "kind": "captcha", "result": "closed" }));

    let d2 = setup(vec![], Some(closed));
    let srv2 = start(&d2, None).await;
    let (c2, _) = connect(&srv2.url).await;
    let sid2 = open(&c2, "bob").await;
    *d2.sessions.page(&sid2).title_err.lock().unwrap() = Some("closed".into());
    let r2 = c2.call_tool(call("request_human", json!({ "sessionId": sid2, "reason": "x" }))).await.unwrap();
    assert_ne!(r2.is_error, Some(true));
    assert_eq!(body(&r2)["result"], "closed");
    c.cancel().await.unwrap();
    c2.cancel().await.unwrap();
    srv.close().await;
    srv2.close().await;
}

#[tokio::test]
async fn refuses_click_and_fill_on_a_payment_page_without_acting() {
    for tool in ["click", "fill"] {
        let d = setup(vec![Some(HandoffKind::Payment)], None);
        let srv = start(&d, None).await;
        let (c, _) = connect(&srv.url).await;
        let sid = open(&c, "alice").await;
        let r = c
            .call_tool(call(tool, json!({ "sessionId": sid, "selector": "#pay", "value": "4242" })))
            .await
            .unwrap();
        assert_ne!(r.is_error, Some(true));
        let b = body(&r);
        assert_eq!(b["blocked"], "payment");
        assert_eq!(b["hint"], "payment page: call request_human so the person confirms the payment");
        let page = d.sessions.page(&sid);
        assert_eq!(page.clicks.load(Ordering::SeqCst), 0);
        assert_eq!(page.fills.load(Ordering::SeqCst), 0);
        assert!(d.handoff.calls.lock().unwrap().is_empty());
        c.cancel().await.unwrap();
        srv.close().await;
    }
}

#[tokio::test]
async fn read_page_runs_the_detection_handoff_for_captcha_hint_for_login() {
    let d = setup(vec![Some(HandoffKind::Captcha), None, Some(HandoffKind::Login)], None);
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let sid = open(&c, "alice").await;
    let first = body(&c.call_tool(call("read_page", json!({ "sessionId": sid }))).await.unwrap());
    assert_eq!(first["handoff"], json!({ "kind": "captcha", "result": "resolved" }));
    assert_eq!(d.handoff.calls.lock().unwrap().len(), 1);
    let second = body(&c.call_tool(call("read_page", json!({ "sessionId": sid }))).await.unwrap());
    assert!(second.get("handoff").is_none());
    let third = body(&c.call_tool(call("read_page", json!({ "sessionId": sid }))).await.unwrap());
    assert_eq!(third["hint"], "login form detected; call request_human if you do not have credentials");
    assert_eq!(d.handoff.calls.lock().unwrap().len(), 1);
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn sends_progress_notifications_while_a_handoff_is_pending() {
    let slow: RunImpl = Arc::new(|| {
        async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok(HandoffResult::Resolved)
        }
        .boxed()
    });
    let d = setup(vec![], Some(slow));
    let srv = start(&d, Some(40)).await;
    let (c, tc) = connect(&srv.url).await;
    let sid = open(&c, "alice").await;
    let handle = c
        .send_cancellable_request(
            ClientRequest::CallToolRequest(Request::new(call("request_human", json!({ "sessionId": sid, "reason": "x" })))),
            PeerRequestOptions::no_options(),
        )
        .await
        .unwrap();
    let resp = handle.await_response().await.unwrap();
    let ServerResult::CallToolResult(r) = resp else { panic!("unexpected response {resp:?}") };
    assert_eq!(body(&r)["result"], "resolved");
    let progress = tc.progress.lock().unwrap().clone();
    assert!(progress.len() >= 2, "{progress:?}");
    let mut sorted = progress.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(progress, sorted);
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn request_human_runs_a_manual_handoff_with_the_reason_as_note() {
    let d = setup(vec![], None);
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let sid = open(&c, "alice").await;
    c.call_tool(call("navigate", json!({ "sessionId": sid, "url": "https://bank.example.org/x" }))).await.unwrap();
    let b = body(&c.call_tool(call("request_human", json!({ "sessionId": sid, "reason": "please log in" }))).await.unwrap());
    let calls = d.handoff.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec![(
            sid.clone(),
            HandoffReason { kind: HandoffKind::Manual, host: "bank.example.org".into(), note: Some("please log in".into()) }
        )]
    );
    assert_eq!(b["result"], "resolved");
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn read_page_truncates_text_and_screenshot_returns_a_png_image() {
    let d = setup(vec![], None);
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let sid = open(&c, "alice").await;
    let b = body(&c.call_tool(call("read_page", json!({ "sessionId": sid }))).await.unwrap());
    assert_eq!(b["title"], "Fake Title");
    assert_eq!(b["text"].as_str().unwrap().chars().count(), 8000);
    let shot = c.call_tool(call("screenshot", json!({ "sessionId": sid }))).await.unwrap();
    let img = shot.content[0].as_image().expect("image content");
    assert_eq!(img.mime_type, "image/png");
    assert_eq!(img.data, base64::engine::general_purpose::STANDARD.encode([0x89, 0x50, 0x4e, 0x47]));
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn unknown_session_is_an_error_result() {
    let d = setup(vec![], None);
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let r = c.call_tool(call("read_page", json!({ "sessionId": "nope" }))).await.unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(r.content[0].as_text().unwrap().text.contains("unknown session"));
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn listens_on_127_0_0_1_only() {
    let d = setup(vec![], None);
    let srv = start(&d, None).await;
    let u = url::Url::parse(&srv.url).unwrap();
    assert_eq!(u.host_str(), Some("127.0.0.1"));
    assert_eq!(u.path(), "/mcp");
    // Not reachable on any other local address.
    let lan = std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("192.0.2.1:9").map(|_| s))
        .and_then(|s| s.local_addr())
        .ok()
        .map(|a| a.ip())
        .filter(|ip| !ip.is_loopback() && !ip.is_unspecified());
    if let Some(ip) = lan {
        let r = tokio::net::TcpStream::connect((ip, srv.port)).await;
        assert!(r.is_err(), "reachable on {ip}");
    }
    srv.close().await;
}

#[tokio::test]
async fn open_identity_passes_the_client_name_from_initialize() {
    let d = setup(vec![None], None);
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    open(&c, "Alice").await;
    assert_eq!(*d.sessions.clients.lock().unwrap(), vec![Some("test-agent".to_string())]);
    let _ = c.cancel().await;
    srv.close().await;
}

// ---- MCP sessions: raw HTTP, the way an agent without a progress token talks ----

struct Raw {
    url: String,
    token: String,
    sid: String,
    next: std::sync::atomic::AtomicU64,
}

fn raw_req(url: &str, sid: Option<&str>) -> reqwest::RequestBuilder {
    raw_req_as(url, TOKEN, sid)
}

fn raw_req_as(url: &str, token: &str, sid: Option<&str>) -> reqwest::RequestBuilder {
    let mut rb = reqwest::Client::new()
        .post(url)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream");
    if let Some(s) = sid {
        rb = rb.header("mcp-session-id", s).header("mcp-protocol-version", "2025-06-18");
    }
    rb
}

impl Raw {
    async fn connect(url: &str) -> Raw {
        Raw::connect_as(url, TOKEN).await
    }

    async fn connect_as(url: &str, token: &str) -> Raw {
        let r = raw_req_as(url, token, None).body(INIT_BODY).send().await.unwrap();
        assert_eq!(r.status(), 200);
        let sid = r.headers().get("mcp-session-id").expect("an MCP session").to_str().unwrap().to_string();
        let _ = r.text().await;
        let n = raw_req_as(url, token, Some(&sid)).body(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).send().await.unwrap();
        assert!(n.status().is_success(), "{}", n.status());
        Raw { url: url.into(), token: token.into(), sid, next: std::sync::atomic::AtomicU64::new(10) }
    }

    /// tools/call without a progress token; the JSON-RPC response, or None if the stream ended
    /// without one.
    async fn call(&self, name: &str, a: Value) -> std::result::Result<Option<Value>, reqwest::StatusCode> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let body = json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": a } });
        let r = raw_req_as(&self.url, &self.token, Some(&self.sid)).body(body.to_string()).send().await.unwrap();
        if !r.status().is_success() {
            return Err(r.status());
        }
        let text = r.text().await.unwrap_or_default();
        Ok(text
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
            .find(|v| v["id"] == id))
    }

    fn tool_body(v: &Value) -> Value {
        serde_json::from_str(v["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }
}

async fn start_with(d: &Deps, keep_alive: Duration, max: usize) -> McpServerHandle {
    let mut o = McpServerOptions::new(0, TOKEN.into(), d.sessions.clone(), d.handoff.clone());
    o.probe = Some(d.probe.clone());
    o.session_keep_alive = keep_alive;
    o.max_sessions = max;
    start_mcp_server(o).await.unwrap()
}

fn slow_handoff(ms: u64) -> RunImpl {
    Arc::new(move || {
        async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            Ok(HandoffResult::Resolved)
        }
        .boxed()
    })
}

async fn long_handoff_result(keep_alive: Duration, handoff_ms: u64) -> std::result::Result<Option<Value>, reqwest::StatusCode> {
    let d = setup(vec![None], Some(slow_handoff(handoff_ms)));
    let srv = start_with(&d, keep_alive, 64).await;
    let c = Raw::connect(&srv.url).await;
    let opened = Raw::tool_body(&c.call("open_profile", json!({ "profile": "Alice" })).await.unwrap().unwrap());
    let sid = opened["sessionId"].as_str().unwrap().to_string();
    let r = c.call("request_human", json!({ "sessionId": sid, "reason": "confirm" })).await;
    srv.close().await;
    r
}

#[test]
fn mcp_sessions_outlive_the_longest_handoff() {
    // A handoff without a progress token sends nothing for up to 600 s.
    assert!(burrowser_core::mcp::DEFAULT_SESSION_KEEP_ALIVE >= Duration::from_secs(600 + 120));
    const { assert!(burrowser_core::mcp::DEFAULT_MAX_SESSIONS >= 16) };
}

// Real time, scaled down (rmcp's session worker over real sockets does not let a paused clock
// auto-advance): a handoff that outlasts the idle keep-alive loses its result; the same handoff
// within it returns. With the default (15 min) the 600 s handoff is inside.
#[tokio::test]
async fn a_silent_handoff_longer_than_the_keep_alive_is_cut_off_and_one_within_it_returns() {
    let cut = long_handoff_result(Duration::from_millis(600), 1500).await;
    assert!(matches!(cut, Ok(None) | Err(_)), "{cut:?}");
    let r = long_handoff_result(Duration::from_millis(3000), 1500).await.unwrap().expect("a result");
    assert_eq!(Raw::tool_body(&r)["result"], "resolved", "{r}");
}

#[tokio::test]
async fn sessions_are_capped_by_closing_the_oldest_idle_one_and_end_on_delete() {
    let d = setup(vec![None], None);
    let srv = start_with(&d, burrowser_core::mcp::DEFAULT_SESSION_KEEP_ALIVE, 2).await;
    let a = Raw::connect(&srv.url).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    let b = Raw::connect(&srv.url).await;
    let opened = Raw::tool_body(&b.call("open_profile", json!({ "profile": "Person Bob" })).await.unwrap().unwrap());
    let bob = opened["sessionId"].as_str().unwrap().to_string();
    // A third session closes the least recently active one (a).
    let c = Raw::connect(&srv.url).await;
    assert_eq!(a.call("read_page", json!({ "sessionId": bob })).await.unwrap_err(), 404);
    assert!(b.call("read_page", json!({ "sessionId": bob })).await.unwrap().is_some());

    // DELETE ends b; the browser it used is released for its client.
    let del = reqwest::Client::new()
        .delete(&srv.url)
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("mcp-session-id", &b.sid)
        .header("mcp-protocol-version", "2025-06-18")
        .send()
        .await
        .unwrap();
    assert!(del.status().is_success(), "{}", del.status());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(*d.sessions.released.lock().unwrap(), vec![(bob.clone(), Some("curl".to_string()))]);
    assert_eq!(b.call("read_page", json!({ "sessionId": bob })).await.unwrap_err(), 404);
    let unauth = reqwest::Client::new().delete(&srv.url).header("mcp-session-id", &c.sid).send().await.unwrap();
    assert_eq!(unauth.status(), 401);
    assert!(c.call("read_page", json!({ "sessionId": bob })).await.unwrap().is_some(), "c still works");
    srv.close().await;
}

#[tokio::test]
async fn close_identity_on_a_person_opened_browser_only_detaches_and_is_not_released_again() {
    let d = setup(vec![None], None);
    let srv = start(&d, None).await;
    let c = Raw::connect(&srv.url).await;
    let opened = Raw::tool_body(&c.call("open_profile", json!({ "profile": "Person Carol" })).await.unwrap().unwrap());
    let sid = opened["sessionId"].as_str().unwrap().to_string();
    let r = Raw::tool_body(&c.call("close_profile", json!({ "sessionId": sid })).await.unwrap().unwrap());
    assert_eq!(r["closed"], false);
    assert_eq!(r["detached"], true);
    let own = Raw::tool_body(&c.call("open_profile", json!({ "profile": "Dave" })).await.unwrap().unwrap());
    let r = Raw::tool_body(&c.call("close_profile", json!({ "sessionId": own["sessionId"] })).await.unwrap().unwrap());
    assert_eq!(r, json!({ "closed": true }));
    srv.close().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(d.sessions.released.lock().unwrap().is_empty(), "closed or detached sessions are not released again");
}

#[tokio::test]
async fn requests_with_an_origin_header_are_refused() {
    let d = setup(vec![], None);
    let srv = start(&d, None).await;
    let r = raw_req(&srv.url, None).header("origin", "http://127.0.0.1:1234").body(INIT_BODY).send().await.unwrap();
    assert_eq!(r.status(), 403);
    let r = raw_req(&srv.url, None).header("origin", "null").body(INIT_BODY).send().await.unwrap();
    assert_eq!(r.status(), 403);
    assert_eq!(raw_req(&srv.url, None).body(INIT_BODY).send().await.unwrap().status(), 200);
    srv.close().await;
}

#[tokio::test]
async fn callers_are_told_apart_by_mcp_session_for_close_and_release() {
    let d = setup(vec![None], None);
    let srv = start(&d, None).await;
    let a = Raw::connect(&srv.url).await;
    let b = Raw::connect(&srv.url).await;
    let sa = Raw::tool_body(&a.call("open_profile", json!({ "profile": "Person Pat" })).await.unwrap().unwrap())["sessionId"].clone();
    Raw::tool_body(&b.call("open_profile", json!({ "profile": "Person Pat" })).await.unwrap().unwrap());
    let callers = d.sessions.callers.lock().unwrap().clone();
    assert_eq!(callers[0].mcp_session.as_deref(), Some(a.sid.as_str()));
    assert_eq!(callers[1].mcp_session.as_deref(), Some(b.sid.as_str()));
    assert_ne!(callers[0].key(), callers[1].key(), "same client name, different callers");
    assert_eq!(callers[0].client.as_deref(), Some("curl"));
    // a detaches: the close carries a's identity, not b's.
    a.call("close_profile", json!({ "sessionId": sa })).await.unwrap();
    assert_eq!(d.sessions.closers.lock().unwrap()[0].key(), callers[0].key());
    // b's MCP session ends: the release carries b's identity.
    reqwest::Client::new()
        .delete(&srv.url)
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("mcp-session-id", &b.sid)
        .header("mcp-protocol-version", "2025-06-18")
        .send()
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let rel = d.sessions.released_callers.lock().unwrap().clone();
    assert_eq!(rel.len(), 1);
    assert_eq!(rel[0].key(), callers[1].key());
    srv.close().await;
}

// --- final review: posting gate, cancelled requests end their handoff ---

#[tokio::test]
async fn a_click_on_a_posting_control_is_not_made_and_the_person_is_asked() {
    for sel in ["#post", "#reply"] {
        let d = setup(vec![None], None);
        let srv = start(&d, None).await;
        let (c, _) = connect(&srv.url).await;
        let sid = open(&c, "alice").await;
        let b = body(&c.call_tool(call("click", json!({ "sessionId": sid, "selector": sel }))).await.unwrap());
        assert_eq!(b["blocked"], "posting", "{sel}");
        assert_eq!(b["handoff"], json!({ "kind": "posting", "result": "resolved" }));
        assert!(b["hint"].as_str().unwrap().contains("do it themselves"));
        assert_eq!(d.sessions.page(&sid).clicks.load(Ordering::SeqCst), 0, "the agent's click is not made");
        let calls = d.handoff.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1.kind, HandoffKind::Posting);
        assert!(calls[0].1.note.as_deref().unwrap().contains(if sel == "#post" { "Post" } else { "回复" }));
        c.cancel().await.unwrap();
        srv.close().await;
    }
}

#[tokio::test]
async fn other_clicks_and_fills_pass_the_posting_gate_and_unreadable_labels_fail_open_with_a_warning() {
    let d = setup(vec![None], None);
    let warnings = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut o = McpServerOptions::new(0, TOKEN.into(), d.sessions.clone(), d.handoff.clone());
    o.probe = Some(d.probe.clone());
    let w = warnings.clone();
    o.on_warning = Some(Arc::new(move |m: String| w.lock().unwrap().push(m)));
    let srv = start_mcp_server(o).await.unwrap();
    let (c, _) = connect(&srv.url).await;
    let sid = open(&c, "alice").await;
    c.call_tool(call("click", json!({ "sessionId": sid, "selector": "#next" }))).await.unwrap();
    c.call_tool(call("fill", json!({ "sessionId": sid, "selector": "#post", "value": "hello" }))).await.unwrap();
    assert!(warnings.lock().unwrap().is_empty());
    c.call_tool(call("click", json!({ "sessionId": sid, "selector": "#broken" }))).await.unwrap();
    let page = d.sessions.page(&sid);
    assert_eq!(page.clicks.load(Ordering::SeqCst), 2);
    assert_eq!(page.fills.load(Ordering::SeqCst), 1);
    assert!(d.handoff.calls.lock().unwrap().is_empty());
    let w = warnings.lock().unwrap().clone();
    assert_eq!(w.len(), 1);
    assert!(w[0].contains("posting gate") && w[0].contains("#broken"), "{w:?}");
    c.cancel().await.unwrap();
    srv.close().await;
}

struct DropFlag(Arc<std::sync::atomic::AtomicBool>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

// A handoff that never ends by itself and records when its waiter goes away.
fn endless_handoff(dropped: Arc<std::sync::atomic::AtomicBool>) -> RunImpl {
    Arc::new(move || {
        let flag = DropFlag(dropped.clone());
        async move {
            let _flag = flag;
            std::future::pending::<()>().await;
            Ok(HandoffResult::Resolved)
        }
        .boxed()
    })
}

// rmcp drains a closed session's in-flight requests for up to 5 s, then cancels them.
async fn waits_until(flag: &std::sync::atomic::AtomicBool) -> bool {
    for _ in 0..400 {
        if flag.load(Ordering::SeqCst) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test]
async fn ending_the_mcp_session_ends_its_pending_handoff() {
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let d = setup(vec![None], Some(endless_handoff(dropped.clone())));
    let srv = start(&d, None).await;
    let c = Arc::new(Raw::connect(&srv.url).await);
    let sid = Raw::tool_body(&c.call("open_profile", json!({ "profile": "Alice" })).await.unwrap().unwrap())["sessionId"].clone();
    let c2 = c.clone();
    let pending = tokio::spawn(async move { c2.call("request_human", json!({ "sessionId": sid, "reason": "confirm" })).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(d.handoff.calls.lock().unwrap().len(), 1);
    assert!(!dropped.load(Ordering::SeqCst));
    let del = reqwest::Client::new()
        .delete(&srv.url)
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("mcp-session-id", &c.sid)
        .header("mcp-protocol-version", "2025-06-18")
        .send()
        .await
        .unwrap();
    assert!(del.status().is_success());
    assert!(waits_until(&dropped).await, "DELETE ends the pending handoff");
    pending.abort();
    srv.close().await;
}

#[tokio::test]
async fn a_cancelled_request_ends_its_pending_handoff() {
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let d = setup(vec![None], Some(endless_handoff(dropped.clone())));
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let sid = open(&c, "alice").await;
    let handle = c
        .send_cancellable_request(
            ClientRequest::CallToolRequest(Request::new(call("request_human", json!({ "sessionId": sid, "reason": "confirm" })))),
            PeerRequestOptions::no_options(),
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(d.handoff.calls.lock().unwrap().len(), 1);
    handle.cancel(None).await.unwrap();
    assert!(waits_until(&dropped).await, "notifications/cancelled ends the pending handoff");
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn a_client_that_goes_away_ends_its_pending_handoff() {
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let d = setup(vec![None], Some(endless_handoff(dropped.clone())));
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let sid = open(&c, "alice").await;
    let peer = c.peer().clone();
    let call_task = tokio::spawn(async move {
        peer.call_tool(call("request_human", json!({ "sessionId": sid, "reason": "confirm" }))).await
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(d.handoff.calls.lock().unwrap().len(), 1);
    // The client closes its MCP session (rmcp's client sends DELETE on cancel).
    c.cancel().await.unwrap();
    assert!(waits_until(&dropped).await, "a client that goes away ends the pending handoff");
    call_task.abort();
    srv.close().await;
}

#[tokio::test]
async fn a_dropped_connection_ends_its_pending_handoff() {
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let d = setup(vec![None], Some(endless_handoff(dropped.clone())));
    let srv = start(&d, None).await;
    let c = Arc::new(Raw::connect(&srv.url).await);
    let sid = Raw::tool_body(&c.call("open_profile", json!({ "profile": "Alice" })).await.unwrap().unwrap())["sessionId"].clone();
    let c2 = c.clone();
    let pending = tokio::spawn(async move { c2.call("request_human", json!({ "sessionId": sid, "reason": "confirm" })).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(d.handoff.calls.lock().unwrap().len(), 1);
    // The agent process dies: its HTTP connection closes without a DELETE.
    pending.abort();
    assert!(waits_until(&dropped).await, "a dropped connection ends the pending handoff");
    srv.close().await;
}

// ---- open_profile waits (sign-in to Burrowser before a browser can start) ----

#[tokio::test]
async fn open_identity_sends_progress_while_it_waits_for_sign_in() {
    let d = setup(vec![], None);
    *d.sessions.open_wait.lock().unwrap() = Some(Arc::new(|| {
        async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok(())
        }
        .boxed()
    }));
    let srv = start(&d, Some(40)).await;
    let (c, tc) = connect(&srv.url).await;
    let handle = c
        .send_cancellable_request(
            ClientRequest::CallToolRequest(Request::new(call("open_profile", json!({ "profile": "alice" })))),
            PeerRequestOptions::no_options(),
        )
        .await
        .unwrap();
    let resp = handle.await_response().await.unwrap();
    let ServerResult::CallToolResult(r) = resp else { panic!("unexpected response {resp:?}") };
    assert_eq!(body(&r)["sessionId"], "s1");
    let progress = tc.progress.lock().unwrap().clone();
    assert!(progress.len() >= 2, "{progress:?}");
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn open_identity_reports_a_missing_sign_in_as_a_clear_error() {
    let d = setup(vec![], None);
    *d.sessions.open_wait.lock().unwrap() = Some(Arc::new(|| {
        async { Err(CoreError::SignInRequired("The person is not signed in to Burrowser.".into())) }.boxed()
    }));
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let r = c.call_tool(call("open_profile", json!({ "profile": "alice" }))).await.unwrap();
    assert_eq!(r.is_error, Some(true));
    assert_eq!(r.content[0].as_text().unwrap().text, "The person is not signed in to Burrowser.");
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn a_cancelled_open_identity_stops_waiting_for_sign_in() {
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let d = setup(vec![], None);
    let flag = dropped.clone();
    *d.sessions.open_wait.lock().unwrap() = Some(Arc::new(move || {
        let guard = DropFlag(flag.clone());
        async move {
            let _guard = guard;
            std::future::pending::<()>().await;
            Ok(())
        }
        .boxed()
    }));
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let handle = c
        .send_cancellable_request(
            ClientRequest::CallToolRequest(Request::new(call("open_profile", json!({ "profile": "alice" })))),
            PeerRequestOptions::no_options(),
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!dropped.load(Ordering::SeqCst));
    handle.cancel(None).await.unwrap();
    assert!(waits_until(&dropped).await, "notifications/cancelled ends the wait");
    assert!(d.sessions.map.lock().unwrap().is_empty(), "nothing was opened");
    c.cancel().await.unwrap();
    srv.close().await;
}

// ---- run tokens: a conversation run may use only some identities ----

const RUN: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn known(d: &Deps) {
    *d.sessions.known.lock().unwrap() = vec![
        McpIdentity { id: "work".into(), name: "Work".into() },
        McpIdentity { id: "shop".into(), name: "Shop".into() },
        McpIdentity { id: "personal".into(), name: "Personal".into() },
    ];
}

fn text(r: &CallToolResult) -> String {
    r.content[0].as_text().unwrap().text.clone()
}

#[test]
fn secrets_are_compared_by_value_whatever_their_length() {
    assert!(secrets_match(b"abc", b"abc"));
    assert!(!secrets_match(b"abc", b"abd"));
    assert!(!secrets_match(b"abc", b"abcd"));
    assert!(!secrets_match(b"", b"a"));
    assert!(secrets_match(b"", b""));
}

#[test]
fn run_tokens_register_replace_and_revoke() {
    let t = RunTokens::default();
    assert!(t.is_empty());
    t.register("one", vec!["work".into()]);
    t.register("two", vec!["shop".into()]);
    t.register("one", vec!["shop".into()]);
    assert_eq!(t.len(), 2, "registering again replaces");
    assert!(t.revoke("one"));
    assert!(!t.revoke("one"));
    assert_eq!(t.len(), 1);
    t.revoke_all();
    assert!(t.is_empty());
}

#[tokio::test]
async fn a_run_token_lists_only_its_identities_and_the_main_token_all() {
    let d = setup(vec![], None);
    known(&d);
    let runs = Arc::new(RunTokens::default());
    runs.register(RUN, vec!["work".into(), "personal".into()]);
    let srv = start_with_runs(&d, None, runs).await;
    let (main, _) = connect(&srv.url).await;
    let r = main.call_tool(call("list_profiles", json!({}))).await.unwrap();
    let names: Vec<String> = body(&r)["profiles"].as_array().unwrap().iter().map(|i| i["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, ["Work", "Shop", "Personal"]);
    let (run, _) = connect_as(&srv.url, RUN).await;
    let r = run.call_tool(call("list_profiles", json!({}))).await.unwrap();
    assert_eq!(body(&r)["profiles"], json!([{ "name": "Work", "id": "work" }, { "name": "Personal", "id": "personal" }]));
    main.cancel().await.unwrap();
    run.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn a_run_token_cannot_open_other_identities_and_is_told_which_it_may_use() {
    let d = setup(vec![None], None);
    known(&d);
    let runs = Arc::new(RunTokens::default());
    runs.register(RUN, vec!["work".into(), "personal".into()]);
    let srv = start_with_runs(&d, None, runs).await;
    let (c, _) = connect_as(&srv.url, RUN).await;
    let r = c.call_tool(call("open_profile", json!({ "profile": "Shop" }))).await.unwrap();
    assert_eq!(r.is_error, Some(true));
    assert_eq!(
        text(&r),
        r#"This conversation may not use the profile "Shop". It may only use: "Work", "Personal". Call open_profile with one of them."#
    );
    // an unknown name is refused too, rather than creating an identity
    let r = c.call_tool(call("open_profile", json!({ "profile": "Brand new" }))).await.unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains(r#""Brand new""#));
    assert!(d.sessions.map.lock().unwrap().is_empty(), "nothing was opened");
    // in scope by name or by id
    assert_eq!(open(&c, "Work").await, "s1");
    assert_eq!(open(&c, "personal").await, "s2");
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn a_run_token_cannot_use_sessions_of_other_identities() {
    let d = setup(vec![None], None);
    known(&d);
    let runs = Arc::new(RunTokens::default());
    runs.register(RUN, vec!["work".into()]);
    let srv = start_with_runs(&d, None, runs).await;
    // a connected agent with the main token has the Shop browser open
    let (main, _) = connect(&srv.url).await;
    let shop = open(&main, "Shop").await;
    let (c, _) = connect_as(&srv.url, RUN).await;
    for (tool, args) in [
        ("navigate", json!({ "sessionId": shop, "url": "https://example.com/" })),
        ("read_page", json!({ "sessionId": shop })),
        ("click", json!({ "sessionId": shop, "selector": "#a" })),
        ("fill", json!({ "sessionId": shop, "selector": "#a", "value": "x" })),
        ("screenshot", json!({ "sessionId": shop })),
        ("request_human", json!({ "sessionId": shop, "reason": "help" })),
        ("close_profile", json!({ "sessionId": shop })),
    ] {
        let r = c.call_tool(call(tool, args)).await.unwrap();
        assert_eq!(r.is_error, Some(true), "{tool}");
        assert!(text(&r).contains(r#"It may only use: "Work"."#), "{tool}: {}", text(&r));
    }
    let page = d.sessions.page(&shop);
    assert_eq!(*page.current.lock().unwrap(), "about:blank");
    assert_eq!(page.clicks.load(Ordering::SeqCst) + page.fills.load(Ordering::SeqCst), 0);
    assert!(d.handoff.calls.lock().unwrap().is_empty());
    assert!(d.sessions.closers.lock().unwrap().is_empty());
    // its own identity works
    let work = open(&c, "Work").await;
    let r = c.call_tool(call("navigate", json!({ "sessionId": work, "url": "https://example.com/" }))).await.unwrap();
    assert_ne!(r.is_error, Some(true));
    main.cancel().await.unwrap();
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn a_revoked_run_token_is_refused_and_the_main_token_keeps_working() {
    let d = setup(vec![], None);
    known(&d);
    let runs = Arc::new(RunTokens::default());
    runs.register(RUN, vec!["work".into()]);
    let srv = start_with_runs(&d, None, runs.clone()).await;
    assert_eq!(post(&srv.url, Some(&format!("Bearer {RUN}"))).await, 200);
    assert_eq!(post(&srv.url, Some(&format!("Bearer {}", &RUN[..63]))).await, 401);
    assert!(runs.revoke(RUN));
    assert_eq!(post(&srv.url, Some(&format!("Bearer {RUN}"))).await, 401);
    assert_eq!(post(&srv.url, Some(&format!("Bearer {TOKEN}"))).await, 200);
    // registered while the server runs
    runs.register(RUN, vec![]);
    assert_eq!(post(&srv.url, Some(&format!("Bearer {RUN}"))).await, 200);
    runs.revoke_all();
    assert_eq!(post(&srv.url, Some(&format!("Bearer {RUN}"))).await, 401);
    srv.close().await;
}

#[tokio::test]
async fn of_two_identities_with_one_name_a_run_token_opens_the_one_in_scope() {
    let d = setup(vec![None], None);
    *d.sessions.known.lock().unwrap() = vec![
        McpIdentity { id: "shop".into(), name: "Shop".into() },
        McpIdentity { id: "shop-2".into(), name: "Shop".into() },
        McpIdentity { id: "work".into(), name: "Work".into() },
    ];
    let runs = Arc::new(RunTokens::default());
    runs.register(RUN, vec!["shop-2".into()]);
    let srv = start_with_runs(&d, None, runs).await;
    let (c, _) = connect_as(&srv.url, RUN).await;
    let sid = open(&c, "Shop").await;
    assert_eq!(d.sessions.map.lock().unwrap()[&sid].identity_id, "shop-2");
    // a refusal tells the two apart
    let r = c.call_tool(call("open_profile", json!({ "profile": "Work" }))).await.unwrap();
    assert!(text(&r).contains(r#"It may only use: "Shop" (id "shop-2")."#), "{}", text(&r));
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn a_scoped_open_that_lands_on_another_identity_is_undone() {
    // the open resolves names first: "shop-2" is also the name of the identity "work", so the
    // default open_scoped opens the wrong one; it must give it back and refuse
    let d = setup(vec![None], None);
    *d.sessions.known.lock().unwrap() = vec![
        McpIdentity { id: "work".into(), name: "shop-2".into() },
        McpIdentity { id: "shop-2".into(), name: "Shop".into() },
    ];
    let runs = Arc::new(RunTokens::default());
    runs.register(RUN, vec!["shop-2".into()]);
    let srv = start_with_runs(&d, None, runs).await;
    let (c, _) = connect_as(&srv.url, RUN).await;
    let r = c.call_tool(call("open_profile", json!({ "profile": "Shop" }))).await.unwrap();
    assert_eq!(r.is_error, Some(true));
    assert_eq!(text(&r), "That profile changed while it was opening. Try again.");
    assert_eq!(d.sessions.closers.lock().unwrap().len(), 1, "the browser it opened was closed or let go of");
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn browsers_a_run_opens_or_uses_are_noted_with_its_run_key_and_the_main_token_notes_none() {
    let d = setup(vec![None], None);
    known(&d);
    let runs = Arc::new(RunTokens::default());
    runs.register(RUN, vec!["work".into(), "shop".into()]);
    let srv = start_with_runs(&d, None, runs).await;
    let (main, _) = connect(&srv.url).await;
    let shop = open(&main, "Shop").await;
    let r = main.call_tool(call("navigate", json!({ "sessionId": shop, "url": "https://example.com/" }))).await.unwrap();
    assert_ne!(r.is_error, Some(true));
    assert!(d.sessions.runs.lock().unwrap().is_empty(), "the main token belongs to no run");
    let (c, _) = connect_as(&srv.url, RUN).await;
    let work = open(&c, "Work").await;
    let r = c.call_tool(call("read_page", json!({ "sessionId": shop }))).await.unwrap();
    assert_ne!(r.is_error, Some(true));
    let key = burrowser_core::mcp::run_key(RUN);
    assert_eq!(key.len(), 16);
    assert_ne!(key, burrowser_core::mcp::run_key("another"));
    assert_eq!(*d.sessions.runs.lock().unwrap(), vec![(work.clone(), key.clone()), (shop.clone(), key.clone())]);
    main.cancel().await.unwrap();
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn an_external_caller_sees_the_path_on_its_next_call() {
    let d = setup(vec![None], None);
    known(&d);
    let runs = Arc::new(RunTokens::default());
    runs.register(RUN, vec!["work".into()]);
    let srv = start_with_runs(&d, None, runs).await;
    let (main, _) = connect(&srv.url).await;
    let shop = open(&main, "Shop").await;
    let r = main.call_tool(call("click", json!({ "sessionId": shop, "selector": "#dl" }))).await.unwrap();
    assert_eq!(r.content.len(), 1, "nothing downloaded yet");

    // every use names the browser's latest user: the main token as itself, without a run
    let users = d.sessions.users.lock().unwrap().clone();
    assert_eq!(users.len(), 2, "open and click: {users:?}");
    assert!(users.iter().all(|(s, run, key)| *s == shop && run.is_none() && key.starts_with("session:")));
    let key = burrowser_core::downloads::mailbox_of(None, &users[0].2);

    // the download finished after the click returned: the next call, whatever it is, says where
    let file = std::path::PathBuf::from("/Users/x/My Project \u{9879}\u{76ee}/downloads/Q3 r\u{e9}sum\u{e9}.pdf");
    d.sessions.downloads.lock().unwrap().insert(key.clone(), vec![file.clone()]);
    let r = main.call_tool(call("read_page", json!({ "sessionId": shop }))).await.unwrap();
    assert_ne!(r.is_error, Some(true));
    assert_eq!(body(&r)["url"], json!("about:blank"), "the tool's own result comes first");
    assert_eq!(r.content.len(), 2);
    assert_eq!(r.content[1].as_text().unwrap().text, format!("Downloaded: {}", file.display()));
    // said once
    let r = main.call_tool(call("list_profiles", json!({}))).await.unwrap();
    assert_eq!(r.content.len(), 1);
    // an error result carries it too
    d.sessions.downloads.lock().unwrap().insert(key.clone(), vec![file.clone()]);
    let r = main.call_tool(call("read_page", json!({ "sessionId": "nope" }))).await.unwrap();
    assert_eq!(r.is_error, Some(true));
    assert_eq!(r.content.last().unwrap().as_text().unwrap().text, format!("Downloaded: {}", file.display()));

    // a run's use names its run key; it too learns where its download went (its conversation
    // also shows it), and another caller does not
    let (c, _) = connect_as(&srv.url, RUN).await;
    let work = open(&c, "Work").await;
    let run_user = d.sessions.users.lock().unwrap().last().cloned().unwrap();
    assert_eq!(run_user.0, work);
    assert_eq!(run_user.1.as_deref(), Some(burrowser_core::mcp::run_key(RUN).as_str()));
    let run_box = burrowser_core::downloads::mailbox_of(run_user.1.as_deref(), &run_user.2);
    assert_ne!(run_box, key);
    d.sessions.downloads.lock().unwrap().insert(run_box, vec![file.clone()]);
    let r = main.call_tool(call("list_profiles", json!({}))).await.unwrap();
    assert_eq!(r.content.len(), 1);
    let r = c.call_tool(call("read_page", json!({ "sessionId": work }))).await.unwrap();
    assert_eq!(r.content.len(), 2);
    assert_eq!(r.content[1].as_text().unwrap().text, format!("Downloaded: {}", file.display()));
    main.cancel().await.unwrap();
    c.cancel().await.unwrap();
    srv.close().await;
}

// ---- permission_prompt ----

struct FakeApprovals {
    calls: Mutex<Vec<(String, PermissionRequest)>>,
    answer: PermissionAnswer,
    delay: Duration,
}

#[async_trait]
impl McpApprovals for FakeApprovals {
    async fn ask(&self, run_key: &str, req: PermissionRequest) -> PermissionAnswer {
        self.calls.lock().unwrap().push((run_key.to_string(), req));
        tokio::time::sleep(self.delay).await;
        self.answer.clone()
    }
}

fn approvals(answer: PermissionAnswer, delay_ms: u64) -> Arc<FakeApprovals> {
    Arc::new(FakeApprovals { calls: Mutex::new(vec![]), answer, delay: Duration::from_millis(delay_ms) })
}

async fn start_asking(a: &Arc<FakeApprovals>, progress_ms: Option<u64>) -> (Deps, McpServerHandle) {
    let d = setup(vec![], None);
    let runs = Arc::new(RunTokens::default());
    runs.register(RUN, vec!["work".into()]);
    let srv = start_with_approvals(&d, progress_ms, runs, Some(a.clone())).await;
    (d, srv)
}

#[tokio::test]
async fn permission_prompt_is_listed_only_for_run_tokens() {
    let a = approvals(PermissionAnswer::Allow, 0);
    let (_d, srv) = start_asking(&a, None).await;
    let (main, _) = connect(&srv.url).await;
    let names: Vec<String> = main.list_all_tools().await.unwrap().into_iter().map(|t| t.name.to_string()).collect();
    assert_eq!(names.len(), 11);
    assert!(!names.iter().any(|n| n == "permission_prompt"));
    let (run, _) = connect_as(&srv.url, RUN).await;
    let tools = run.list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 12);
    let t = tools.iter().find(|t| t.name == "permission_prompt").expect("listed for a run");
    let props = t.input_schema.get("properties").unwrap();
    for k in ["tool_name", "input", "tool_use_id"] {
        assert!(props.get(k).is_some(), "{k}");
    }
    main.cancel().await.unwrap();
    run.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn permission_prompt_allows_with_the_original_input() {
    let a = approvals(PermissionAnswer::Allow, 0);
    let (_d, srv) = start_asking(&a, None).await;
    let (run, _) = connect_as(&srv.url, RUN).await;
    let input = json!({ "file_path": "/etc/hosts", "nested": { "n": [1, 2, 3], "s": "x" } });
    let r = run
        .call_tool(call("permission_prompt", json!({ "tool_name": "Read", "input": input, "tool_use_id": "toolu_1" })))
        .await
        .unwrap();
    assert_ne!(r.is_error, Some(true));
    assert_eq!(serde_json::from_str::<Value>(&text(&r)).unwrap(), json!({ "behavior": "allow", "updatedInput": input }));
    let calls = a.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, burrowser_core::mcp::run_key(RUN));
    assert_eq!(calls[0].1, PermissionRequest { id: "toolu_1".into(), tool: "Read".into(), input: input.clone() });
    run.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn permission_prompt_generates_an_id_when_tool_use_id_is_missing() {
    let a = approvals(PermissionAnswer::Allow, 0);
    let (_d, srv) = start_asking(&a, None).await;
    let (run, _) = connect_as(&srv.url, RUN).await;
    run.call_tool(call("permission_prompt", json!({ "tool_name": "Bash", "input": { "command": "ls" } }))).await.unwrap();
    let calls = a.calls.lock().unwrap().clone();
    assert!(!calls[0].1.id.is_empty());
    run.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn permission_prompt_denies_with_the_message() {
    let a = approvals(PermissionAnswer::Deny { message: "The person said no.".into() }, 0);
    let (_d, srv) = start_asking(&a, None).await;
    let (run, _) = connect_as(&srv.url, RUN).await;
    let r = run
        .call_tool(call("permission_prompt", json!({ "tool_name": "Bash", "input": { "command": "rm x" }, "tool_use_id": "t2" })))
        .await
        .unwrap();
    assert_ne!(r.is_error, Some(true));
    assert_eq!(serde_json::from_str::<Value>(&text(&r)).unwrap(), json!({ "behavior": "deny", "message": "The person said no." }));
    run.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn the_main_token_cannot_ask() {
    let a = approvals(PermissionAnswer::Allow, 0);
    let (_d, srv) = start_asking(&a, None).await;
    let (main, _) = connect(&srv.url).await;
    let r = main
        .call_tool(call("permission_prompt", json!({ "tool_name": "Read", "input": {}, "tool_use_id": "t" })))
        .await
        .unwrap();
    assert_eq!(r.is_error, Some(true));
    assert_eq!(text(&r), "Only a Burrowser run can ask for permission.");
    assert!(a.calls.lock().unwrap().is_empty());
    main.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn a_long_wait_keeps_the_session_alive() {
    // The answer comes after about three progress intervals.
    let a = approvals(PermissionAnswer::Allow, 150);
    let (_d, srv) = start_asking(&a, Some(40)).await;
    let (run, tc) = connect_as(&srv.url, RUN).await;
    let handle = run
        .send_cancellable_request(
            ClientRequest::CallToolRequest(Request::new(call(
                "permission_prompt",
                json!({ "tool_name": "Read", "input": { "file_path": "/x" }, "tool_use_id": "t3" }),
            ))),
            PeerRequestOptions::no_options(),
        )
        .await
        .unwrap();
    let resp = handle.await_response().await.unwrap();
    let ServerResult::CallToolResult(r) = resp else { panic!("unexpected response {resp:?}") };
    assert_eq!(body(&r)["behavior"], "allow");
    let progress = tc.progress.lock().unwrap().clone();
    assert!(progress.len() >= 3, "{progress:?}");
    run.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn permission_prompt_rejects_an_input_that_is_not_an_object() {
    let a = approvals(PermissionAnswer::Allow, 0);
    let (_d, srv) = start_asking(&a, None).await;
    let (run, _) = connect_as(&srv.url, RUN).await;
    for bad in [json!("rm -rf /"), json!([1, 2]), json!(null)] {
        let r = run.call_tool(call("permission_prompt", json!({ "tool_name": "Bash", "input": bad, "tool_use_id": "t4" }))).await;
        assert!(r.is_err(), "{bad} was accepted: {r:?}");
    }
    // a missing input is the same as null
    let r = run.call_tool(call("permission_prompt", json!({ "tool_name": "Bash", "tool_use_id": "t5" }))).await;
    assert!(r.is_err());
    assert!(a.calls.lock().unwrap().is_empty());
    run.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn permission_prompt_results_carry_no_downloads_and_leave_them_for_the_next_call() {
    let a = approvals(PermissionAnswer::Allow, 0);
    let (d, srv) = start_asking(&a, None).await;
    known(&d);
    let (run, _) = connect_as(&srv.url, RUN).await;
    let work = open(&run, "Work").await;
    let mailbox = burrowser_core::downloads::mailbox_of(Some(burrowser_core::mcp::run_key(RUN).as_str()), "");
    let file = std::path::PathBuf::from("/Users/x/downloads/a.pdf");
    d.sessions.downloads.lock().unwrap().insert(mailbox.clone(), vec![file.clone()]);
    // Claude Code expects exactly one text block holding the allow/deny JSON
    let r = run
        .call_tool(call("permission_prompt", json!({ "tool_name": "Read", "input": { "file_path": "/x" }, "tool_use_id": "t6" })))
        .await
        .unwrap();
    assert_eq!(r.content.len(), 1, "{r:?}");
    assert_eq!(body(&r)["behavior"], "allow");
    // the download waits for the run's next other call
    let r = run.call_tool(call("read_page", json!({ "sessionId": work }))).await.unwrap();
    assert_eq!(r.content.len(), 2);
    assert_eq!(r.content[1].as_text().unwrap().text, format!("Downloaded: {}", file.display()));
    run.cancel().await.unwrap();
    srv.close().await;
}

// Claude Code sends no progress token: a permission wait longer than the idle keep-alive must
// still get its answer (the person may take longer than 15 min to answer).
#[tokio::test]
async fn a_silent_permission_wait_longer_than_the_keep_alive_still_gets_its_answer() {
    let a = approvals(PermissionAnswer::Allow, 1500);
    let d = setup(vec![], None);
    let runs = Arc::new(RunTokens::default());
    runs.register(RUN, vec!["work".into()]);
    let mut o = McpServerOptions::new(0, TOKEN.into(), d.sessions.clone(), d.handoff.clone());
    o.run_tokens = runs;
    o.approvals = a.clone();
    o.session_keep_alive = Duration::from_millis(600);
    let srv = start_mcp_server(o).await.unwrap();
    let c = Raw::connect_as(&srv.url, RUN).await;
    let r = c
        .call("permission_prompt", json!({ "tool_name": "Read", "input": { "file_path": "/x" }, "tool_use_id": "t7" }))
        .await;
    let r = r.unwrap().expect("an answer");
    assert_eq!(Raw::tool_body(&r)["behavior"], "allow", "{r}");
    assert_eq!(a.calls.lock().unwrap().len(), 1);
    // once answered the session idles out as before
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let gone = c.call("list_profiles", json!({})).await;
    assert!(matches!(gone, Ok(None) | Err(_)), "{gone:?}");
    srv.close().await;
}

// ---- recipes ----

#[tokio::test]
async fn recipes_are_listed_with_what_they_take() {
    let d = setup(vec![], None);
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let b = body(&c.call_tool(call("list_recipes", json!({ "site": "reddit" }))).await.unwrap());
    let l = b["recipes"].as_array().unwrap();
    assert_eq!(l.len(), 3);
    let search = l.iter().find(|r| r["id"] == "reddit/search").unwrap();
    assert!(search["summary"].is_string());
    assert!(search["args"].as_array().unwrap().iter().any(|a| a["name"] == "query" && a["required"] == true));
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn a_recipe_opens_its_page_and_returns_its_data() {
    let d = setup(vec![], None);
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let sid = open(&c, "alice").await;
    let r = c.call_tool(call("run_recipe", json!({ "sessionId": sid, "recipe": "reddit/hot", "args": { "limit": 3 } }))).await.unwrap();
    let b = body(&r);
    assert_eq!(b["recipe"], "reddit/hot");
    assert_eq!(b["data"], json!({ "ran": true }));
    let page = d.sessions.map.lock().unwrap()[&sid].page.clone();
    assert_eq!(*page.current.lock().unwrap(), "https://www.reddit.com/");
    // It waits for the document only: heavy sites keep loading for a long time.
    assert!(page.log.lock().unwrap().contains(&"document".to_string()));
    let scripts = page.scripts.lock().unwrap().clone();
    assert_eq!(scripts.len(), 1);
    assert!(scripts[0].contains(r#""limit":3"#));

    // Wrong arguments are refused before anything is opened.
    *page.current.lock().unwrap() = "about:blank".into();
    let bad = c.call_tool(call("run_recipe", json!({ "sessionId": sid, "recipe": "reddit/hot", "args": { "limti": 3 } }))).await.unwrap();
    assert_eq!(bad.is_error, Some(true));
    assert_eq!(*page.current.lock().unwrap(), "about:blank");
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn a_recipe_does_not_run_on_another_site_than_its_own() {
    let d = setup(vec![], None);
    let srv = start(&d, None).await;
    let (c, _) = connect(&srv.url).await;
    let sid = open(&c, "alice").await;
    let page = d.sessions.map.lock().unwrap()[&sid].page.clone();
    *page.redirect.lock().unwrap() = Some("https://consent.example.com/x".into());
    let r = c.call_tool(call("run_recipe", json!({ "sessionId": sid, "recipe": "reddit/hot" }))).await.unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(r.content[0].as_text().unwrap().text.contains("consent.example.com"));
    assert!(page.scripts.lock().unwrap().is_empty());
    c.cancel().await.unwrap();
    srv.close().await;
}

#[tokio::test]
async fn a_captcha_on_a_recipes_page_goes_to_the_person_first() {
    for (result, ran) in [(HandoffResult::Resolved, 1), (HandoffResult::Timeout, 0)] {
        let imp: RunImpl = Arc::new(move || async move { Ok(result) }.boxed());
        let d = setup(vec![Some(HandoffKind::Captcha)], Some(imp));
        let srv = start(&d, None).await;
        let (c, _) = connect(&srv.url).await;
        let sid = open(&c, "alice").await;
        let r = c.call_tool(call("run_recipe", json!({ "sessionId": sid, "recipe": "reddit/hot" }))).await.unwrap();
        assert_eq!(body(&r)["handoff"]["result"], result.as_str());
        assert_eq!(d.handoff.calls.lock().unwrap().len(), 1);
        let page = d.sessions.map.lock().unwrap()[&sid].page.clone();
        assert_eq!(page.scripts.lock().unwrap().len(), ran);
        c.cancel().await.unwrap();
        srv.close().await;
    }
}

// The stdio bridge, for apps that can only start a local program.

struct Bridge {
    input: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    output: tokio::io::Lines<tokio::io::BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
}

impl Bridge {
    fn start(url: String, token: Option<&str>, wait: Duration) -> Self {
        use tokio::io::AsyncBufReadExt;
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        let token = token.map(str::to_string);
        let (r, w) = tokio::io::split(theirs);
        tokio::spawn(burrowser_core::bridge::run(move || url.clone(), move || token.clone(), wait, tokio::io::BufReader::new(r), w));
        let (r, w) = tokio::io::split(ours);
        Self { input: w, output: tokio::io::BufReader::new(r).lines() }
    }
    async fn send(&mut self, v: Value) {
        use tokio::io::AsyncWriteExt;
        self.input.write_all(format!("{v}\n").as_bytes()).await.unwrap();
    }
    /// The answer to `id`; anything else on the way (progress) is skipped.
    async fn answer(&mut self, id: u64) -> Value {
        loop {
            let line = tokio::time::timeout(Duration::from_secs(10), self.output.next_line()).await.expect("an answer").unwrap().expect("open");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == json!(id) {
                return v;
            }
        }
    }
    async fn hello(&mut self) -> Value {
        self.send(serde_json::from_str(INIT_BODY).unwrap()).await;
        let r = self.answer(1).await;
        self.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await;
        r
    }
}

fn tool_call(id: u64, name: &str, args: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": args } })
}

#[tokio::test]
async fn the_bridge_passes_tools_and_calls_through() {
    let d = setup(vec![None], None);
    let h = start(&d, None).await;
    let mut b = Bridge::start(h.url.clone(), Some(TOKEN), Duration::from_secs(2));
    assert!(b.hello().await["result"]["serverInfo"]["name"].is_string());
    b.send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).await;
    assert_eq!(b.answer(2).await["result"]["tools"].as_array().unwrap().len(), burrowser_core::mcp::TOOL_NAMES.len());
    b.send(tool_call(3, "open_profile", json!({ "profile": "Work" }))).await;
    let r = b.answer(3).await;
    assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("sessionId"), "{r}");
    h.close().await;
}

#[tokio::test]
async fn a_long_call_does_not_hold_up_the_next_one() {
    let d = setup(vec![Some(HandoffKind::Captcha)], Some(slow_handoff(1500)));
    let h = start(&d, None).await;
    let mut b = Bridge::start(h.url.clone(), Some(TOKEN), Duration::from_secs(2));
    b.hello().await;
    b.send(tool_call(2, "open_profile", json!({ "profile": "Work" }))).await;
    let opened: Value = serde_json::from_str(b.answer(2).await["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    b.send(tool_call(3, "request_human", json!({ "sessionId": opened["sessionId"], "reason": "sign in" }))).await;
    b.send(json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/list" })).await;
    let line = b.output.next_line().await.unwrap().unwrap();
    assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["id"], 4);
    assert!(b.answer(3).await["result"].is_object());
    h.close().await;
}

#[tokio::test]
async fn the_bridge_opens_a_new_session_after_burrowser_was_restarted() {
    let d = setup(vec![None], None);
    let h = start(&d, None).await;
    let port = h.port;
    let mut b = Bridge::start(h.url.clone(), Some(TOKEN), Duration::from_secs(5));
    b.hello().await;
    h.close().await;
    let mut o = McpServerOptions::new(port, TOKEN.into(), d.sessions.clone(), d.handoff.clone());
    o.probe = Some(d.probe.clone());
    let h = start_mcp_server(o).await.unwrap();
    b.send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).await;
    assert!(b.answer(2).await["result"]["tools"].is_array());
    h.close().await;
}

#[tokio::test]
async fn the_bridge_says_when_burrowser_is_not_running_or_was_never_set_up() {
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut b = Bridge::start(format!("http://127.0.0.1:{free}/mcp"), Some(TOKEN), Duration::from_millis(300));
    let r = b.hello().await;
    assert!(r["error"]["message"].as_str().unwrap().contains("Burrowser is not running"), "{r}");
    let mut b = Bridge::start(format!("http://127.0.0.1:{free}/mcp"), None, Duration::from_millis(300));
    assert!(b.hello().await["error"]["message"].as_str().unwrap().contains("Burrowser is not running"));
}
