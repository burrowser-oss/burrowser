//! A stdio MCP server that passes every message to the running app's local HTTP server and its
//! answers back. For agents whose config can only start a local program (Claude Desktop).
//!
//! It holds no state of its own beyond the HTTP session, which it opens again when the app was
//! restarted, so the agent does not have to be.

use reqwest::StatusCode;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, Mutex};

const RETRY_EVERY: Duration = Duration::from_millis(250);
const GRACE: Duration = Duration::from_secs(2);
const NOT_RUNNING: &str = "Burrowser is not running. Ask the person to open the Burrowser app, then try again.";

struct Bridge<U, T> {
    http: reqwest::Client,
    /// Both read for every request: the app writes them when it first starts, and the port can change.
    url: U,
    token: T,
    /// How long to wait for the app to come up.
    wait: Duration,
    session: Mutex<Option<String>>,
    /// The agent's own `initialize`, sent again to open a new session.
    hello: Mutex<Option<Value>>,
    out: mpsc::UnboundedSender<String>,
}

/// Serves until `input` ends.
pub async fn run<U, T, R, W>(url: U, token: T, wait: Duration, input: R, mut output: W)
where
    U: Fn() -> String + Send + Sync + 'static,
    T: Fn() -> Option<String> + Send + Sync + 'static,
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let Ok(http) = reqwest::Client::builder().no_proxy().build() else { return };
    let (out, mut lines) = mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        while let Some(l) = lines.recv().await {
            if output.write_all(format!("{l}\n").as_bytes()).await.is_err() || output.flush().await.is_err() {
                return;
            }
        }
    });
    let b = Arc::new(Bridge { http, url, token, wait, session: Mutex::default(), hello: Mutex::default(), out });
    let mut calls = tokio::task::JoinSet::new();
    let mut input = input.lines();
    while let Ok(Some(line)) = input.next_line().await {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        if msg["method"] == "initialize" {
            *b.hello.lock().await = Some(msg.clone());
            *b.session.lock().await = None;
            b.pass(msg).await;
        } else if msg.get("id").is_some() && msg.get("method").is_some() {
            // a call may take minutes (a person signing in); the next one does not wait for it
            let b = b.clone();
            calls.spawn(async move { b.pass(msg).await });
            while calls.try_join_next().is_some() {}
        } else {
            b.pass(msg).await;
        }
    }
    // the agent is gone: finish what is nearly done, drop the rest
    let _ = tokio::time::timeout(GRACE, async { while calls.join_next().await.is_some() {} }).await;
    calls.shutdown().await;
    b.goodbye().await;
    drop(b);
    let _ = tokio::time::timeout(GRACE, writer).await;
}

impl<U: Fn() -> String + Send + Sync, T: Fn() -> Option<String> + Send + Sync> Bridge<U, T> {
    /// Sends one message and hands back what comes of it; a request always gets an answer.
    async fn pass(&self, msg: Value) {
        if let Err(why) = self.exchange(&msg).await {
            if let (Some(id), true) = (msg.get("id"), msg.get("method").is_some()) {
                let _ = self.out.send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": why } }).to_string());
            }
        }
    }

    async fn exchange(&self, msg: &Value) -> Result<(), String> {
        let used = self.session.lock().await.clone();
        let mut r = self.post(msg, used.as_deref()).await?;
        if used.is_some() && matches!(r.status(), StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY) {
            let session = self.reopen(used).await?;
            r = self.post(msg, session.as_deref()).await?;
        }
        if r.status() == StatusCode::UNAUTHORIZED {
            return Err("Burrowser did not accept this connection. Ask the person to connect the agent again in Burrowser.".into());
        }
        if !r.status().is_success() {
            return Err(format!("Burrowser could not answer (HTTP {}).", r.status().as_u16()));
        }
        if msg["method"] == "initialize" {
            *self.session.lock().await = session_of(&r);
        }
        self.relay(r).await
    }

    async fn post(&self, msg: &Value, session: Option<&str>) -> Result<reqwest::Response, String> {
        let deadline = Instant::now() + self.wait;
        loop {
            if let Some(token) = (self.token)() {
                let mut q = self
                    .http
                    .post((self.url)())
                    .bearer_auth(token)
                    .header("content-type", "application/json")
                    .header("accept", "application/json, text/event-stream");
                if let Some(s) = session {
                    q = q.header("mcp-session-id", s);
                }
                match q.body(msg.to_string()).send().await {
                    Ok(r) => return Ok(r),
                    Err(e) if !e.is_connect() => return Err("The connection to Burrowser was interrupted. Try again.".into()),
                    Err(_) => {}
                }
            }
            if Instant::now() >= deadline {
                return Err(NOT_RUNNING.into());
            }
            tokio::time::sleep(RETRY_EVERY).await;
        }
    }

    /// Opens a new session unless another call already did.
    async fn reopen(&self, old: Option<String>) -> Result<Option<String>, String> {
        let mut session = self.session.lock().await;
        if *session != old {
            return Ok(session.clone());
        }
        let hello = self.hello.lock().await.clone().ok_or("The agent did not say hello first.")?;
        let r = self.post(&hello, None).await?;
        if !r.status().is_success() {
            return Err(format!("Burrowser could not answer (HTTP {}).", r.status().as_u16()));
        }
        *session = session_of(&r);
        let ready = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        self.post(&ready, session.as_deref()).await?;
        Ok(session.clone())
    }

    /// Hands every JSON-RPC message in the answer to the agent, one per line.
    async fn relay(&self, mut r: reqwest::Response) -> Result<(), String> {
        let events = r.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|t| t.starts_with("text/event-stream"));
        let lost = |_| "The connection to Burrowser was interrupted. Try again.".to_string();
        if !events {
            let body = r.bytes().await.map_err(lost)?;
            if let Ok(v) = serde_json::from_slice::<Value>(&body) {
                let _ = self.out.send(v.to_string());
            }
            return Ok(());
        }
        let mut buf: Vec<u8> = vec![];
        while let Some(chunk) = r.chunk().await.map_err(lost)? {
            buf.extend_from_slice(&chunk);
            while let Some(end) = buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buf.drain(..=end).collect();
                let Some(data) = line.strip_prefix(b"data:") else { continue };
                if let Ok(v) = serde_json::from_slice::<Value>(data) {
                    let _ = self.out.send(v.to_string());
                }
            }
        }
        Ok(())
    }

    async fn goodbye(&self) {
        if let (Some(s), Some(token)) = (self.session.lock().await.clone(), (self.token)()) {
            let q = self.http.delete((self.url)()).bearer_auth(token).header("mcp-session-id", s).timeout(Duration::from_secs(2));
            let _ = q.send().await;
        }
    }
}

fn session_of(r: &reqwest::Response) -> Option<String> {
    r.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()).map(str::to_string)
}
