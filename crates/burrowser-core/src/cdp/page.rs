//! One page target driven through a flattened CDP session.
//!
//! Nothing runs in the page's main world. Every script (element lookup, page snapshot, load
//! state, the input hook) runs in an isolated world with a random per-page name: created with
//! `Page.createIsolatedWorld` for the current document and `Page.addScriptToEvaluateOnNewDocument
//! { worldName }` for later ones, and evaluated through `Runtime.evaluate { contextId }`.
//! `Runtime.enable` and `Runtime.addBinding` are never sent, so the page has no binding global,
//! no console serialization hooks and no execution-context events to observe. `Page.enable`
//! is sent because new-document scripts only run while it is on (measured on the 158 kernel).
use std::collections::HashSet;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use serde_json::{json, Value};
use tokio::sync::{broadcast, watch};
use tokio::time::Instant;

use super::{CdpConnection, CdpSend, CdpSession};
use crate::detectors::{PageSnapshot, SNAPSHOT_SCRIPT};
use crate::error::{CoreError, Result};
use crate::mcp::McpPage;

pub const ACTION_TIMEOUT: Duration = Duration::from_secs(10);
pub const NAVIGATION_TIMEOUT: Duration = Duration::from_secs(30);
const RETRY_EVERY: Duration = Duration::from_millis(100);

/// Finds `sel`, scrolls it to the center and reports whether it can be acted on.
const LOCATE_FN: &str = r#"(sel, mode) => {
  let el;
  try { el = document.querySelector(sel); } catch (e) { return { state: 'invalid', message: String((e && e.message) || e) }; }
  if (!el) return { state: 'missing' };
  el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
  const r = el.getBoundingClientRect();
  const st = getComputedStyle(el);
  if (!(r.width > 0 && r.height > 0 && st.visibility !== 'hidden' && st.display !== 'none')) return { state: 'hidden' };
  const x = r.left + r.width / 2, y = r.top + r.height / 2;
  if (mode === 'click') {
    const hit = document.elementFromPoint(x, y);
    if (hit && hit !== el && !el.contains(hit)) return { state: 'covered' };
    return { state: 'ok', x, y };
  }
  const tag = el.tagName;
  const noText = ['checkbox', 'radio', 'button', 'submit', 'reset', 'file', 'image', 'hidden', 'range', 'color'];
  if (el.isContentEditable) {
    el.focus();
    const range = document.createRange();
    range.selectNodeContents(el);
    const s = getSelection();
    s.removeAllRanges();
    s.addRange(range);
    return { state: 'ok' };
  }
  if (tag !== 'TEXTAREA' && !(tag === 'INPUT' && !noText.includes(el.type))) return { state: 'notEditable' };
  if (el.disabled || el.readOnly) return { state: 'disabled' };
  el.focus();
  try { el.select(); } catch (e) {}
  return { state: 'ok' };
}"#;

/// Thrown by `guarded` code outside our isolated world.
pub const WORLD_MISSING: &str = "isolated world missing";

fn key(world: &str) -> String {
    serde_json::to_string(world).unwrap_or_default()
}

/// The start of every guarded expression for `world`.
pub fn guard_prefix(world: &str) -> String {
    format!("(() => {{ if (typeof this[{}] !== 'object' || this[{0}] === null) throw {}; ", key(world), json!(WORLD_MISSING))
}

/// Wraps `expression` so that it runs only where the input hook has set the state object under
/// the world's random name, that is only in our isolated world. Anywhere else (for example a
/// cached context id that a new renderer reused for its main world) it throws before running
/// anything. It reads the global object as the top-level `this` (an arrow function keeps it),
/// not `globalThis`, which a page can redefine; and it throws a string, not `new Error`, which a
/// page can replace.
pub fn guarded(world: &str, expression: &str) -> String {
    format!("{}return ({expression}); }})()", guard_prefix(world))
}

/// The input hook, run in the isolated world of every document. It keeps, invisible to the
/// page, the time of the person's last real input, in an object stored under the world's
/// random name (also the marker `guarded` checks). Input the agent dispatches is bracketed by
/// `agentUntil` (set to Infinity before, now + 500 ms after) and not counted.
///
/// Input inside a cross-origin iframe (captcha widgets, card fields) never reaches this
/// document; focus moving into such a frame does: `focusin` on an iframe element, and `blur`
/// of this window while `document.activeElement` is an iframe.
pub fn input_hook_script(world: &str) -> String {
    format!(
        r#"(() => {{
  const K = {k};
  const g = this;
  if (g[K]) return;
  const s = {{ last: 0, agentUntil: 0, frameAt: 0 }};
  const human = (e) => {{ if (!e.isTrusted) return; const t = Date.now(); if (t >= s.agentUntil) s.last = t; }};
  const opts = {{ capture: true, passive: true }};
  for (const ev of ['keydown', 'mousedown', 'pointerdown', 'wheel', 'touchstart']) addEventListener(ev, human, opts);
  const isFrame = (el) => !!el && (el.tagName === 'IFRAME' || el.tagName === 'FRAME');
  addEventListener('focusin', (e) => {{
    if (!isFrame(e.target) || !e.isTrusted || Date.now() < s.agentUntil) return;
    s.last = s.frameAt = Date.now();
  }}, opts);
  // activeElement only becomes the iframe after the window's blur has been dispatched.
  addEventListener('blur', (e) => {{
    if (e.target !== window || !e.isTrusted) return;
    const t = Date.now();
    if (t < s.agentUntil) return;
    setTimeout(() => {{ if (isFrame(document.activeElement)) {{ s.frameAt = t; if (t > s.last) s.last = t; }} }}, 0);
  }}, opts);
  // The marker the guard checks goes in last, so a hook that failed half way leaves none.
  g[K] = s;
}})()"#,
        k = key(world)
    )
}

/// Milliseconds since the person's last input, or null. Focus inside an iframe while this
/// document has focus means the person may be working in that frame right now (typing a card
/// number in a cross-origin payment frame sends nothing to this document), so it reads as 0,
/// for at most 120 s after focus moved into the frame.
///
/// `document.hasFocus()` is true while a descendant frame holds focus. On the 158 kernel it is
/// also true in a hidden window that was never activated, so it cannot prove the person is
/// still there; the 120 s cap bounds that. An explicit "done" hides without asking.
pub fn user_idle_expr(world: &str) -> String {
    format!(
        r#"(() => {{
  const s = this[{k}];
  const a = document.activeElement;
  if (a && (a.tagName === 'IFRAME' || a.tagName === 'FRAME') && document.hasFocus()
      && s.frameAt && Date.now() - s.frameAt < 120000) return 0;
  return s.last ? Date.now() - s.last : null;
}})()"#,
        k = key(world)
    )
}

fn agent_begin_expr(world: &str) -> String {
    format!("(() => {{ this[{}].agentUntil = Infinity; }})()", key(world))
}

fn agent_end_expr(world: &str) -> String {
    format!("(() => {{ this[{}].agentUntil = Date.now() + 500; }})()", key(world))
}

/// The page's isolated world: name, main frame and the cached context id. Cloned into the
/// lifecycle watcher (which drops the cached id on main-frame navigation) and into agent-input
/// scopes.
#[derive(Clone)]
struct World {
    page: CdpSession,
    name: String,
    main_frame: Arc<Mutex<Option<String>>>,
    context: Arc<Mutex<Option<i64>>>,
}

impl World {
    async fn main_frame_id(&self) -> Result<String> {
        if let Some(f) = self.main_frame.lock().unwrap().clone() {
            return Ok(f);
        }
        let tree = self.page.send("Page.getFrameTree", json!({})).await?;
        let id = tree
            .pointer("/frameTree/frame/id")
            .and_then(Value::as_str)
            .ok_or_else(|| CoreError::Cdp("no main frame".into()))?
            .to_string();
        *self.main_frame.lock().unwrap() = Some(id.clone());
        Ok(id)
    }

    /// The isolated world's context in the current main-frame document. Creating a world with
    /// a name the frame already has returns the existing one, so this is also how a context is
    /// found again after a navigation.
    async fn context(&self, refresh: bool) -> Result<i64> {
        if !refresh {
            if let Some(c) = *self.context.lock().unwrap() {
                return Ok(c);
            }
        }
        let frame = self.main_frame_id().await?;
        let r = self
            .page
            .send("Page.createIsolatedWorld", json!({ "frameId": frame, "worldName": self.name, "grantUniversalAccess": false }))
            .await?;
        let id = r
            .get("executionContextId")
            .and_then(Value::as_i64)
            .ok_or_else(|| CoreError::Cdp("createIsolatedWorld returned no context".into()))?;
        *self.context.lock().unwrap() = Some(id);
        Ok(id)
    }

    fn forget_context(&self) {
        *self.context.lock().unwrap() = None;
    }

    async fn evaluate_in(&self, context: i64, expression: &str) -> Result<Value> {
        let r = self
            .page
            .send(
                "Runtime.evaluate",
                json!({ "expression": expression, "contextId": context, "returnByValue": true, "awaitPromise": true }),
            )
            .await?;
        if let Some(ex) = r.get("exceptionDetails") {
            // A thrown primitive (the guard throws a string) comes back as exception.value.
            let msg = ex
                .pointer("/exception/value")
                .and_then(Value::as_str)
                .or_else(|| ex.pointer("/exception/description").and_then(Value::as_str))
                .or_else(|| ex.get("text").and_then(Value::as_str))
                .unwrap_or("page exception");
            return Err(CoreError::Page(msg.to_string()));
        }
        Ok(r.pointer("/result/value").cloned().unwrap_or(Value::Null))
    }

    /// The main frame's current loader: it changes with every new document.
    async fn loader_id(&self) -> Option<String> {
        let tree = self.page.send("Page.getFrameTree", json!({})).await.ok()?;
        tree.pointer("/frameTree/frame/loaderId").and_then(Value::as_str).map(str::to_string)
    }

    /// Evaluates guarded `code` in a freshly looked-up isolated world. The world normally has
    /// the hook already (new-document script); only when the guard reports it missing is the
    /// hook run, unguarded, in the context `Page.createIsolatedWorld` just returned. That run is
    /// bracketed by the main frame's loader id: if the document changed meanwhile, the id may
    /// already name another document's context (even its main world), so it is not kept and
    /// the lookup starts over.
    async fn fresh_eval(&self, code: &str) -> Result<Value> {
        let mut last = CoreError::Page(WORLD_MISSING.into());
        for _ in 0..3 {
            self.forget_context();
            let before = self.loader_id().await;
            let ctx = self.context(true).await?;
            match self.evaluate_in(ctx, code).await {
                Err(e @ CoreError::Page(_)) if e.to_string().contains(WORLD_MISSING) => last = e,
                Err(CoreError::Cdp(m)) if m.contains("context") => {
                    last = CoreError::Cdp(m);
                    continue;
                }
                r => return r,
            }
            let hooked = self.evaluate_in(ctx, &input_hook_script(&self.name)).await;
            let held = self.loader_id().await == before;
            match hooked {
                Ok(_) if held => return self.evaluate_in(ctx, code).await,
                Ok(_) => {}
                Err(e) => last = e,
            }
            // The hook failed or the document changed: this id is not ours to keep.
            self.forget_context();
        }
        self.forget_context();
        Err(last)
    }

    async fn eval(&self, expression: &str) -> Result<Value> {
        let code = guarded(&self.name, expression);
        let ctx = self.context(false).await?;
        match self.evaluate_in(ctx, &code).await {
            // The document changed since the context was looked up (destroyed context), or the
            // id now names a context that is not ours (the guard threw, nothing ran).
            Err(CoreError::Cdp(m)) if m.contains("context") => {}
            Err(CoreError::Page(m)) if m.contains(WORLD_MISSING) => {}
            r => return r,
        }
        self.fresh_eval(&code).await
    }
}

/// Marks agent-dispatched input in the hook; ends the mark even when the action fails or the
/// caller drops the future.
struct AgentScope {
    world: World,
    acting: Arc<AtomicUsize>,
    ended: bool,
}

impl AgentScope {
    /// The scope exists before the mark is set, so dropping the caller at any await point
    /// (here or in the action) still undoes it.
    async fn begin(world: World, acting: Arc<AtomicUsize>) -> AgentScope {
        let scope = AgentScope { world, acting, ended: false };
        scope.acting.fetch_add(1, Ordering::SeqCst);
        let _ = scope.world.eval(&agent_begin_expr(&scope.world.name)).await;
        scope
    }

    async fn end(mut self) {
        Self::reset(&self.world).await;
        self.ended = true;
    }

    // One retry: eval already looks the context up again when the first attempt hit a stale one.
    async fn reset(world: &World) {
        let expr = agent_end_expr(&world.name);
        if world.eval(&expr).await.is_err() {
            let _ = world.eval(&expr).await;
        }
    }
}

impl Drop for AgentScope {
    fn drop(&mut self) {
        self.acting.fetch_sub(1, Ordering::SeqCst);
        if !self.ended {
            let world = self.world.clone();
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn(async move { AgentScope::reset(&world).await });
            }
        }
    }
}

/// Why a page went away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageGone {
    /// The renderer crashed (as opposed to the tab or window being closed).
    pub crashed: bool,
}

fn random_world_name() -> String {
    use rand::Rng;
    let n: u64 = rand::rng().random();
    format!("w{n:016x}")
}

pub struct CdpPage {
    browser: CdpSession,
    page: CdpSession,
    target_id: String,
    world: World,
    seen: Seen,
    gone: watch::Receiver<Option<PageGone>>,
    acting: Arc<AtomicUsize>,
    /// Last capture per requested width: when, and the image or the error message.
    thumb: tokio::sync::Mutex<HashMap<u32, Shot>>,
}

/// A capture: when, and the JPEG or the error.
type Shot = (Instant, Result<Vec<u8>>);

/// Minimum time between two thumbnail captures of one page.
pub const THUMBNAIL_EVERY: Duration = Duration::from_secs(2);

/// What the page last reported about itself, kept current from target events, plus a counter
/// that moves on every change (url, title, navigation).
#[derive(Clone)]
struct Seen {
    url: Arc<Mutex<Option<String>>>,
    title: Arc<Mutex<Option<String>>>,
    changes: Arc<watch::Sender<u64>>,
    /// Asks the title tracker to look again.
    refresh: tokio::sync::mpsc::UnboundedSender<()>,
}

impl Seen {
    fn set(&self, url: Option<&str>, title: Option<&str>) {
        let mut changed = false;
        if let Some(u) = url {
            let mut cur = self.url.lock().unwrap();
            if cur.as_deref() != Some(u) {
                *cur = Some(u.to_string());
                changed = true;
            }
        }
        if let Some(t) = title {
            let mut cur = self.title.lock().unwrap();
            if cur.as_deref() != Some(t) {
                *cur = Some(t.to_string());
                changed = true;
            }
        }
        if changed {
            self.bump();
        }
    }

    fn bump(&self) {
        self.changes.send_modify(|n| *n += 1);
    }
}

/// How often the title is looked up between page events (scripts may set it at any time).
pub const TITLE_POLL: Duration = Duration::from_secs(2);

/// Url and title from the browser's view of the target (`Target.getTargetInfo`, browser-side
/// only; nothing reaches the page). Dropped if an event was applied while asking: that event is
/// at least as new as this answer.
async fn refresh_from_target(browser: &CdpSession, target_id: &str, seen: &Seen) {
    let before = *seen.changes.borrow();
    let ask = browser.send("Target.getTargetInfo", json!({ "targetId": target_id }));
    let Ok(Ok(r)) = tokio::time::timeout(Duration::from_secs(3), ask).await else { return };
    if *seen.changes.borrow() != before {
        return;
    }
    seen.set(
        r.pointer("/targetInfo/url").and_then(Value::as_str),
        r.pointer("/targetInfo/title").and_then(Value::as_str),
    );
}

/// Keeps url and title current: after page events that may change them, and every
/// `TITLE_POLL`. Ends when the page goes away.
fn track_title(
    browser: CdpSession,
    target_id: String,
    seen: Seen,
    mut refresh: tokio::sync::mpsc::UnboundedReceiver<()>,
    mut gone: watch::Receiver<Option<PageGone>>,
) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(TITLE_POLL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await;
        loop {
            tokio::select! {
                r = refresh.recv() => if r.is_none() { break },
                _ = tick.tick() => {}
                _ = gone.wait_for(|g| g.is_some()) => break,
            }
            if gone.borrow().is_some() {
                break;
            }
            refresh_from_target(&browser, &target_id, &seen).await;
        }
    });
}


/// Marks a page gone when its target is detached, destroyed or crashes, and drops the cached
/// isolated-world context when the main frame navigates.
fn watch_lifecycle(
    mut ev: broadcast::Receiver<super::CdpEvent>,
    mut closed: watch::Receiver<bool>,
    target_id: String,
    session_id: String,
    tx: watch::Sender<Option<PageGone>>,
    context: Arc<Mutex<Option<i64>>>,
    seen: Seen,
) {
    tokio::spawn(async move {
        loop {
            let e = tokio::select! {
                r = ev.recv() => match r {
                    Ok(e) => e,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        // Events were missed: a navigation may be among them.
                        *context.lock().unwrap() = None;
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                _ = closed.wait_for(|c| *c) => break,
            };
            let p = |k: &str| e.params.get(k).and_then(Value::as_str).map(str::to_string);
            let mine = e.session_id.as_deref() == Some(session_id.as_str());
            // A main-frame navigation may move the page to another renderer, where the cached
            // id could name a different context.
            if mine && e.method == "Page.frameNavigated" && e.params.pointer("/frame/parentId").is_none() {
                *context.lock().unwrap() = None;
                seen.set(e.params.pointer("/frame/url").and_then(Value::as_str), None);
                seen.bump();
                let _ = seen.refresh.send(());
                continue;
            }
            // The title is not in any event (Chrome sends no targetInfoChanged for a title
            // change): look again when the document settles or changes in place.
            if mine && matches!(e.method.as_str(), "Page.domContentEventFired" | "Page.loadEventFired" | "Page.navigatedWithinDocument") {
                let _ = seen.refresh.send(());
                continue;
            }
            // Url and title changes (Target domain discovery is on; browser-side only).
            if e.method == "Target.targetInfoChanged"
                && e.params.pointer("/targetInfo/targetId").and_then(Value::as_str) == Some(target_id.as_str())
            {
                seen.set(
                    e.params.pointer("/targetInfo/url").and_then(Value::as_str),
                    e.params.pointer("/targetInfo/title").and_then(Value::as_str),
                );
                continue;
            }
            let gone = match e.method.as_str() {
                "Inspector.targetCrashed" if mine => Some(true),
                "Inspector.detached" if mine => Some(false),
                "Target.targetCrashed" if p("targetId").as_deref() == Some(target_id.as_str()) => Some(true),
                "Target.targetDestroyed" if p("targetId").as_deref() == Some(target_id.as_str()) => Some(false),
                "Target.detachedFromTarget"
                    if e.session_id.is_none()
                        && (p("sessionId").as_deref() == Some(session_id.as_str())
                            || p("targetId").as_deref() == Some(target_id.as_str())) =>
                {
                    Some(false)
                }
                _ => None,
            };
            if let Some(crashed) = gone {
                // A crash seen first stays a crash when the detach follows.
                tx.send_modify(|g| {
                    let was = g.map(|g| g.crashed).unwrap_or(false);
                    *g = Some(PageGone { crashed: was || crashed });
                });
            }
        }
        // The connection itself closed.
        tx.send_if_modified(|g| {
            if g.is_none() {
                *g = Some(PageGone { crashed: false });
                return true;
            }
            false
        });
    });
}

impl CdpPage {
    /// Attaches to an existing page target (flattened session on the browser connection).
    /// Also starts watching the target: see `gone`.
    pub async fn attach(conn: Arc<CdpConnection>, target_id: &str) -> Result<CdpPage> {
        let ev = conn.subscribe();
        let closed = conn.closed_signal();
        let r = conn.call("Target.attachToTarget", json!({ "targetId": target_id, "flatten": true }), None).await?;
        let sid = r
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| CoreError::Cdp("attachToTarget returned no sessionId".into()))?
            .to_string();
        let (tx, gone) = watch::channel(None);
        let page_session = CdpSession { conn: conn.clone(), session_id: Some(sid.clone()) };
        let world = World {
            page: page_session.clone(),
            name: random_world_name(),
            main_frame: Arc::new(Mutex::new(None)),
            context: Arc::new(Mutex::new(None)),
        };
        let (refresh, refresh_rx) = tokio::sync::mpsc::unbounded_channel();
        let seen = Seen {
            url: Arc::new(Mutex::new(None)),
            title: Arc::new(Mutex::new(None)),
            changes: Arc::new(watch::channel(0).0),
            refresh,
        };
        watch_lifecycle(ev, closed, target_id.to_string(), sid, tx, world.context.clone(), seen.clone());
        let page = CdpPage {
            browser: CdpSession::browser(conn),
            page: page_session,
            target_id: target_id.to_string(),
            world,
            seen,
            gone,
            acting: Arc::new(AtomicUsize::new(0)),
            thumb: tokio::sync::Mutex::new(HashMap::new()),
        };
        // Browser-side only (nothing reaches the renderer): target destroyed/crashed events and
        // Inspector.targetCrashed for this page.
        page.browser.send("Target.setDiscoverTargets", json!({ "discover": true })).await?;
        page.page.send("Inspector.enable", json!({})).await?;
        page.seed_from_target().await;
        track_title(page.browser.clone(), page.target_id.clone(), page.seen.clone(), refresh_rx, page.gone.clone());
        Ok(page)
    }

    /// Url and title as they are now. A start page given on the command line may have loaded
    /// (and set its title) before discovery was on, so no event would ever report it. Asked
    /// after discovery is on; if an event was applied meanwhile it is at least as new as this
    /// answer, so the answer is then dropped.
    async fn seed_from_target(&self) {
        refresh_from_target(&self.browser, &self.target_id, &self.seen).await;
    }

    /// `Some` once the page target was closed, detached or crashed (or the connection closed).
    pub fn gone(&self) -> Option<PageGone> {
        *self.gone.borrow()
    }

    /// Resolves when the page goes away.
    pub fn gone_signal(&self) -> watch::Receiver<Option<PageGone>> {
        self.gone.clone()
    }

    /// The isolated world's name for this page (random per run).
    pub fn world_name(&self) -> &str {
        &self.world.name
    }

    /// The first page target of the browser, waiting up to `timeout` for it to appear.
    pub async fn first_page_target(conn: &CdpConnection, timeout: Duration) -> Result<String> {
        let deadline = Instant::now() + timeout;
        loop {
            let r = conn.call("Target.getTargets", json!({}), None).await?;
            let found = r
                .get("targetInfos")
                .and_then(Value::as_array)
                .and_then(|a| a.iter().find(|t| t.get("type").and_then(Value::as_str) == Some("page")))
                .and_then(|t| t.get("targetId").and_then(Value::as_str))
                .map(str::to_string);
            if let Some(id) = found {
                return Ok(id);
            }
            if Instant::now() >= deadline {
                let r = conn.call("Target.createTarget", json!({ "url": "about:blank" }), None).await?;
                return r
                    .get("targetId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .ok_or_else(|| CoreError::Cdp("no page target".into()));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    pub fn target_id(&self) -> &str {
        &self.target_id
    }

    pub fn session_id(&self) -> &str {
        self.page.session_id.as_deref().unwrap_or("")
    }

    pub fn browser(&self) -> &CdpSession {
        &self.browser
    }

    /// The page's own CDP session.
    pub fn page_session(&self) -> &CdpSession {
        &self.page
    }

    pub fn last_url(&self) -> Option<String> {
        self.seen.url.lock().unwrap().clone()
    }

    pub fn last_title(&self) -> Option<String> {
        self.seen.title.lock().unwrap().clone()
    }

    /// Moves on every url, title or main-frame navigation change.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.seen.changes.subscribe()
    }

    /// A JPEG of the visible viewport, at most `max_width` CSS pixels wide (quality 60, from the
    /// compositor surface; the window is not activated or raised). Captures at most once per
    /// `THUMBNAIL_EVERY` per width; within that the previous result (image or error) is
    /// returned.
    pub async fn thumbnail(&self, max_width: u32) -> Result<Vec<u8>> {
        let mut cache = self.thumb.lock().await;
        if let Some((at, r)) = cache.get(&max_width) {
            if at.elapsed() < THUMBNAIL_EVERY {
                return r.clone();
            }
        }
        cache.retain(|_, (at, _)| at.elapsed() < THUMBNAIL_EVERY);
        let r = self.capture(max_width).await;
        cache.insert(max_width, (Instant::now(), r.clone()));
        r
    }

    async fn capture(&self, max_width: u32) -> Result<Vec<u8>> {
        let m = self.page.send("Page.getLayoutMetrics", json!({})).await?;
        let vp = m.get("cssVisualViewport").ok_or_else(|| CoreError::Cdp("no viewport".into()))?;
        let f = |k: &str| vp.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let (w, h) = (f("clientWidth"), f("clientHeight"));
        if w <= 0.0 || h <= 0.0 {
            return Err(CoreError::Page("the page has no visible area".into()));
        }
        // The capture is in device pixels: CSS size x scale x devicePixelRatio. The ratio of the
        // device-pixel viewport to the CSS one is that ratio (1 when the kernel leaves it out).
        let dpr = m
            .pointer("/visualViewport/clientWidth")
            .and_then(Value::as_f64)
            .map(|dw| dw / w)
            .filter(|r| r.is_finite() && *r >= 0.5)
            .unwrap_or(1.0);
        let scale = (f64::from(max_width.max(1)) / (w * dpr)).min(1.0);
        let r = self
            .page
            .send(
                "Page.captureScreenshot",
                json!({
                    "format": "jpeg",
                    "quality": 60,
                    "fromSurface": true,
                    "clip": { "x": f("pageX"), "y": f("pageY"), "width": w, "height": h, "scale": scale }
                }),
            )
            .await?;
        let data = r.get("data").and_then(Value::as_str).ok_or_else(|| CoreError::Cdp("no screenshot data".into()))?;
        base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| CoreError::Cdp(format!("thumbnail: {e}")))
    }

    /// Brackets agent-dispatched input so the hook does not count it as the person's.
    async fn agent_input<T>(&self, f: impl std::future::Future<Output = Result<T>>) -> Result<T> {
        let scope = AgentScope::begin(self.world.clone(), self.acting.clone()).await;
        let r = f.await;
        scope.end().await;
        r
    }

    /// Milliseconds since the person last used this page, from the isolated-world hook.
    /// `None` when there was no input yet or the page could not be asked.
    pub async fn user_idle_ms(&self) -> Option<u64> {
        if self.acting.load(Ordering::SeqCst) > 0 {
            return None;
        }
        self.eval(&user_idle_expr(&self.world.name)).await.ok()?.as_f64().map(|v| v.max(0.0) as u64)
    }

    pub async fn window_id(&self) -> Result<i64> {
        let r = self.browser.send("Browser.getWindowForTarget", json!({ "targetId": self.target_id })).await?;
        r.get("windowId").and_then(Value::as_i64).ok_or_else(|| CoreError::Cdp("no windowId".into()))
    }

    /// Evaluates an expression in the page's isolated world (main frame) and returns its JSON
    /// value. The page's own scripts cannot see it; the expression is guarded so that it runs
    /// nowhere else (see `guarded`).
    pub async fn eval(&self, expression: &str) -> Result<Value> {
        self.world.eval(expression).await
    }

    /// Installs the input hook in the isolated world: for every new document, and now.
    pub async fn install_input_hooks(&self) -> Result<()> {
        // New-document scripts only run while the Page domain is enabled (this also brings the
        // Page.frameNavigated events that drop a stale context).
        self.page.send("Page.enable", json!({})).await?;
        self.page
            .send(
                "Page.addScriptToEvaluateOnNewDocument",
                json!({ "source": input_hook_script(&self.world.name), "worldName": self.world.name }),
            )
            .await?;
        self.world.fresh_eval(&guarded(&self.world.name, "0")).await?;
        Ok(())
    }

    async fn locate(&self, selector: &str, mode: &str) -> Result<Value> {
        let expr = format!("({LOCATE_FN})({}, {})", json!(selector), json!(mode));
        let deadline = Instant::now() + ACTION_TIMEOUT;
        let mut last: String;
        loop {
            match self.eval(&expr).await {
                Ok(v) => {
                    let state = v.get("state").and_then(Value::as_str).unwrap_or("").to_string();
                    match state.as_str() {
                        "ok" => return Ok(v),
                        "invalid" => {
                            let m = v.get("message").and_then(Value::as_str).unwrap_or("");
                            return Err(CoreError::Page(format!("invalid selector {selector}: {m}")));
                        }
                        "notEditable" => return Err(CoreError::Page(format!("element {selector} is not a text input"))),
                        _ => last = state,
                    }
                }
                // The page may be navigating; try again.
                Err(e) => last = e.to_string(),
            }
            if Instant::now() >= deadline {
                return Err(CoreError::Timeout(format!(
                    "element {selector} not ready after {} ms ({last})",
                    ACTION_TIMEOUT.as_millis()
                )));
            }
            tokio::time::sleep(RETRY_EVERY).await;
        }
    }

    async fn mouse(&self, kind: &str, x: f64, y: f64) -> Result<()> {
        let mut p = json!({ "type": kind, "x": x, "y": y, "button": "left", "buttons": 0, "clickCount": 1 });
        if kind == "mousePressed" {
            p["buttons"] = json!(1);
        }
        if kind == "mouseMoved" {
            p["button"] = json!("none");
            p["clickCount"] = json!(0);
        }
        self.page.send("Input.dispatchMouseEvent", p).await?;
        Ok(())
    }

    /// URLs of this page's frames: its frame tree, plus out-of-process iframe targets (listed
    /// without attaching) whose parent frame belongs to this page. Iframes of other tabs are
    /// left out.
    pub async fn frame_urls(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut own: HashSet<String> = HashSet::new();
        if let Ok(tree) = self.page.send("Page.getFrameTree", json!({})).await {
            fn walk(n: &Value, out: &mut Vec<String>, own: &mut HashSet<String>) {
                if let Some(u) = n.pointer("/frame/url").and_then(Value::as_str) {
                    out.push(u.to_string());
                }
                if let Some(id) = n.pointer("/frame/id").and_then(Value::as_str) {
                    own.insert(id.to_string());
                }
                for c in n.get("childFrames").and_then(Value::as_array).into_iter().flatten() {
                    walk(c, out, own);
                }
            }
            if let Some(root) = tree.get("frameTree") {
                walk(root, &mut out, &mut own);
            }
        }
        own.insert(self.target_id.clone());
        if let Ok(t) = self.browser.send("Target.getTargets", json!({})).await {
            let iframes: Vec<&Value> = t
                .get("targetInfos")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|ti| ti.get("type").and_then(Value::as_str) == Some("iframe"))
                .collect();
            // An iframe target's id is its frame id, so nested out-of-process frames chain.
            let mut taken = vec![false; iframes.len()];
            loop {
                let mut grew = false;
                for (i, ti) in iframes.iter().enumerate() {
                    let parent = ti.get("parentFrameId").and_then(Value::as_str);
                    if taken[i] || !parent.is_some_and(|p| own.contains(p)) {
                        continue;
                    }
                    taken[i] = true;
                    grew = true;
                    if let Some(id) = ti.get("targetId").and_then(Value::as_str) {
                        own.insert(id.to_string());
                    }
                    if let Some(u) = ti.get("url").and_then(Value::as_str) {
                        out.push(u.to_string());
                    }
                }
                if !grew {
                    break;
                }
            }
        }
        out
    }

    async fn navigate(&self, url: &str, ready: &[&str]) -> Result<()> {
        let r = self.page.send("Page.navigate", json!({ "url": url })).await?;
        if let Some(e) = r.get("errorText").and_then(Value::as_str).filter(|e| !e.is_empty()) {
            return Err(CoreError::Page(format!("navigation to {url} failed: {e}")));
        }
        // No loaderId: same-document navigation, nothing to load.
        if r.get("loaderId").and_then(Value::as_str).is_some() {
            self.wait_until(ready, NAVIGATION_TIMEOUT).await?;
        }
        let _ = self.target_info().await;
        Ok(())
    }

    /// Waits until `document.readyState` is one of `ready`.
    async fn wait_until(&self, ready: &[&str], timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(v) = self.eval("document.readyState").await {
                if v.as_str().is_some_and(|s| ready.contains(&s)) {
                    return Ok(());
                }
            }
            if Instant::now() >= deadline {
                return Err(CoreError::Timeout(format!("page load after {} ms", timeout.as_millis())));
            }
            tokio::time::sleep(RETRY_EVERY).await;
        }
    }

    async fn target_info(&self) -> Result<(String, String)> {
        let r = self.browser.send("Target.getTargetInfo", json!({ "targetId": self.target_id })).await?;
        let url = r.pointer("/targetInfo/url").and_then(Value::as_str).unwrap_or("").to_string();
        let title = r.pointer("/targetInfo/title").and_then(Value::as_str).unwrap_or("").to_string();
        self.seen.set(Some(&url), Some(&title));
        Ok((url, title))
    }
}

#[async_trait]
impl McpPage for CdpPage {
    async fn url(&self) -> Result<String> {
        match self.target_info().await {
            Ok((u, _)) => Ok(u),
            Err(e) => self.last_url().ok_or(e),
        }
    }

    async fn title(&self) -> Result<String> {
        Ok(self.target_info().await?.1)
    }

    async fn goto(&self, url: &str) -> Result<()> {
        self.navigate(url, &["complete"]).await
    }

    async fn goto_document(&self, url: &str) -> Result<()> {
        self.navigate(url, &["interactive", "complete"]).await
    }

    async fn action_labels(&self, selector: &str) -> Result<Vec<String>> {
        self.locate(selector, "click").await?;
        let expr = format!("({})({})", crate::detectors::ACTION_LABELS_FN, json!(selector));
        let v = self.eval(&expr).await?;
        Ok(v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default())
    }

    async fn click(&self, selector: &str) -> Result<()> {
        let v = self.locate(selector, "click").await?;
        let x = v.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let y = v.get("y").and_then(Value::as_f64).unwrap_or(0.0);
        self.agent_input(async {
            self.mouse("mouseMoved", x, y).await?;
            self.mouse("mousePressed", x, y).await?;
            self.mouse("mouseReleased", x, y).await
        })
        .await
    }

    async fn fill(&self, selector: &str, value: &str) -> Result<()> {
        self.locate(selector, "fill").await?;
        self.agent_input(async {
            if value.is_empty() {
                for t in ["keyDown", "keyUp"] {
                    self.page
                        .send(
                            "Input.dispatchKeyEvent",
                            json!({ "type": t, "key": "Delete", "code": "Delete", "windowsVirtualKeyCode": 46 }),
                        )
                        .await?;
                }
            } else {
                self.page.send("Input.insertText", json!({ "text": value })).await?;
            }
            Ok(())
        })
        .await
    }

    async fn screenshot(&self) -> Result<Vec<u8>> {
        let r = self.page.send("Page.captureScreenshot", json!({ "format": "png" })).await?;
        let data = r.get("data").and_then(Value::as_str).ok_or_else(|| CoreError::Cdp("no screenshot data".into()))?;
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| CoreError::Cdp(format!("screenshot: {e}")))
    }

    async fn inner_text(&self, selector: &str) -> Result<String> {
        let expr = format!("(() => {{ const e = document.querySelector({}); return e ? e.innerText : ''; }})()", json!(selector));
        Ok(self.eval(&expr).await?.as_str().unwrap_or("").to_string())
    }

    async fn wait_for_load(&self, timeout: Duration) -> Result<()> {
        self.wait_until(&["complete"], timeout).await
    }

    async fn run_script(&self, script: &str) -> Result<Value> {
        self.eval(script).await
    }

    async fn snapshot(&self) -> Result<PageSnapshot> {
        let v = self.eval(SNAPSHOT_SCRIPT).await?;
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let b = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
        let mut frame_urls = self.frame_urls().await;
        for u in v.get("iframeSrcs").and_then(Value::as_array).into_iter().flatten() {
            if let Some(u) = u.as_str() {
                frame_urls.push(u.to_string());
            }
        }
        let snap = PageSnapshot {
            url: s("url"),
            title: s("title"),
            frame_urls,
            has_visible_password: b("hasVisiblePassword"),
            has_card_field: b("hasCardField"),
        };
        self.seen.set(Some(&snap.url), Some(&snap.title));
        Ok(snap)
    }
}
