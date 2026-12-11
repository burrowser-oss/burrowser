//! A small CDP client over one connection to the browser (the debugging pipe, or a WebSocket
//! as fallback), with flattened target sessions. Hand-written so that Burrowser sends exactly
//! the commands it needs: no auto-attach to every target, no `Runtime.enable` anywhere, no
//! `waitForDebuggerOnStart` (driver traces that anti-bot scripts look for). Page scripts run in
//! an isolated world only (see `page`).
pub mod page;
pub mod screencast;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;

use crate::error::{CoreError, Result};

pub use page::CdpPage;
pub use screencast::{LiveFrame, LiveFrameSource, LiveView, LiveViewOptions};

/// Sends one CDP command and returns its result.
#[async_trait]
pub trait CdpSend: Send + Sync {
    async fn send(&self, method: &str, params: Value) -> Result<Value>;
}

/// A CDP event. `session_id` is set for events of an attached target.
#[derive(Debug, Clone)]
pub struct CdpEvent {
    pub method: String,
    pub params: Value,
    pub session_id: Option<String>,
}

pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>>;

enum Outgoing {
    Text(String),
    Close,
}

/// One CDP connection to the browser: the `--remote-debugging-pipe` pair (NUL-delimited JSON)
/// or, as a fallback, a WebSocket to `webSocketDebuggerUrl`.
pub struct CdpConnection {
    next_id: AtomicU64,
    out: mpsc::UnboundedSender<Outgoing>,
    pending: Pending,
    events: broadcast::Sender<CdpEvent>,
    closed: Arc<watch::Sender<bool>>,
    timeout: Duration,
}

/// Routes one incoming message: a command result to its waiter, an event to subscribers.
fn dispatch(text: &[u8], pending: &Pending, events: &broadcast::Sender<CdpEvent>) {
    let Ok(v) = serde_json::from_slice::<Value>(text) else { return };
    if let Some(id) = v.get("id").and_then(Value::as_u64) {
        let tx = pending.lock().unwrap().remove(&id);
        if let Some(tx) = tx {
            let r = match v.get("error") {
                Some(e) => Err(CoreError::Cdp(
                    e.get("message").and_then(Value::as_str).unwrap_or("unknown CDP error").to_string(),
                )),
                None => Ok(v.get("result").cloned().unwrap_or(json!({}))),
            };
            let _ = tx.send(r);
        }
    } else if let Some(method) = v.get("method").and_then(Value::as_str) {
        let _ = events.send(CdpEvent {
            method: method.to_string(),
            params: v.get("params").cloned().unwrap_or(Value::Null),
            session_id: v.get("sessionId").and_then(Value::as_str).map(str::to_string),
        });
    }
}

fn shut(closed: &watch::Sender<bool>, pending: &Pending) {
    closed.send_replace(true);
    let drained: Vec<_> = pending.lock().unwrap().drain().collect();
    for (_, tx) in drained {
        let _ = tx.send(Err(CoreError::Cdp("browser connection closed".into())));
    }
}

impl CdpConnection {
    fn parts() -> (Pending, broadcast::Sender<CdpEvent>, Arc<watch::Sender<bool>>) {
        (Arc::new(Mutex::new(HashMap::new())), broadcast::channel(1024).0, Arc::new(watch::channel(false).0))
    }

    fn assemble(
        out: mpsc::UnboundedSender<Outgoing>,
        pending: Pending,
        events: broadcast::Sender<CdpEvent>,
        closed: Arc<watch::Sender<bool>>,
    ) -> Arc<CdpConnection> {
        Arc::new(CdpConnection { next_id: AtomicU64::new(1), out, pending, events, closed, timeout: DEFAULT_COMMAND_TIMEOUT })
    }

    /// Speaks CDP over a pipe pair: each message is one JSON text followed by a NUL byte
    /// (Chromium's `--remote-debugging-pipe` framing). `reader` carries the browser's output.
    pub fn from_pipe<R, W>(reader: R, mut writer: W) -> Arc<CdpConnection>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (pending, events, closed) = Self::parts();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Outgoing>();
        let wr_closed = closed.clone();
        let wr_pending = pending.clone();
        tokio::spawn(async move {
            while let Some(m) = out_rx.recv().await {
                let Outgoing::Text(t) = m else { break };
                let mut buf = t.into_bytes();
                buf.push(0);
                if writer.write_all(&buf).await.is_err() || writer.flush().await.is_err() {
                    break;
                }
            }
            let _ = writer.shutdown().await;
            // A failed write means the browser end is gone.
            shut(&wr_closed, &wr_pending);
        });
        let (rd_pending, rd_events, rd_closed) = (pending.clone(), events.clone(), closed.clone());
        tokio::spawn(async move {
            let mut r = BufReader::new(reader);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match r.read_until(0, &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if buf.last() == Some(&0) {
                            buf.pop();
                        }
                        dispatch(&buf, &rd_pending, &rd_events);
                    }
                }
            }
            shut(&rd_closed, &rd_pending);
        });
        Self::assemble(out_tx, pending, events, closed)
    }

    /// Connects to a browser's `webSocketDebuggerUrl` (fallback transport, see the launcher).
    pub async fn connect(ws_url: &str) -> Result<Arc<CdpConnection>> {
        let (ws, _) = tokio_tungstenite::connect_async(ws_url)
            .await
            .map_err(|e| CoreError::Cdp(format!("connect {ws_url}: {e}")))?;
        let (mut sink, mut stream) = ws.split();
        let (pending, events, closed) = Self::parts();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Outgoing>();

        tokio::spawn(async move {
            while let Some(m) = out_rx.recv().await {
                let Outgoing::Text(t) = m else { break };
                if sink.send(Message::Text(t.into())).await.is_err() {
                    break;
                }
            }
            let _ = sink.close().await;
        });

        let (rd_pending, rd_events, rd_closed) = (pending.clone(), events.clone(), closed.clone());
        tokio::spawn(async move {
            while let Some(msg) = stream.next().await {
                match msg {
                    Ok(Message::Text(t)) => dispatch(t.as_bytes(), &rd_pending, &rd_events),
                    Ok(Message::Binary(b)) => dispatch(&b, &rd_pending, &rd_events),
                    Ok(Message::Close(_)) | Err(_) => break,
                    Ok(_) => continue,
                }
            }
            shut(&rd_closed, &rd_pending);
        });
        Ok(Self::assemble(out_tx, pending, events, closed))
    }

    pub fn is_closed(&self) -> bool {
        *self.closed.borrow()
    }

    /// Becomes true when the connection closes.
    pub fn closed_signal(&self) -> watch::Receiver<bool> {
        self.closed.subscribe()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<CdpEvent> {
        self.events.subscribe()
    }

    /// Sends a command, to the browser (`session_id` None) or to an attached target.
    pub async fn call(&self, method: &str, params: Value, session_id: Option<&str>) -> Result<Value> {
        self.call_timeout(method, params, session_id, self.timeout).await
    }

    pub async fn call_timeout(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
        timeout: Duration,
    ) -> Result<Value> {
        let closed_err = || CoreError::Cdp("browser connection closed".into());
        if self.is_closed() {
            return Err(closed_err());
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session_id {
            msg["sessionId"] = json!(s);
        }
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        // The reader may have drained `pending` between the first check and the insert.
        if self.is_closed() {
            self.pending.lock().unwrap().remove(&id);
            return Err(closed_err());
        }
        if self.out.send(Outgoing::Text(msg.to_string())).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(closed_err());
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(closed_err()),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(CoreError::Timeout(format!("{method} after {} ms", timeout.as_millis())))
            }
        }
    }

    pub fn close(&self) {
        let _ = self.out.send(Outgoing::Close);
    }
}

/// A CDP command target: the browser itself or one attached target session.
#[derive(Clone)]
pub struct CdpSession {
    pub conn: Arc<CdpConnection>,
    pub session_id: Option<String>,
}

impl CdpSession {
    pub fn browser(conn: Arc<CdpConnection>) -> Self {
        CdpSession { conn, session_id: None }
    }
}

#[async_trait]
impl CdpSend for CdpSession {
    async fn send(&self, method: &str, params: Value) -> Result<Value> {
        self.conn.call(method, params, self.session_id.as_deref()).await
    }
}
