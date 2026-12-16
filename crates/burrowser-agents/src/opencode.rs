//! OpenCode adapter: `opencode run --format json` with Burrowser's MCP server, agent and
//! permissions passed per run through `OPENCODE_CONFIG_CONTENT`.
//!
//! The inline config merges over the person's own (it is never written); the token stays in
//! the child's environment and the config refers to it as `{env:BURROWSER_MCP_TOKEN}`.

use crate::claude::{system_prompt, SERVER};
use crate::codex::TOKEN_ENV;
use crate::run::{launch, STOP_GRACE, AgentAdapter, Launch, LineParser, RunHandle, RunRequest, Stdin};
use crate::types::{AgentError, AgentId, ChatEvent};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const CONTAINMENT_NOTE: &str = "OpenCode shows each browser action once it finishes, not while it runs. Its own tools are off in these chats.";

/// Name of the agent defined in the inline config.
pub const AGENT: &str = "burrowser";

/// OpenCode can hang without printing anything (for example when a free quota runs out).
pub const IDLE: Duration = Duration::from_secs(12 * 60);
pub const IDLE_ERROR: &str = "OpenCode stopped responding.";

/// The per-run config (OpenCode 1.x shape: `mcp.<name>`, `experimental.mcp_timeout`).
///
/// OpenCode's built-in permission keys. Each is denied by name as well as by `*`: the inline
/// config is merged over the person's own, and a key they set (`"bash": "allow"`) keeps its
/// place in the merged object, so only an equally specific deny is sure to override it.
pub const BUILT_INS: [&str; 17] = [
    "read",
    "edit",
    "glob",
    "grep",
    "list",
    "bash",
    "task",
    "skill",
    "lsp",
    "todoread",
    "todowrite",
    "webfetch",
    "websearch",
    "codesearch",
    "external_directory",
    "doom_loop",
    "question",
];

/// `{"*":"deny", <each built-in>:"deny", "burrowser_*":"allow"}`.
fn allow_only_burrowser() -> Value {
    let mut m = serde_json::Map::new();
    m.insert("*".into(), json!("deny"));
    for k in BUILT_INS {
        m.insert(k.into(), json!("deny"));
    }
    m.insert(format!("{SERVER}_*"), json!("allow"));
    Value::Object(m)
}

/// Containment: the permission map denies every built-in tool (shell, edit, read, web fetch,
/// tasks) so the model sees only Burrowser's tools, and the custom agent's `prompt` replaces
/// OpenCode's coding prompt.
pub fn config(identities: &[String], person_language: Option<&str>, url: &str) -> Value {
    let allow_only_burrowser = allow_only_burrowser();
    json!({
        "$schema": "https://opencode.ai/config.json",
        "mcp": {
            SERVER: {
                "type": "remote",
                "url": url,
                "enabled": true,
                // otherwise a refused token starts an OAuth flow
                "oauth": false,
                "headers": { "Authorization": format!("Bearer {{env:{TOKEN_ENV}}}") }
            }
        },
        "permission": allow_only_burrowser,
        "agent": {
            AGENT: {
                "mode": "primary",
                "prompt": system_prompt(identities, person_language),
                "permission": allow_only_burrowser
            }
        },
        "default_agent": AGENT,
        // handoffs can wait up to 10 minutes for the person (default 60 s)
        "experimental": { "mcp_timeout": 900000 },
        "share": "disabled",
        "autoupdate": false
    })
}

/// Arguments after the `opencode` executable. The prompt goes to stdin. `--pure` skips the
/// person's external plugins; `--dir` pins the working folder (OpenCode otherwise trusts `$PWD`).
pub fn args(cwd: &Path, resume: Option<&str>) -> Vec<String> {
    let mut a: Vec<String> = ["run", "--format", "json", "--agent", AGENT, "--pure", "--dir"].iter().map(|s| s.to_string()).collect();
    a.push(cwd.to_string_lossy().into_owned());
    if let Some(id) = resume {
        a.push("-s".into());
        a.push(id.into());
    }
    a
}

/// Environment for one run. Holds the token; never put in argv.
pub fn env(identities: &[String], person_language: Option<&str>, url: &str, token: &str) -> Vec<(String, String)> {
    vec![
        ("OPENCODE_CONFIG_CONTENT".into(), config(identities, person_language, url).to_string()),
        (TOKEN_ENV.into(), token.into()),
        // no CLAUDE.md or skills from ~/.claude, no project config from the working folder
        ("OPENCODE_DISABLE_CLAUDE_CODE".into(), "1".into()),
        ("OPENCODE_DISABLE_PROJECT_CONFIG".into(), "1".into()),
        ("OPENCODE_DISABLE_AUTOUPDATE".into(), "1".into()),
        ("OPENCODE_DISABLE_SHARE".into(), "1".into()),
    ]
}

/// `burrowser_navigate` -> `mcp__burrowser__navigate`, the name every other adapter reports.
fn tool_name(raw: &str) -> String {
    match raw.strip_prefix(&format!("{SERVER}_")) {
        Some(rest) => format!("mcp__{SERVER}__{rest}"),
        None => raw.to_string(),
    }
}

fn text_of(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

/// Parses `opencode run --format json` lines. There is no init or final event: the session
/// id comes with every event, and the run ends when the process exits.
#[derive(Default)]
pub struct OpenCodeParser {
    session: Option<String>,
    last_text: Option<String>,
    cost: f64,
    error: Option<String>,
}

impl OpenCodeParser {
    pub fn new() -> Self {
        Self::default()
    }
}

impl LineParser for OpenCodeParser {
    fn push_line(&mut self, line: &str) -> Vec<ChatEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            return vec![];
        };
        let mut out = vec![];
        if self.session.is_none() {
            if let Some(s) = v["sessionID"].as_str() {
                self.session = Some(s.to_string());
                out.push(ChatEvent::Init { session_id: self.session.clone(), model: None, mcp_ok: None });
            }
        }
        let part = &v["part"];
        match v["type"].as_str() {
            Some("text") => {
                let text = part["text"].as_str().unwrap_or_default();
                if !text.trim().is_empty() {
                    // the turn went on after an earlier error, so that error was not fatal
                    self.error = None;
                    self.last_text = Some(text.to_string());
                    out.push(ChatEvent::Text { id: part["id"].as_str().unwrap_or("text").to_string(), text: text.to_string() });
                }
            }
            // emitted once, when the call has finished
            Some("tool_use") => {
                let id = part["id"].as_str().or(part["callID"].as_str()).unwrap_or_default().to_string();
                let state = &part["state"];
                let ok = state["status"] == "completed";
                out.push(ChatEvent::Tool {
                    id: id.clone(),
                    name: tool_name(part["tool"].as_str().unwrap_or_default()),
                    input: if state["input"].is_null() { json!({}) } else { state["input"].clone() },
                });
                out.push(ChatEvent::ToolResult { id, ok, output: text_of(if ok { &state["output"] } else { &state["error"] }) });
            }
            Some("step_finish") => {
                self.error = None;
                self.cost += part["cost"].as_f64().unwrap_or(0.0);
            }
            Some("error") => {
                let e = &v["error"];
                self.error = e["data"]["message"].as_str().or(e["name"].as_str()).map(str::to_string).or(Some("OpenCode failed.".into()));
            }
            _ => {}
        }
        out
    }

    fn finish(&mut self, exit_ok: bool) -> Vec<ChatEvent> {
        if let Some(e) = self.error.take() {
            return vec![ChatEvent::Done { ok: false, result: None, error: Some(e), cost_usd: None, duration_ms: None, session_id: self.session.clone() }];
        }
        if !exit_ok {
            // the runner reports the end of stderr
            return vec![];
        }
        vec![ChatEvent::Done {
            ok: true,
            result: self.last_text.clone(),
            error: None,
            cost_usd: Some(self.cost),
            duration_ms: None,
            session_id: self.session.clone(),
        }]
    }
}

/// Drives the real `opencode` CLI.
pub struct OpenCodeAdapter {
    pub bin: PathBuf,
    pub cwd: PathBuf,
}

impl AgentAdapter for OpenCodeAdapter {
    fn id(&self) -> AgentId {
        AgentId::OpenCode
    }

    fn start(&self, req: RunRequest) -> Result<RunHandle, AgentError> {
        launch(
            Launch {
                agent: "OpenCode",
                bin: self.bin.clone(),
                args: args(&self.cwd, req.resume.as_deref()),
                env: env(&req.identities, req.person_language.as_deref(), &req.endpoint.url, &req.endpoint.token),
                cwd: self.cwd.clone(),
                stdin: Stdin::Once(req.prompt),
                secrets: vec![],
                idle: Some((IDLE, IDLE_ERROR.into())),
                stop_grace: STOP_GRACE,
            },
            Box::new(OpenCodeParser::new()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::run::tests_support::*;

    /// Captured from opencode 1.18.30 against a scripted model during research.
    const OC2: &str = include_str!("../fixtures/opencode-tools.jsonl");
    const FAILED_TOOL: &str = r#"{"type":"tool_use","timestamp":1796387690049,"sessionID":"ses_dbef33124ffelRSM4D5w8BMiyo","part":{"type":"tool","tool":"burrowser_fail","callID":"call_mock2","state":{"status":"error","input":{},"error":"this tool always fails","time":{"start":1796387689928,"end":1796387689933}},"id":"prt_2410cd5bf001sDOf0wEJSgUJVF","sessionID":"ses_dbef33124ffelRSM4D5w8BMiyo","messageID":"msg_2410cd0a30013WRHGI4D8SgiFT"}}"#;
    const EXPIRED: &str = r#"{"type":"error","timestamp":1796387431287,"sessionID":"ses_dbef72725ffew1J8gKhkT84JyR","error":{"name":"APIError","data":{"message":"This API key has expired. Create a new API key in OpenCode Console and replace it in your client or secret store.","statusCode":401,"isRetryable":false}}}"#;

    fn parse(s: &str, exit_ok: bool) -> Vec<ChatEvent> {
        let mut p = OpenCodeParser::new();
        let mut ev: Vec<ChatEvent> = s.lines().flat_map(|l| p.push_line(l)).collect();
        ev.extend(p.finish(exit_ok));
        ev
    }

    #[test]
    fn config_allows_only_burrowser_and_carries_no_token() {
        let c = config(&["Work".to_string()], None, "http://127.0.0.1:47800/mcp");
        let perm = c["permission"].as_object().unwrap();
        assert_eq!(perm["*"], "deny");
        assert_eq!(perm["burrowser_*"], "allow");
        for k in ["bash", "edit", "read", "webfetch", "task"] {
            assert_eq!(perm[k], "deny", "{k}");
        }
        // the allow comes last, after every deny
        assert_eq!(perm.keys().next_back().map(String::as_str), Some("burrowser_*"));
        assert_eq!(c["agent"]["burrowser"]["permission"], c["permission"]);
        assert!(c["agent"]["burrowser"]["prompt"].as_str().unwrap().contains("\"Work\""));
        assert_eq!(c["default_agent"], "burrowser");
        assert_eq!(c["experimental"]["mcp_timeout"], 900000);
        let m = &c["mcp"]["burrowser"];
        assert_eq!(m["type"], "remote");
        assert_eq!(m["oauth"], false);
        assert_eq!(m["headers"]["Authorization"], "Bearer {env:BURROWSER_MCP_TOKEN}");
    }

    #[test]
    fn args_and_env_keep_the_token_out_of_argv() {
        let a = args(Path::new("/w"), None);
        assert_eq!(a, ["run", "--format", "json", "--agent", "burrowser", "--pure", "--dir", "/w"]);
        assert_eq!(&args(Path::new("/w"), Some("ses_1"))[8..], ["-s", "ses_1"]);
        let e = env(&["Work".to_string()], None, "http://127.0.0.1:47800/mcp", "t0k");
        let get = |k: &str| e.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        assert_eq!(get("BURROWSER_MCP_TOKEN").as_deref(), Some("t0k"));
        assert!(!get("OPENCODE_CONFIG_CONTENT").unwrap().contains("t0k"));
        assert_eq!(get("OPENCODE_DISABLE_CLAUDE_CODE").as_deref(), Some("1"));
        assert_eq!(get("OPENCODE_DISABLE_PROJECT_CONFIG").as_deref(), Some("1"));
    }

    #[test]
    fn parses_a_captured_run() {
        let ev = parse(OC2, true);
        assert_eq!(ev[0], ChatEvent::Init { session_id: Some("ses_dbef36ff9ffeRVf35pJppuOzSf".into()), model: None, mcp_ok: None });
        assert_eq!(
            ev[1],
            ChatEvent::Tool { id: "prt_2410c9a88001NNYC33krlZa1d3".into(), name: "mcp__burrowser__echo".into(), input: json!({ "text": "hello" }) }
        );
        assert_eq!(ev[2], ChatEvent::ToolResult { id: "prt_2410c9a88001NNYC33krlZa1d3".into(), ok: true, output: Some("ECHO:hello".into()) });
        assert!(matches!(&ev[3], ChatEvent::Text { text, .. } if text == "Tool said: ECHO:hello"));
        assert_eq!(
            ev[4],
            ChatEvent::Done {
                ok: true,
                result: Some("Tool said: ECHO:hello".into()),
                error: None,
                cost_usd: Some(0.0),
                duration_ms: None,
                session_id: Some("ses_dbef36ff9ffeRVf35pJppuOzSf".into()),
            }
        );
        assert_eq!(ev.len(), 5);
    }

    #[test]
    fn a_failed_tool_and_an_api_error() {
        let ev = parse(FAILED_TOOL, true);
        assert!(matches!(&ev[1], ChatEvent::Tool { name, .. } if name == "mcp__burrowser__fail"));
        assert_eq!(ev[2], ChatEvent::ToolResult { id: "prt_2410cd5bf001sDOf0wEJSgUJVF".into(), ok: false, output: Some("this tool always fails".into()) });
        let ev = parse(EXPIRED, false);
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { ok: false, error: Some(e), session_id: Some(_), .. } if e.contains("API key has expired")));
        // an error the turn recovers from (more text, a finished step) does not fail it
        let recovered = format!("{EXPIRED}\n{}", OC2);
        assert!(matches!(parse(&recovered, true).last().unwrap(), ChatEvent::Done { ok: true, result: Some(r), .. } if r == "Tool said: ECHO:hello"));
        // a non-zero exit without an error event is left to the runner (stderr tail)
        assert!(parse("", false).is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn spawns_with_inline_config_and_streams() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = dir.path().join("f.jsonl");
        std::fs::write(&fixture, OC2).unwrap();
        let seen = dir.path().join("seen");
        let bin = fake_bin(
            dir.path(),
            "opencode",
            &format!(
                "cat > '{s}.stdin'; printf '%s\\n' \"$@\" > '{s}.args'; printf '%s' \"$OPENCODE_CONFIG_CONTENT\" > '{s}.cfg'; echo \"$BURROWSER_MCP_TOKEN\" > '{s}.env'; cat '{f}'",
                s = seen.display(),
                f = fixture.display()
            ),
        );
        let a = OpenCodeAdapter { bin, cwd: dir.path().join("work") };
        let ev = collect(a.start(req()).unwrap()).await;
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { ok: true, .. }));
        let read = |ext: &str| std::fs::read_to_string(format!("{}.{ext}", seen.display())).unwrap();
        assert_eq!(read("stdin"), "Check my inbox");
        assert!(!read("args").contains("t0k"));
        assert!(!read("cfg").contains("t0k"));
        let cfg: Value = serde_json::from_str(&read("cfg")).unwrap();
        assert_eq!(cfg["mcp"]["burrowser"]["url"], "http://127.0.0.1:47800/mcp");
        assert_eq!(read("env").trim(), "t0k");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn silence_trips_the_watchdog() {
        let dir = tempfile::tempdir().unwrap();
        let bin = fake_bin(dir.path(), "opencode", "cat >/dev/null; sleep 30");
        let mut h = launch(
            Launch {
                agent: "OpenCode",
                bin,
                args: args(dir.path(), None),
                env: vec![],
                cwd: dir.path().into(),
                stdin: Stdin::Once("hi".into()),
                secrets: vec![],
                idle: Some((Duration::from_millis(200), IDLE_ERROR.into())),
                stop_grace: STOP_GRACE,
            },
            Box::new(OpenCodeParser::new()),
        )
        .unwrap();
        let ev = tokio::time::timeout(Duration::from_secs(5), async {
            let mut v = vec![];
            while let Some(e) = h.events.recv().await {
                v.push(e);
            }
            v
        })
        .await
        .unwrap();
        assert_eq!(ev.len(), 1);
        assert!(matches!(&ev[0], ChatEvent::Done { ok: false, error: Some(e), .. } if e == IDLE_ERROR));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exiting_without_events_reports_stderr_and_stop_works() {
        let dir = tempfile::tempdir().unwrap();
        let bin = fake_bin(dir.path(), "opencode", "cat >/dev/null; echo 'Error: no providers configured' >&2; exit 1");
        let ev = collect(OpenCodeAdapter { bin, cwd: dir.path().into() }.start(req()).unwrap()).await;
        assert_eq!(ev.len(), 1);
        assert!(matches!(&ev[0], ChatEvent::Done { ok: false, error: Some(e), .. } if e.contains("no providers")));

        let dir = tempfile::tempdir().unwrap();
        let bin = fake_bin(dir.path(), "opencode", "cat >/dev/null; sleep 30");
        let mut h = OpenCodeAdapter { bin, cwd: dir.path().into() }.start(req()).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        h.stop();
        let ev = tokio::time::timeout(Duration::from_secs(5), collect(h)).await.unwrap();
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { error: Some(e), .. } if e == "Stopped"));
    }
}
