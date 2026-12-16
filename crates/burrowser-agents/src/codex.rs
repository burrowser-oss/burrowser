//! Codex adapter: `codex exec --json` with Burrowser's MCP server injected per run.
//!
//! Every setting goes in as `-c key=value` (TOML values), so the person's `config.toml` is
//! never written. The token stays in the child's environment and is named through
//! `bearer_token_env_var`; argv carries only the variable name.

use crate::claude::{system_prompt, SERVER};
use crate::run::{launch, STOP_GRACE, run_tag, AgentAdapter, Launch, LineParser, RunHandle, RunRequest, Stdin};
use crate::types::{AgentError, AgentId, ChatEvent};
use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;

/// Environment variable that carries the MCP token to the agent.
pub const TOKEN_ENV: &str = "BURROWSER_MCP_TOKEN";

pub const CONTAINMENT_NOTE: &str = "Codex keeps its file-patch tool and can start helper agents, all locked in a read-only sandbox with approvals off.";

/// Built-in features turned off for a Burrowser run (`--disable <feature>`). `code_mode_host`
/// stays on: without it Codex cannot call MCP tools at all.
const DISABLED: [&str; 15] = [
    "shell_tool",
    "unified_exec",
    "apps",
    "plugins",
    "goals",
    "hooks",
    "view_image",
    "image_generation",
    "browser_use",
    "computer_use",
    "tool_suggest",
    "sleep_tool",
    "skill_search",
    "multi_agent",
    "multi_agent_v2",
];

pub struct CodexRun<'a> {
    /// Identities the agent may use (display names).
    pub identities: &'a [String],
    pub person_language: Option<&'a str>,
    pub url: &'a str,
    pub resume: Option<&'a str>,
}

/// A TOML basic string. JSON string escapes are a subset of TOML's.
fn toml_str(s: &str) -> String {
    serde_json::to_string(s).expect("string serializes")
}

/// Arguments after the `codex` executable. The prompt goes to stdin (`-`).
///
/// Containment: `--ignore-user-config` and `--ignore-rules` skip the person's config, MCP
/// servers, hooks and exec rules; `-s read-only` with `approval_policy="never"` refuses
/// writes; the `--disable` list removes the shell, apps, plugins and other built-ins.
pub fn args(run: &CodexRun<'_>) -> Vec<String> {
    let mut a: Vec<String> = ["exec", "--json", "--skip-git-repo-check", "--ignore-user-config", "--ignore-rules", "-s", "read-only"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut c = |kv: String| {
        a.push("-c".into());
        a.push(kv);
    };
    c("approval_policy=\"never\"".into());
    c("web_search=\"disabled\"".into());
    c("skills.include_instructions=false".into());
    c("skills.bundled.enabled=false".into());
    c(format!("mcp_servers.{SERVER}.url={}", toml_str(run.url)));
    c(format!("mcp_servers.{SERVER}.bearer_token_env_var={}", toml_str(TOKEN_ENV)));
    // handoffs can wait up to 10 minutes for the person
    c(format!("mcp_servers.{SERVER}.tool_timeout_sec=900"));
    // without it every MCP call fails with "requires approval, but approval policy is never"
    c(format!("mcp_servers.{SERVER}.default_tools_approval_mode=\"approve\""));
    // fail fast when Burrowser is unreachable instead of answering without tools
    c(format!("mcp_servers.{SERVER}.required=true"));
    c(format!("developer_instructions={}", toml_str(&system_prompt(run.identities, run.person_language))));
    for f in DISABLED {
        a.push("--disable".into());
        a.push(f.into());
    }
    if let Some(id) = run.resume {
        a.push("resume".into());
        a.push(id.into());
    }
    a.push("-".into());
    a
}

/// Parses `codex exec --json` lines.
pub struct CodexParser {
    tag: String,
    thread: Option<String>,
    started: HashSet<String>,
    last_text: Option<String>,
}

impl CodexParser {
    /// `tag` makes ids unique across turns (Codex numbers items from `item_0` every run).
    pub fn new(tag: impl Into<String>) -> Self {
        Self { tag: tag.into(), thread: None, started: HashSet::new(), last_text: None }
    }

    fn id(&self, item: &Value) -> String {
        format!("{}:{}", self.tag, item["id"].as_str().unwrap_or_default())
    }

    fn tool(&self, item: &Value) -> ChatEvent {
        ChatEvent::Tool {
            id: self.id(item),
            name: format!("mcp__{}__{}", item["server"].as_str().unwrap_or_default(), item["tool"].as_str().unwrap_or_default()),
            input: if item["arguments"].is_null() { Value::Object(Default::default()) } else { item["arguments"].clone() },
        }
    }
}

fn tool_output(item: &Value) -> Option<String> {
    let parts: Vec<&str> = item["result"]["content"].as_array().into_iter().flatten().filter_map(|b| b["text"].as_str()).collect();
    if !parts.is_empty() {
        return Some(parts.join("\n"));
    }
    item["error"]["message"].as_str().map(str::to_string)
}

impl LineParser for CodexParser {
    fn push_line(&mut self, line: &str) -> Vec<ChatEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            return vec![];
        };
        let item = &v["item"];
        match v["type"].as_str() {
            Some("thread.started") => {
                self.thread = v["thread_id"].as_str().map(str::to_string);
                // with `required=true` a failed MCP handshake ends the process before this line
                vec![ChatEvent::Init { session_id: self.thread.clone(), model: None, mcp_ok: Some(true) }]
            }
            Some("item.started") if item["type"] == "mcp_tool_call" => {
                self.started.insert(self.id(item));
                vec![self.tool(item)]
            }
            Some("item.completed") => match item["type"].as_str() {
                Some("agent_message") => {
                    let text = item["text"].as_str().unwrap_or_default();
                    if text.trim().is_empty() {
                        return vec![];
                    }
                    self.last_text = Some(text.to_string());
                    vec![ChatEvent::Text { id: self.id(item), text: text.to_string() }]
                }
                Some("mcp_tool_call") => {
                    let id = self.id(item);
                    let mut out = vec![];
                    // a call refused by policy completes without ever starting
                    if !self.started.contains(&id) {
                        out.push(self.tool(item));
                    }
                    out.push(ChatEvent::ToolResult { id, ok: item["status"] == "completed", output: tool_output(item) });
                    out
                }
                _ => vec![],
            },
            Some("turn.completed") => vec![ChatEvent::Done {
                ok: true,
                result: self.last_text.clone(),
                error: None,
                cost_usd: None,
                duration_ms: None,
                session_id: self.thread.clone(),
            }],
            Some("turn.failed") => vec![ChatEvent::Done {
                ok: false,
                result: None,
                error: Some(v["error"]["message"].as_str().unwrap_or("Codex failed.").to_string()),
                cost_usd: None,
                duration_ms: None,
                session_id: self.thread.clone(),
            }],
            _ => vec![],
        }
    }
}

/// Drives the real `codex` CLI.
pub struct CodexAdapter {
    pub bin: PathBuf,
    pub cwd: PathBuf,
}

impl AgentAdapter for CodexAdapter {
    fn id(&self) -> AgentId {
        AgentId::Codex
    }

    fn start(&self, req: RunRequest) -> Result<RunHandle, AgentError> {
        // No `-m`: Codex picks its own default model, which works with a ChatGPT sign-in.
        // A model from the person's config.toml may not (newer apps write models older CLIs reject).
        let args = args(&CodexRun { identities: &req.identities, person_language: req.person_language.as_deref(), url: &req.endpoint.url, resume: req.resume.as_deref() });
        launch(
            Launch {
                agent: "Codex",
                bin: self.bin.clone(),
                args,
                env: vec![(TOKEN_ENV.into(), req.endpoint.token.clone())],
                cwd: self.cwd.clone(),
                stdin: Stdin::Once(req.prompt),
                secrets: vec![],
                idle: None,
                stop_grace: STOP_GRACE,
            },
            Box::new(CodexParser::new(run_tag())),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::run::tests_support::*;
    use serde_json::json;

    /// Captured from codex-cli 0.173.0 (echo, fail, slow 70 s) during research.
    const CX3: &str = include_str!("../fixtures/codex-tools.jsonl");
    /// A call refused by policy: completes without a start.
    const CX2: &str = r#"{"type":"item.completed","item":{"id":"item_0","type":"mcp_tool_call","server":"burrowser","tool":"echo","arguments":{"text":"hello"},"result":null,"error":{"message":"MCP tool call requires approval, but approval policy is never"},"status":"failed"}}"#;
    const NOT_SIGNED_IN: &str = r#"{"type":"error","message":"Reconnecting... 5/5 (unexpected status 401 Unauthorized: Missing bearer or basic authentication in header, url: https://api.openai.com/v1/responses, ...)"}
{"type":"turn.failed","error":{"message":"unexpected status 401 Unauthorized: Missing bearer or basic authentication in header, url: https://api.openai.com/v1/responses, cf-ray: a64ad0971c743385-LAX, request id: req_7e603f63cf3f40d9a0b2b416f35efa32"}}"#;

    fn parse(s: &str) -> Vec<ChatEvent> {
        let mut p = CodexParser::new("r1");
        s.lines().flat_map(|l| p.push_line(l)).collect()
    }

    fn run(resume: Option<&str>) -> Vec<String> {
        args(&CodexRun { identities: &["Work".to_string()], person_language: None, url: "http://127.0.0.1:47800/mcp", resume })
    }

    fn configs(a: &[String]) -> Vec<String> {
        a.windows(2).filter(|w| w[0] == "-c").map(|w| w[1].clone()).collect()
    }

    #[test]
    fn args_contain_the_run_and_never_the_token() {
        let a = run(None);
        assert_eq!(&a[..3], ["exec", "--json", "--skip-git-repo-check"]);
        assert_eq!(a.last().unwrap(), "-");
        assert!(!a.iter().any(|x| x.contains("Bearer")));
        let c = configs(&a);
        assert!(c.contains(&"mcp_servers.burrowser.url=\"http://127.0.0.1:47800/mcp\"".to_string()));
        assert!(c.contains(&"mcp_servers.burrowser.bearer_token_env_var=\"BURROWSER_MCP_TOKEN\"".to_string()));
        assert!(c.contains(&"mcp_servers.burrowser.tool_timeout_sec=900".to_string()));
        assert!(c.contains(&"mcp_servers.burrowser.default_tools_approval_mode=\"approve\"".to_string()));
        assert!(c.contains(&"mcp_servers.burrowser.required=true".to_string()));
        let dev = c.iter().find(|x| x.starts_with("developer_instructions=")).unwrap();
        let v: toml_edit::DocumentMut = dev.parse().unwrap();
        assert!(v["developer_instructions"].as_str().unwrap().contains("open_profile with profile \"Work\""));
        // Codex chooses its own model: never `-m`, never a model setting
        assert!(!a.iter().any(|x| x == "-m" || x == "--model"));
        assert!(!c.iter().any(|x| x.starts_with("model")));
        assert!(!a.contains(&"resume".to_string()));
    }

    #[test]
    fn args_contain_the_containment_flags() {
        let a = run(None);
        for f in ["--ignore-user-config", "--ignore-rules"] {
            assert!(a.contains(&f.to_string()), "{f}");
        }
        assert_eq!(a.iter().position(|x| x == "-s").map(|i| a[i + 1].as_str()), Some("read-only"));
        let c = configs(&a);
        assert!(c.contains(&"approval_policy=\"never\"".to_string()));
        assert!(c.contains(&"web_search=\"disabled\"".to_string()));
        let disabled: Vec<&str> = a.windows(2).filter(|w| w[0] == "--disable").map(|w| w[1].as_str()).collect();
        for f in ["shell_tool", "unified_exec", "apps", "plugins", "hooks", "multi_agent"] {
            assert!(disabled.contains(&f), "{f}");
        }
        assert!(!disabled.contains(&"code_mode_host"));
        assert!(!a.iter().any(|x| x.contains("danger") || x.contains("bypass") || x == "--full-auto"));
    }

    #[test]
    fn args_resume_before_the_stdin_marker() {
        let a = run(Some("01a2"));
        let n = a.len();
        assert_eq!(&a[n - 3..], ["resume", "01a2", "-"]);
    }

    #[test]
    fn parses_a_captured_run_with_tools() {
        let ev = parse(CX3);
        assert_eq!(ev[0], ChatEvent::Init { session_id: Some("01a24104-72b0-7491-82d2-baa35607d83b".into()), model: None, mcp_ok: Some(true) });
        assert_eq!(ev[1], ChatEvent::Tool { id: "r1:item_2".into(), name: "mcp__burrowser__echo".into(), input: json!({ "text": "hello" }) });
        assert_eq!(ev[2], ChatEvent::ToolResult { id: "r1:item_2".into(), ok: true, output: Some("ECHO:hello".into()) });
        assert_eq!(ev[4], ChatEvent::ToolResult { id: "r1:item_3".into(), ok: false, output: Some("this tool always fails".into()) });
        assert_eq!(ev[6], ChatEvent::ToolResult { id: "r1:item_4".into(), ok: true, output: Some("done".into()) });
        assert!(matches!(&ev[7], ChatEvent::Text { id, text } if id == "r1:item_5" && text.starts_with("Echo returned")));
        assert!(matches!(&ev[8], ChatEvent::Done { ok: true, result: Some(r), session_id: Some(s), .. } if r.starts_with("Echo returned") && s.starts_with("01a24104")));
        assert_eq!(ev.len(), 9, "the config warning item is not shown");
    }

    #[test]
    fn a_refused_call_still_gets_a_card() {
        let ev = parse(CX2);
        assert!(matches!(&ev[0], ChatEvent::Tool { name, .. } if name == "mcp__burrowser__echo"));
        assert!(matches!(&ev[1], ChatEvent::ToolResult { ok: false, output: Some(o), .. } if o.contains("requires approval")));
    }

    #[test]
    fn a_failed_turn_is_an_error() {
        let ev = parse(NOT_SIGNED_IN);
        assert_eq!(ev.len(), 1);
        assert!(matches!(&ev[0], ChatEvent::Done { ok: false, error: Some(e), .. } if e.contains("401 Unauthorized")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn spawns_with_the_token_only_in_env_and_streams() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = dir.path().join("f.jsonl");
        std::fs::write(&fixture, CX3).unwrap();
        let seen = dir.path().join("seen");
        let bin = fake_bin(
            dir.path(),
            "codex",
            &format!(
                "cat > '{s}.stdin'; printf '%s\\n' \"$@\" > '{s}.args'; echo \"$BURROWSER_MCP_TOKEN\" > '{s}.env'; cat '{f}'",
                s = seen.display(),
                f = fixture.display()
            ),
        );
        let a = CodexAdapter { bin, cwd: dir.path().join("work") };
        let ev = collect(a.start(req()).unwrap()).await;
        assert!(matches!(&ev[0], ChatEvent::Init { model: None, .. }));
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { ok: true, .. }));
        let read = |ext: &str| std::fs::read_to_string(format!("{}.{ext}", seen.display())).unwrap();
        assert_eq!(read("stdin"), "Check my inbox");
        assert!(!read("args").contains("t0k"), "token must not be in argv");
        assert_eq!(read("env").trim(), "t0k");
        assert!(!read("args").lines().any(|l| l == "-m"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_handshake_reports_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let bin = fake_bin(
            dir.path(),
            "codex",
            "cat >/dev/null; echo 'Error: thread/start: required MCP servers failed to initialize: burrowser: handshaking with MCP server failed' >&2; exit 1",
        );
        let a = CodexAdapter { bin, cwd: dir.path().into() };
        let ev = collect(a.start(req()).unwrap()).await;
        assert_eq!(ev.len(), 1);
        assert!(matches!(&ev[0], ChatEvent::Done { ok: false, error: Some(e), .. } if e.contains("required MCP servers failed")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn can_be_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let bin = fake_bin(dir.path(), "codex", "cat >/dev/null; echo '{\"type\":\"thread.started\",\"thread_id\":\"t\"}'; sleep 30");
        let a = CodexAdapter { bin, cwd: dir.path().into() };
        let mut h = a.start(req()).unwrap();
        assert!(matches!(h.events.recv().await.unwrap(), ChatEvent::Init { .. }));
        h.stop();
        let ev = tokio::time::timeout(std::time::Duration::from_secs(5), collect(h)).await.unwrap();
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { error: Some(e), .. } if e == "Stopped"));
    }
}
