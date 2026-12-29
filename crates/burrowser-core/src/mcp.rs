//! The MCP server agents talk to: Streamable HTTP on 127.0.0.1:<port>/mcp, Bearer token,
//! exactly nine tools (plus `permission_prompt` for run tokens). Clients on protocols before 2026-07-28 get an MCP session
//! (`Mcp-Session-Id`, so `clientInfo.name` from `initialize` is known on later calls); newer
//! clients are served statelessly with per-request metadata. MCP sessions are kept for
//! `session_keep_alive` of inactivity (longer than a handoff), at most `max_sessions` at once
//! (the oldest idle one is closed first), and end on DELETE. Requests that carry an `Origin`
//! header are refused. Browser sessions live in `McpSessions`, not in an MCP session.
//!
//! Besides the main token (full access, used by connected agents) the server accepts run
//! tokens registered by the shell for one conversation run ([`RunTokens`]). A run token is
//! scoped to a set of identity ids: `list_profiles` shows only those, `open_profile` refuses
//! the others, and tools taking a session id refuse sessions of the others.
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, JsonObject,
    ListToolsResult, NumberOrString, PaginatedRequestParams, ProgressNotificationParam, ProgressToken, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::local::{LocalSessionManager, SessionConfig};
use crate::mcp_capped::CappedSessions;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio_util::sync::CancellationToken;

use crate::detectors::{classify, PageSnapshot};
use crate::error::{CoreError, Result};
use crate::handoff::{HandoffReason, ProbeFn};
use crate::types::{HandoffKind, HandoffResult};

pub const SERVER_NAME: &str = "burrowser";
pub const LOGIN_HINT: &str = "login form detected; call request_human if you do not have credentials";
pub const PAYMENT_HINT: &str = "payment page: call request_human so the person confirms the payment";
pub const POSTING_HINT: &str =
    "this click would post or send something; the person was asked to do it themselves. Read the page to see what they did";
pub const MAX_TEXT: usize = 8000;
/// Largest recipe result handed to an agent, in bytes of JSON.
pub const MAX_RECIPE_RESULT: usize = 100_000;
/// Progress messages while a tool call waits for the person.
pub const PROGRESS_HANDOFF: &str = "waiting for the person to finish in the browser";
pub const PROGRESS_OPEN: &str = "opening the browser; the person may need to sign in to Burrowser first, or Burrowser may still be downloading its browser engine";
pub const DEFAULT_MCP_PORT: u16 = 47800;
pub const TOOL_NAMES: [&str; 11] = [
    "list_profiles",
    "open_profile",
    "navigate",
    "read_page",
    "click",
    "fill",
    "screenshot",
    "list_recipes",
    "run_recipe",
    "request_human",
    "close_profile",
];

/// The page operations the server needs.
#[async_trait]
pub trait McpPage: Send + Sync {
    async fn url(&self) -> Result<String>;
    async fn title(&self) -> Result<String>;
    async fn goto(&self, url: &str) -> Result<()>;
    /// Like `goto`, but returns once the document is there, with images and widgets still loading.
    async fn goto_document(&self, url: &str) -> Result<()>;
    async fn click(&self, selector: &str) -> Result<()>;
    async fn fill(&self, selector: &str, value: &str) -> Result<()>;
    async fn screenshot(&self) -> Result<Vec<u8>>;
    async fn inner_text(&self, selector: &str) -> Result<String>;
    async fn wait_for_load(&self, timeout: Duration) -> Result<()>;
    async fn snapshot(&self) -> Result<PageSnapshot>;
    /// Evaluates a script of ours where the page cannot see it and returns its JSON value.
    async fn run_script(&self, script: &str) -> Result<Value>;
    /// Labels of the element `selector` names and of the control around it, for the posting
    /// gate (`detectors::ACTION_LABELS_FN`). Waits for the element like `click`.
    async fn action_labels(&self, _selector: &str) -> Result<Vec<String>> {
        Ok(vec![])
    }
}

/// Who is calling: the MCP session (`Mcp-Session-Id`, None for stateless requests) and the
/// client's `clientInfo.name`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpCaller {
    pub mcp_session: Option<String>,
    pub client: Option<String>,
}

impl McpCaller {
    /// Identifies this caller's marks: its MCP session, or for stateless requests its name.
    pub fn key(&self) -> String {
        match &self.mcp_session {
            Some(s) => format!("session:{s}"),
            None => format!("stateless:{}", self.client.as_deref().unwrap_or("")),
        }
    }
}

/// What `close_profile` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseOutcome {
    /// The browser was closed.
    Closed,
    /// The browser belongs to the person: the agent let go of it and it stays open.
    Detached,
}

#[async_trait]
pub trait McpSession: Send + Sync {
    fn id(&self) -> String;
    /// Display name of the session's identity.
    fn identity(&self) -> String;
    /// Id of the session's identity (for run-token scopes). Defaults to the name.
    fn identity_id(&self) -> String {
        self.identity()
    }
    fn page(&self) -> Arc<dyn McpPage>;
    /// `caller`: who asks; on a browser the person opened only the caller's own mark is dropped.
    async fn close(&self, caller: &McpCaller) -> Result<CloseOutcome>;
}

/// An identity as `list_profiles` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpIdentity {
    pub id: String,
    pub name: String,
}

/// The identity `name_or_id` names, the way `open_profile` looks it up: exact name first,
/// then id (see `Profiles::resolve_or_create`).
pub fn find_identity<'a>(list: &'a [McpIdentity], name_or_id: &str) -> Option<&'a McpIdentity> {
    let wanted = name_or_id.trim();
    list.iter().find(|i| i.name == wanted).or_else(|| list.iter().find(|i| i.id == name_or_id))
}

#[async_trait]
pub trait McpSessions: Send + Sync {
    /// Every identity, oldest first.
    fn identities(&self) -> Result<Vec<McpIdentity>> {
        Ok(vec![])
    }
    async fn open(&self, identity: &str, caller: &McpCaller) -> Result<Arc<dyn McpSession>>;
    /// Opens the identity with this id for a caller limited to `allowed` ids; never creates an
    /// identity. Implementations should check and open atomically; this default opens, then
    /// refuses and closes (or lets go of) a session outside `allowed`.
    async fn open_scoped(&self, identity_id: &str, allowed: &[String], caller: &McpCaller) -> Result<Arc<dyn McpSession>> {
        if !allowed.iter().any(|a| a == identity_id) {
            return Err(CoreError::OutOfScope(format!("the profile {identity_id} is not in this conversation's scope")));
        }
        let s = self.open(identity_id, caller).await?;
        if !allowed.iter().any(|a| *a == s.identity_id()) {
            let _ = s.close(caller).await;
            return Err(CoreError::OutOfScope("That profile changed while it was opening. Try again.".into()));
        }
        Ok(s)
    }
    fn get(&self, id: &str) -> Result<Arc<dyn McpSession>>;
    /// The MCP session of `caller` that opened browser session `session_id` has ended
    /// (DELETE, idle timeout, eviction or server stop).
    fn release(&self, _session_id: &str, _caller: &McpCaller) {}
    /// A conversation run (`run_key`) opened or used browser session `session_id`.
    fn note_run(&self, _session_id: &str, _run: &str) {}
    /// `caller` (of run `run`, or on the main token when None) opened or is about to use browser
    /// session `session_id`: it is the browser's latest user, which decides where downloads go.
    /// Awaited before the tool runs, so a download the tool starts already goes there.
    async fn note_user(&self, _session_id: &str, _run: Option<&str>, _caller: &McpCaller) {}
    /// Downloads finished since its last tool call for run `run`, or (main token, `run` None)
    /// for `caller`; taken once. Runs are told apart by run key, never by client name.
    fn take_downloads(&self, _caller: &McpCaller, _run: Option<&str>) -> Vec<std::path::PathBuf> {
        Vec::new()
    }
}

#[async_trait]
pub trait McpHandoff: Send + Sync {
    async fn run(&self, session_id: &str, reason: HandoffReason) -> Result<HandoffResult>;
}

/// What Claude Code asks through `permission_prompt`: a tool call outside what the project
/// allows. `id` is Claude's tool_use_id (generated when it sends none).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionRequest {
    pub id: String,
    pub tool: String,
    pub input: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionAnswer {
    Allow,
    Deny { message: String },
}

/// Asks the person on behalf of a run (`run_key` as in [`run_key`]). May wait a long time.
#[async_trait]
pub trait McpApprovals: Send + Sync {
    async fn ask(&self, run_key: &str, req: PermissionRequest) -> PermissionAnswer;
}

/// The default: nobody can be asked, so everything is denied.
pub struct DenyAllApprovals;

#[async_trait]
impl McpApprovals for DenyAllApprovals {
    async fn ask(&self, _run_key: &str, _req: PermissionRequest) -> PermissionAnswer {
        PermissionAnswer::Deny { message: "Burrowser can't ask the person right now.".into() }
    }
}

pub struct McpServerOptions {
    /// Idle time after which an MCP session is closed. Longer than the 600 s handoff timeout:
    /// a handoff without a progress token sends nothing while it waits.
    pub session_keep_alive: Duration,
    /// Most MCP sessions kept at once; a new one closes the least recently active idle one.
    pub max_sessions: usize,
    pub port: u16,
    pub token: String,
    pub sessions: Arc<dyn McpSessions>,
    pub handoff: Arc<dyn McpHandoff>,
    /// Classifies the session's current page. Defaults to classify(page.snapshot()).
    pub probe: Option<ProbeFn>,
    /// Interval of progress notifications while a handoff is pending.
    pub progress_ms: u64,
    /// Delay before the single probe retry.
    pub probe_retry_ms: u64,
    /// Receives warnings (e.g. the posting gate could not read a control's label).
    pub on_warning: Option<WarnFn>,
    /// Run tokens accepted besides `token`, each limited to some identities.
    pub run_tokens: Arc<RunTokens>,
    /// Answers `permission_prompt` (run tokens only).
    pub approvals: Arc<dyn McpApprovals>,
}

pub type WarnFn = Arc<dyn Fn(String) + Send + Sync>;

/// Compares two secrets in constant time: both are hashed to fixed-length digests first, so
/// neither their content nor their length leaks through timing.
pub fn secrets_match(a: &[u8], b: &[u8]) -> bool {
    bool::from(digest(a).ct_eq(&digest(b)))
}

/// What a request may touch, from the token it carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// The main token: every identity.
    Full,
    /// A run token: only these identity ids.
    Only(Arc<[String]>),
}

impl Scope {
    fn allows(&self, identity_id: &str) -> bool {
        match self {
            Scope::Full => true,
            Scope::Only(ids) => ids.iter().any(|i| i == identity_id),
        }
    }
}

/// Tokens for single conversation runs, each scoped to a set of identity ids. Only digests of
/// `Bearer <token>` are kept, in memory; nothing is written to disk.
#[derive(Default)]
pub struct RunTokens(std::sync::Mutex<Vec<RunToken>>);

/// Digest of `Bearer <token>` and the identity ids it may use.
type RunToken = ([u8; 32], Arc<[String]>);

impl RunTokens {
    /// Accepts `token` for these identity ids until it is revoked. Registering the same token
    /// again replaces its scope.
    pub fn register(&self, token: &str, identity_ids: Vec<String>) {
        let d = bearer_digest(token);
        let mut list = self.0.lock().unwrap();
        list.retain(|(k, _)| !bool::from(k.ct_eq(&d)));
        list.push((d, identity_ids.into()));
    }

    /// Stops accepting `token`. True when it was registered.
    pub fn revoke(&self, token: &str) -> bool {
        let d = bearer_digest(token);
        let mut list = self.0.lock().unwrap();
        let before = list.len();
        list.retain(|(k, _)| !bool::from(k.ct_eq(&d)));
        list.len() != before
    }

    pub fn revoke_all(&self) {
        self.0.lock().unwrap().clear();
    }

    pub fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The scope of the token whose header digest this is. Every entry is compared (no early
    /// exit), each in constant time.
    fn scope_of(&self, header_digest: &[u8; 32]) -> Option<Arc<[String]>> {
        let mut found = None;
        for (k, ids) in self.0.lock().unwrap().iter() {
            if bool::from(k.ct_eq(header_digest)) {
                found = Some(ids.clone());
            }
        }
        found
    }
}

/// A short, stable label for a run token, derived from it one way: lets the shell tell which
/// browsers a conversation run opened or used without the core keeping the token.
pub fn run_key(token: &str) -> String {
    key_of_digest(&bearer_digest(token))
}

fn key_of_digest(d: &[u8; 32]) -> String {
    let k = digest(&[b"burrowser-run:".as_slice(), d.as_slice()].concat());
    k[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// Request extension: the key of the run token that authorized this request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunKey(pub Arc<str>);

fn run_of(ctx: &RequestContext<RoleServer>) -> Option<Arc<str>> {
    ctx.extensions.get::<axum::http::request::Parts>().and_then(|p| p.extensions.get::<RunKey>()).map(|r| r.0.clone())
}

fn bearer_digest(token: &str) -> [u8; 32] {
    digest(format!("Bearer {token}").as_bytes())
}
impl McpServerOptions {
    pub fn new(port: u16, token: String, sessions: Arc<dyn McpSessions>, handoff: Arc<dyn McpHandoff>) -> Self {
        McpServerOptions {
            session_keep_alive: DEFAULT_SESSION_KEEP_ALIVE,
            max_sessions: DEFAULT_MAX_SESSIONS,
            port,
            token,
            sessions,
            handoff,
            probe: None,
            progress_ms: 15_000,
            probe_retry_ms: 500,
            on_warning: None,
            run_tokens: Arc::new(RunTokens::default()),
            approvals: Arc::new(DenyAllApprovals),
        }
    }
}

pub struct McpServerHandle {
    pub url: String,
    pub port: u16,
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

impl McpServerHandle {
    pub async fn close(self) {
        self.cancel.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.task).await;
    }
}

fn host_of(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(u) => match (u.host_str(), u.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_string(),
            _ => String::new(),
        },
        Err(_) => String::new(),
    }
}

fn ok(value: Value) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(value.to_string())])
}

fn fail(message: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message)])
}

fn merge(mut a: Map<String, Value>, b: Map<String, Value>) -> Value {
    a.extend(b);
    Value::Object(a)
}

struct McpState {
    sessions: Arc<dyn McpSessions>,
    handoff: Arc<dyn McpHandoff>,
    raw_probe: ProbeFn,
    progress_ms: u64,
    probe_retry_ms: u64,
    on_warning: Option<WarnFn>,
    approvals: Arc<dyn McpApprovals>,
    session_keep_alive: Duration,
}

pub const DEFAULT_SESSION_KEEP_ALIVE: Duration = Duration::from_secs(15 * 60);
pub const DEFAULT_MAX_SESSIONS: usize = 64;

#[derive(Clone)]
struct BurrowserMcp {
    st: Arc<McpState>,
    track: Arc<ClientTrack>,
}

/// Browser sessions opened through one MCP session; released when that MCP session ends
/// (the handler is dropped with it). Stateless requests are not tracked.
struct ClientTrack {
    sessions: Arc<dyn McpSessions>,
    used: std::sync::Mutex<HashMap<String, McpCaller>>,
}

/// The caller of a request.
fn caller_of(ctx: &RequestContext<RoleServer>) -> McpCaller {
    let mcp_session = ctx
        .extensions
        .get::<axum::http::request::Parts>()
        .and_then(|p| p.headers.get("mcp-session-id"))
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    // From `initialize` (clientInfo) or, for clients without it, the request metadata.
    let client = ctx.client_info().map(|i| i.name).filter(|n| !n.trim().is_empty());
    McpCaller { mcp_session, client }
}

impl ClientTrack {
    fn note(&self, session_id: &str, caller: &McpCaller) {
        if caller.mcp_session.is_some() {
            self.used.lock().unwrap().insert(session_id.to_string(), caller.clone());
        }
    }

    fn forget(&self, session_id: &str) {
        self.used.lock().unwrap().remove(session_id);
    }
}

impl Drop for ClientTrack {
    fn drop(&mut self) {
        for (sid, caller) in self.used.lock().unwrap().drain() {
            self.sessions.release(&sid, &caller);
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdentityArgs {
    profile: String,
}

#[derive(Deserialize)]
struct ListRecipesArgs {
    #[serde(default)]
    site: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunRecipeArgs {
    session_id: String,
    recipe: String,
    #[serde(default)]
    args: Map<String, Value>,
}

/// The scope the auth layer put on this request. A request that somehow has none may touch
/// nothing.
fn scope_of(ctx: &RequestContext<RoleServer>) -> Scope {
    ctx.extensions
        .get::<axum::http::request::Parts>()
        .and_then(|p| p.extensions.get::<Scope>())
        .cloned()
        .unwrap_or_else(|| Scope::Only(Arc::from(Vec::new())))
}

/// `"Shop", "Work"`; a name another identity also has gets its id: `"Shop" (id "shop-2")`.
fn labels(list: &[McpIdentity], all: &[McpIdentity]) -> String {
    list.iter()
        .map(|i| {
            let name = quoted(std::slice::from_ref(&i.name));
            if all.iter().any(|o| o.id != i.id && o.name == i.name) {
                format!("{name} (id {})", quoted(std::slice::from_ref(&i.id)))
            } else {
                name
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `"Shop", "Work"` for an error message.
fn quoted(names: &[String]) -> String {
    names.iter().map(|n| serde_json::to_string(n).expect("string serializes")).collect::<Vec<_>>().join(", ")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionArgs {
    session_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NavigateArgs {
    session_id: String,
    url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClickArgs {
    session_id: String,
    selector: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FillArgs {
    session_id: String,
    selector: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HumanArgs {
    session_id: String,
    reason: String,
}

fn schema(props: Value, required: &[&str]) -> Arc<JsonObject> {
    let v = json!({ "type": "object", "properties": props, "required": required, "additionalProperties": false });
    match v {
        Value::Object(m) => Arc::new(m),
        _ => unreachable!(),
    }
}

pub fn tools() -> Vec<Tool> {
    let sid = json!({ "type": "string", "description": "Session id returned by open_profile" });
    vec![
        Tool::new(
            "list_profiles",
            "List the browser profiles you may use: each is a persistent browser with its own device fingerprint and sign-ins. Pass a name to open_profile.",
            schema(json!({}), &[]),
        ),
        Tool::new(
            "open_profile",
            "Open the browser of the named profile. The window stays hidden. Returns a sessionId. If nobody is signed in to Burrowser, the person is asked to sign in and the call waits for them. When this connection may only use some profiles, others are refused.",
            schema(json!({ "profile": { "type": "string", "minLength": 1, "description": "Profile name" } }), &["profile"]),
        ),
        Tool::new(
            "navigate",
            "Load a URL. If a captcha or payment page is detected, a human is asked to handle it and the call waits for them.",
            schema(json!({ "sessionId": sid, "url": { "type": "string", "description": "Absolute URL" } }), &["sessionId", "url"]),
        ),
        Tool::new(
            "read_page",
            format!("Return url, title and visible text (first {MAX_TEXT} characters) of the current page. Same handoff behavior as navigate."),
            schema(json!({ "sessionId": sid }), &["sessionId"]),
        ),
        Tool::new(
            "click",
            "Click the element matching a CSS selector. Refused on payment pages (call request_human). A click on a control that posts or sends (Post, Send, Reply, Publish, Share, Comment, Submit, ...) is not made: the person is asked to do it themselves and the call waits for them. Same handoff behavior as navigate.",
            schema(json!({ "sessionId": sid, "selector": { "type": "string" } }), &["sessionId", "selector"]),
        ),
        Tool::new(
            "fill",
            "Fill an input matching a CSS selector. Refused on payment pages (call request_human). Same handoff behavior as navigate.",
            schema(
                json!({ "sessionId": sid, "selector": { "type": "string" }, "value": { "type": "string" } }),
                &["sessionId", "selector", "value"],
            ),
        ),
        Tool::new("screenshot", "PNG screenshot of the current page.", schema(json!({ "sessionId": sid }), &["sessionId"])),
        Tool::new(
            "list_recipes",
            "List site recipes: ready-made readers for popular sites (search results, posts, products, packages) that return JSON. Prefer one over reading a page yourself. Each row has the id and arguments for run_recipe.",
            schema(json!({ "site": { "type": "string", "description": "Only this site, for example reddit" } }), &[]),
        ),
        Tool::new(
            "run_recipe",
            "Run one recipe in this browser and return its data as JSON. It opens the site in the current tab, with the profile's own sign-ins, and only reads. Same handoff behavior as navigate.",
            schema(
                json!({
                    "sessionId": sid,
                    "recipe": { "type": "string", "description": "Recipe id from list_recipes, for example reddit/hot" },
                    "args": { "type": "object", "description": "Arguments of the recipe, as list_recipes shows them" }
                }),
                &["sessionId", "recipe"],
            ),
        ),
        Tool::new(
            "request_human",
            "Ask the human to take over this browser window (login, unusual verification). Waits until they finish, give up or close it.",
            schema(json!({ "sessionId": sid, "reason": { "type": "string", "description": "Shown to the human" } }), &["sessionId", "reason"]),
        ),
        Tool::new(
            "close_profile",
            "Close the browser of this session. The profile and its sign-ins are kept.",
            schema(json!({ "sessionId": sid }), &["sessionId"]),
        ),
    ]
}

/// The tool Claude Code's `--permission-prompt-tool` calls; listed for run tokens only.
pub const PERMISSION_TOOL: &str = "permission_prompt";
pub const PROGRESS_PERMISSION: &str = "waiting for the person to answer in Burrowser";

fn permission_tool() -> Tool {
    Tool::new(
        PERMISSION_TOOL,
        "Asks the person in Burrowser whether a tool call outside the project may go ahead. Meant for Claude Code's --permission-prompt-tool.",
        schema(
            json!({
                "tool_name": { "type": "string", "description": "The tool that wants to run" },
                "input": { "type": "object", "description": "The input of that tool call" },
                "tool_use_id": { "type": "string", "description": "Id of the tool call" }
            }),
            &["tool_name", "input"],
        ),
    )
}

#[derive(Deserialize)]
struct PermissionArgs {
    tool_name: String,
    #[serde(default)]
    input: Value,
    #[serde(default)]
    tool_use_id: Option<String>,
}

fn args<T: for<'de> Deserialize<'de>>(a: &Option<JsonObject>) -> std::result::Result<T, ErrorData> {
    let v = Value::Object(a.clone().unwrap_or_default());
    serde_json::from_value(v).map_err(|e| ErrorData::invalid_params(format!("invalid arguments: {e}"), None))
}

impl McpState {
    /// The identities this scope may use, oldest first.
    fn allowed(&self, scope: &Scope) -> Result<Vec<McpIdentity>> {
        Ok(self.sessions.identities()?.into_iter().filter(|i| scope.allows(&i.id)).collect())
    }

    /// For a scoped caller, the id of the identity `name_or_id` names among the ones it may use
    /// (exact name, then id; so of two identities called "Shop" the one in scope is found).
    /// None for the main token. Refuses anything else, naming what it may use.
    fn resolve_open(&self, scope: &Scope, name_or_id: &str) -> Result<Option<(String, Arc<[String]>)>> {
        let Scope::Only(ids) = scope else { return Ok(None) };
        let all = self.sessions.identities()?;
        let in_scope: Vec<McpIdentity> = all.iter().filter(|i| scope.allows(&i.id)).cloned().collect();
        if let Some(i) = find_identity(&in_scope, name_or_id) {
            return Ok(Some((i.id.clone(), ids.clone())));
        }
        let asked = quoted(&[name_or_id.to_string()]);
        Err(CoreError::OutOfScope(if in_scope.is_empty() {
            format!("This conversation may not use the profile {asked}, and no profile is left that it may use.")
        } else {
            format!(
                "This conversation may not use the profile {asked}. It may only use: {}. Call open_profile with one of them.",
                labels(&in_scope, &all)
            )
        }))
    }

    /// The session, if this scope may use its identity.
    fn session(&self, scope: &Scope, id: &str) -> Result<Arc<dyn McpSession>> {
        let s = self.sessions.get(id)?;
        if !scope.allows(&s.identity_id()) {
            let all = self.sessions.identities()?;
            let in_scope: Vec<McpIdentity> = all.iter().filter(|i| scope.allows(&i.id)).cloned().collect();
            return Err(CoreError::OutOfScope(format!(
                "Session {id} belongs to a profile this conversation may not use. It may only use: {}.",
                labels(&in_scope, &all)
            )));
        }
        Ok(s)
    }

    // One retry: a probe often fails while the page is mid-navigation. A second failure
    // counts as "nothing detected".
    async fn probe(&self, id: &str) -> Option<HandoffKind> {
        match (self.raw_probe)(id.to_string()).await {
            Ok(k) => k,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(self.probe_retry_ms)).await;
                (self.raw_probe)(id.to_string()).await.unwrap_or(None)
            }
        }
    }

    // Keeps long waits (handoffs, sign-in before a browser opens) visible to the client when it
    // asked for progress.
    async fn with_progress<T>(
        &self,
        ctx: &RequestContext<RoleServer>,
        message: &'static str,
        work: impl std::future::Future<Output = T>,
    ) -> T {
        let (token, every) = match ctx.meta.get_progress_token() {
            Some(token) => (token, Duration::from_millis(self.progress_ms)),
            // Claude Code asks for permission without a progress token, and the person may take
            // longer than the idle keep-alive to answer. rmcp ends a session after keep_alive
            // without server or client activity, so the wait sends a notification now and then
            // under a token of its own: it goes to the session's standalone stream, which nobody
            // reads (GET is refused), but it counts as activity.
            None if message == PROGRESS_PERMISSION => (
                ProgressToken(NumberOrString::String(format!("burrowser-keep-alive-{}", uuid::Uuid::new_v4()).into())),
                (self.session_keep_alive / 3).max(Duration::from_millis(10)),
            ),
            None => return work.await,
        };
        let peer = ctx.peer.clone();
        // Aborted on drop too, so a cancelled request does not leave the ticker running.
        struct AbortOnDrop(tokio::task::JoinHandle<()>);
        impl Drop for AbortOnDrop {
            fn drop(&mut self) {
                self.0.abort();
            }
        }
        let _ticker = AbortOnDrop(tokio::spawn(async move {
            let mut iv = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
            let mut n = 0u32;
            loop {
                iv.tick().await;
                n += 1;
                let p = ProgressNotificationParam::new(token.clone(), f64::from(n)).with_message(message);
                let _ = peer.notify_progress(p).await;
            }
        }));
        work.await
    }

    // The page may be gone (e.g. a handoff ended 'closed'); that must not hide the result.
    async fn summary(&self, page: &Arc<dyn McpPage>) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("url".into(), json!(page.url().await.unwrap_or_default()));
        m.insert("title".into(), json!(page.title().await.unwrap_or_default()));
        m
    }

    // After an action or read: automatic handoff for captcha/payment, only a hint for login.
    async fn inspect(&self, id: &str, page: &Arc<dyn McpPage>, ctx: &RequestContext<RoleServer>) -> Result<Map<String, Value>> {
        let _ = page.wait_for_load(Duration::from_millis(5000)).await;
        let mut m = Map::new();
        match self.probe(id).await {
            Some(kind @ (HandoffKind::Captcha | HandoffKind::Payment)) => {
                let host = host_of(&page.url().await.unwrap_or_default());
                let result = self.run_handoff(ctx, id, HandoffReason { kind, host, note: None }).await?;
                m.insert("handoff".into(), json!({ "kind": kind.as_str(), "result": result.as_str() }));
            }
            Some(HandoffKind::Login) => {
                m.insert("hint".into(), json!(LOGIN_HINT));
            }
            _ => {}
        }
        Ok(m)
    }

    async fn after_action(&self, id: &str, page: &Arc<dyn McpPage>, ctx: &RequestContext<RoleServer>) -> Result<CallToolResult> {
        let found = self.inspect(id, page, ctx).await?;
        Ok(ok(merge(self.summary(page).await, found)))
    }

    /// Runs a handoff for this request. If the request is cancelled (notifications/cancelled),
    /// its connection drops or its MCP session ends (DELETE, eviction; rmcp cancels in-flight
    /// requests after a drain of up to 5 s), the handoff ends as `cancelled`: dropping the `run`
    /// future tells the coordinator.
    async fn run_handoff(&self, ctx: &RequestContext<RoleServer>, id: &str, reason: HandoffReason) -> Result<HandoffResult> {
        self.while_wanted(ctx, PROGRESS_HANDOFF, self.handoff.run(id, reason)).await
    }

    /// Runs `work` with progress notifications until it ends or the request goes away
    /// (cancelled, connection dropped, MCP session ended); then `work` is dropped.
    async fn while_wanted<T>(
        &self,
        ctx: &RequestContext<RoleServer>,
        message: &'static str,
        work: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        let gone = ctx
            .extensions
            .get::<axum::http::request::Parts>()
            .and_then(|p| p.extensions.get::<ConnectionGone>())
            .map(|g| g.0.clone())
            .unwrap_or_default();
        tokio::select! {
            r = self.with_progress(ctx, message, work) => r,
            _ = ctx.ct.cancelled() => Err(CoreError::Handoff("the request was cancelled".into())),
            _ = gone.cancelled() => Err(CoreError::Handoff("the client went away".into())),
        }
    }

    fn warn(&self, message: String) {
        if let Some(f) = &self.on_warning {
            f(message);
        }
    }

    // Posting or sending needs a person (project rule): the agent's click is not made; the person
    // is asked to do it themselves. A heuristic on the control's labels (detectors::POSTING_WORDS);
    // if they cannot be read the click goes ahead (like the payment gate) with a warning.
    async fn posting_gate(
        &self,
        id: &str,
        page: &Arc<dyn McpPage>,
        selector: &str,
        ctx: &RequestContext<RoleServer>,
    ) -> Result<Option<CallToolResult>> {
        let labels = match page.action_labels(selector).await {
            Ok(l) => l,
            Err(e) => {
                self.warn(format!("posting gate: could not read the labels of {selector} ({e}); the click goes ahead"));
                return Ok(None);
            }
        };
        let Some(word) = crate::detectors::posting_word_in(&labels) else { return Ok(None) };
        let host = host_of(&page.url().await.unwrap_or_default());
        let label = labels.iter().find(|l| crate::detectors::posting_word(l).is_some()).cloned().unwrap_or_default();
        let note = format!("The agent wants to click \"{}\". Posting and sending are up to you: do it yourself if you want it, then click Done.", label.chars().take(60).collect::<String>());
        let reason = HandoffReason { kind: HandoffKind::Posting, host, note: Some(note) };
        let result = self.run_handoff(ctx, id, reason).await?;
        let mut m = Map::new();
        m.insert("blocked".into(), json!("posting"));
        m.insert("word".into(), json!(word));
        m.insert("handoff".into(), json!({ "kind": "posting", "result": result.as_str() }));
        m.insert("hint".into(), json!(POSTING_HINT));
        Ok(Some(ok(merge(m, self.summary(page).await))))
    }

    // Irreversible input on a payment page needs a person: refuse and say what to do.
    async fn payment_gate(&self, id: &str, page: &Arc<dyn McpPage>) -> Option<CallToolResult> {
        if self.probe(id).await != Some(HandoffKind::Payment) {
            return None;
        }
        let mut m = Map::new();
        m.insert("blocked".into(), json!("payment"));
        m.insert("hint".into(), json!(PAYMENT_HINT));
        Some(ok(merge(m, self.summary(page).await)))
    }

    /// Opens the recipe's page like `navigate` (a captcha goes to the person first), then reads it.
    async fn run_recipe(&self, p: RunRecipeArgs, scope: &Scope, ctx: &RequestContext<RoleServer>) -> Result<CallToolResult> {
        let recipe = crate::recipes::find(&p.recipe)?;
        let given = recipe.arguments(&p.args)?;
        let session = self.session(scope, &p.session_id)?;
        let page = session.page();
        page.goto_document(&recipe.entry_url(&given)).await?;
        let mut m = Map::from_iter([("recipe".to_string(), json!(recipe.id))]);
        m.extend(self.inspect(&p.session_id, &page, ctx).await?);
        if m.get("handoff").is_some_and(|h| h["result"] != HandoffResult::Resolved.as_str()) {
            return Ok(ok(merge(m, self.summary(&page).await)));
        }
        let host = host_of(&page.url().await?);
        if !recipe.allows_host(&host) {
            return Err(CoreError::Page(format!(
                "{} did not run: the site led to {host}, not to its own page. It may want the person to sign in or accept something; look with read_page or screenshot, or call request_human.",
                recipe.id
            )));
        }
        let data = page.run_script(&recipe.script(&given, &session.identity())).await.map_err(|e| {
            let hint = if recipe.needs_sign_in {
                "This profile must be signed in to the site: call request_human for that, then run the recipe again."
            } else {
                "The page is open in the browser: look with screenshot. If the site asks for a check, call request_human, then run the recipe again."
            };
            CoreError::Page(format!("{}: {e}. {hint}", recipe.id))
        })?;
        if data.to_string().len() > MAX_RECIPE_RESULT {
            return Err(CoreError::Page(format!("{} returned too much data. Ask for less, for example with a smaller limit.", recipe.id)));
        }
        m.insert("data".into(), data);
        Ok(ok(Value::Object(m)))
    }

    async fn dispatch(
        &self,
        req: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
        track: &ClientTrack,
    ) -> std::result::Result<Result<CallToolResult>, ErrorData> {
        let a = &req.arguments;
        let scope = scope_of(&ctx);
        let run = run_of(&ctx);
        // A caller that touches a browser it may use is its latest user; a run's browser is also
        // shown in its conversation.
        if let Some(sid) = a.as_ref().and_then(|m| m.get("sessionId")).and_then(|v| v.as_str()) {
            if self.session(&scope, sid).is_ok() {
                if let Some(run) = &run {
                    self.sessions.note_run(sid, run);
                }
                self.sessions.note_user(sid, run.as_deref(), &caller_of(&ctx)).await;
            }
        }
        Ok(match req.name.as_ref() {
            "list_profiles" => {
                self.allowed(&scope).map(|l| {
                    ok(json!({ "profiles": l.into_iter().map(|i| json!({ "name": i.name, "id": i.id })).collect::<Vec<_>>() }))
                })
            }
            "open_profile" => {
                let p: IdentityArgs = args(a)?;
                if p.profile.is_empty() {
                    return Err(ErrorData::invalid_params("profile name must not be empty", None));
                }
                async {
                    let target = self.resolve_open(&scope, &p.profile)?;
                    let caller = caller_of(&ctx);
                    // Opening can wait for the person to sign in to Burrowser (up to the handoff
                    // budget); a request that goes away stops waiting. A scoped caller opens by
                    // id, checked against its scope where the identity is opened.
                    let s = match &target {
                        None => self.while_wanted(&ctx, PROGRESS_OPEN, self.sessions.open(&p.profile, &caller)).await?,
                        Some((id, allowed)) => {
                            self.while_wanted(&ctx, PROGRESS_OPEN, self.sessions.open_scoped(id, allowed, &caller)).await?
                        }
                    };
                    track.note(&s.id(), &caller);
                    if let Some(run) = &run {
                        self.sessions.note_run(&s.id(), run);
                    }
                    self.sessions.note_user(&s.id(), run.as_deref(), &caller).await;
                    Ok(ok(json!({ "sessionId": s.id(), "profile": s.identity() })))
                }
                .await
            }
            "navigate" => {
                let p: NavigateArgs = args(a)?;
                async {
                    let page = self.session(&scope, &p.session_id)?.page();
                    page.goto(&p.url).await?;
                    self.after_action(&p.session_id, &page, &ctx).await
                }
                .await
            }
            "read_page" => {
                let p: SessionArgs = args(a)?;
                async {
                    let page = self.session(&scope, &p.session_id)?.page();
                    let found = self.inspect(&p.session_id, &page, &ctx).await?;
                    let text: String = page.inner_text("body").await.unwrap_or_default().chars().take(MAX_TEXT).collect();
                    let mut m = self.summary(&page).await;
                    m.insert("text".into(), json!(text));
                    Ok(ok(merge(m, found)))
                }
                .await
            }
            "click" => {
                let p: ClickArgs = args(a)?;
                async {
                    let page = self.session(&scope, &p.session_id)?.page();
                    if let Some(blocked) = self.payment_gate(&p.session_id, &page).await {
                        return Ok(blocked);
                    }
                    if let Some(blocked) = self.posting_gate(&p.session_id, &page, &p.selector, &ctx).await? {
                        return Ok(blocked);
                    }
                    page.click(&p.selector).await?;
                    self.after_action(&p.session_id, &page, &ctx).await
                }
                .await
            }
            "fill" => {
                let p: FillArgs = args(a)?;
                async {
                    let page = self.session(&scope, &p.session_id)?.page();
                    if let Some(blocked) = self.payment_gate(&p.session_id, &page).await {
                        return Ok(blocked);
                    }
                    page.fill(&p.selector, &p.value).await?;
                    self.after_action(&p.session_id, &page, &ctx).await
                }
                .await
            }
            "screenshot" => {
                let p: SessionArgs = args(a)?;
                async {
                    let png = self.session(&scope, &p.session_id)?.page().screenshot().await?;
                    let data = base64::engine::general_purpose::STANDARD.encode(png);
                    Ok(CallToolResult::success(vec![ContentBlock::image(data, "image/png")]))
                }
                .await
            }
            "list_recipes" => {
                let p: ListRecipesArgs = args(a)?;
                let l: Vec<Value> = crate::recipes::list(p.site.as_deref()).into_iter().map(|r| r.describe()).collect();
                Ok(ok(json!({ "recipes": l })))
            }
            "run_recipe" => {
                let p: RunRecipeArgs = args(a)?;
                self.run_recipe(p, &scope, &ctx).await
            }
            "request_human" => {
                let p: HumanArgs = args(a)?;
                async {
                    let page = self.session(&scope, &p.session_id)?.page();
                    let host = host_of(&page.url().await.unwrap_or_default());
                    let reason = HandoffReason { kind: HandoffKind::Manual, host, note: Some(p.reason.clone()) };
                    let result = self.run_handoff(&ctx, &p.session_id, reason).await?;
                    let mut m = Map::new();
                    m.insert("result".into(), json!(result.as_str()));
                    Ok(ok(merge(m, self.summary(&page).await)))
                }
                .await
            }
            "close_profile" => {
                let p: SessionArgs = args(a)?;
                async {
                    let outcome = self.session(&scope, &p.session_id)?.close(&caller_of(&ctx)).await?;
                    track.forget(&p.session_id);
                    Ok(ok(match outcome {
                        CloseOutcome::Closed => json!({ "closed": true }),
                        CloseOutcome::Detached => json!({
                            "closed": false,
                            "detached": true,
                            "note": "This browser was opened by the person, so it stays open. You no longer use it."
                        }),
                    }))
                }
                .await
            }
            PERMISSION_TOOL => {
                let Some(run) = run.as_ref() else {
                    return Ok(Err(CoreError::OutOfScope("Only a Burrowser run can ask for permission.".into())));
                };
                let p: PermissionArgs = args(a)?;
                if !p.input.is_object() {
                    return Err(ErrorData::invalid_params("input must be a JSON object", None));
                }
                let id = p.tool_use_id.filter(|i| !i.is_empty()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                let req = PermissionRequest { id, tool: p.tool_name, input: p.input };
                let input = req.input.clone();
                let answer = self.while_wanted(&ctx, PROGRESS_PERMISSION, async { Ok(self.approvals.ask(run, req).await) }).await;
                answer.map(|ans| {
                    ok(match ans {
                        PermissionAnswer::Allow => json!({ "behavior": "allow", "updatedInput": input }),
                        PermissionAnswer::Deny { message } => json!({ "behavior": "deny", "message": message }),
                    })
                })
            }
            other => return Err(ErrorData::invalid_params(format!("unknown tool: {other}"), None)),
        })
    }
}

impl ServerHandler for BurrowserMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, env!("CARGO_PKG_VERSION")))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, ErrorData> {
        let mut list = tools();
        if run_of(&context).is_some() {
            list.push(permission_tool());
        }
        Ok(ListToolsResult::with_all_items(list))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, ErrorData> {
        let caller = caller_of(&context);
        let run = run_of(&context);
        // Claude Code reads a permission_prompt result as exactly one text block (the allow/deny
        // JSON), so downloads wait for the caller's next other call.
        let carries_downloads = request.name != PERMISSION_TOOL;
        // Any failure inside a tool becomes an MCP error result, not a protocol error.
        let r = self.st.dispatch(request, context, &self.track).await?;
        let mut result = r.unwrap_or_else(|e: CoreError| fail(e.to_string()));
        // The agent learns where its downloads went with its next result (a run's are also shown
        // in its conversation).
        let downloads = if carries_downloads { self.st.sessions.take_downloads(&caller, run.as_deref()) } else { vec![] };
        for path in downloads {
            result.content.push(ContentBlock::text(format!("Downloaded: {}", path.display())));
        }
        Ok(result.into())
    }
}

fn digest(s: &[u8]) -> [u8; 32] {
    Sha256::digest(s).into()
}

fn json_error(status: StatusCode, message: &str, extra: Option<(header::HeaderName, &'static str)>) -> Response {
    let body = json!({ "jsonrpc": "2.0", "error": { "code": -32000, "message": message }, "id": null }).to_string();
    let mut r = (status, [(header::CONTENT_TYPE, "application/json")], Body::from(body)).into_response();
    if let Some((k, v)) = extra {
        r.headers_mut().insert(k, HeaderValue::from_static(v));
    }
    r
}

/// The main token's digest and the run tokens.
#[derive(Clone)]
struct AuthState {
    main: Arc<[u8; 32]>,
    runs: Arc<RunTokens>,
}

async fn auth(State(st): State<AuthState>, req: Request, next: Next) -> Response {
    // Compare fixed-length digests so neither content nor length leaks through timing; the run
    // tokens are checked whether or not the main token matched.
    let got = req.headers().get(header::AUTHORIZATION).map(|v| digest(v.as_bytes()));
    let mut run_key = None;
    let scope = got.and_then(|g| {
        let main = bool::from(g.ct_eq(st.main.as_ref()));
        let run = st.runs.scope_of(&g);
        if main {
            Some(Scope::Full)
        } else {
            run_key = run.as_ref().map(|_| RunKey(key_of_digest(&g).into()));
            run.map(Scope::Only)
        }
    });
    let Some(scope) = scope else {
        return json_error(StatusCode::UNAUTHORIZED, "Unauthorized", Some((header::WWW_AUTHENTICATE, "Bearer")));
    };
    // POST carries MCP messages, DELETE ends an MCP session; no standalone SSE stream (GET).
    if req.method() != Method::POST && req.method() != Method::DELETE {
        return json_error(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed", Some((header::ALLOW, "POST, DELETE")));
    }
    let mut req = req;
    req.extensions_mut().insert(scope);
    if let Some(k) = run_key {
        req.extensions_mut().insert(k);
    }
    let gone = tokio_util::sync::CancellationToken::new();
    req.extensions_mut().insert(ConnectionGone(gone.clone()));
    let resp = next.run(req).await;
    // A tool call's response streams (SSE). If the client drops the connection before it ends
    // (no DELETE: the agent died), the stream is dropped and the request's handoff ends. There is
    // no resume (GET is refused), so nobody could receive the result anyway.
    let streaming = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/event-stream"));
    if !streaming {
        return resp;
    }
    let (parts, body) = resp.into_parts();
    let guard = gone.drop_guard();
    let stream = futures_util::StreamExt::map(body.into_data_stream(), move |chunk| {
        let _ = &guard;
        chunk
    });
    Response::from_parts(parts, axum::body::Body::from_stream(stream))
}

/// Cancelled when the HTTP response of the request carrying it is dropped (sent or abandoned).
#[derive(Clone)]
struct ConnectionGone(tokio_util::sync::CancellationToken);

async fn not_found() -> Response {
    json_error(StatusCode::NOT_FOUND, "Not found", None)
}

/// Starts the MCP server on 127.0.0.1:<port>/mcp (port 0 picks a free port).
/// Every request must carry `Authorization: Bearer <token>`, checked before any MCP handling.
pub async fn start_mcp_server(opts: McpServerOptions) -> Result<McpServerHandle> {
    let sessions = opts.sessions.clone();
    let raw_probe: ProbeFn = opts.probe.clone().unwrap_or_else(|| {
        Arc::new(move |id: String| {
            let sessions = sessions.clone();
            Box::pin(async move {
                let page = sessions.get(&id)?.page();
                Ok(classify(&page.snapshot().await?))
            })
        })
    });
    let st = Arc::new(McpState {
        sessions: opts.sessions,
        handoff: opts.handoff,
        raw_probe,
        progress_ms: opts.progress_ms,
        probe_retry_ms: opts.probe_retry_ms,
        on_warning: opts.on_warning.clone(),
        approvals: opts.approvals.clone(),
        session_keep_alive: opts.session_keep_alive,
    });

    let listener = tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, opts.port))).await?;
    let port = listener.local_addr()?.port();
    let cancel = CancellationToken::new();
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(true)
        // Agents are not browsers: any request with an Origin header is refused.
        .enforce_origin_validation()
        .with_json_response(false)
        .with_allowed_hosts([format!("127.0.0.1:{port}"), format!("localhost:{port}"), "127.0.0.1".into(), "localhost".into()])
        .with_cancellation_token(cancel.child_token());
    let mut session_config = SessionConfig::default();
    session_config.keep_alive = Some(opts.session_keep_alive);
    let mut local = LocalSessionManager::default();
    local.session_config = session_config;
    let manager = CappedSessions::new(local, opts.max_sessions);
    let service = StreamableHttpService::new(
        move || {
            let track = Arc::new(ClientTrack { sessions: st.sessions.clone(), used: Default::default() });
            Ok(BurrowserMcp { st: st.clone(), track })
        },
        Arc::new(manager),
        config,
    );
    let auth_state = AuthState { main: Arc::new(bearer_digest(&opts.token)), runs: opts.run_tokens.clone() };
    let router = axum::Router::new()
        .route_service("/mcp", service)
        .route_layer(middleware::from_fn_with_state(auth_state, auth))
        .fallback(not_found);
    let ct = cancel.clone();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).with_graceful_shutdown(async move { ct.cancelled_owned().await }).await;
    });
    Ok(McpServerHandle { url: format!("http://127.0.0.1:{port}/mcp"), port, cancel, task })
}
