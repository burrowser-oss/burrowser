// Live smoke against a real kernel. Ignored by default; run with
//   BURROWSER_KERNEL=<kernel> FP_LICENSE=<token> cargo test -p burrowser-core --test smoke_live -- --ignored --nocapture
// Never brings the window to the front unless BURROWSER_SMOKE_SHOW=1.
mod support;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use burrowser_core::cdp::CdpPage;
use burrowser_core::engine::launcher::{self, LaunchSpec};
use burrowser_core::engine::persona::{build_fp_config, HostFacts, Persona};
use burrowser_core::mcp::McpPage;
use burrowser_core::{Core, CoreConfig, EnvLicense, HandoffNotice, Notifier};
use rmcp::model::CallToolRequestParams;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::ServiceExt;
use serde_json::{json, Value};

const PAGE: &str = r#"<!doctype html><title>burrowser smoke</title>
<body><pre id="facts"></pre>
<input id="name" value="old"><button id="go" onclick="document.getElementById('out').textContent = 'clicked:' + document.getElementById('name').value + ' leak:' + leaked()">Go</button>
<div id="out">idle</div>
<iframe id="xf" src="FRAME_URL" style="width:300px;height:120px;border:1px solid #888"></iframe>
<pre id="cdp">pending</pre>
<script>
// Anything of ours in the main world: a global named like the random world (w + 16 hex).
function leaked() { return Object.getOwnPropertyNames(window).filter(n => /^w[0-9a-f]{16}$/.test(n) || n === '__bw').length; }
// The classic Runtime.enable probe: console serializes an Error (and reads its stack) only
// while a client has the Runtime domain enabled.
let touched = false;
const e = new Error('probe');
Object.defineProperty(e, 'stack', { get() { touched = true; return ''; } });
console.debug(e);
setTimeout(() => { document.getElementById('cdp').textContent = 'runtimeProbe:' + touched; }, 300);
document.getElementById('facts').textContent = JSON.stringify({
  platform: navigator.platform, cores: navigator.hardwareConcurrency, memory: navigator.deviceMemory,
  language: navigator.language, languages: navigator.languages,
  intlLocale: Intl.DateTimeFormat().resolvedOptions().locale, timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,
  screen: [screen.width, screen.height, screen.availWidth, screen.availHeight, devicePixelRatio],
  ua: navigator.userAgent, hookVisible: leaked() ? 'visible' : 'undefined', bindingVisible: typeof window.__burrowserUserInput
});
</script>"#;

/// Serves the smoke page on 127.0.0.1 with a cross-site iframe from localhost (a different
/// site, so an out-of-process frame).
async fn serve_pages() -> u16 {
    use axum::response::Html;
    use axum::routing::get;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let main = PAGE.replace("FRAME_URL", &format!("http://localhost:{port}/frame"));
    let other = format!("<!doctype html><title>other tab</title><iframe src=\"http://localhost:{port}/frame?other\"></iframe>");
    let app = axum::Router::new()
        .route("/", get(move || async move { Html(main) }))
        .route("/other", get(move || async move { Html(other) }))
        .route("/frame", get(|| async { Html("<!doctype html><input id=card placeholder=card style='width:250px;height:80px'>") }));
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    port
}

fn frontmost() -> String {
    let js = r#"ObjC.import("AppKit"); const a = $.NSWorkspace.sharedWorkspace.frontmostApplication;
        a.processIdentifier + " " + ObjC.unwrap(a.bundleURL.path)"#;
    std::process::Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", js])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn facts_from(text: &str) -> Value {
    let line = text.lines().find(|l| l.starts_with('{')).unwrap_or("{}");
    serde_json::from_str(line).unwrap_or(Value::Null)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn library_pieces_against_the_real_kernel() {
    let kernel = burrowser_core::engine::kernel::kernel_path(None);
    let license = std::env::var("FP_LICENSE").expect("FP_LICENSE");
    let dir = tempfile::tempdir().unwrap();
    let persona = Persona::load_or_create(&dir.path().join("persona.json")).unwrap();
    let host = HostFacts::detect();
    let cfg = build_fp_config(&persona, &host, "smoke-lib", None, false);
    let cfg_path = dir.path().join("fp-config.json");
    std::fs::write(&cfg_path, serde_json::to_vec_pretty(&cfg).unwrap()).unwrap();
    println!("host facts: {host:?}");
    println!("fp-config: {cfg}");

    let front_before = frontmost();
    let k = launcher::launch(&LaunchSpec {
        kernel,
        user_data_dir: dir.path().join("ud"),
        fp_config: cfg_path,
        license,
        extra_args: vec![],
        proxy_server: None,
        start_url: None,
        webauthn_store: None,
    })
    .await
    .expect("launch");
    println!("kernel pid={:?} (CDP over --remote-debugging-pipe)", k.pid);
    let conn = k.conn.clone();
    let version = conn.call("Browser.getVersion", json!({}), None).await.unwrap();
    println!("product: {}", version["product"]);
    let target = CdpPage::first_page_target(&conn, Duration::from_secs(5)).await.unwrap();
    let page = CdpPage::attach(conn.clone(), &target).await.unwrap();
    let window_id = page.window_id().await.unwrap();
    let port = serve_pages().await;
    let base = format!("http://127.0.0.1:{port}");

    page.install_input_hooks().await.unwrap();
    page.goto(&format!("{base}/")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    let text = page.inner_text("body").await.unwrap();
    let facts = facts_from(&text);
    println!("page facts: {facts}");
    let probe = page.inner_text("#cdp").await.unwrap();
    println!("main world sees: hook={} binding={} {probe}", facts["hookVisible"], facts["bindingVisible"]);
    assert_eq!(facts["hookVisible"], "undefined", "the hook state must not leak into the main world");
    assert_eq!(facts["bindingVisible"], "undefined");
    assert_eq!(probe, "runtimeProbe:false", "Runtime domain must stay disabled");
    assert_eq!(facts["cores"], json!(host.cores));
    if let Some(lang) = &host.locale {
        assert_eq!(facts["language"], json!(lang));
    }
    if let Some(tz) = &host.timezone {
        assert_eq!(facts["timeZone"], json!(tz));
    }

    // Agent input is not the person's.
    assert_eq!(page.user_idle_ms().await, None, "no input yet");
    page.fill("#name", "hello").await.unwrap();
    page.click("#go").await.unwrap();
    let out = page.inner_text("#out").await.unwrap();
    println!("after click+fill: {out}");
    assert_eq!(out, "clicked:hello leak:0");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(page.user_idle_ms().await, None, "agent input must not count as the person's");

    // A synthetic (untrusted) event does not count either.
    page.eval("dispatchEvent(new MouseEvent('mousedown')), 1").await.unwrap();
    assert_eq!(page.user_idle_ms().await, None, "untrusted events must not count");

    // The person clicks into the cross-origin iframe: no event reaches the top document except
    // focus moving into the frame. The window is hidden and inactive here, so focus is emulated
    // (smoke only) the way an active window would have it.
    let psid = page.session_id().to_string();
    println!("hidden, inactive window without emulation: hasFocus={:?}", page.eval("document.hasFocus()").await);
    conn.call("Emulation.setFocusEmulationEnabled", json!({ "enabled": true }), Some(&psid)).await.unwrap();
    let r = page
        .eval("(() => { const r = document.getElementById('xf').getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; })()")
        .await
        .unwrap();
    let (x, y) = (r[0].as_f64().unwrap(), r[1].as_f64().unwrap());
    // Past the 500 ms the hook gives the agent's own input to arrive.
    tokio::time::sleep(Duration::from_millis(700)).await;
    for t in ["mouseMoved", "mousePressed", "mouseReleased"] {
        let mut p = json!({ "type": t, "x": x, "y": y, "button": "left", "buttons": 0, "clickCount": 1 });
        if t == "mousePressed" {
            p["buttons"] = json!(1);
        }
        conn.call("Input.dispatchMouseEvent", p, Some(&psid)).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    println!("activeElement after the click: {:?}", page.eval("document.activeElement && document.activeElement.tagName").await);
    let idle = page.user_idle_ms().await;
    println!("after a person's click into the cross-origin iframe: idle_ms={idle:?}");
    assert!(idle.is_some_and(|ms| ms < 3000), "iframe focus must count as the person's input");
    // Still inside the frame later (typing a card number sends nothing to the top document):
    // it keeps reading as input now, so a hide stays deferred.
    tokio::time::sleep(Duration::from_millis(5500)).await;
    let focus = page.eval("[document.hasFocus(), document.activeElement && document.activeElement.tagName]").await.unwrap();
    let idle = page.user_idle_ms().await;
    println!("5.5 s later, focus still in the iframe: hasFocus/activeElement={focus} idle_ms={idle:?}");
    assert_eq!(idle, Some(0));
    conn.call("Emulation.setFocusEmulationEnabled", json!({ "enabled": false }), Some(&psid)).await.unwrap();
    // The page that has focus moves it back out of the frame: the timestamp decides again.
    page.eval("document.getElementById('name').focus()").await.unwrap();
    let idle = page.user_idle_ms().await;
    println!("focus back in the top document: idle_ms={idle:?}");
    assert!(idle.is_some_and(|ms| ms >= 5000));

    // Frames of another tab are not this page's.
    let other = conn.call("Target.createTarget", json!({ "url": format!("{base}/other"), "background": true }), None).await.unwrap();
    let other_id = other["targetId"].as_str().unwrap().to_string();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let targets = conn.call("Target.getTargets", json!({}), None).await.unwrap();
    for t in targets["targetInfos"].as_array().unwrap() {
        if t["type"] == "iframe" {
            println!("iframe target: url={} parentFrameId={}", t["url"], t["parentFrameId"]);
        }
    }
    let snap = page.snapshot().await.unwrap();
    println!("snapshot: url={} title={} frames={:?}", snap.url, snap.title, snap.frame_urls);
    assert!(snap.frame_urls.iter().any(|u| u.ends_with("/frame")), "own cross-origin frame listed");
    assert!(!snap.frame_urls.iter().any(|u| u.contains("?other")), "another tab's frame must not be listed");

    // Lifecycle: closing a tab and crashing a renderer end its page.
    let other_page = CdpPage::attach(conn.clone(), &other_id).await.unwrap();
    conn.call("Target.closeTarget", json!({ "targetId": other_id }), None).await.unwrap();
    let mut g = other_page.gone_signal();
    let _ = tokio::time::timeout(Duration::from_secs(5), g.wait_for(|g| g.is_some())).await;
    println!("closed tab -> gone={:?}", other_page.gone());
    assert_eq!(other_page.gone().map(|g| g.crashed), Some(false));
    let crash = conn.call("Target.createTarget", json!({ "url": "about:blank", "background": true }), None).await.unwrap();
    let crash_page = CdpPage::attach(conn.clone(), crash["targetId"].as_str().unwrap()).await.unwrap();
    let _ = conn.call_timeout("Page.crash", json!({}), Some(crash_page.session_id()), Duration::from_secs(2)).await;
    let mut g = crash_page.gone_signal();
    let _ = tokio::time::timeout(Duration::from_secs(5), g.wait_for(|g| g.is_some())).await;
    println!("crashed renderer -> gone={:?}", crash_page.gone());
    assert_eq!(crash_page.gone().map(|g| g.crashed), Some(true));
    assert_eq!(page.gone(), None, "the main page is unaffected");
    let png = page.screenshot().await.unwrap();
    assert_eq!(&png[..4], &[0x89, 0x50, 0x4e, 0x47]);

    let hide = conn.call("Browser.fpSetWindowPresence", json!({ "windowId": window_id, "presence": "hidden" }), None).await;
    println!("fpSetWindowPresence hidden: {hide:?}");
    let bad = conn.call("Browser.fpSetWindowPresence", json!({ "windowId": 999_999, "presence": "hidden" }), None).await;
    println!("fpSetWindowPresence unknown window: {bad:?}");
    let front_after = frontmost();
    println!("frontmost before={front_before} after={front_after}");
    assert!(!front_after.contains(&format!("{} ", k.pid.unwrap_or(0))), "kernel took the foreground");

    let _ = conn.call_timeout("Browser.close", json!({}), None, Duration::from_secs(3)).await;
    k.wait_or_kill(Duration::from_secs(5)).await;
    assert!(!k.is_alive());
    println!("library smoke: OK");
}

#[derive(Default)]
struct Notes(Mutex<Vec<HandoffNotice>>);

impl Notifier for Notes {
    fn notify(&self, n: HandoffNotice) {
        println!("notice: {} / {}", n.title(), n.body());
        self.0.lock().unwrap().push(n);
    }
}

fn args(v: Value) -> Option<serde_json::Map<String, Value>> {
    v.as_object().cloned()
}

fn call(name: &str, a: Value) -> CallToolRequestParams {
    let mut p = CallToolRequestParams::new(name.to_string());
    p.arguments = args(a);
    p
}

fn text_of(r: &rmcp::model::CallToolResult) -> String {
    r.content.first().and_then(|c| c.as_text()).map(|t| t.text.clone()).unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn core_and_mcp_against_the_real_kernel() {
    let dir = tempfile::tempdir().unwrap();
    let token = format!("{:032x}", rand_token());
    let mut cfg = CoreConfig::new(token.clone(), Arc::new(EnvLicense::from_env()));
    cfg.profiles_dir = dir.path().join("profiles");
    cfg.mcp_port = 0;
    let notes = Arc::new(Notes::default());
    let core = Core::start(cfg, notes.clone()).await.unwrap();
    let url = core.mcp_url();
    println!("MCP at {url}");

    let unauth = reqwest::Client::new().post(&url).body("{}").send().await.unwrap().status();
    println!("no token -> {unauth}");
    assert_eq!(unauth, 401);

    support::tls();

    let transport = StreamableHttpClientTransport::from_config(StreamableHttpClientTransportConfig::with_uri(url.as_str()).auth_header(token));
    let client = ().serve(transport).await.unwrap();
    let tools = client.list_all_tools().await.unwrap();
    let names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();
    println!("tools/list: {names:?}");
    assert_eq!(names, burrowser_core::mcp::TOOL_NAMES);

    let opened = client.call_tool(call("open_profile", json!({ "profile": "Smoke Test" }))).await.unwrap();
    println!("open_profile: {}", text_of(&opened));
    let sid = serde_json::from_str::<Value>(&text_of(&opened)).unwrap()["sessionId"].as_str().unwrap().to_string();
    println!("sessions: {:?}", core.sessions());
    println!("identities: {:?}", core.identities().unwrap());

    let port = serve_pages().await;
    let mut events = core.subscribe();
    let nav = client.call_tool(call("navigate", json!({ "sessionId": sid, "url": format!("http://127.0.0.1:{port}/") }))).await.unwrap();
    let nav_body: Value = serde_json::from_str(&text_of(&nav)).unwrap();
    println!("navigate: title={} handoff={:?}", nav_body["title"], nav_body.get("handoff"));
    assert_eq!(nav_body["title"], "burrowser smoke");

    let fill = client.call_tool(call("fill", json!({ "sessionId": sid, "selector": "#name", "value": "via mcp" }))).await.unwrap();
    assert_ne!(fill.is_error, Some(true), "{}", text_of(&fill));
    let click = client.call_tool(call("click", json!({ "sessionId": sid, "selector": "#go" }))).await.unwrap();
    assert_ne!(click.is_error, Some(true), "{}", text_of(&click));
    let read = client.call_tool(call("read_page", json!({ "sessionId": sid }))).await.unwrap();
    let read_body: Value = serde_json::from_str(&text_of(&read)).unwrap();
    let text = read_body["text"].as_str().unwrap_or("");
    println!("read_page text: {text}");
    assert!(text.contains("clicked:via mcp leak:0"), "{text}");
    let facts = facts_from(text);
    println!("navigator via MCP: platform={} cores={} memory={} screen={} intl={} tz={}",
        facts["platform"], facts["cores"], facts["memory"], facts["screen"], facts["intlLocale"], facts["timeZone"]);

    // Cross-site navigation (127.0.0.1 -> localhost: another site, so another renderer process
    // where a cached context id could name the main world), then act and read again.
    let nav2 = client.call_tool(call("navigate", json!({ "sessionId": sid, "url": format!("http://localhost:{port}/") }))).await.unwrap();
    assert_ne!(nav2.is_error, Some(true), "{}", text_of(&nav2));
    let fill2 = client.call_tool(call("fill", json!({ "sessionId": sid, "selector": "#name", "value": "cross site" }))).await.unwrap();
    assert_ne!(fill2.is_error, Some(true), "{}", text_of(&fill2));
    let click2 = client.call_tool(call("click", json!({ "sessionId": sid, "selector": "#go" }))).await.unwrap();
    assert_ne!(click2.is_error, Some(true), "{}", text_of(&click2));
    tokio::time::sleep(Duration::from_millis(400)).await;
    let read2 = client.call_tool(call("read_page", json!({ "sessionId": sid }))).await.unwrap();
    let body2: Value = serde_json::from_str(&text_of(&read2)).unwrap();
    let text2 = body2["text"].as_str().unwrap_or("");
    let facts2 = facts_from(text2);
    println!("after cross-site navigation: url={} out={} hookVisible={} {}", body2["url"], text2.contains("clicked:cross site"),
        facts2["hookVisible"], text2.lines().find(|l| l.starts_with("runtimeProbe")).unwrap_or(""));
    assert!(text2.contains("clicked:cross site leak:0"), "{text2}");
    assert_eq!(facts2["hookVisible"], "undefined");
    assert!(text2.contains("runtimeProbe:false"), "{text2}");

    let shot = client.call_tool(call("screenshot", json!({ "sessionId": sid }))).await.unwrap();
    assert!(shot.content[0].as_image().is_some());
    let missing = client.call_tool(call("click", json!({ "sessionId": sid, "selector": "#nope" }))).await.unwrap();
    println!("click missing element -> isError={:?} {}", missing.is_error, text_of(&missing));

    if std::env::var("BURROWSER_SMOKE_SHOW").ok().as_deref() == Some("1") {
        let c2 = core.clone();
        let s2 = sid.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            c2.handoff_clicked(&s2);
            tokio::time::sleep(Duration::from_millis(1500)).await;
            c2.handoff_done();
        });
        let h = client.call_tool(call("request_human", json!({ "sessionId": sid, "reason": "smoke" }))).await.unwrap();
        println!("request_human: {}", text_of(&h));
    }

    let closed = client.call_tool(call("close_profile", json!({ "sessionId": sid }))).await.unwrap();
    println!("close_profile: {}", text_of(&closed));
    assert!(core.sessions().is_empty());
    let closed_ev = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(e @ burrowser_core::CoreEvent::SessionClosed { .. }) = events.recv().await {
                return Some(e);
            }
        }
    })
    .await
    .ok()
    .flatten();
    println!("event: {closed_ev:?}");
    assert!(matches!(closed_ev, Some(burrowser_core::CoreEvent::SessionClosed { crashed: false, .. })));
    let _ = client.cancel().await;
    core.shutdown().await;
    println!("core+MCP smoke: OK");
}

/// Pages for the browser-management smoke: a red and a blue page that set cookies (one
/// persistent, one session cookie each).
async fn serve_colored() -> u16 {
    use axum::http::header::SET_COOKIE;
    use axum::response::{AppendHeaders, Html};
    use axum::routing::get;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    // Counts focus, blur, visibility and page lifecycle events the page sees.
    let page = |color: &'static str| {
        format!(
            "<!doctype html><title>{color} page</title><body style='margin:0;background:{color};height:100vh'><h1 style='color:white'>{color}</h1>\
<pre id=ev style='color:white'></pre><script>const n={{}};const show=()=>{{document.getElementById('ev').textContent='events:'+JSON.stringify(n)+' vis='+document.visibilityState+' focus='+document.hasFocus();}};\
for (const [t,k] of [[window,'focus'],[window,'blur'],[document,'visibilitychange'],[window,'pagehide'],[window,'pageshow'],[document,'freeze'],[document,'resume']]) t.addEventListener(k,()=>{{n[k]=(n[k]||0)+1;show();}});show();</script>"
        )
    };
    let app = axum::Router::new()
        .route(
            "/red",
            get(move || async move {
                (AppendHeaders([(SET_COOKIE, "keep=1; Max-Age=3600; Path=/"), (SET_COOKIE, "tab=1; Path=/")]), Html(page("red")))
            }),
        )
        .route("/blue", get(move || async move { Html(page("blue")) }))
        // A start page: its title is in the HTML, then changed by script after load.
        .route(
            "/start",
            get(|| async {
                Html("<!doctype html><title>Start page</title><body>start<script>setTimeout(() => { document.title = 'Start ready'; }, 1500)</script>")
            }),
        );
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    port
}

/// Center pixel (r, g, b) of a JPEG, decoded with macOS `sips` to BMP.
fn jpeg_center_rgb(jpeg: &[u8], name: &str) -> (u8, u8, u8) {
    let dir = std::env::var("BURROWSER_SMOKE_OUT").map(std::path::PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    let jpg = dir.join(format!("{name}.jpg"));
    let bmp = dir.join(format!("{name}.bmp"));
    std::fs::write(&jpg, jpeg).unwrap();
    let ok = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "bmp"])
        .arg(&jpg)
        .arg("--out")
        .arg(&bmp)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "sips failed");
    let b = std::fs::read(&bmp).unwrap();
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as usize;
    let (off, w, h, bpp) = (u32_at(10), u32_at(18), (u32_at(22) as i32).unsigned_abs() as usize, u16::from_le_bytes([b[28], b[29]]) as usize);
    let row = (w * bpp / 8).div_ceil(4) * 4;
    let i = off + (h / 2) * row + (w / 2) * (bpp / 8);
    println!("{name}: {} bytes jpeg, {w}x{h} -> {}", jpeg.len(), jpg.display());
    (b[i + 2], b[i + 1], b[i])
}

/// Width of a baseline or progressive JPEG (SOF0/SOF2 marker).
fn jpeg_width(j: &[u8]) -> Option<usize> {
    let mut i = 2;
    while i + 9 < j.len() {
        if j[i] != 0xff {
            return None;
        }
        let (m, len) = (j[i + 1], u16::from_be_bytes([j[i + 2], j[i + 3]]) as usize);
        if m == 0xc0 || m == 0xc2 {
            return Some(u16::from_be_bytes([j[i + 7], j[i + 8]]) as usize);
        }
        i += 2 + len;
    }
    None
}

/// Place of `pid`'s frontmost normal window in the on-screen window order (0 = in front of
/// every other app's windows); None when it has no window on screen. 'hidden' (kernel presence) is
/// "occluded": the window stays on screen, ordered behind the others.
fn window_rank(pid: &str) -> Option<usize> {
    let js = format!(
        r#"ObjC.import("CoreGraphics"); ObjC.import("Foundation");
        const l = ObjC.deepUnwrap(ObjC.castRefToObject($.CGWindowListCopyWindowInfo($.kCGWindowListOptionOnScreenOnly, 0)))
            .filter(w => w.kCGWindowLayer == 0 && w.kCGWindowAlpha > 0);
        l.findIndex(w => w.kCGWindowOwnerPID == {pid})"#
    );
    let o = std::process::Command::new("/usr/bin/osascript").args(["-l", "JavaScript", "-e", &js]).output().unwrap();
    String::from_utf8_lossy(&o.stdout).trim().parse::<i64>().ok().filter(|i| *i >= 0).map(|i| i as usize)
}

async fn next_update(events: &mut tokio::sync::broadcast::Receiver<burrowser_core::CoreEvent>, want: impl Fn(&burrowser_core::SessionInfo) -> bool) -> Option<burrowser_core::SessionInfo> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Ok(burrowser_core::CoreEvent::SessionUpdated(i)) if want(&i) => return Some(i),
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return None,
            }
        }
    })
    .await
    .ok()
    .flatten()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn browser_management_against_the_real_kernel() {
    let dir = tempfile::tempdir().unwrap();
    let token = format!("{:032x}", rand_token());
    let mut cfg = CoreConfig::new(token.clone(), Arc::new(EnvLicense::from_env()));
    cfg.profiles_dir = dir.path().join("profiles");
    cfg.mcp_port = 0;
    let core = Core::start(cfg, Arc::new(Notes::default())).await.unwrap();
    let port = serve_colored().await;
    let ident = core.create_identity("Person Smoke").await.unwrap();
    let start = format!("http://127.0.0.1:{port}/start");
    core.set_start_url(&ident.id, Some(start.clone())).unwrap();
    let mut events = core.subscribe();

    // Opened by the person: shown, and the kernel becomes the frontmost app (intended).
    let before = frontmost();
    let info = core.open_identity_for_person(&ident.id).await.unwrap();
    println!("open_identity_for_person: shown={} openedBy={:?} frontmost before={before}", info.shown, info.opened_by);
    assert!(info.shown);
    assert_eq!(info.opened_by, burrowser_core::OpenedBy::Person);
    // The start page loaded at launch: url and title reach SessionInfo, including the title the
    // page sets later.
    let up = next_update(&mut events, |i| i.url.as_deref() == Some(start.as_str()) && i.title.as_deref() == Some("Start ready")).await;
    let now = core.sessions().into_iter().find(|s| s.id == info.id).unwrap();
    println!("start page: opened with url={:?} title={:?}; SessionUpdated={:?}; now url={:?} title={:?}", info.url, info.title, up.as_ref().map(|i| (&i.url, &i.title)), now.url, now.title);
    assert!(up.is_some());
    assert_eq!(now.title.as_deref(), Some("Start ready"));
    tokio::time::sleep(Duration::from_millis(800)).await;
    let ud = dir.path().join("profiles").join(&ident.id).join("user-data");
    let pid = std::process::Command::new("/usr/bin/pgrep").args(["-o", "-f", &format!("user-data-dir={}", ud.display())]).output().unwrap();
    let pid = String::from_utf8_lossy(&pid.stdout).trim().lines().next().unwrap_or("").to_string();
    let mut front = frontmost();
    for _ in 0..10 {
        if front.starts_with(&format!("{pid} ")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        front = frontmost();
    }
    println!("kernel pid={pid} frontmost after open={front} window rank={:?}", window_rank(&pid));
    assert!(front.starts_with(&format!("{pid} ")), "the kernel is frontmost: {front}");
    assert_eq!(window_rank(&pid), Some(0), "in front");

    // An agent joins the person's browser: still the person's, marked in use.
    support::tls();
    let transport = StreamableHttpClientTransport::from_config(StreamableHttpClientTransportConfig::with_uri(core.mcp_url().as_str()).auth_header(token.clone()));
    let client = ().serve(transport).await.unwrap();
    let opened = client.call_tool(call("open_profile", json!({ "profile": "Person Smoke" }))).await.unwrap();
    let sid = serde_json::from_str::<Value>(&text_of(&opened)).unwrap()["sessionId"].as_str().unwrap().to_string();
    assert_eq!(sid, info.id);
    let s = core.sessions().into_iter().find(|s| s.id == sid).unwrap();
    println!("after the agent joined: openedBy={:?} inUseBy={:?} shown={}", s.opened_by, s.in_use_by, s.shown);
    assert_eq!(s.opened_by, burrowser_core::OpenedBy::Person);
    assert!(s.in_use_by.is_some());

    // Tuck away: hidden now, behind other windows.
    let mut pev = core.subscribe();
    core.tuck_away(&sid).await.unwrap();
    let presence_ev = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(e @ burrowser_core::CoreEvent::PresenceChanged { .. }) = pev.recv().await {
                return e;
            }
        }
    })
    .await
    .unwrap();
    println!("event: {presence_ev:?}");
    assert!(matches!(&presence_ev, burrowser_core::CoreEvent::PresenceChanged { identity, identity_name, shown: false, .. } if *identity == ident.id && identity_name == "Person Smoke"));
    tokio::time::sleep(Duration::from_millis(800)).await;
    let s = core.sessions().into_iter().find(|s| s.id == sid).unwrap();
    let front_tucked = frontmost();
    let rank_tucked = window_rank(&pid);
    println!("tuck_away: shown={} frontmost={front_tucked} window rank={rank_tucked:?}", s.shown);
    assert!(!s.shown);
    assert!(rank_tucked.is_some_and(|r| r > 0), "behind other windows: {rank_tucked:?}");
    assert!(!front_tucked.starts_with(&format!("{pid} ")));

    // Navigate (agent) to a cookie-setting red page; SessionUpdated follows.
    let nav = client.call_tool(call("navigate", json!({ "sessionId": sid, "url": format!("http://127.0.0.1:{port}/red") }))).await.unwrap();
    assert_ne!(nav.is_error, Some(true), "{}", text_of(&nav));
    let up = next_update(&mut events, |i| i.url.as_deref().is_some_and(|u| u.ends_with("/red")) && i.title.as_deref() == Some("red page")).await;
    println!("SessionUpdated after navigation: {up:?}");
    assert!(up.is_some());

    // Thumbnail while tucked away: frontmost unchanged, still behind, real pixels, and the page
    // itself sees nothing (no focus, blur or visibility events).
    let page_events = |t: String| t.lines().find(|l| l.starts_with("events:")).unwrap_or("").to_string();
    let read = |c: &rmcp::service::RunningService<rmcp::RoleClient, ()>| {
        let sid = sid.clone();
        let peer = c.peer().clone();
        async move {
            let r = peer.call_tool(call("read_page", json!({ "sessionId": sid }))).await.unwrap();
            serde_json::from_str::<Value>(&text_of(&r)).unwrap()["text"].as_str().unwrap_or("").to_string()
        }
    };
    let ev_before = page_events(read(&client).await);
    let f0 = frontmost();
    let r0 = window_rank(&pid);
    let red = core.thumbnail(&sid, 320).await.unwrap();
    let (f1, r1) = (frontmost(), window_rank(&pid));
    let rgb = jpeg_center_rgb(&red, "thumb-red");
    println!("thumbnail (tucked): frontmost {f0} -> {f1}, window rank {r0:?} -> {r1:?}, center rgb={rgb:?}");
    assert_eq!(f0, f1);
    assert_eq!(r0, r1, "not raised");
    assert!(r1.is_some_and(|r| r > 0));
    assert_eq!(&red[..3], &[0xff, 0xd8, 0xff]);
    assert!(rgb.0 > 180 && rgb.1 < 90 && rgb.2 < 90, "red page: {rgb:?}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let ev_after = page_events(read(&client).await);
    println!("page events across the capture: before [{ev_before}] after [{ev_after}]");
    assert!(!ev_before.is_empty());
    assert_eq!(ev_before, ev_after, "the page saw nothing of the capture");
    assert!(ev_after.contains("vis=visible"));
    assert!(jpeg_width(&red).is_some_and(|w| w <= 320), "at most 320 px wide");
    // Rate limit: the same bytes within 2 s.
    assert_eq!(core.thumbnail(&sid, 320).await.unwrap(), red);
    // Not stale: after a navigation and 2 s, the new page.
    client.call_tool(call("navigate", json!({ "sessionId": sid, "url": format!("http://127.0.0.1:{port}/blue") }))).await.unwrap();
    tokio::time::sleep(Duration::from_millis(2100)).await;
    let blue = core.thumbnail(&sid, 320).await.unwrap();
    let rgb = jpeg_center_rgb(&blue, "thumb-blue");
    println!("thumbnail after navigating (tucked): center rgb={rgb:?}, frontmost={}, window rank={:?}", frontmost(), window_rank(&pid));
    assert!(rgb.2 > 180 && rgb.0 < 90 && rgb.1 < 90, "blue page: {rgb:?}");

    // Signed-in sites from the running browser (values never returned).
    let d = core.identity_detail(&ident.id).await.unwrap();
    println!("identity_detail: sitesKnown={} sites={:?} diskBytes={} persona={:?} proxy={:?}", d.sites_known, d.signed_in_sites, d.disk_bytes, d.persona, d.proxy);
    assert!(d.sites_known);
    let site = d.signed_in_sites.iter().find(|s| s.site == "127.0.0.1").expect("127.0.0.1 listed");
    assert_eq!(site.cookie_count, 2, "persistent and session cookie");
    assert!(d.disk_bytes > 0);
    assert!(!serde_json::to_string(&d).unwrap().contains("keep=1"));
    assert!(matches!(core.clear_browsing_data(&ident.id).await, Err(burrowser_core::CoreError::IdentityInUse(_))));

    // The agent closes the person's browser: it only lets go; the browser stays.
    let closed = client.call_tool(call("close_profile", json!({ "sessionId": sid }))).await.unwrap();
    println!("agent close_profile on the person's browser: {}", text_of(&closed));
    assert!(text_of(&closed).contains("\"detached\":true"));
    let s = core.sessions().into_iter().find(|s| s.id == sid).expect("still open");
    assert_eq!(s.in_use_by, None);

    // Another agent joins, then its MCP session ends: its mark goes away.
    support::tls();
    let t2 = StreamableHttpClientTransport::from_config(StreamableHttpClientTransportConfig::with_uri(core.mcp_url().as_str()).auth_header(token.clone()));
    let client2 = ().serve(t2).await.unwrap();
    client2.call_tool(call("open_profile", json!({ "profile": "Person Smoke" }))).await.unwrap();
    assert!(core.sessions().into_iter().find(|s| s.id == sid).unwrap().in_use_by.is_some());
    let _ = client2.cancel().await;
    let mut released = false;
    for _ in 0..30 {
        if core.sessions().into_iter().find(|s| s.id == sid).unwrap().in_use_by.is_none() {
            released = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    println!("in_use_by cleared after the second agent's MCP session ended: {released}");
    assert!(released);

    let k = core.kernel_status();
    println!("kernel_status: {k:?}");
    assert!(k.found);
    assert!(k.version.is_some());
    assert_eq!(k.supports_presence, Some(true));

    core.close_identity(&sid).await.unwrap();
    core.clear_browsing_data(&ident.id).await.unwrap();
    let d = core.identity_detail(&ident.id).await.unwrap();
    println!("after clear: diskBytes={} sitesKnown={}", d.disk_bytes, d.sites_known);
    assert_eq!(d.disk_bytes, 0);
    let _ = client.cancel().await;
    core.shutdown().await;
    println!("browser management smoke: OK");
}

fn rand_token() -> u128 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() ^ 0x5a5a_1234_9876_abcd
}

const POSTING_PAGE: &str = r#"<!doctype html><title>posting gate</title>
<body>
<textarea id="text">hello</textarea>
<button id="post" onclick="document.getElementById('out').textContent = 'posted'">Post</button>
<button id="sendbtn" onclick="document.getElementById('out').textContent = 'sent'"><span id="inner">Send</span></button>
<div id="icon" role="button" aria-label="Reply" onclick="document.getElementById('out').textContent = 'replied'" style="width:20px;height:20px;background:#888"></div>
<button id="next" onclick="document.getElementById('out').textContent = 'next'">Next</button>
<div id="out">idle</div>
</body>"#;

/// The posting gate on a real page: clicks on Post, an icon-only Reply (aria-label) and a span
/// inside a Send button are not made and start a posting handoff (never shown: nobody clicks the
/// notice); a click on Next goes through.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn posting_gate_against_the_real_kernel() {
    use axum::response::Html;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let app = axum::Router::new().route("/", axum::routing::get(|| async { Html(POSTING_PAGE) }));
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });

    let dir = tempfile::tempdir().unwrap();
    let token = format!("{:032x}", rand_token());
    let mut cfg = CoreConfig::new(token.clone(), Arc::new(EnvLicense::from_env()));
    cfg.profiles_dir = dir.path().join("profiles");
    cfg.mcp_port = 0;
    let notes = Arc::new(Notes::default());
    let core = Core::start(cfg, notes.clone()).await.unwrap();
    support::tls();
    let transport =
        StreamableHttpClientTransport::from_config(StreamableHttpClientTransportConfig::with_uri(core.mcp_url().as_str()).auth_header(token));
    let client = ().serve(transport).await.unwrap();
    let opened = client.call_tool(call("open_profile", json!({ "profile": "Posting Smoke" }))).await.unwrap();
    let sid = serde_json::from_str::<Value>(&text_of(&opened)).unwrap()["sessionId"].as_str().unwrap().to_string();
    let front_before = frontmost();
    let nav = client.call_tool(call("navigate", json!({ "sessionId": sid, "url": format!("http://127.0.0.1:{port}/") }))).await.unwrap();
    assert_ne!(nav.is_error, Some(true), "{}", text_of(&nav));

    let out = |client: &rmcp::service::RunningService<rmcp::RoleClient, ()>, sid: String| {
        let peer = client.peer().clone();
        async move {
            let r = peer.call_tool(call("read_page", json!({ "sessionId": sid }))).await.unwrap();
            let b: Value = serde_json::from_str(&text_of(&r)).unwrap();
            b["text"].as_str().unwrap_or("").lines().last().unwrap_or("").to_string()
        }
    };

    for (selector, label) in [("#post", "Post"), ("#icon", "Reply"), ("#inner", "Send")] {
        let peer = client.peer().clone();
        let s = sid.clone();
        let sel = selector.to_string();
        let pending = tokio::spawn(async move { peer.call_tool(call("click", json!({ "sessionId": s, "selector": sel }))).await.unwrap() });
        let mut notice = None;
        for _ in 0..50 {
            notice = core.active_handoff();
            if notice.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let notice = notice.expect("a posting handoff started");
        println!("{selector}: handoff kind={} note={:?}", notice.kind.as_str(), notice.note);
        assert_eq!(notice.kind, burrowser_core::HandoffKind::Posting);
        assert!(notice.note.as_deref().unwrap_or("").contains(label));
        assert!(!pending.is_finished(), "the click waits for the person");
        assert_eq!(out(&client, sid.clone()).await, "idle", "the agent's click was not made");
        core.handoff_done();
        let r = tokio::time::timeout(Duration::from_secs(10), pending).await.unwrap().unwrap();
        let b: Value = serde_json::from_str(&text_of(&r)).unwrap();
        println!("{selector}: {b}");
        assert_eq!(b["blocked"], "posting");
        assert_eq!(b["handoff"]["result"], "resolved");
    }
    assert!(notes.0.lock().unwrap().iter().all(|n| n.kind == burrowser_core::HandoffKind::Posting));
    assert_eq!(out(&client, sid.clone()).await, "idle");

    let next = client.call_tool(call("click", json!({ "sessionId": sid, "selector": "#next" }))).await.unwrap();
    assert_ne!(next.is_error, Some(true), "{}", text_of(&next));
    assert!(!text_of(&next).contains("blocked"), "{}", text_of(&next));
    assert_eq!(out(&client, sid.clone()).await, "next");
    let front_after = frontmost();
    println!("frontmost before={front_before} after={front_after}");
    assert_eq!(front_before, front_after, "the window was never shown");

    client.call_tool(call("close_profile", json!({ "sessionId": sid }))).await.unwrap();
    let _ = client.cancel().await;
    core.shutdown().await;
    println!("posting gate smoke: OK");
}

/// An animated page (a bar moving every animation frame) and a still one.
async fn serve_live_pages() -> u16 {
    use axum::response::Html;
    use axum::routing::get;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let app = axum::Router::new()
        .route(
            "/anim",
            get(|| async {
                Html("<!doctype html><title>moving</title><body style='margin:0;background:#20203a;height:100vh'>\
<div id=b style='position:absolute;top:40%;left:0;width:120px;height:120px;background:#ffc83d'></div><h1 id=n style='color:white'></h1>\
<script>let i=0;function f(){i++;b.style.left=(i*4%800)+'px';n.textContent=i+' '+document.visibilityState;requestAnimationFrame(f)}requestAnimationFrame(f)</script>")
            }),
        )
        .route("/still", get(|| async { Html("<!doctype html><title>still</title><body style='background:#3a8'><h1>Nothing moves here</h1>") }));
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    port
}

/// Whether the macOS login session is locked (pages of every window are hidden then).
fn screen_locked() -> bool {
    let js = r#"ObjC.import("CoreGraphics"); const d = ObjC.castRefToObject($.CGSessionCopyCurrentDictionary());
        String(ObjC.unwrap(d.objectForKey("CGSSessionScreenIsLocked")))"#;
    std::process::Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", js])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "true")
        .unwrap_or(false)
}

/// Seconds of CPU used so far by one process.
fn own_cpu_secs(pid: u32) -> f64 {
    let o = std::process::Command::new("/bin/ps").args(["-o", "time=", "-p", &pid.to_string()]).output().unwrap();
    String::from_utf8_lossy(&o.stdout).trim().split(':').fold(0.0, |acc, p| acc * 60.0 + p.parse::<f64>().unwrap_or(0.0))
}

/// Seconds of CPU used so far by `root` and all its descendants (`ps` cputime).
fn tree_cpu_secs(root: u32) -> f64 {
    let o = std::process::Command::new("/bin/ps").args(["-A", "-o", "pid=,ppid=,time="]).output().unwrap();
    let rows: Vec<(u32, u32, f64)> = String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let pid = it.next()?.parse().ok()?;
            let ppid = it.next()?.parse().ok()?;
            let t = it.next()?;
            let secs = t.split(':').fold(0.0, |acc, p| acc * 60.0 + p.parse::<f64>().unwrap_or(0.0));
            Some((pid, ppid, secs))
        })
        .collect();
    let mut tree = vec![root];
    let mut i = 0;
    while i < tree.len() {
        let p = tree[i];
        tree.extend(rows.iter().filter(|r| r.1 == p).map(|r| r.0));
        i += 1;
    }
    rows.iter().filter(|r| tree.contains(&r.0)).map(|r| r.2).sum()
}

/// The live view on a real kernel with the window hidden: frames keep coming from the
/// screencast on a moving page, captures take over on a still one, the window stays hidden and
/// in the back, and the view ends when the browser closes. Prints fps and CPU.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn live_view_against_the_real_kernel() {
    use burrowser_core::{LiveFrameSource, LiveViewOptions};
    let dir = tempfile::tempdir().unwrap();
    let token = format!("{:032x}", rand_token());
    let mut cfg = CoreConfig::new(token.clone(), Arc::new(EnvLicense::from_env()));
    let profiles = std::env::var("BURROWSER_PROFILES_DIR").map(std::path::PathBuf::from).unwrap_or_else(|_| dir.path().join("profiles"));
    cfg.profiles_dir = profiles.clone();
    cfg.mcp_port = 0;
    // BURROWSER_SMOKE_HEADLESS=1 measures the screencast path where nothing can stop painting
    // (a locked screen makes every window's page hidden).
    let headless = std::env::var("BURROWSER_SMOKE_HEADLESS").is_ok_and(|v| v == "1");
    if headless {
        cfg.extra_args.push("--headless=new".into());
    }
    // BURROWSER_SMOKE_KEEP_VISIBLE=1: a kernel without live view support lets the hidden
    // (occluded) window's page go hidden; these three switches have the same effect.
    if std::env::var("BURROWSER_SMOKE_KEEP_VISIBLE").is_ok_and(|v| v == "1") {
        for f in ["--disable-backgrounding-occluded-windows", "--disable-renderer-backgrounding", "--disable-background-timer-throttling"] {
            cfg.extra_args.push(f.into());
        }
    }
    let core = Core::start(cfg, Arc::new(Notes::default())).await.unwrap();
    let port = serve_live_pages().await;
    let ident = core.create_identity(&format!("Live Smoke {}", rand_token() % 10_000)).await.unwrap();
    core.set_start_url(&ident.id, Some(format!("http://127.0.0.1:{port}/anim"))).unwrap();

    let front_before = frontmost();
    let info = core.open_identity(&ident.id).await.unwrap();
    assert!(!info.shown);
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let ud = profiles.join(&ident.id).join("user-data");
    let pid = std::process::Command::new("/usr/bin/pgrep").args(["-o", "-f", &format!("user-data-dir={}", ud.display())]).output().unwrap();
    let pid = String::from_utf8_lossy(&pid.stdout).trim().lines().next().unwrap_or("").to_string();
    let kpid: u32 = pid.parse().expect("kernel pid");
    let me = std::process::id();
    println!("kernel pid={pid} window rank={:?} frontmost before={front_before}", window_rank(&pid));

    // CPU without a live view (the page animates all the time).
    let window = Duration::from_secs(6);
    let (k0, m0) = (tree_cpu_secs(kpid), own_cpu_secs(me));
    tokio::time::sleep(window).await;
    let (k1, m1) = (tree_cpu_secs(kpid), own_cpu_secs(me));
    let idle_k = (k1 - k0) / window.as_secs_f64() * 100.0;

    // Moving page, hidden window: screencast frames at a few per second.
    let mut opts = LiveViewOptions::with_width(704);
    if let Some(n) = std::env::var("BURROWSER_SMOKE_NTH").ok().and_then(|v| v.parse().ok()) {
        opts.every_nth_frame = n;
    }
    println!("options: {opts:?}");
    let mut view = core.live_view(&info.id, opts).unwrap();
    let t0 = std::time::Instant::now();
    let (mut n, mut caps, mut first_at, mut sample) = (0u32, 0u32, None, None);
    let measure = tokio::time::timeout(window, async {
        while let Some(f) = view.next().await {
            n += 1;
            first_at.get_or_insert(t0.elapsed());
            if f.source == LiveFrameSource::Capture {
                caps += 1;
            }
            sample = Some(f.jpeg_base64);
        }
    });
    let _ = measure.await;
    let (k2, m2) = (tree_cpu_secs(kpid), own_cpu_secs(me));
    let live_k = (k2 - k1) / window.as_secs_f64() * 100.0;
    let fps = f64::from(n) / window.as_secs_f64();
    let jpeg = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, sample.unwrap_or_default()).unwrap_or_default();
    if let Ok(out) = std::env::var("BURROWSER_SMOKE_OUT") {
        let _ = std::fs::write(std::path::Path::new(&out).join("live-frame.jpg"), &jpeg);
    }
    let front_live = frontmost();
    let rank_live = window_rank(&pid);
    println!(
        "moving page: {n} frames in {window:?} ({fps:.1} fps), {caps} captures, first after {first_at:?}, frame width {:?}, {} bytes",
        jpeg_width(&jpeg),
        jpeg.len()
    );
    println!(
        "kernel CPU: {idle_k:.1}% without the live view, {live_k:.1}% with it; this process {:.1}% then {:.1}%",
        (m1 - m0) / window.as_secs_f64() * 100.0,
        (m2 - m1) / window.as_secs_f64() * 100.0
    );
    println!("frontmost during the live view={front_live} window rank={rank_live:?}");
    let locked = screen_locked();
    println!("screen locked: {locked}, headless: {headless}");
    assert!(n >= 2, "frames keep coming while hidden: {n}");
    assert!(fps <= 4.5, "a few frames a second: {fps}");
    let keeps_painting = headless || std::env::var("BURROWSER_SMOKE_KEEP_VISIBLE").is_ok_and(|v| v == "1") || std::env::var("BURROWSER_SMOKE_HAS_0219").is_ok_and(|v| v == "1");
    if !locked && keeps_painting {
        // the screencast itself delivers on a moving page
        assert!(n >= 8, "screencast frames: {n}");
        assert_eq!(caps, 0);
    }
    assert!(jpeg_width(&jpeg).is_some_and(|w| w <= 704));
    assert!(!front_live.starts_with(&format!("{pid} ")), "never brought forward: {front_live}");
    assert!(rank_live.is_none_or(|r| r > 0), "still behind other windows: {rank_live:?}");
    assert!(!core.sessions().into_iter().find(|s| s.id == info.id).unwrap().shown);

    // Still page: the screencast goes quiet, captures every 2 s take over.
    support::tls();
    let transport = StreamableHttpClientTransport::from_config(StreamableHttpClientTransportConfig::with_uri(core.mcp_url().as_str()).auth_header(token.clone()));
    let client = ().serve(transport).await.unwrap();
    let nav = client.call_tool(call("navigate", json!({ "sessionId": info.id, "url": format!("http://127.0.0.1:{port}/still") }))).await.unwrap();
    assert_ne!(nav.is_error, Some(true), "{}", text_of(&nav));
    let mut sources = vec![];
    let t1 = std::time::Instant::now();
    let _ = tokio::time::timeout(Duration::from_secs(9), async {
        while let Some(f) = view.next().await {
            sources.push((t1.elapsed().as_millis(), f.source));
        }
    })
    .await;
    println!("still page frames (ms, source): {sources:?}");
    let late_caps = sources.iter().filter(|(t, s)| *t > 3000 && *s == LiveFrameSource::Capture).count();
    assert!(late_caps >= 2, "captures while the screencast is quiet");

    // Closing the browser ends the view.
    core.close_identity(&info.id).await.unwrap();
    let end = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if view.next().await.is_none() {
                return;
            }
        }
    })
    .await;
    assert!(end.is_ok(), "the view ends with the browser");
    assert!(core.live_view(&info.id, LiveViewOptions::default()).is_err());
    let _ = core.delete_identity(&ident.id);
    core.shutdown().await;
}

const SIGN_IN_PAGE: &str = r#"<!doctype html><title>sign in</title>
<button id="create">Register</button><button id="get">Sign in</button><div id="out">idle</div><div id="cookie"></div>
<script>
const show = p => p.then(t => out.textContent = t, e => out.textContent = 'failed: ' + e);
const bytes = s => new TextEncoder().encode(s);
document.getElementById('cookie').textContent = 'cookie:' + document.cookie;
document.getElementById('create').onclick = () => {
  document.cookie = 'session=kept; max-age=86400; path=/';
  show(navigator.credentials.create({ publicKey: {
    challenge: bytes('c'), rp: { id: 'localhost', name: 'Smoke' }, user: { id: bytes('user-7'), name: 'ann', displayName: 'Ann' },
    pubKeyCredParams: [{ type: 'public-key', alg: -7 }], authenticatorSelection: { residentKey: 'required', userVerification: 'required' },
  } }).then(() => 'registered'));
};
document.getElementById('get').onclick = () => show(navigator.credentials.get({ publicKey: { challenge: bytes('c'), rpId: 'localhost' } })
  .then(c => 'signed in as ' + new TextDecoder().decode(c.response.userHandle)));
</script>"#;

/// The account's cloud as one file in memory.
#[derive(Default)]
struct OneFile(Mutex<Option<(String, String, Vec<u8>)>>);

#[async_trait::async_trait]
impl burrowser_core::SyncRemote for OneFile {
    async fn account(&self) -> Result<String, burrowser_core::SyncProblem> {
        Ok("me".into())
    }
    async fn list(&self) -> Result<Vec<burrowser_core::engine::cloud::CloudEntry>, burrowser_core::SyncProblem> {
        let one = self.0.lock().unwrap().clone();
        Ok(one.into_iter().map(|(sync_id, name, d)| burrowser_core::engine::cloud::CloudEntry { sync_id, name, size: Some(d.len() as u64), uploaded_at: None }).collect())
    }
    async fn copy(&self, _: &str) -> Result<burrowser_core::engine::cloud::CloudCopy, burrowser_core::SyncProblem> {
        use burrowser_core::engine::cloud::{content_version, CloudCopy};
        Ok(match &*self.0.lock().unwrap() {
            None => CloudCopy::Gone,
            Some((_, _, d)) if d.is_empty() => CloudCopy::Empty,
            Some((_, _, d)) => CloudCopy::Version(content_version(d)),
        })
    }
    async fn register(&self, sync_id: &str, name: &str) -> Result<(), burrowser_core::SyncProblem> {
        let mut one = self.0.lock().unwrap();
        let data = one.take().map(|o| o.2).unwrap_or_default();
        *one = Some((sync_id.into(), name.into(), data));
        Ok(())
    }
    async fn upload(&self, _: &str, file: &std::path::Path) -> Result<String, burrowser_core::SyncProblem> {
        let d = std::fs::read(file).unwrap();
        let v = burrowser_core::engine::cloud::content_version(&d);
        self.0.lock().unwrap().as_mut().unwrap().2 = d;
        Ok(v)
    }
    async fn download(&self, _: &str, to: &std::path::Path) -> Result<String, burrowser_core::SyncProblem> {
        let d = self.0.lock().unwrap().as_ref().unwrap().2.clone();
        std::fs::write(to, &d).unwrap();
        Ok(burrowser_core::engine::cloud::content_version(&d))
    }
    async fn remove(&self, _: &str) -> Result<(), burrowser_core::SyncProblem> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

/// A new profile keeps a passkey; synced to a second computer it signs in there with that passkey
/// and still has the site's cookie. The cloud is a file in memory, or a real server with
/// BURROWSER_SMOKE_SERVER and BURROWSER_SMOKE_KEY (an account on a paid plan; the test removes
/// the profile it uploaded).
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_synced_profile_signs_in_with_its_passkey_on_another_computer() {
    support::tls();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    // WebAuthn takes a domain, not an address.
    let page = format!("http://localhost:{}/", l.local_addr().unwrap().port());
    let app = axum::Router::new().route("/", axum::routing::get(|| async { axum::response::Html(SIGN_IN_PAGE) }));
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let cloud: Arc<dyn burrowser_core::SyncRemote> = match (std::env::var("BURROWSER_SMOKE_SERVER"), std::env::var("BURROWSER_SMOKE_KEY")) {
        (Ok(server), Ok(key)) => Arc::new(burrowser_core::engine::cloud::CloudClient::new(Arc::new(move || {
            Some(burrowser_core::engine::devices::LibraryAccount { server: server.clone(), key: key.clone() })
        }))),
        _ => Arc::new(OneFile::default()),
    };
    let dir = tempfile::tempdir().unwrap();
    let mut pcs = Vec::new();
    for pc in ["a", "b"] {
        let token = format!("{:032x}", rand_token());
        let mut cfg = CoreConfig::new(token.clone(), Arc::new(EnvLicense::from_env()));
        cfg.profiles_dir = dir.path().join(pc);
        cfg.mcp_port = 0;
        cfg.sync = Some(cloud.clone());
        cfg.secrets = Arc::new(burrowser_core::MemorySecretStore::default());
        let core = Core::start(cfg, Arc::new(Notes::default())).await.unwrap();
        let transport = StreamableHttpClientTransport::from_config(StreamableHttpClientTransportConfig::with_uri(core.mcp_url().as_str()).auth_header(token));
        pcs.push((core, ().serve(transport).await.unwrap()));
    }
    let (a, b) = (&pcs[0], &pcs[1]);

    let visit = async |(core, client): &(Core, rmcp::service::RunningService<rmcp::RoleClient, ()>), button: &str| {
        let opened = client.call_tool(call("open_profile", json!({ "profile": "Passkeys" }))).await.unwrap();
        assert_ne!(opened.is_error, Some(true), "{}", text_of(&opened));
        let sid = serde_json::from_str::<Value>(&text_of(&opened)).unwrap()["sessionId"].as_str().unwrap().to_string();
        client.call_tool(call("navigate", json!({ "sessionId": sid, "url": page }))).await.unwrap();
        client.call_tool(call("click", json!({ "sessionId": sid, "selector": button }))).await.unwrap();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let text = text_of(&client.call_tool(call("read_page", json!({ "sessionId": sid }))).await.unwrap());
        core.close_identity(&sid).await.unwrap();
        println!("{button}: {text}");
        text
    };
    assert!(visit(a, "#create").await.contains("registered"));
    let id = a.0.identities().unwrap()[0].id.clone();
    a.0.sync_enable(&id).await.unwrap();
    let entry = b.0.cloud_profiles().await.unwrap().remove(0);
    println!("synced file: {:?} bytes", entry.size);
    b.0.sync_add(&entry.sync_id).await.unwrap();
    let text = visit(b, "#get").await;
    assert!(text.contains("signed in as user-7"), "{text}");
    assert!(text.contains("cookie:session=kept"), "{text}");

    // Its use on b goes up by itself.
    let there = b.0.identities().unwrap()[0].id.clone();
    for _ in 0..100 {
        if b.0.sync_status(&there).state == burrowser_core::SyncState::Synced {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(b.0.sync_status(&there).state, burrowser_core::SyncState::Synced, "{:?}", b.0.sync_status(&there));
    cloud.remove(&entry.sync_id).await.unwrap();
    assert!(cloud.list().await.unwrap().iter().all(|e| e.sync_id != entry.sync_id));
    for (core, _) in pcs {
        core.shutdown().await;
    }
}

/// Runs the bundled site recipes on the real sites, each in a fresh profile, and
/// prints what each returned. Sites change and may ask a new profile for a check, so only the ones
/// named in BURROWSER_SMOKE_RECIPES (comma separated, default: a few without such checks) must work.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn recipes_against_the_real_sites() {
    let must = std::env::var("BURROWSER_SMOKE_RECIPES").unwrap_or_else(|_| "hackernews/top,github/repo,npm/package,pypi/package".into());
    let dir = tempfile::tempdir().unwrap();
    let token = format!("{:032x}", rand_token());
    let mut cfg = CoreConfig::new(token.clone(), Arc::new(EnvLicense::from_env()));
    cfg.profiles_dir = dir.path().join("profiles");
    cfg.mcp_port = 0;
    let core = Core::start(cfg, Arc::new(Notes::default())).await.unwrap();
    support::tls();
    let transport = StreamableHttpClientTransport::from_config(StreamableHttpClientTransportConfig::with_uri(core.mcp_url()).auth_header(token));
    let client = ().serve(transport).await.unwrap();
    let opened = client.call_tool(call("open_profile", json!({ "profile": "Recipes" }))).await.unwrap();
    let sid = serde_json::from_str::<Value>(&text_of(&opened)).unwrap()["sessionId"].as_str().unwrap().to_string();
    let _ = client.call_tool(call("close_profile", json!({ "sessionId": sid }))).await;
    // A few sites at a time, each in its own fresh profile.
    let client = &client;
    let runs = burrowser_core::recipes::all().iter().map(|r| async move {
        let opened = client.call_tool(call("open_profile", json!({ "profile": r.id.replace('/', " ") }))).await.unwrap();
        let sid = serde_json::from_str::<Value>(&text_of(&opened)).unwrap()["sessionId"].as_str().unwrap().to_string();
        let args = match r.id.as_str() {
            "amazon/search" | "walmart/search" => json!({ "query": "usb c cable", "limit": 2 }),
            "duckduckgo/search" | "google/search" | "reddit/search" => json!({ "query": "rust language", "limit": 2 }),
            "github/repo" => json!({ "owner": "rust-lang", "name": "rust" }),
            "hackernews/item" => json!({ "id": 1, "limit": 2 }),
            "indeed/jobs" => json!({ "query": "nurse", "location": "Austin, TX", "limit": 2 }),
            "yelp/search" => json!({ "query": "coffee", "location": "San Francisco, CA", "limit": 2 }),
            "medium/tag" => json!({ "tag": "programming", "limit": 2 }),
            "npm/package" => json!({ "name": "@types/node", "versions": 2 }),
            "pypi/package" => json!({ "name": "requests", "releases": 2 }),
            "reddit/comments" => json!({ "id": "z1c9z", "limit": 2 }),
            "reddit/hot" => json!({ "subreddit": "rust", "limit": 2 }),
            "x/timeline" => json!({ "limit": 2 }),
            _ => json!({}),
        };
        let started = std::time::Instant::now();
        let run = client.call_tool(call("run_recipe", json!({ "sessionId": sid, "recipe": r.id, "args": args })));
        // A handoff would wait for a person: not here.
        let (ok, text) = match tokio::time::timeout(Duration::from_secs(45), run).await {
            Ok(Ok(res)) => (res.is_error != Some(true) && text_of(&res).contains("\"data\""), text_of(&res)),
            Ok(Err(e)) => (false, e.to_string()),
            Err(_) => (false, "waits for a person".into()),
        };
        println!("{} {} {:.1}s {}", if ok { "OK  " } else { "FAIL" }, r.id, started.elapsed().as_secs_f32(), text.chars().take(420).collect::<String>());
        let _ = client.call_tool(call("close_profile", json!({ "sessionId": sid }))).await;
        (r.id.as_str(), ok)
    });
    let done: Vec<(&str, bool)> = futures_util::StreamExt::collect(futures_util::StreamExt::buffer_unordered(futures_util::stream::iter(runs), 5)).await;
    let failed: Vec<&str> = done.into_iter().filter(|(id, ok)| !ok && must.split(',').any(|m| m == *id)).map(|(id, _)| id).collect();
    assert!(failed.is_empty(), "{failed:?}");
}
