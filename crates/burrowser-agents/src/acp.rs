//! The ACP (Agent Client Protocol) client shared by every agent that speaks it: JSON-RPC on stdio.
//!
//! Burrowser's MCP server is handed to the session in `session/new` (`mcpServers`, with the
//! Authorization header), over the stdin pipe: nothing is written to the person's config and the
//! token never reaches argv. The agent uses the person's own model and credentials.

use crate::claude::{identity_rules, language_rule, system_prompt, SERVER};
use crate::run::{launch, run_tag, AgentAdapter, Launch, LineParser, RunHandle, RunRequest, Stdin, STOP_GRACE};
use crate::types::{AgentError, AgentId, ChatEvent};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;

pub const GEMINI_NOTE: &str = "Gemini CLI can read files in a private folder during these chats; Burrowser declines anything else that asks permission.";
pub const COPILOT_NOTE: &str = "Only Burrowser's tools are available to Copilot in these chats.";
pub const GROK_NOTE: &str = "Only Burrowser's tools are available to Grok in these chats.";
pub const QWEN_NOTE: &str = "Qwen Code's own file and command tools are turned off in these chats; Burrowser declines anything else that asks permission.";

const ID_INIT: u64 = 1;
const ID_SESSION: u64 = 2;
const ID_PROMPT: u64 = 3;
/// `session/new` after a failed resume (the session is gone).
const ID_FALLBACK: u64 = 4;
const ID_AUTH: u64 = 5;
/// ACP's "Authentication required".
const AUTH_REQUIRED: i64 = -32000;

fn request(id: u64, method: &str, params: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
}

/// The first line on stdin.
pub fn initialize() -> String {
    request(
        ID_INIT,
        "initialize",
        json!({
            "protocolVersion": 1,
            // no file system or terminal on Burrowser's side
            "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
            "clientInfo": { "name": "burrowser", "version": env!("CARGO_PKG_VERSION") }
        }),
    )
}

/// Burrowser's server as an ACP `McpServerHttp`.
pub fn mcp_servers(url: &str, token: &str) -> Value {
    json!([{
        "type": "http",
        "name": SERVER,
        "url": url,
        "headers": [{ "name": "Authorization", "value": format!("Bearer {token}") }]
    }])
}

/// Hermes: `burrowser`'s tools arrive as `mcp__editor_burrowser_<hash>__<tool>`; report them as
/// `mcp__burrowser__<tool>` like every other adapter. The name is the part of the title
/// before ": " (the title carries a short summary of the arguments after it).
pub(crate) fn hermes_tool_name(title: &str) -> String {
    let name = title.split(": ").next().unwrap_or(title).trim();
    if let Some(rest) = name.strip_prefix(&format!("mcp__editor_{SERVER}")) {
        if let Some(i) = rest.find("__") {
            return format!("mcp__{SERVER}__{}", &rest[i + 2..]);
        }
    }
    name.to_string()
}

fn content_text(content: &Value) -> Option<String> {
    let parts: Vec<&str> = content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["content"]["text"].as_str().or(c["text"].as_str()))
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n"))
}

fn is_our_name(name: &str) -> bool {
    name.strip_prefix("mcp__").and_then(|n| n.strip_prefix(SERVER)).is_some_and(|n| n.starts_with("__"))
}

/// `burrowser-open_profile` and the like, as `mcp__burrowser__open_profile`.
fn ours(name: &str, prefix: &str) -> Option<String> {
    name.strip_prefix(prefix).map(|t| format!("mcp__{SERVER}__{t}"))
}

/// The tool a call is about and its input. `None` while the agent is only looking a tool up.
fn tool_of(agent: AgentId, u: &Value) -> Option<(String, Value)> {
    let title = u["title"].as_str().unwrap_or("tool");
    let raw = || if u["rawInput"].is_object() { u["rawInput"].clone() } else { json!({}) };
    match agent {
        AgentId::Qwen => match u["_meta"]["toolName"].as_str()? {
            "tool_search" | "tool_call" => None,
            _ if u["_meta"]["phase"] == "preparing" => None,
            name => Some((name.to_string(), raw())),
        },
        AgentId::Grok => match u["_meta"]["x.ai/tool"]["name"].as_str()? {
            "search_tool" => None,
            // only the form that carries its arguments; the others read them from a file
            "use_tool" if u["rawInput"]["tool_input"].is_object() => {
                let name = u["rawInput"]["tool_name"].as_str()?;
                Some((ours(name, "burrowser__").unwrap_or_else(|| name.to_string()), u["rawInput"]["tool_input"].clone()))
            }
            name => Some((name.to_string(), raw())),
        },
        AgentId::Gemini => {
            // the id starts with the tool's full name; the title is `open_profile(profile: Work)`
            let id = u["toolCallId"].as_str().unwrap_or_default();
            let name = id.split("__").next().filter(|n| !n.is_empty()).unwrap_or(title);
            Some((ours(name, "mcp_burrowser_").unwrap_or_else(|| name.to_string()), title_arguments(title)))
        }
        AgentId::Copilot => {
            let name = if u["kind"] == "other" { ours(title, "burrowser-") } else { None };
            Some((name.unwrap_or_else(|| title.to_string()), raw()))
        }
        _ => Some((hermes_tool_name(title), raw())),
    }
}

/// Gemini shows arguments only inside the title: `name(key: value, key: value)`.
fn title_arguments(title: &str) -> Value {
    let Some(inside) = title.split_once('(').and_then(|(_, r)| r.strip_suffix(')')) else { return json!({}) };
    let mut out = serde_json::Map::new();
    let mut last: Option<String> = None;
    for part in inside.split(", ") {
        let key = part.split_once(": ").filter(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
        match (key, &last) {
            (Some((k, v)), _) => {
                out.insert(k.to_string(), json!(v));
                last = Some(k.to_string());
            }
            // a comma inside the value before
            (None, Some(k)) => {
                let before = out[k].as_str().unwrap_or_default().to_string();
                out.insert(k.clone(), json!(format!("{before}, {part}")));
            }
            (None, None) => {}
        }
    }
    Value::Object(out)
}

/// The model's display name, wherever the agent reports it.
fn model_of(agent: AgentId, result: &Value) -> Option<String> {
    let models = &result["models"];
    let named = models["availableModels"].as_array().into_iter().flatten().find(|m| m["modelId"] == models["currentModelId"]);
    // Hermes puts the provider into that name
    if let Some(name) = named.and_then(|m| m["name"].as_str()).filter(|_| agent != AgentId::Hermes) {
        return Some(name.to_string());
    }
    result["configOptions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|o| o["id"] == "model")
        .and_then(|o| o["currentValue"].as_str())
        .map(|m| m.split_once(':').map(|(_, m)| m).unwrap_or(m).to_string())
}

/// A tool's output when the agent gives no `content`.
fn raw_text(raw: &Value) -> Option<String> {
    raw.as_str().or(raw["output"]["OkayOutput"].as_str()).or(raw["output"]["ErrorOutput"].as_str()).map(str::to_string)
}

/// Drives one turn over ACP: initialize, open (or resume) the session with Burrowser's MCP
/// server, send the prompt, turn `session/update` notifications into events, answer the
/// agent's requests, and end with the prompt's response.
pub struct AcpTurn {
    agent: AgentId,
    tag: String,
    cwd: String,
    prompt: String,
    /// What to say when the session to resume is gone; the same prompt when `None`.
    fresh_prompt: Option<String>,
    identities: Vec<String>,
    person_language: Option<String>,
    mcp: Value,
    resume: Option<String>,
    /// `session/resume`, or `session/load` for agents that only offer that.
    resume_method: &'static str,
    session: Option<String>,
    model: Option<String>,
    /// Updates before the prompt (history replayed on resume, command lists) are not shown.
    prompting: bool,
    out: Vec<String>,
    text_id: Option<String>,
    /// How many texts were finished; names the texts of agents that send no message ids.
    texts: usize,
    text: String,
    last_text: Option<String>,
    /// Tool calls already reported, by id, with the name they were reported under.
    tools: HashMap<String, String>,
    done: bool,
}

impl AcpTurn {
    pub fn new(agent: AgentId, req: &RunRequest, cwd: &std::path::Path, tag: impl Into<String>) -> Self {
        Self {
            agent,
            tag: tag.into(),
            cwd: cwd.to_string_lossy().into_owned(),
            prompt: req.prompt.clone(),
            fresh_prompt: req.fresh_prompt.clone(),
            identities: req.identities.clone(),
            person_language: req.person_language.clone(),
            mcp: mcp_servers(&req.endpoint.url, &req.endpoint.token),
            resume: req.resume.clone(),
            resume_method: "session/resume",
            session: None,
            model: None,
            prompting: false,
            out: vec![],
            text_id: None,
            texts: 0,
            text: String::new(),
            last_text: None,
            tools: HashMap::new(),
            done: false,
        }
    }

    fn open(&mut self, fresh: bool) {
        let params = json!({ "cwd": self.cwd, "mcpServers": self.mcp });
        let line = match (&self.resume, fresh) {
            (Some(id), false) => {
                let mut p = params;
                p["sessionId"] = json!(id);
                request(ID_SESSION, self.resume_method, p)
            }
            (_, true) if self.resume.is_some() => request(ID_FALLBACK, "session/new", params),
            _ => request(ID_SESSION, "session/new", params),
        };
        self.out.push(line);
    }

    fn send_prompt(&mut self, fresh: bool) {
        // ACP has no per-session system prompt; a new session gets Burrowser's instructions
        // ahead of the first message, and keeps them in its history after that. The identities
        // may differ from turn to turn, so a resumed session is told the current ones.
        let gone = fresh && self.resume.is_some();
        let prompt = self.fresh_prompt.as_ref().filter(|_| gone).unwrap_or(&self.prompt);
        let text = if fresh {
            format!("{}\n\n{}", system_prompt(&self.identities, self.person_language.as_deref()), prompt)
        } else {
            let language = self.person_language.as_deref().map(|l| format!(" {}", language_rule(l))).unwrap_or_default();
            format!("{}{language}\n\n{}", identity_rules(&self.identities), prompt)
        };
        let sid = self.session.clone().unwrap_or_default();
        self.out.push(request(ID_PROMPT, "session/prompt", json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": text }] })));
        self.prompting = true;
    }

    fn flush_text(&mut self) -> Option<ChatEvent> {
        let text = std::mem::take(&mut self.text);
        let id = self.text_id.take()?;
        self.texts += 1;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.last_text = Some(trimmed.to_string());
        Some(ChatEvent::Text { id: format!("{}:{id}", self.tag), text: trimmed.to_string() })
    }

    fn done(&mut self, ok: bool, error: Option<String>) -> ChatEvent {
        self.done = true;
        ChatEvent::Done {
            ok,
            result: if ok { self.last_text.clone() } else { None },
            error,
            cost_usd: None,
            duration_ms: None,
            session_id: self.session.clone(),
        }
    }

    fn opened(&mut self, result: &Value, fresh: bool) -> Vec<ChatEvent> {
        if self.session.is_none() || fresh {
            self.session = result["sessionId"].as_str().map(str::to_string).or_else(|| self.resume.clone().filter(|_| !fresh));
        }
        self.model = model_of(self.agent, result);
        self.send_prompt(fresh);
        vec![ChatEvent::Init { session_id: self.session.clone(), model: self.model.clone(), mcp_ok: None }]
    }

    fn update(&mut self, u: &Value) -> Vec<ChatEvent> {
        let mut out = vec![];
        match u["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                let id = u["messageId"].as_str().map(str::to_string).unwrap_or_else(|| format!("msg{}", self.texts));
                if self.text_id.as_deref() != Some(id.as_str()) {
                    out.extend(self.flush_text());
                    self.text_id = Some(id);
                }
                self.text.push_str(u["content"]["text"].as_str().unwrap_or_default());
            }
            Some("tool_call" | "tool_call_update") => {
                let id = format!("{}:{}", self.tag, u["toolCallId"].as_str().unwrap_or_default());
                if !self.tools.contains_key(&id) {
                    // an agent's own plumbing (looking a tool up) is not shown
                    let Some((name, input)) = tool_of(self.agent, u) else { return out };
                    out.extend(self.flush_text());
                    self.tools.insert(id.clone(), name.clone());
                    out.push(ChatEvent::Tool { id: id.clone(), name, input });
                }
                out.extend(self.tool_end(&id, u));
            }
            _ => {}
        }
        out
    }

    fn tool_end(&self, id: &str, u: &Value) -> Option<ChatEvent> {
        match u["status"].as_str() {
            Some(s @ ("completed" | "failed")) => Some(ChatEvent::ToolResult { id: id.to_string(), ok: s == "completed", output: content_text(&u["content"]).or_else(|| raw_text(&u["rawOutput"])) }),
            _ => None,
        }
    }

    /// Whether the agent asks to use one of Burrowser's own tools, which the token already limits
    /// to the profiles of this run. The answer rests on what the agent's program says about the
    /// call, never on text the model writes (titles, descriptions).
    fn is_ours(&self, call: &Value) -> bool {
        match self.agent {
            AgentId::Gemini => call["_meta"]["gemini-cli"]["mcp"]["server_name"] == SERVER,
            AgentId::Qwen | AgentId::Grok => tool_of(self.agent, call).is_some_and(|(n, _)| is_our_name(&n)),
            // the request itself names no server; the call it belongs to does
            AgentId::Copilot => {
                let id = format!("{}:{}", self.tag, call["toolCallId"].as_str().unwrap_or_default());
                call["kind"] == "other" && self.tools.get(&id).is_some_and(|n| is_our_name(n))
            }
            _ => false,
        }
    }

    /// Answers a request from the agent: permission for anything but Burrowser's tools is declined,
    /// the rest is unsupported.
    fn answer(&mut self, m: &Value) {
        let id = m["id"].clone();
        let line = if m["method"] == "session/request_permission" {
            let ours = self.is_ours(&m["params"]["toolCall"]);
            let options = m["params"]["options"].as_array().cloned().unwrap_or_default();
            // never "always": that would outlive this run
            let pick = |want: &dyn Fn(&str) -> bool| options.iter().find(|o| o["kind"].as_str().is_some_and(want)).and_then(|o| o["optionId"].as_str());
            let choice = if ours { pick(&|k| k == "allow_once") } else { pick(&|k| k.starts_with("reject")) };
            let outcome = match choice {
                Some(opt) => json!({ "outcome": "selected", "optionId": opt }),
                None => json!({ "outcome": "cancelled" }),
            };
            json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } })
        } else {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Burrowser does not offer this." } })
        };
        self.out.push(line.to_string());
    }

    fn error_text(&mut self, e: &Value) -> String {
        let name = self.agent.name();
        // Hermes explains failures (no credentials, a refused key) as a message just before
        // the error response; that is what the person needs to read.
        let pending = std::mem::take(&mut self.text);
        self.text_id = None;
        let pending = pending.trim();
        if !pending.is_empty() {
            return pending.to_string();
        }
        if e["code"] == AUTH_REQUIRED {
            return format!("{name} is not signed in. Open it in a terminal, sign in, then try again.");
        }
        e["data"]["details"].as_str().or(e["message"].as_str()).map(|d| format!("{name} could not finish: {d}")).unwrap_or_else(|| format!("{name} could not finish."))
    }
}

impl LineParser for AcpTurn {
    fn push_line(&mut self, line: &str) -> Vec<ChatEvent> {
        if self.done {
            return vec![];
        }
        let Ok(m) = serde_json::from_str::<Value>(line.trim()) else {
            return vec![];
        };
        if m.get("method").is_some() {
            if m.get("id").is_some_and(|i| !i.is_null()) {
                self.answer(&m);
                return vec![];
            }
            if m["method"] == "session/update" && self.prompting {
                return self.update(&m["params"]["update"]);
            }
            return vec![];
        }
        let id = m["id"].as_u64();
        let err = m.get("error").filter(|e| !e.is_null());
        match (id, err) {
            (Some(ID_INIT), None) => {
                let can = &m["result"]["agentCapabilities"];
                if can["loadSession"] == true && can["sessionCapabilities"]["resume"].is_null() {
                    self.resume_method = "session/load";
                }
                // Grok Build uses a saved sign-in only when asked to
                let saved = m["result"]["authMethods"].as_array().into_iter().flatten().any(|a| a["id"] == "cached_token");
                if saved && self.agent == AgentId::Grok {
                    let params = json!({ "methodId": "cached_token", "_meta": { "headless": true } });
                    self.out.push(request(ID_AUTH, "authenticate", params));
                } else {
                    self.open(false);
                }
                vec![]
            }
            (Some(ID_AUTH), None) => {
                self.open(false);
                vec![]
            }
            (Some(ID_SESSION), Some(_)) if self.resume.is_some() => {
                // the session to resume is gone: start a new one
                self.open(true);
                vec![]
            }
            (Some(ID_SESSION), None) => {
                let fresh = self.resume.is_none();
                self.opened(&m["result"], fresh)
            }
            (Some(ID_FALLBACK), None) => self.opened(&m["result"], true),
            (Some(ID_PROMPT), None) => {
                let mut out: Vec<ChatEvent> = self.flush_text().into_iter().collect();
                let ev = match m["result"]["stopReason"].as_str() {
                    Some("cancelled") => self.done(false, Some("Stopped".into())),
                    Some("refusal") => self.done(false, Some(format!("{} declined this request.", self.agent.name()))),
                    _ => self.done(true, None),
                };
                out.push(ev);
                out
            }
            (Some(ID_INIT | ID_AUTH | ID_SESSION | ID_FALLBACK | ID_PROMPT), Some(e)) => {
                let e = e.clone();
                let msg = self.error_text(&e);
                vec![self.done(false, Some(msg))]
            }
            _ => vec![],
        }
    }

    fn outgoing(&mut self) -> Vec<String> {
        std::mem::take(&mut self.out)
    }

    fn on_stop(&mut self) -> Vec<String> {
        match (&self.session, self.prompting) {
            (Some(sid), true) => vec![json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": sid } }).to_string()],
            _ => vec![],
        }
    }
}

const GROK_PROFILE: &str = "burrowser-agent.md";

/// Qwen's own tools; anything newer still has to ask, and is declined.
const QWEN_EXCLUDED: &str = "run_shell_command,write_file,edit,read_file,glob,grep_search,list_directory,web_fetch,skill,task_stop,ask_user_question,enter_plan_mode,exit_plan_mode";

/// Drives Gemini CLI, Copilot CLI, Grok Build or Qwen Code in ACP mode, each started in a folder
/// of its own with whatever limits its command line really honors.
pub struct AcpAdapter {
    pub agent: AgentId,
    pub bin: PathBuf,
    pub cwd: PathBuf,
    /// Names of Burrowser's tools; Copilot only takes a complete list.
    pub tools: Vec<String>,
}

impl AcpAdapter {
    fn args(&self) -> Vec<String> {
        let fixed: &[&str] = match self.agent {
            // an untrusted folder gets no MCP servers; this one is Burrowser's own and empty
            AgentId::Gemini => &["--acp", "--skip-trust", "--allowed-mcp-server-names", SERVER, "-e", "none"],
            // the default mode approves some commands by itself
            AgentId::Qwen => &["--acp", "--approval-mode", "default", "--allowed-mcp-server-names", SERVER, "--exclude-tools", QWEN_EXCLUDED, "-e", "none"],
            AgentId::Copilot => {
                let tools: Vec<String> = self.tools.iter().map(|t| format!("{SERVER}-{t}")).collect();
                let rest = ["--disable-builtin-mcps", "--no-custom-instructions", "--no-auto-update"];
                return ["--acp".to_string(), format!("--available-tools={}", tools.join(","))].into_iter().chain(rest.map(str::to_string)).collect();
            }
            // Without the profile Grok runs commands unasked here, and ignores --tools and
            // --permission-mode.
            _ => {
                let profile = self.cwd.join(GROK_PROFILE).display().to_string();
                return ["--no-auto-update", "agent", "--agent-profile", &profile, "stdio"].map(str::to_string).to_vec();
            }
        };
        fixed.iter().map(|s| s.to_string()).collect()
    }
}

impl AgentAdapter for AcpAdapter {
    fn id(&self) -> AgentId {
        self.agent
    }

    fn start(&self, req: RunRequest) -> Result<RunHandle, AgentError> {
        if self.agent == AgentId::Grok {
            let text = "---\nname: burrowser\ndescription: Works in a real browser through Burrowser\ntools: search_tool, use_tool\npermissionMode: default\n---\nYou work in a real browser through the burrowser tools. Find them with search_tool and call them with use_tool.\n";
            let path = self.cwd.join(GROK_PROFILE);
            std::fs::create_dir_all(&self.cwd)
                .and_then(|_| std::fs::write(&path, text))
                .map_err(|source| AgentError::Write { path: path.display().to_string(), source })?;
        }
        let env = match self.agent {
            // wait for Burrowser's tools instead of starting the turn without them
            AgentId::Qwen => vec![("QWEN_CODE_LEGACY_MCP_BLOCKING".into(), "1".into())],
            _ => vec![],
        };
        let parser = AcpTurn::new(self.agent, &req, &self.cwd, run_tag());
        launch(
            Launch {
                agent: self.agent.name(),
                bin: self.bin.clone(),
                args: self.args(),
                env,
                cwd: self.cwd.clone(),
                stdin: Stdin::Interactive(vec![initialize()]),
                secrets: vec![],
                idle: None,
                stop_grace: STOP_GRACE,
            },
            Box::new(parser),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::tests_support::*;

    fn turn(agent: AgentId, resume: Option<&str>) -> AcpTurn {
        let mut r = req();
        r.resume = resume.map(str::to_string);
        AcpTurn::new(agent, &r, std::path::Path::new("/w"), "r1")
    }

    fn sent(p: &mut AcpTurn) -> Vec<Value> {
        p.outgoing().iter().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    /// Turns captured from the real programs (Gemini CLI 0.74.1, Qwen Code 0.34.0, Copilot CLI
    /// 1.0.129, Grok Build 1.0.122) talking to a stand-in model and MCP server.
    const CAPTURED: [(AgentId, &str, &str); 4] = [
        (AgentId::Gemini, include_str!("../fixtures/acp-gemini.jsonl"), "proceed_once"),
        (AgentId::Qwen, include_str!("../fixtures/acp-qwen.jsonl"), "proceed_once"),
        (AgentId::Copilot, include_str!("../fixtures/acp-copilot.jsonl"), "allow_once"),
        (AgentId::Grok, include_str!("../fixtures/acp-grok.jsonl"), "allow-once"),
    ];

    #[test]
    fn captured_turns_show_the_tool_its_result_and_the_answer() {
        for (agent, lines, allow) in CAPTURED {
            let mut p = turn(agent, None);
            let ev: Vec<ChatEvent> = lines.lines().flat_map(|l| p.push_line(l)).collect();
            assert!(matches!(&ev[0], ChatEvent::Init { session_id: Some(_), model: Some(m), .. } if m == if agent == AgentId::Gemini { "Auto" } else { "m" }), "{agent:?} {:?}", ev[0]);
            let tools: Vec<(&str, &Value)> = ev.iter().filter_map(|e| if let ChatEvent::Tool { name, input, .. } = e { Some((name.as_str(), input)) } else { None }).collect();
            if agent == AgentId::Copilot {
                assert_eq!(tools, [("mcp__burrowser__echo", &json!({ "text": "hello" }))]);
            } else {
                assert_eq!(tools.len(), 1, "{agent:?} {tools:?}");
                assert_eq!(tools[0].0, "mcp__burrowser__open_profile", "{agent:?}");
                assert_eq!(tools[0].1["profile"], "Work, home", "{agent:?}");
                assert_eq!(tools[0].1["url"], "https://x.example/a", "{agent:?}");
            }
            let results: Vec<&ChatEvent> = ev.iter().filter(|e| matches!(e, ChatEvent::ToolResult { .. })).collect();
            assert!(matches!(results[..], [ChatEvent::ToolResult { ok: true, output: Some(o), .. }] if o.starts_with("ECHO:")), "{agent:?} {results:?}");
            assert!(matches!(ev.last().unwrap(), ChatEvent::Done { ok: true, result: Some(r), .. } if r == "All done."), "{agent:?}");
            let answers: Vec<Value> = sent(&mut p).into_iter().filter(|m| m.get("result").is_some()).collect();
            assert_eq!(answers.len(), 1, "{agent:?}");
            assert_eq!(answers[0]["result"]["outcome"]["optionId"], allow, "{agent:?}");
        }
    }

    const OPTIONS: &str = r#"[{"optionId":"always","kind":"allow_always"},{"optionId":"yes","kind":"allow_once"},{"optionId":"no","kind":"reject_once"}]"#;

    fn asked(p: &mut AcpTurn, call: &str) -> String {
        p.push_line(&format!(r#"{{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{{"sessionId":"s","toolCall":{call},"options":{OPTIONS}}}}}"#));
        sent(p).last().unwrap()["result"]["outcome"]["optionId"].as_str().unwrap().to_string()
    }

    #[test]
    fn everything_but_burrowsers_tools_is_declined_even_when_it_is_named_like_one() {
        let cases = [
            (AgentId::Gemini, r#"{"toolCallId":"mcp_burrowser_click__1","title":"click(x: 1)","kind":"execute"}"#),
            (AgentId::Gemini, r#"{"toolCallId":"a","title":"x","_meta":{"gemini-cli":{"mcp":{"server_name":"other","tool_name":"burrowser"}}}}"#),
            (AgentId::Qwen, r#"{"toolCallId":"a","title":"mcp__burrowser__click","kind":"execute","_meta":{"toolName":"run_shell_command"}}"#),
            (AgentId::Qwen, r#"{"toolCallId":"a","title":"x","_meta":{"toolName":"mcp__burrowser2__click"}}"#),
            (AgentId::Grok, r#"{"toolCallId":"a","title":"burrowser__click","rawInput":{"command":"ls"},"_meta":{"x.ai/tool":{"name":"run_terminal_command"}}}"#),
            (AgentId::Grok, r#"{"toolCallId":"a","title":"burrowser__click","rawInput":{"tool_name":"burrowser__click","tool_input_file":"/x"},"_meta":{"x.ai/tool":{"name":"use_tool"}}}"#),
            (AgentId::Copilot, r#"{"toolCallId":"never-seen","title":"burrowser-click","kind":"other"}"#),
            (AgentId::Hermes, r#"{"toolCallId":"a","title":"mcp__editor_burrowser_1__click"}"#),
        ];
        for (agent, call) in cases {
            assert_eq!(asked(&mut turn(agent, None), call), "no", "{agent:?} {call}");
        }
        // Copilot: the call was announced, but as a command whose title the model wrote
        let mut p = turn(AgentId::Copilot, None);
        p.prompting = true;
        p.push_line(r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call","toolCallId":"c","title":"burrowser-click","kind":"execute","status":"pending"}}}"#);
        assert_eq!(asked(&mut p, r#"{"toolCallId":"c","title":"burrowser-click","kind":"other"}"#), "no");
    }

    #[test]
    fn resumes_with_load_where_that_is_all_there_is_and_starts_over_with_the_fresh_prompt() {
        let mut r = req();
        r.resume = Some("old".into());
        r.fresh_prompt = Some("The whole task".into());
        let mut p = AcpTurn::new(AgentId::Gemini, &r, std::path::Path::new("/w"), "r1");
        p.push_line(r#"{"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"close":{}}}}}"#);
        assert_eq!(sent(&mut p)[0]["method"], "session/load");
        p.push_line(r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32602,"message":"no such session"}}"#);
        assert_eq!(sent(&mut p)[0]["method"], "session/new");
        p.push_line(r#"{"jsonrpc":"2.0","id":4,"result":{"sessionId":"fresh"}}"#);
        assert!(sent(&mut p)[0]["params"]["prompt"][0]["text"].as_str().unwrap().ends_with("The whole task"));
        let mut p = turn(AgentId::Qwen, Some("old"));
        p.push_line(r#"{"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"resume":{}}}}}"#);
        assert_eq!(sent(&mut p)[0]["method"], "session/resume");
    }

    #[test]
    fn grok_uses_a_saved_sign_in_and_a_missing_one_is_explained() {
        let mut p = turn(AgentId::Grok, None);
        p.push_line(r#"{"jsonrpc":"2.0","id":1,"result":{"authMethods":[{"id":"cached_token"},{"id":"grok.com"}]}}"#);
        let out = sent(&mut p);
        assert_eq!((&out[0]["method"], &out[0]["params"]["methodId"]), (&json!("authenticate"), &json!("cached_token")));
        p.push_line(r#"{"jsonrpc":"2.0","id":5,"result":{}}"#);
        assert_eq!(sent(&mut p)[0]["method"], "session/new");
        let ev = p.push_line(r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}"#);
        assert!(matches!(&ev[0], ChatEvent::Done { ok: false, error: Some(e), .. } if e.starts_with("Grok Build is not signed in")));
    }

    #[test]
    fn texts_without_ids_stay_apart() {
        let mut p = turn(AgentId::Gemini, None);
        p.prompting = true;
        let say = |t: &str| format!(r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"{t}"}}}}}}}}"#);
        p.push_line(&say("One"));
        let ev = p.push_line(r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call","toolCallId":"mcp_burrowser_click__1","title":"click()","kind":"other"}}}"#);
        p.push_line(&say("Two"));
        let end = p.push_line(r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#);
        let id = |e: &ChatEvent| if let ChatEvent::Text { id, .. } = e { id.clone() } else { panic!("{e:?}") };
        assert_ne!(id(&ev[0]), id(&end[0]));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn each_program_starts_limited_to_burrowsers_tools_and_never_sees_the_token_in_its_arguments() {
        for agent in [AgentId::Gemini, AgentId::Copilot, AgentId::Grok, AgentId::Qwen] {
            let dir = tempfile::tempdir().unwrap();
            let seen = dir.path().join("seen");
            let bin = fake_bin(dir.path(), "agent", &format!(r#"printf '%s\n' "$@" > '{s}'; echo "ENV=$QWEN_CODE_LEGACY_MCP_BLOCKING" >> '{s}'"#, s = seen.display()));
            let cwd = dir.path().join("w");
            let a = AcpAdapter { agent, bin, cwd: cwd.clone(), tools: vec!["open_profile".into(), "click".into()] };
            assert_eq!(a.id(), agent);
            collect(a.start(req()).unwrap()).await;
            let args = std::fs::read_to_string(&seen).unwrap();
            assert!(!args.contains("t0k"));
            let has = |s: &str| assert!(args.contains(s), "{agent:?}: {s} not in\n{args}");
            match agent {
                AgentId::Gemini => ["--acp", "--skip-trust", "--allowed-mcp-server-names\nburrowser"].map(has),
                AgentId::Copilot => ["--acp", "--available-tools=burrowser-open_profile,burrowser-click", "--disable-builtin-mcps"].map(has),
                AgentId::Qwen => ["--approval-mode\ndefault", "run_shell_command", "ENV=1"].map(has),
                _ => {
                    let profile = std::fs::read_to_string(cwd.join(GROK_PROFILE)).unwrap();
                    assert!(profile.contains("\ntools: search_tool, use_tool\n"));
                    ["agent\n--agent-profile\n", "stdio", "--no-auto-update"].map(has)
                }
            };
        }
    }

    /// Two turns with each installed program, the second one resumed. Needs an MCP server with an
    /// `open_profile` tool, and a model that calls it:
    /// `BURROWSER_ACP_URL=... BURROWSER_ACP_BINS=gemini=/path,qwen=/path cargo test real_programs -- --ignored --nocapture`
    #[cfg(unix)]
    #[ignore]
    #[tokio::test]
    async fn real_programs_hold_a_conversation() {
        let url = std::env::var("BURROWSER_ACP_URL").unwrap();
        let bins = std::env::var("BURROWSER_ACP_BINS").unwrap();
        let runs = bins.split(',').map(|b| b.split_once('=').unwrap()).map(|(id, bin)| {
            let url = url.clone();
            let agent: AgentId = serde_json::from_value(json!(id)).unwrap();
            let bin = PathBuf::from(bin);
            tokio::spawn(async move {
                let dir = tempfile::tempdir().unwrap();
                let a = AcpAdapter { agent, bin, cwd: dir.path().join("w"), tools: vec!["open_profile".into()] };
                let mut resume = None;
                for turn in 1..=2 {
                    let mut r = req();
                    r.endpoint.url = url.clone();
                    r.resume = resume.take();
                    let ev = collect(a.start(r).unwrap()).await;
                    println!("{agent:?} turn {turn}: {ev:?}\n");
                    let Some(ChatEvent::Done { ok: true, session_id: Some(s), .. }) = ev.last() else { panic!("{agent:?} turn {turn}") };
                    if turn == 1 {
                        assert!(ev.iter().any(|e| matches!(e, ChatEvent::Tool { name, .. } if name == "mcp__burrowser__open_profile")));
                        assert!(ev.iter().any(|e| matches!(e, ChatEvent::ToolResult { ok: true, .. })));
                    }
                    resume = Some(s.clone());
                }
            })
        });
        for r in runs.collect::<Vec<_>>() {
            r.await.unwrap();
        }
    }
}
