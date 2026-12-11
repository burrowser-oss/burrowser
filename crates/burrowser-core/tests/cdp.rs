// CDP client over the debugging pipe (NUL-delimited JSON) and CdpPage behavior against a fake
// browser: isolated-world evaluation only, page lifecycle, own-frame filtering.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use burrowser_core::cdp::{page, CdpConnection, CdpPage};
use burrowser_core::mcp::McpPage;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};

type Call = (String, Value, Option<String>);
const HANG: &str = "__hang__";
type Handler = Arc<dyn Fn(&str, &Value, Option<&str>) -> Result<Value, String> + Send + Sync>;

/// The browser end of a fake pipe. Records every command and answers through `handler`.
struct FakeBrowser {
    log: Arc<Mutex<Vec<Call>>>,
    events: tokio::sync::mpsc::UnboundedSender<Value>,
}

impl FakeBrowser {
    fn methods(&self) -> Vec<String> {
        self.log.lock().unwrap().iter().map(|(m, _, _)| m.clone()).collect()
    }
    fn calls(&self, method: &str) -> Vec<Value> {
        self.log.lock().unwrap().iter().filter(|(m, _, _)| m == method).map(|(_, p, _)| p.clone()).collect()
    }
    fn event(&self, v: Value) {
        self.events.send(v).unwrap();
    }
}

fn fake(handler: Handler) -> (Arc<CdpConnection>, FakeBrowser) {
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let (our_r, our_w) = tokio::io::split(ours);
    let conn = CdpConnection::from_pipe(our_r, our_w);
    let (their_r, their_w): (ReadHalf<DuplexStream>, WriteHalf<DuplexStream>) = tokio::io::split(theirs);
    let log = Arc::new(Mutex::new(Vec::new()));
    let (etx, mut erx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        let mut w = their_w;
        loop {
            let v = tokio::select! {
                Some(v) = out_rx.recv() => v,
                Some(v) = erx.recv() => v,
                else => break,
            };
            let mut b = v.to_string().into_bytes();
            b.push(0);
            if w.write_all(&b).await.is_err() {
                break;
            }
        }
    });
    let l = log.clone();
    tokio::spawn(async move {
        let mut r = BufReader::new(their_r);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            if r.read_until(0, &mut buf).await.unwrap_or(0) == 0 {
                break;
            }
            buf.pop();
            let m: Value = serde_json::from_slice(&buf).unwrap();
            let method = m["method"].as_str().unwrap().to_string();
            let sid = m.get("sessionId").and_then(Value::as_str).map(str::to_string);
            l.lock().unwrap().push((method.clone(), m["params"].clone(), sid.clone()));
            let reply = match handler(&method, &m["params"], sid.as_deref()) {
                // Never answered: a hung renderer.
                Err(msg) if msg == HANG => continue,
                Ok(res) => json!({ "id": m["id"], "result": res }),
                Err(msg) => json!({ "id": m["id"], "error": { "code": -32000, "message": msg } }),
            };
            if out_tx.send(reply).is_err() {
                break;
            }
        }
    });
    (conn, FakeBrowser { log, events: etx })
}

fn basic(extra: impl Fn(&str, &Value) -> Option<Result<Value, String>> + Send + Sync + 'static) -> Handler {
    Arc::new(move |m: &str, p: &Value, _sid: Option<&str>| {
        if let Some(r) = extra(m, p) {
            return r;
        }
        Ok(match m {
            "Target.attachToTarget" => json!({ "sessionId": "S1" }),
            "Page.getFrameTree" => json!({ "frameTree": { "frame": { "id": "T1", "url": "https://shop.test/" } } }),
            "Page.createIsolatedWorld" => json!({ "executionContextId": 42 }),
            "Runtime.evaluate" => json!({ "result": { "type": "string", "value": "complete" } }),
            _ => json!({}),
        })
    })
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[tokio::test]
async fn pipe_transport_round_trips_and_fails_pending_calls_when_closed() {
    let (conn, fb) = fake(basic(|m, _| (m == "Browser.getVersion").then(|| Ok(json!({ "product": "Chrome/158" })))));
    let v = conn.call("Browser.getVersion", json!({}), None).await.unwrap();
    assert_eq!(v["product"], "Chrome/158");
    assert_eq!(fb.methods(), vec!["Browser.getVersion"]);
    let e = conn.call("Nope.x", json!({}), None).await;
    assert!(e.is_ok(), "unknown methods answer {{}} in this fake");
    drop(fb);
    // Closing our side makes the next call fail fast instead of hanging.
    conn.close();
    settle().await;
    let e = conn.call("Browser.getVersion", json!({}), None).await.unwrap_err();
    assert!(e.to_string().contains("closed"), "{e}");
    assert!(conn.is_closed());
}

#[tokio::test]
async fn page_scripts_run_only_in_an_isolated_world() {
    let (conn, fb) = fake(basic(|_, _| None));
    let page = CdpPage::attach(conn, "T1").await.unwrap();
    page.install_input_hooks().await.unwrap();
    page.inner_text("body").await.unwrap();
    page.wait_for_load(Duration::from_secs(1)).await.unwrap();
    page.snapshot().await.unwrap();

    let methods = fb.methods();
    for banned in ["Runtime.enable", "Runtime.addBinding", "Runtime.runIfWaitingForDebugger", "Target.setAutoAttach"] {
        assert!(!methods.iter().any(|m| m == banned), "{banned} sent: {methods:?}");
    }
    let world = page.world_name().to_string();
    assert!(world.len() >= 8 && !world.to_lowercase().contains("burrowser"));
    let scripts = fb.calls("Page.addScriptToEvaluateOnNewDocument");
    assert_eq!(scripts.len(), 1);
    assert_eq!(scripts[0]["worldName"], json!(world));
    let worlds = fb.calls("Page.createIsolatedWorld");
    assert!(!worlds.is_empty());
    assert!(worlds.iter().all(|w| w["worldName"] == json!(world) && w["frameId"] == "T1"));
    let evals = fb.calls("Runtime.evaluate");
    assert!(evals.len() >= 4);
    assert!(evals.iter().all(|e| e["contextId"] == 42), "every evaluation names the isolated context: {evals:?}");
    let hook = page::input_hook_script(&world);
    for e in &evals {
        let x = e["expression"].as_str().unwrap();
        assert!(x == hook || x.starts_with(&page::guard_prefix(&world)), "unguarded expression: {x}");
    }
    assert!(!hook.contains("__bw") && hook.contains(&world), "the state lives under the random world name");

    // A second page gets its own world name.
    let (conn2, _fb2) = fake(basic(|_, _| None));
    let other = CdpPage::attach(conn2, "T1").await.unwrap();
    assert_ne!(other.world_name(), world);
}

#[tokio::test]
async fn a_stale_isolated_context_is_looked_up_again_after_navigation() {
    let calls = Arc::new(Mutex::new(0));
    let c = calls.clone();
    let (conn, fb) = fake(basic(move |m, p| {
        if m == "Page.createIsolatedWorld" {
            let mut n = c.lock().unwrap();
            *n += 1;
            return Some(Ok(json!({ "executionContextId": 100 + *n })));
        }
        if m == "Runtime.evaluate" && p["contextId"] == 101 {
            return Some(Err("Cannot find context with specified id".into()));
        }
        None
    }));
    let page = CdpPage::attach(conn, "T1").await.unwrap();
    assert_eq!(page.eval("1").await.unwrap(), json!("complete"));
    let ctxs: Vec<Value> = fb.calls("Runtime.evaluate").iter().map(|e| e["contextId"].clone()).collect();
    // 102 already has the hook (new-document script): just the guarded expression again.
    assert_eq!(ctxs, vec![json!(101), json!(102)]);
    page.eval("2").await.unwrap();
    assert_eq!(fb.calls("Page.createIsolatedWorld").len(), 2, "the fresh context is cached");
}

#[tokio::test]
async fn user_idle_reads_the_hook_state_from_the_isolated_world() {
    let (conn, fb) = fake(basic(|m, p| {
        (m == "Runtime.evaluate" && p["expression"].as_str().unwrap_or("").contains("Date.now() - s.last"))
            .then(|| Ok(json!({ "result": { "type": "number", "value": 1234 } })))
    }));
    let page = CdpPage::attach(conn, "T1").await.unwrap();
    assert_eq!(page.user_idle_ms().await, Some(1234));
    assert!(fb.calls("Runtime.evaluate").iter().all(|e| e["contextId"] == 42));
}

#[tokio::test]
async fn agent_input_is_bracketed_so_the_hook_ignores_it() {
    let (conn, fb) = fake(basic(|m, p| {
        (m == "Runtime.evaluate" && p["expression"].as_str().unwrap_or("").contains("scrollIntoView"))
            .then(|| Ok(json!({ "result": { "type": "object", "value": { "state": "ok", "x": 5, "y": 6 } } })))
    }));
    let page = CdpPage::attach(conn, "T1").await.unwrap();
    page.click("#go").await.unwrap();
    let log = fb.log.lock().unwrap().clone();
    let pos = |pred: &dyn Fn(&Call) -> bool| log.iter().position(pred).unwrap();
    let begin = pos(&|(m, p, _)| m == "Runtime.evaluate" && p["expression"].as_str().unwrap().contains("agentUntil = Infinity"));
    let first_input = pos(&|(m, _, _)| m == "Input.dispatchMouseEvent");
    let end = pos(&|(m, p, _)| m == "Runtime.evaluate" && p["expression"].as_str().unwrap().contains("Date.now() + 500"));
    let last_input = log.iter().rposition(|(m, _, _)| m == "Input.dispatchMouseEvent").unwrap();
    assert!(begin < first_input && last_input < end, "{log:?}");
}

#[tokio::test]
async fn a_detached_or_destroyed_page_is_gone_and_a_crash_is_marked_crashed() {
    let (conn, fb) = fake(basic(|_, _| None));
    let page = CdpPage::attach(conn.clone(), "T1").await.unwrap();
    assert!(fb.methods().iter().any(|m| m == "Inspector.enable"));
    assert!(fb.methods().iter().any(|m| m == "Target.setDiscoverTargets"));
    assert_eq!(page.gone(), None);
    // Another tab's target going away does not matter.
    fb.event(json!({ "method": "Target.targetDestroyed", "params": { "targetId": "OTHER" } }));
    fb.event(json!({ "method": "Target.detachedFromTarget", "params": { "sessionId": "S9", "targetId": "OTHER" } }));
    settle().await;
    assert_eq!(page.gone(), None);
    fb.event(json!({ "method": "Target.detachedFromTarget", "params": { "sessionId": "S1", "targetId": "T1" } }));
    settle().await;
    assert_eq!(page.gone().map(|g| g.crashed), Some(false));

    let (conn2, fb2) = fake(basic(|_, _| None));
    let page2 = CdpPage::attach(conn2, "T1").await.unwrap();
    fb2.event(json!({ "method": "Inspector.targetCrashed", "params": {}, "sessionId": "S1" }));
    settle().await;
    fb2.event(json!({ "method": "Target.targetDestroyed", "params": { "targetId": "T1" } }));
    settle().await;
    assert_eq!(page2.gone().map(|g| g.crashed), Some(true), "a crash stays a crash");

    let (conn3, fb3) = fake(basic(|_, _| None));
    let page3 = CdpPage::attach(conn3, "T1").await.unwrap();
    fb3.event(json!({ "method": "Target.targetCrashed", "params": { "targetId": "T1", "status": "crashed", "errorCode": 11 } }));
    settle().await;
    assert_eq!(page3.gone().map(|g| g.crashed), Some(true));

    // The pipe closing ends the page too.
    let (conn4, fb4) = fake(basic(|_, _| None));
    let page4 = CdpPage::attach(conn4.clone(), "T1").await.unwrap();
    drop(fb4);
    conn4.close();
    settle().await;
    assert!(page4.gone().is_some());
}

#[tokio::test]
async fn frame_urls_list_only_this_pages_frames() {
    let (conn, _fb) = fake(basic(|m, _| match m {
        "Page.getFrameTree" => Some(Ok(json!({ "frameTree": {
            "frame": { "id": "T1", "url": "https://shop.test/checkout" },
            "childFrames": [ { "frame": { "id": "F2", "url": "https://shop.test/inner", "parentId": "T1" } } ]
        } }))),
        "Target.getTargets" => Some(Ok(json!({ "targetInfos": [
            { "targetId": "T1", "type": "page", "url": "https://shop.test/checkout" },
            { "targetId": "I1", "type": "iframe", "url": "https://js.stripe.com/v3/card", "parentFrameId": "T1" },
            { "targetId": "I2", "type": "iframe", "url": "https://challenges.cloudflare.com/x", "parentFrameId": "F2" },
            { "targetId": "I3", "type": "iframe", "url": "https://nested.test/", "parentFrameId": "I1" },
            { "targetId": "T9", "type": "page", "url": "https://other.test/" },
            { "targetId": "I9", "type": "iframe", "url": "https://www.google.com/recaptcha/api2/anchor", "parentFrameId": "T9" },
            { "targetId": "I8", "type": "iframe", "url": "https://hcaptcha.com/x" }
        ] }))),
        _ => None,
    }));
    let page = CdpPage::attach(conn, "T1").await.unwrap();
    let mut urls = page.frame_urls().await;
    urls.sort();
    assert_eq!(
        urls,
        vec![
            "https://challenges.cloudflare.com/x",
            "https://js.stripe.com/v3/card",
            "https://nested.test/",
            "https://shop.test/checkout",
            "https://shop.test/inner",
        ]
    );
}

/// Runs the idle expression in node against a stubbed document. Skipped when node is missing.
fn idle_in_node(active_tag: Option<&str>, has_focus: bool, last_ago: Option<u64>) -> Option<String> {
    idle_in_node_at(active_tag, has_focus, last_ago, last_ago)
}

fn idle_in_node_at(active_tag: Option<&str>, has_focus: bool, last_ago: Option<u64>, frame_ago: Option<u64>) -> Option<String> {
    let ago = |v: Option<u64>| v.map(|ms| format!("Date.now() - {ms}")).unwrap_or("0".into());
    let setup = format!(
        "globalThis.document = {{ activeElement: {}, hasFocus: () => {} }}; globalThis['wtest'] = {{ last: {}, agentUntil: 0, frameAt: {} }};",
        active_tag.map(|t| format!("{{ tagName: '{t}' }}")).unwrap_or("null".into()),
        has_focus,
        ago(last_ago),
        ago(frame_ago),
    );
    let script = format!("{setup} const v = {}; console.log(JSON.stringify(v));", page::guarded("wtest", &page::user_idle_expr("wtest")));
    let out = std::process::Command::new("node").args(["-e", &script]).output().ok()?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[test]
fn focus_inside_an_iframe_of_a_focused_document_reads_as_input_now() {
    let Some(v) = idle_in_node(Some("IFRAME"), true, Some(60_000)) else {
        eprintln!("node not found; skipped");
        return;
    };
    assert_eq!(v, "0", "typing in a cross-origin frame for a minute keeps the hide deferred");
    assert_eq!(idle_in_node(Some("FRAME"), true, Some(6000)).unwrap(), "0");
    // Capped at 120 s after focus moved into the frame: then the timestamp decides again.
    let ago: u64 = idle_in_node(Some("IFRAME"), true, Some(121_000)).unwrap().parse().unwrap();
    assert!(ago >= 121_000);
    // Focus in a frame that the hook never saw enter (no frameAt): the timestamp decides.
    assert_eq!(idle_in_node_at(Some("IFRAME"), true, None, None).unwrap(), "null");
    // The window lost focus (the person switched away or clicked the tray): back to the timestamp.
    assert_eq!(idle_in_node(Some("IFRAME"), false, None).unwrap(), "null");
    let ago: u64 = idle_in_node(Some("IFRAME"), false, Some(7000)).unwrap().parse().unwrap();
    assert!((7000..7500).contains(&ago));
    // Focus on a normal element: the timestamp decides.
    assert_eq!(idle_in_node(Some("INPUT"), true, None).unwrap(), "null");
    assert_eq!(idle_in_node(None, true, None).unwrap(), "null");
}

fn node(script: &str) -> Option<String> {
    let out = std::process::Command::new("node").args(["-e", script]).output().ok()?;
    Some(format!("{}{}", String::from_utf8_lossy(&out.stdout).trim(), String::from_utf8_lossy(&out.stderr).trim()))
}

#[test]
fn the_guard_runs_nothing_outside_the_isolated_world() {
    let w = "w0123456789abcdef";
    let g = page::guarded(w, "(globalThis.ran = true, 7)");
    // A main world: no marker. The expression must not run.
    let Some(out) = node(&format!("globalThis.ran = false; try {{ {g} }} catch (e) {{ console.log('threw:' + e); }} console.log('ran:' + globalThis.ran);")) else {
        eprintln!("node not found; skipped");
        return;
    };
    assert!(out.contains(&format!("threw:{}", page::WORLD_MISSING)), "{out}");
    assert!(out.contains("ran:false"), "{out}");
    // The isolated world after the hook ran (a stub window for the listeners).
    let hook = page::input_hook_script(w);
    let out = node(&format!(
        "globalThis.addEventListener = () => {{}}; globalThis.window = globalThis; {hook}; globalThis.ran = false; console.log('v:' + {g}); console.log('ran:' + globalThis.ran);"
    ))
    .unwrap();
    assert!(out.contains("v:7") && out.contains("ran:true"), "{out}");
}

#[tokio::test]
async fn a_reused_context_that_is_not_the_isolated_world_runs_nothing() {
    // Context 42 is reused by a new renderer for its main world (cross-site navigation): there
    // the guard throws. The page must take a fresh isolated world (77) and run the code there.
    let worlds = Arc::new(Mutex::new(0));
    let w = worlds.clone();
    let (conn, fb) = fake(basic(move |m, p| match m {
        "Page.createIsolatedWorld" => {
            let mut n = w.lock().unwrap();
            *n += 1;
            Some(Ok(json!({ "executionContextId": if *n == 1 { 42 } else { 77 } })))
        }
        "Runtime.evaluate" if p["contextId"] == 42 => Some(Ok(json!({
            "result": { "type": "object", "subtype": "error" },
            "exceptionDetails": { "text": "Uncaught", "exception": { "type": "string", "value": page::WORLD_MISSING } }
        }))),
        _ => None,
    }));
    let page = CdpPage::attach(conn, "T1").await.unwrap();
    assert_eq!(page.eval("document.readyState").await.unwrap(), json!("complete"));
    let prefix = page::guard_prefix(page.world_name());
    let evals = fb.calls("Runtime.evaluate");
    let on42: Vec<&str> = evals.iter().filter(|e| e["contextId"] == 42).map(|e| e["expression"].as_str().unwrap()).collect();
    assert!(!on42.is_empty());
    assert!(on42.iter().all(|x| x.starts_with(&prefix)), "only guarded code may reach a context that is not ours: {on42:?}");
    let on77: Vec<&str> = evals.iter().filter(|e| e["contextId"] == 77).map(|e| e["expression"].as_str().unwrap()).collect();
    // The fresh world already has the hook (new-document script): guarded code first, no hook run.
    assert_eq!(on77.len(), 1, "{on77:?}");
    assert!(on77[0].starts_with(&prefix));
    assert!(!evals.iter().any(|e| e["expression"] == "document.readyState"), "never sent unguarded");
}

#[tokio::test]
async fn a_main_frame_navigation_drops_the_cached_context() {
    let n = Arc::new(Mutex::new(0));
    let c = n.clone();
    let (conn, fb) = fake(basic(move |m, _| {
        (m == "Page.createIsolatedWorld").then(|| {
            let mut n = c.lock().unwrap();
            *n += 1;
            Ok(json!({ "executionContextId": 100 + *n }))
        })
    }));
    let page = CdpPage::attach(conn, "T1").await.unwrap();
    page.eval("1").await.unwrap();
    page.eval("2").await.unwrap();
    assert_eq!(fb.calls("Page.createIsolatedWorld").len(), 1);
    // A child frame navigating changes nothing.
    fb.event(json!({ "method": "Page.frameNavigated", "sessionId": "S1", "params": { "frame": { "id": "C1", "parentId": "T1", "url": "https://x.test/" } } }));
    settle().await;
    page.eval("3").await.unwrap();
    assert_eq!(fb.calls("Page.createIsolatedWorld").len(), 1);
    // The main frame navigating (maybe into another renderer) drops the cached id.
    fb.event(json!({ "method": "Page.frameNavigated", "sessionId": "S1", "params": { "frame": { "id": "T1", "url": "https://other.test/" } } }));
    settle().await;
    page.eval("4").await.unwrap();
    assert_eq!(fb.calls("Page.createIsolatedWorld").len(), 2);
    let last = fb.calls("Runtime.evaluate").last().cloned().unwrap();
    assert_eq!(last["contextId"], 102);
}

#[tokio::test]
async fn agent_input_end_runs_even_when_the_action_fails() {
    let (conn, fb) = fake(basic(|m, p| {
        if m == "Runtime.evaluate" && p["expression"].as_str().unwrap_or("").contains("scrollIntoView") {
            return Some(Ok(json!({ "result": { "type": "object", "value": { "state": "ok", "x": 5, "y": 6 } } })));
        }
        (m == "Input.dispatchMouseEvent").then(|| Err("Target closed".to_string()))
    }));
    let page = CdpPage::attach(conn, "T1").await.unwrap();
    assert!(page.click("#go").await.is_err());
    let ends = fb
        .calls("Runtime.evaluate")
        .iter()
        .filter(|e| e["expression"].as_str().unwrap().contains("Date.now() + 500"))
        .count();
    assert_eq!(ends, 1, "agentUntil is reset after a failed action");
    assert_eq!(page.user_idle_ms().await, None);
}

/// A thrown string as Runtime.evaluate reports it.
fn missing() -> Value {
    json!({ "result": { "type": "string", "value": page::WORLD_MISSING },
            "exceptionDetails": { "text": "Uncaught", "exception": { "type": "string", "value": page::WORLD_MISSING } } })
}

#[test]
fn the_guard_holds_against_a_hostile_main_world() {
    let w = "w0123456789abcdef";
    let g = page::guarded(w, "(globalThis.ran = true, 7)");
    // The page makes globalThis a getter returning a Proxy that claims every key exists, and
    // replaces Error with a function that does not throw anything recognizable.
    let hostile = "let ran = false; const real = globalThis; \
        const fake = new Proxy({}, { get: () => ({}), has: () => true }); \
        Object.defineProperty(real, 'globalThis', { get: () => fake, configurable: true }); \
        real.Error = function () { return {}; };";
    let Some(out) = node(&format!(
        "{hostile} try {{ {g} }} catch (e) {{ console.log('threw:' + e); }} console.log('ran:' + (Object.getOwnPropertyDescriptor(real, 'ran') ? real.ran : false));"
    )) else {
        eprintln!("node not found; skipped");
        return;
    };
    assert!(out.contains(&format!("threw:{}", page::WORLD_MISSING)), "{out}");
    assert!(out.contains("ran:false"), "{out}");
}

#[tokio::test]
async fn the_hook_runs_only_on_world_missing_and_its_context_is_cached_only_if_the_document_held() {
    // createIsolatedWorld: 1st 42 (cached), 2nd 77, 3rd 88. Context 42 is foreign; 77 has no
    // hook yet (WORLD_MISSING once); the document changes while the hook runs on 77, so 77 must
    // not be kept; 88 is fine.
    let worlds = Arc::new(Mutex::new(0));
    let loader = Arc::new(Mutex::new(0));
    let hook_ran_77 = Arc::new(Mutex::new(false));
    let (w, l, h) = (worlds.clone(), loader.clone(), hook_ran_77.clone());
    let (conn, fb) = fake(basic(move |m, p| match m {
        "Page.createIsolatedWorld" => {
            let mut n = w.lock().unwrap();
            *n += 1;
            let id = [42, 77, 88][(*n - 1).min(2)];
            Some(Ok(json!({ "executionContextId": id })))
        }
        "Page.getFrameTree" => {
            let mut n = l.lock().unwrap();
            *n += 1;
            // The loader changes between the 2nd and 3rd look (around the hook run on 77).
            let loader = if *n <= 2 { "L1" } else { "L2" };
            Some(Ok(json!({ "frameTree": { "frame": { "id": "T1", "loaderId": loader, "url": "https://shop.test/" } } })))
        }
        "Runtime.evaluate" => {
            let x = p["expression"].as_str().unwrap_or("");
            let guarded = x.starts_with("(() => { if (");
            match p["contextId"].as_i64() {
                Some(42) if guarded => Some(Ok(missing())),
                Some(77) if guarded && !*h.lock().unwrap() => Some(Ok(missing())),
                Some(77) if !guarded => {
                    *h.lock().unwrap() = true;
                    None
                }
                _ => None,
            }
        }
        _ => None,
    }));
    let page = CdpPage::attach(conn, "T1").await.unwrap();
    page.eval("1").await.unwrap();
    let ev = fb.calls("Runtime.evaluate");
    let seq: Vec<(i64, bool)> = ev
        .iter()
        .map(|e| (e["contextId"].as_i64().unwrap(), e["expression"].as_str().unwrap().starts_with("(() => { if (")))
        .collect();
    // 42 guarded (foreign) -> 77 guarded (missing) -> hook on 77 -> loader changed -> 88 guarded.
    assert_eq!(seq, vec![(42, true), (77, true), (77, false), (88, true)], "{seq:?}");
    page.eval("2").await.unwrap();
    let last = fb.calls("Runtime.evaluate").last().cloned().unwrap();
    assert_eq!(last["contextId"], 88, "77 was not cached; 88 was");
}

#[tokio::test]
async fn dropping_a_click_during_begin_or_the_action_undoes_the_agent_mark() {
    for hang_on in ["begin", "action"] {
        let (conn, fb) = fake(basic(move |m, p| {
            let x = p["expression"].as_str().unwrap_or("");
            if m == "Runtime.evaluate" && x.contains("scrollIntoView") {
                return Some(Ok(json!({ "result": { "type": "object", "value": { "state": "ok", "x": 5, "y": 6 } } })));
            }
            if m == "Runtime.evaluate" && x.contains("Date.now() - s.last") {
                return Some(Ok(json!({ "result": { "type": "number", "value": 1234 } })));
            }
            if hang_on == "begin" && m == "Runtime.evaluate" && x.contains("agentUntil = Infinity") {
                return Some(Err(HANG.into()));
            }
            if hang_on == "action" && m == "Input.dispatchMouseEvent" {
                return Some(Err(HANG.into()));
            }
            None
        }));
        let page = CdpPage::attach(conn, "T1").await.unwrap();
        let r = tokio::time::timeout(Duration::from_millis(200), page.click("#go")).await;
        assert!(r.is_err(), "{hang_on}: the click hangs and is dropped");
        settle().await;
        assert_eq!(page.user_idle_ms().await, Some(1234), "{hang_on}: no agent mark left behind");
        let ends = fb.calls("Runtime.evaluate").iter().filter(|e| e["expression"].as_str().unwrap().contains("Date.now() + 500")).count();
        assert_eq!(ends, 1, "{hang_on}: agentUntil reset after the drop");
    }
}

#[tokio::test]
async fn a_failed_hook_run_leaves_no_cached_context() {
    // Every isolated world comes back as 77 without the hook, and the hook throws there.
    let (conn, fb) = fake(basic(|m, p| match m {
        "Page.createIsolatedWorld" => Some(Ok(json!({ "executionContextId": 77 }))),
        "Runtime.evaluate" => {
            let x = p["expression"].as_str().unwrap_or("");
            if x.starts_with("(() => { if (") {
                Some(Ok(missing()))
            } else {
                Some(Ok(json!({ "result": { "type": "object" },
                    "exceptionDetails": { "text": "Uncaught", "exception": { "type": "string", "value": "boom" } } })))
            }
        }
        _ => None,
    }));
    let page = CdpPage::attach(conn, "T1").await.unwrap();
    assert!(page.eval("1").await.is_err());
    let hooks = fb.calls("Runtime.evaluate").iter().filter(|e| !e["expression"].as_str().unwrap().starts_with("(() => { if (")).count();
    assert!(hooks >= 2, "a failed hook run is retried, not returned at once ({hooks})");
    let before = fb.log.lock().unwrap().len();
    let _ = page.eval("2").await;
    let after: Vec<String> = fb.log.lock().unwrap()[before..].iter().map(|(m, _, _)| m.clone()).collect();
    let first_eval = after.iter().position(|m| m == "Runtime.evaluate").unwrap();
    let first_world = after.iter().position(|m| m == "Page.createIsolatedWorld").unwrap();
    assert!(first_world < first_eval, "the failed context was not cached: {after:?}");
}
