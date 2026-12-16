//! OpenClaw adapter: `openclaw agent exec --json`, built from OpenClaw's documentation
//! (`openclaw@2026.12.2` docs/cli/agent.md, docs/tools/mcp.md); not run against a real install.
//!
//! `agent exec` prints one JSON envelope when the turn ends, so the chat shows only the final
//! text. It starts a fresh session every time: there is no resume. Burrowser's server and the
//! tool policy go in through `--config-override` (validated, never saved); the header refers to
//! the token as `${BURROWSER_MCP_TOKEN}`, which stays in the child's environment.

use crate::claude::{system_prompt, SERVER};
use crate::codex::TOKEN_ENV;
use crate::run::{launch, STOP_GRACE, AgentAdapter, Launch, LineParser, RunHandle, RunRequest, Stdin};
use crate::types::{AgentError, AgentId, ChatEvent};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const CONTAINMENT_NOTE: &str =
    "OpenClaw replies only when it is done, without live browser actions, and each message starts a new conversation. Not yet tried with a real OpenClaw install.";

/// The config overlay for one run.
///
/// Containment: `tools.allow` lists only Burrowser's MCP tools (`<server>__<tool>`), and
/// `contextInjection: never` keeps workspace AGENTS.md files out of the prompt.
pub fn config_override(url: &str) -> Value {
    json!({
        "mcp": {
            "servers": {
                SERVER: {
                    "url": url,
                    // the default transport is SSE
                    "transport": "streamable-http",
                    "headers": { "Authorization": format!("Bearer ${{{TOKEN_ENV}}}") },
                    // handoffs can wait up to 10 minutes for the person (default 60 s)
                    "requestTimeoutMs": 900000
                }
            }
        },
        "tools": { "allow": [format!("{SERVER}__*")] },
        "agents": { "defaults": { "contextInjection": "never" } }
    })
}

/// Arguments after the `openclaw` executable. The message goes to stdin.
pub fn args(cwd: &Path, url: &str) -> Vec<String> {
    vec![
        "agent".into(),
        "exec".into(),
        "--message-file".into(),
        "-".into(),
        "--json".into(),
        "--cwd".into(),
        cwd.to_string_lossy().into_owned(),
        "--config-override".into(),
        config_override(url).to_string(),
    ]
}

/// OpenClaw has no per-run system prompt switch, so Burrowser's instructions lead the message.
pub fn message(identities: &[String], person_language: Option<&str>, prompt: &str) -> String {
    format!("{}\n\n{prompt}", system_prompt(identities, person_language))
}

/// Collects stdout and reads the single envelope at the end.
#[derive(Default)]
pub struct OpenClawParser {
    out: String,
}

impl OpenClawParser {
    pub fn new() -> Self {
        Self::default()
    }

    fn envelope(&self) -> Option<Value> {
        if let Ok(v) = serde_json::from_str::<Value>(self.out.trim()) {
            return Some(v);
        }
        // anything printed before the envelope: take the last parseable object
        let start = self.out.rfind("\n{").map(|i| i + 1).unwrap_or(0);
        serde_json::from_str(self.out[start..].trim()).ok()
    }
}

impl LineParser for OpenClawParser {
    fn push_line(&mut self, line: &str) -> Vec<ChatEvent> {
        self.out.push_str(line);
        if !line.ends_with('\n') {
            self.out.push('\n');
        }
        vec![]
    }

    fn finish(&mut self, _exit_ok: bool) -> Vec<ChatEvent> {
        let Some(v) = self.envelope().filter(|v| v.get("status").is_some() || v.get("ok").is_some()) else {
            // not an envelope: the runner reports the end of stderr
            return vec![];
        };
        let s = |v: &Value| v.as_str().map(str::to_string);
        let ok = v["status"] == "ok" || (v["status"].is_null() && v["ok"] == true);
        let mut out = vec![ChatEvent::Init { session_id: None, model: s(&v["model"]), mcp_ok: None }];
        let text = s(&v["final"]).filter(|t| !t.trim().is_empty());
        if let Some(t) = &text {
            out.push(ChatEvent::Text { id: format!("openclaw:{}", v["sessionId"].as_str().unwrap_or("final")), text: t.clone() });
        }
        let error = (!ok).then(|| {
            s(&v["error"]["message"]).unwrap_or_else(|| match v["status"].as_str() {
                Some("timeout") => "OpenClaw ran out of time.".into(),
                _ => "OpenClaw could not finish.".into(),
            })
        });
        out.push(ChatEvent::Done {
            ok,
            result: if ok { text } else { None },
            error,
            cost_usd: v["costUsd"].as_f64(),
            duration_ms: None,
            // `agent exec` cannot continue a session
            session_id: None,
        });
        out
    }
}

/// Drives the real `openclaw` CLI.
pub struct OpenClawAdapter {
    pub bin: PathBuf,
    pub cwd: PathBuf,
}

impl AgentAdapter for OpenClawAdapter {
    fn id(&self) -> AgentId {
        AgentId::OpenClaw
    }

    /// `req.resume` is ignored: every message starts a new OpenClaw session.
    fn start(&self, req: RunRequest) -> Result<RunHandle, AgentError> {
        launch(
            Launch {
                agent: "OpenClaw",
                bin: self.bin.clone(),
                args: args(&self.cwd, &req.endpoint.url),
                env: vec![(TOKEN_ENV.into(), req.endpoint.token.clone())],
                cwd: self.cwd.clone(),
                stdin: Stdin::Once(message(&req.identities, req.person_language.as_deref(), &req.prompt)),
                secrets: vec![],
                idle: None,
                stop_grace: STOP_GRACE,
            },
            Box::new(OpenClawParser::new()),
        )
    }
}

/// Parser tests use the envelopes documented in docs/cli/agent.md, not captured output.
#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::run::tests_support::*;

    const DOC_OK: &str = r#"{
  "ok": true,
  "status": "ok",
  "final": "The focused tests pass.",
  "payloads": [{ "text": "The focused tests pass." }],
  "usage": { "input": 120, "output": 8, "total": 128 },
  "costUsd": 0.0021,
  "codeModeEngaged": false,
  "assistantTurns": 2,
  "bridgeCalls": { "search": 1, "describe": 0, "call": 3 },
  "toolSummary": { "calls": 2, "tools": ["read", "write"], "totalToolTimeMs": 48 },
  "model": "gpt-6-astra",
  "provider": "openai",
  "sessionId": "019..."
}"#;
    const DOC_ERR: &str = r#"{"ok":false,"status":"error","error":{"message":"No API key found for provider openai","kind":"auth"},"model":null,"provider":null}"#;

    fn parse(s: &str) -> Vec<ChatEvent> {
        let mut p = OpenClawParser::new();
        for l in s.split_inclusive('\n') {
            assert!(p.push_line(l).is_empty(), "nothing streams");
        }
        p.finish(true)
    }

    #[test]
    fn args_override_the_config_without_the_token() {
        let a = args(Path::new("/w"), "http://127.0.0.1:47800/mcp");
        assert_eq!(&a[..5], ["agent", "exec", "--message-file", "-", "--json"]);
        assert!(!a.iter().any(|x| x.contains("t0k")));
        let i = a.iter().position(|x| x == "--config-override").unwrap();
        let v: Value = serde_json::from_str(&a[i + 1]).unwrap();
        let s = &v["mcp"]["servers"]["burrowser"];
        assert_eq!(s["transport"], "streamable-http");
        assert_eq!(s["headers"]["Authorization"], "Bearer ${BURROWSER_MCP_TOKEN}");
        assert_eq!(s["requestTimeoutMs"], 900000);
        assert_eq!(v["tools"]["allow"], json!(["burrowser__*"]));
        assert_eq!(v["agents"]["defaults"]["contextInjection"], "never");
    }

    #[test]
    fn the_message_carries_the_instructions() {
        let m = message(&["Shop".into()], None, "Buy milk");
        assert!(m.contains("open_profile with profile \"Shop\""));
        assert!(m.ends_with("\n\nBuy milk"));
        let m = message(&["Shop".into(), "Work".into()], None, "Buy milk");
        assert!(m.contains(r#"only these: "Shop", "Work"."#));
    }

    #[test]
    fn parses_the_documented_envelope() {
        let ev = parse(DOC_OK);
        assert_eq!(ev[0], ChatEvent::Init { session_id: None, model: Some("gpt-6-astra".into()), mcp_ok: None });
        assert!(matches!(&ev[1], ChatEvent::Text { text, .. } if text == "The focused tests pass."));
        assert_eq!(
            ev[2],
            ChatEvent::Done {
                ok: true,
                result: Some("The focused tests pass.".into()),
                error: None,
                cost_usd: Some(0.0021),
                duration_ms: None,
                session_id: None
            }
        );
        let ev = parse(DOC_ERR);
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { ok: false, error: Some(e), .. } if e.contains("No API key")));
        let ev = parse("{\"ok\":false,\"status\":\"timeout\"}");
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { ok: false, error: Some(e), .. } if e.contains("out of time")));
        assert!(parse("Error: unknown command\n").is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn spawns_and_reads_the_envelope() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = dir.path().join("f.json");
        std::fs::write(&fixture, DOC_OK).unwrap();
        let seen = dir.path().join("seen");
        let bin = fake_bin(
            dir.path(),
            "openclaw",
            &format!(
                "cat > '{s}.stdin'; printf '%s\\n' \"$@\" > '{s}.args'; echo \"$BURROWSER_MCP_TOKEN\" > '{s}.env'; cat '{f}'",
                s = seen.display(),
                f = fixture.display()
            ),
        );
        let mut r = req();
        r.resume = Some("ignored".into());
        let ev = collect(OpenClawAdapter { bin, cwd: dir.path().join("w") }.start(r).unwrap()).await;
        assert_eq!(ev.len(), 3);
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { ok: true, .. }));
        let read = |ext: &str| std::fs::read_to_string(format!("{}.{ext}", seen.display())).unwrap();
        assert!(read("stdin").ends_with("Check my inbox"));
        assert!(!read("args").contains("t0k"));
        assert!(!read("args").contains("ignored"));
        assert_eq!(read("env").trim(), "t0k");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_crash_reports_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let bin = fake_bin(dir.path(), "openclaw", "cat >/dev/null; echo 'config invalid: tools.allow' >&2; exit 1");
        let ev = collect(OpenClawAdapter { bin, cwd: dir.path().into() }.start(req()).unwrap()).await;
        assert_eq!(ev.len(), 1);
        assert!(matches!(&ev[0], ChatEvent::Done { ok: false, error: Some(e), .. } if e.contains("config invalid")));
    }
}
