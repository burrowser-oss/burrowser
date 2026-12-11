//! An MCP session manager with a cap: rmcp's local manager, plus a limit on how many sessions
//! are kept. A new session beyond the limit closes the least recently active session that has
//! no request in flight; if every session is busy, the new one is refused. Creation is
//! serialized and the victim leaves the books under the same lock that picks it, so the cap holds
//! under concurrent creates; a request counts as in flight from before it is handed to rmcp.
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use futures_util::Stream;
use rmcp::model::{ClientJsonRpcMessage, ServerJsonRpcMessage};
use rmcp::transport::streamable_http_server::session::local::{LocalSessionManager, LocalSessionManagerError};
use rmcp::transport::streamable_http_server::session::{ServerSseMessage, SessionId, SessionManager};
use tokio::time::Instant;

#[derive(Debug, thiserror::Error)]
pub enum CappedError {
    #[error(transparent)]
    Local(#[from] LocalSessionManagerError),
    #[error("too many MCP sessions in use ({0}); close one and try again")]
    Full(usize),
}

#[derive(Default)]
struct Usage {
    last: HashMap<SessionId, (Instant, usize)>,
}

pub struct CappedSessions {
    inner: LocalSessionManager,
    max: usize,
    usage: Arc<Mutex<Usage>>,
    creating: tokio::sync::Mutex<()>,
}

impl CappedSessions {
    pub fn new(inner: LocalSessionManager, max: usize) -> Self {
        CappedSessions { inner, max: max.max(1), usage: Arc::default(), creating: tokio::sync::Mutex::new(()) }
    }

    /// Makes room for one more session: Ok(None) if there is room, Ok(Some(victim)) with the
    /// victim already off the books, Err if every session is busy.
    fn make_room(&self) -> Result<Option<SessionId>, CappedError> {
        let mut u = self.usage.lock().unwrap();
        if u.last.len() < self.max {
            return Ok(None);
        }
        let victim = u
            .last
            .iter()
            .filter(|(_, (_, n))| *n == 0)
            .min_by_key(|(_, (t, _))| *t)
            .map(|(id, _)| id.clone())
            .ok_or(CappedError::Full(self.max))?;
        u.last.remove(&victim);
        Ok(Some(victim))
    }

    fn touch(&self, id: &SessionId) {
        if let Some(e) = self.usage.lock().unwrap().last.get_mut(id) {
            e.0 = Instant::now();
        }
    }

    fn begin(&self, id: &SessionId) -> InFlight {
        if let Some(e) = self.usage.lock().unwrap().last.get_mut(id) {
            e.0 = Instant::now();
            e.1 += 1;
        }
        InFlight { usage: self.usage.clone(), id: id.clone() }
    }

    fn track<S>(flight: InFlight, s: S) -> Tracked
    where
        S: Stream<Item = ServerSseMessage> + Send + Sync + 'static,
    {
        Tracked { inner: Box::pin(s), _flight: flight }
    }
}

/// One request in flight in a session; ends when its response stream is dropped.
struct InFlight {
    usage: Arc<Mutex<Usage>>,
    id: SessionId,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        if let Some(e) = self.usage.lock().unwrap().last.get_mut(&self.id) {
            e.0 = Instant::now();
            e.1 = e.1.saturating_sub(1);
        }
    }
}

pub struct Tracked {
    inner: Pin<Box<dyn Stream<Item = ServerSseMessage> + Send + Sync>>,
    _flight: InFlight,
}

impl Stream for Tracked {
    type Item = ServerSseMessage;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}

impl SessionManager for CappedSessions {
    type Error = CappedError;
    type Transport = <LocalSessionManager as SessionManager>::Transport;

    async fn create_session(&self) -> Result<(SessionId, Self::Transport), Self::Error> {
        let _one = self.creating.lock().await;
        if let Some(victim) = self.make_room()? {
            self.inner.close_session(&victim).await?;
        }
        let (id, t) = self.inner.create_session().await?;
        self.usage.lock().unwrap().last.insert(id.clone(), (Instant::now(), 0));
        Ok((id, t))
    }

    async fn initialize_session(&self, id: &SessionId, message: ClientJsonRpcMessage) -> Result<ServerJsonRpcMessage, Self::Error> {
        let _flight = self.begin(id);
        Ok(self.inner.initialize_session(id, message).await?)
    }

    async fn has_session(&self, id: &SessionId) -> Result<bool, Self::Error> {
        Ok(self.inner.has_session(id).await?)
    }

    async fn close_session(&self, id: &SessionId) -> Result<(), Self::Error> {
        self.usage.lock().unwrap().last.remove(id);
        Ok(self.inner.close_session(id).await?)
    }

    async fn create_stream(
        &self,
        id: &SessionId,
        message: ClientJsonRpcMessage,
    ) -> Result<impl Stream<Item = ServerSseMessage> + Send + Sync + 'static, Self::Error> {
        let flight = self.begin(id);
        let s = self.inner.create_stream(id, message).await?;
        Ok(Self::track(flight, s))
    }

    async fn accept_message(&self, id: &SessionId, message: ClientJsonRpcMessage) -> Result<(), Self::Error> {
        self.touch(id);
        Ok(self.inner.accept_message(id, message).await?)
    }

    async fn create_standalone_stream(
        &self,
        id: &SessionId,
    ) -> Result<impl Stream<Item = ServerSseMessage> + Send + Sync + 'static, Self::Error> {
        let s = self.inner.create_standalone_stream(id).await?;
        self.touch(id);
        Ok(Box::pin(s) as Pin<Box<dyn Stream<Item = ServerSseMessage> + Send + Sync>>)
    }

    async fn resume(
        &self,
        id: &SessionId,
        last_event_id: String,
    ) -> Result<impl Stream<Item = ServerSseMessage> + Send + Sync + 'static, Self::Error> {
        let flight = self.begin(id);
        let s = self.inner.resume(id, last_event_id).await?;
        Ok(Self::track(flight, s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capped(max: usize) -> Arc<CappedSessions> {
        Arc::new(CappedSessions::new(LocalSessionManager::default(), max))
    }

    async fn live(c: &CappedSessions) -> usize {
        c.inner.sessions.read().await.len()
    }

    #[tokio::test]
    async fn refused_when_every_session_is_busy() {
        let c = capped(2);
        let (a, _ta) = c.create_session().await.unwrap();
        let (b, _tb) = c.create_session().await.unwrap();
        let fa = c.begin(&a);
        let _fb = c.begin(&b);
        assert!(matches!(c.create_session().await, Err(CappedError::Full(2))));
        assert_eq!(live(&c).await, 2);
        drop(fa);
        let (_, _tc) = c.create_session().await.unwrap();
        assert!(!c.inner.has_session(&a).await.unwrap(), "a became idle and was closed");
        assert!(c.inner.has_session(&b).await.unwrap());
    }

    #[tokio::test]
    async fn a_busy_session_is_never_evicted_even_when_it_is_the_oldest() {
        let c = capped(2);
        let (a, _ta) = c.create_session().await.unwrap();
        let _fa = c.begin(&a);
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let (b, _tb) = c.create_session().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let (d, _td) = c.create_session().await.unwrap();
        assert!(c.inner.has_session(&a).await.unwrap(), "busy, kept");
        assert!(!c.inner.has_session(&b).await.unwrap(), "idle, closed");
        assert!(c.inner.has_session(&d).await.unwrap());
        // A request counts from before rmcp sees it: an unknown session fails, the count returns.
        assert!(c.create_stream(&b, serde_json::from_value(serde_json::json!({"jsonrpc":"2.0","id":1,"method":"ping"})).unwrap()).await.is_err());
        assert!(c.usage.lock().unwrap().last.values().all(|(_, n)| *n <= 1));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_creates_never_exceed_the_cap() {
        let c = capped(3);
        let mut tasks = vec![];
        for _ in 0..40 {
            let c = c.clone();
            tasks.push(tokio::spawn(async move {
                let r = c.create_session().await;
                let n = live(&c).await;
                (r, n)
            }));
        }
        let mut transports = vec![];
        for t in tasks {
            let (r, n) = t.await.unwrap();
            assert!(n <= 3, "saw {n} live sessions");
            transports.push(r.unwrap());
        }
        assert_eq!(live(&c).await, 3);
        assert_eq!(c.usage.lock().unwrap().last.len(), 3);
    }
}
