//! Hermes adapter over ACP (Agent Client Protocol): `hermes acp` speaks JSON-RPC on stdio.
//!
//! Burrowser's MCP server is handed to the session in `session/new` (`mcpServers`, with the
//! Authorization header), over the stdin pipe: nothing is written to the person's Hermes
//! config and the token never reaches argv. Hermes uses the person's own model and
//! credentials. `session/cancel` really stops the turn (killing the client alone would not:
//! the turn runs in the Hermes gateway).
//!
//! Hermes keeps its own tools (files, terminal, web) in an ACP session; they cannot be turned
//! off per session. Burrowser runs it in an empty folder of its own and declines every
//! permission request (edits, risky commands).

use crate::claude::{identity_rules, language_rule, system_prompt, SERVER};
use crate::run::{launch, STOP_GRACE, run_tag, AgentAdapter, Launch, LineParser, RunHandle, RunRequest, Stdin};
use crate::types::{AgentError, AgentId, ChatEvent};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;

pub const CONTAINMENT_NOTE: &str = "Hermes keeps its own file, terminal and web tools in these chats; Burrowser declines anything that asks permission. Hermes stops waiting on a browser action after 5 minutes.";

const ID_INIT: u64 = 1;
const ID_SESSION: u64 = 2;
const ID_PROMPT: u64 = 3;
/// `session/new` after a failed resume (the session is gone).
const ID_FALLBACK: u64 = 4;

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

/// `burrowser`'s tools arrive as `mcp__editor_burrowser_<hash>__<tool>`; report them as
/// `mcp__burrowser__<tool>` like every other adapter. The name is the part of the title
/// before ": " (the title carries a short summary of the arguments after it).
fn tool_name(title: &str) -> String {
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

/// Drives one turn over ACP: initialize, open (or resume) the session with Burrowser's MCP
/// server, send the prompt, turn `session/update` notifications into events, answer the
/// agent's requests, and end with the prompt's response.
pub struct AcpTurn {
    tag: String,
    cwd: String,
    prompt: String,
    identities: Vec<String>,
    person_language: Option<String>,
    mcp: Value,
    resume: Option<String>,
    session: Option<String>,
    model: Option<String>,
    /// Updates before the prompt (history replayed on resume, command lists) are not shown.
    prompting: bool,
    out: Vec<String>,
    text_id: Option<String>,
    text: String,
    last_text: Option<String>,
    tools: HashSet<String>,
    done: bool,
}

impl AcpTurn {
    pub fn new(req: &RunRequest, cwd: &std::path::Path, tag: impl Into<String>) -> Self {
        Self {
            tag: tag.into(),
            cwd: cwd.to_string_lossy().into_owned(),
            prompt: req.prompt.clone(),
            identities: req.identities.clone(),
            person_language: req.person_language.clone(),
            mcp: mcp_servers(&req.endpoint.url, &req.endpoint.token),
            resume: req.resume.clone(),
            session: None,
            model: None,
            prompting: false,
            out: vec![],
            text_id: None,
            text: String::new(),
            last_text: None,
            tools: HashSet::new(),
            done: false,
        }
    }

    fn open(&mut self, fresh: bool) {
        let params = json!({ "cwd": self.cwd, "mcpServers": self.mcp });
        let line = match (&self.resume, fresh) {
            (Some(id), false) => {
                let mut p = params;
                p["sessionId"] = json!(id);
                request(ID_SESSION, "session/resume", p)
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
        let text = if fresh {
            format!("{}\n\n{}", system_prompt(&self.identities, self.person_language.as_deref()), self.prompt)
        } else {
            let language = self.person_language.as_deref().map(|l| format!(" {}", language_rule(l))).unwrap_or_default();
            format!("{}{language}\n\n{}", identity_rules(&self.identities), self.prompt)
        };
        let sid = self.session.clone().unwrap_or_default();
        self.out.push(request(ID_PROMPT, "session/prompt", json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": text }] })));
        self.prompting = true;
    }

    fn flush_text(&mut self) -> Option<ChatEvent> {
        let text = std::mem::take(&mut self.text);
        let id = self.text_id.take()?;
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
        let model = result["configOptions"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|o| o["id"] == "model")
            .and_then(|o| o["currentValue"].as_str())
            .map(|m| m.split_once(':').map(|(_, m)| m).unwrap_or(m).to_string());
        self.model = model;
        self.send_prompt(fresh);
        vec![ChatEvent::Init { session_id: self.session.clone(), model: self.model.clone(), mcp_ok: None }]
    }

    fn update(&mut self, u: &Value) -> Vec<ChatEvent> {
        let mut out = vec![];
        match u["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                let id = u["messageId"].as_str().unwrap_or("msg").to_string();
                if self.text_id.as_deref() != Some(id.as_str()) {
                    out.extend(self.flush_text());
                    self.text_id = Some(id);
                }
                self.text.push_str(u["content"]["text"].as_str().unwrap_or_default());
            }
            Some("tool_call") => {
                out.extend(self.flush_text());
                let id = format!("{}:{}", self.tag, u["toolCallId"].as_str().unwrap_or_default());
                if self.tools.insert(id.clone()) {
                    out.push(ChatEvent::Tool {
                        id: id.clone(),
                        name: tool_name(u["title"].as_str().unwrap_or("tool")),
                        input: if u["rawInput"].is_object() { u["rawInput"].clone() } else { json!({}) },
                    });
                }
                if let Some(ev) = self.tool_end(&id, u) {
                    out.push(ev);
                }
            }
            Some("tool_call_update") => {
                let id = format!("{}:{}", self.tag, u["toolCallId"].as_str().unwrap_or_default());
                if let Some(ev) = self.tool_end(&id, u) {
                    if self.tools.insert(id.clone()) {
                        out.push(ChatEvent::Tool { id: id.clone(), name: tool_name(u["title"].as_str().unwrap_or("tool")), input: json!({}) });
                    }
                    out.push(ev);
                }
            }
            _ => {}
        }
        out
    }

    fn tool_end(&self, id: &str, u: &Value) -> Option<ChatEvent> {
        match u["status"].as_str() {
            Some(s @ ("completed" | "failed")) => Some(ChatEvent::ToolResult { id: id.to_string(), ok: s == "completed", output: content_text(&u["content"]) }),
            _ => None,
        }
    }

    /// Answers a request from the agent: permission requests are declined, the rest unsupported.
    fn answer(&mut self, m: &Value) {
        let id = m["id"].clone();
        let line = if m["method"] == "session/request_permission" {
            let reject = m["params"]["options"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|o| o["kind"].as_str().is_some_and(|k| k.starts_with("reject")))
                .and_then(|o| o["optionId"].as_str());
            let outcome = match reject {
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
        // Hermes explains failures (no credentials, a refused key) as a message just before
        // the error response; that is what the person needs to read.
        let pending = std::mem::take(&mut self.text);
        self.text_id = None;
        let pending = pending.trim();
        if !pending.is_empty() {
            return pending.to_string();
        }
        e["data"]["details"].as_str().or(e["message"].as_str()).map(|d| format!("Hermes could not finish: {d}")).unwrap_or_else(|| "Hermes could not finish.".into())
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
                    Some("refusal") => self.done(false, Some("Hermes declined this request.".into())),
                    _ => self.done(true, None),
                };
                out.push(ev);
                out
            }
            (Some(ID_INIT | ID_SESSION | ID_FALLBACK | ID_PROMPT), Some(e)) => {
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

/// Drives the real `hermes` CLI in ACP mode.
pub struct HermesAdapter {
    pub bin: PathBuf,
    pub cwd: PathBuf,
}

impl AgentAdapter for HermesAdapter {
    fn id(&self) -> AgentId {
        AgentId::Hermes
    }

    fn start(&self, req: RunRequest) -> Result<RunHandle, AgentError> {
        let parser = AcpTurn::new(&req, &self.cwd, run_tag());
        launch(
            Launch {
                agent: "Hermes",
                bin: self.bin.clone(),
                args: vec!["acp".into()],
                env: vec![],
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

    /// Captured from Hermes Agent 0.23.3 (`hermes acp`) during implementation: a new session,
    /// echo, fail, a streamed answer. Long picker and command-list updates were dropped, and a
    /// `session/set_model` reply the capture needed (id 3) removed, so the prompt reply is id 3.
    const TURN: &str = include_str!("../fixtures/hermes-acp.jsonl");

    fn turn(resume: Option<&str>) -> AcpTurn {
        let mut r = req();
        r.resume = resume.map(str::to_string);
        AcpTurn::new(&r, std::path::Path::new("/w"), "r1")
    }

    fn sent(p: &mut AcpTurn) -> Vec<Value> {
        p.outgoing().iter().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    fn run(p: &mut AcpTurn, s: &str) -> Vec<ChatEvent> {
        s.lines().flat_map(|l| p.push_line(l)).collect()
    }

    #[test]
    fn the_token_travels_only_in_session_new() {
        let init: Value = serde_json::from_str(&initialize()).unwrap();
        assert_eq!(init["method"], "initialize");
        assert_eq!(init["params"]["clientCapabilities"]["terminal"], false);
        let mut p = turn(None);
        assert!(p.push_line(r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}"#).is_empty());
        let out = sent(&mut p);
        assert_eq!(out[0]["method"], "session/new");
        assert_eq!(out[0]["params"]["cwd"], "/w");
        assert_eq!(out[0]["params"]["mcpServers"][0]["headers"][0]["value"], "Bearer t0k");
        assert_eq!(out[0]["params"]["mcpServers"][0]["type"], "http");
    }

    #[test]
    fn parses_a_captured_turn() {
        let mut p = turn(None);
        let ev = run(&mut p, TURN);
        let sid = "local-94d513bdecbaab1218eb347ac80000dbf2b22d0d6086f4b8c1264de5fcc8abd2";
        assert_eq!(ev[0], ChatEvent::Init { session_id: Some(sid.into()), model: Some("example-model".into()), mcp_ok: None });
        let names: Vec<&str> = ev.iter().filter_map(|e| if let ChatEvent::Tool { name, .. } = e { Some(name.as_str()) } else { None }).collect();
        assert_eq!(names, ["mcp__burrowser__echo", "mcp__burrowser__fail"]);
        assert!(ev.contains(&ChatEvent::Tool { id: "r1:call_6uV0H3iM0nrxxcAnJk2o0F7s".into(), name: "mcp__burrowser__echo".into(), input: json!({ "text": "hello" }) }));
        assert!(ev.iter().any(|e| matches!(e, ChatEvent::ToolResult { id, ok: true, output: Some(o) } if id == "r1:call_6uV0H3iM0nrxxcAnJk2o0F7s" && o.contains("ECHO:hello"))));
        assert!(ev.iter().any(|e| matches!(e, ChatEvent::ToolResult { id, ok: false, output: Some(o) } if id == "r1:call_PpvoMiYaaSyNemRBZ4Dj05G0" && o.contains("always fails"))));
        let answer = "Echo returned \u{201c}hello\u{201d}; the fail tool returned its expected error.";
        assert!(ev.iter().any(|e| matches!(e, ChatEvent::Text { text, .. } if text == answer)));
        assert_eq!(
            ev.last().unwrap(),
            &ChatEvent::Done { ok: true, result: Some(answer.into()), error: None, cost_usd: None, duration_ms: None, session_id: Some(sid.into()) }
        );
        // the prompt carried Burrowser's instructions ahead of the person's words
        let out = sent(&mut p);
        let prompt = out.iter().find(|m| m["method"] == "session/prompt").unwrap();
        assert_eq!(prompt["params"]["sessionId"], sid);
        let text = prompt["params"]["prompt"][0]["text"].as_str().unwrap();
        assert!(text.contains("open_profile with profile \"Work\"") && text.ends_with("\n\nCheck my inbox"));
    }

    #[test]
    fn a_failed_turn_shows_hermes_own_explanation() {
        let mut p = turn(None);
        let ev = run(
            &mut p,
            r#"{"jsonrpc":"2.0","id":1,"result":{}}
{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"content":{"text":"OpenAI API rejected your API key, so the model can't be reached.","type":"text"},"messageId":"m1","sessionUpdate":"agent_message_chunk"}}}
{"jsonrpc":"2.0","id":3,"error":{"code":-32603,"message":"Internal error","data":{"details":"admitted_turn_failed"}}}"#,
        );
        assert_eq!(ev.len(), 2);
        assert!(matches!(&ev[1], ChatEvent::Done { ok: false, error: Some(e), session_id: Some(s), .. } if e.contains("rejected your API key") && s == "s1"));
    }

    #[test]
    fn resume_ignores_the_replayed_history_and_falls_back_to_a_new_session() {
        let mut p = turn(Some("old"));
        p.push_line(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#);
        let out = sent(&mut p);
        assert_eq!(out[0]["method"], "session/resume");
        assert_eq!(out[0]["params"]["sessionId"], "old");
        // history replay arrives before the resume response
        assert!(p
            .push_line(r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"old","update":{"content":{"text":"earlier","type":"text"},"messageId":"m0","sessionUpdate":"agent_message_chunk"}}}"#)
            .is_empty());
        let ev = p.push_line(r#"{"jsonrpc":"2.0","id":2,"result":{}}"#);
        assert!(matches!(&ev[0], ChatEvent::Init { session_id: Some(s), .. } if s == "old"));
        let out = sent(&mut p);
        // a resumed session already has the instructions; it is told this turn's identities
        let text = out[0]["params"]["prompt"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("Use the Burrowser profile \"Work\"") && text.ends_with("\n\nCheck my inbox"), "{text}");
        assert!(!text.contains("request_human"));
        let ev = p.push_line(r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#);
        assert!(matches!(&ev[0], ChatEvent::Done { ok: true, session_id: Some(s), .. } if s == "old"));

        let mut p = turn(Some("gone"));
        p.push_line(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#);
        sent(&mut p);
        assert!(p.push_line(r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"not_found"}}"#).is_empty());
        let out = sent(&mut p);
        assert_eq!(out[0]["method"], "session/new");
        let ev = p.push_line(r#"{"jsonrpc":"2.0","id":4,"result":{"sessionId":"fresh"}}"#);
        assert!(matches!(&ev[0], ChatEvent::Init { session_id: Some(s), .. } if s == "fresh"));
        assert!(sent(&mut p)[0]["params"]["prompt"][0]["text"].as_str().unwrap().contains("open_profile"));
    }

    #[test]
    fn a_resumed_session_is_told_the_persons_language() {
        let mut r = req();
        r.resume = Some("old".into());
        r.person_language = Some("German".into());
        let mut p = AcpTurn::new(&r, std::path::Path::new("/w"), "r1");
        p.push_line(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#);
        sent(&mut p);
        p.push_line(r#"{"jsonrpc":"2.0","id":2,"result":{}}"#);
        let out = sent(&mut p);
        let text = out[0]["params"]["prompt"][0]["text"].as_str().unwrap();
        let rule = format!(" {}\n\nCheck my inbox", language_rule("German"));
        assert!(text.starts_with("Use the Burrowser profile \"Work\"") && text.ends_with(&rule), "{text}");
        // without a language the resumed prompt carries no rule
        let mut p = turn(Some("old"));
        p.push_line(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#);
        sent(&mut p);
        p.push_line(r#"{"jsonrpc":"2.0","id":2,"result":{}}"#);
        assert!(!sent(&mut p)[0]["params"]["prompt"][0]["text"].as_str().unwrap().contains("The person reads"));
    }

    #[test]
    fn declines_permission_requests_and_unknown_methods() {
        let mut p = turn(None);
        p.push_line(r#"{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"s","options":[{"optionId":"allow","kind":"allow_once","name":"Allow"},{"optionId":"no","kind":"reject_once","name":"Deny"}]}}"#);
        p.push_line(r#"{"jsonrpc":"2.0","id":8,"method":"fs/read_text_file","params":{"path":"/etc/hosts"}}"#);
        let out = sent(&mut p);
        assert_eq!(out[0], json!({ "jsonrpc": "2.0", "id": 7, "result": { "outcome": { "outcome": "selected", "optionId": "no" } } }));
        assert_eq!(out[1]["id"], 8);
        assert_eq!(out[1]["error"]["code"], -32601);
    }

    #[test]
    fn stop_sends_a_cancel_once_the_prompt_is_out() {
        let mut p = turn(None);
        assert!(p.on_stop().is_empty());
        run(&mut p, "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"sessionId\":\"s1\"}}");
        let c: Value = serde_json::from_str(&p.on_stop()[0]).unwrap();
        assert_eq!(c, json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": "s1" } }));
        let ev = p.push_line(r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"cancelled"}}"#);
        assert!(matches!(&ev[0], ChatEvent::Done { ok: false, error: Some(e), .. } if e == "Stopped"));
    }

    #[test]
    fn tool_names_lose_the_editor_prefix() {
        assert_eq!(tool_name("mcp__editor_burrowser_8a3e5444__navigate: https://x.com"), "mcp__burrowser__navigate");
        assert_eq!(tool_name("mcp__editor_burrowser_8a3e5444__fail"), "mcp__burrowser__fail");
        assert_eq!(tool_name("tool_describe: Reading tool details \u{b7} 2 tools"), "tool_describe");
        assert_eq!(tool_name("terminal"), "terminal");
    }

    /// A fake `hermes acp`: answers initialize and session/new, records the prompt, then either
    /// streams an answer or waits for session/cancel.
    #[cfg(unix)]
    fn fake_hermes(dir: &std::path::Path, seen: &std::path::Path, wait_for_cancel: bool) -> PathBuf {
        fake_hermes_with(dir, seen, if wait_for_cancel { Cancel::Confirm } else { Cancel::Answer })
    }

    #[cfg(unix)]
    enum Cancel {
        /// streams an answer, then idles
        Answer,
        /// confirms session/cancel
        Confirm,
        /// reads session/cancel and never answers
        Ignore,
    }

    #[cfg(unix)]
    fn fake_hermes_with(dir: &std::path::Path, seen: &std::path::Path, mode: Cancel) -> PathBuf {
        let tail = if let Cancel::Ignore = mode {
            r#"read l; echo "$l" >> "$S.in"; sleep 30"#
        } else if let Cancel::Confirm = mode {
            r#"read l; echo "$l" >> "$S.in"; echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"cancelled"}}'; sleep 30"#
        } else {
            r#"echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"content":{"text":"Hi","type":"text"},"messageId":"m1","sessionUpdate":"agent_message_chunk"}}}'
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
sleep 30"#
        };
        fake_bin(
            dir,
            "hermes",
            &format!(
                r#"S='{s}'
printf '%s\n' "$@" > "$S.args"
read l; echo "$l" >> "$S.in"; echo '{{"jsonrpc":"2.0","id":1,"result":{{}}}}'
read l; echo "$l" >> "$S.in"; echo '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"s1"}}}}'
read l; echo "$l" >> "$S.in"
{tail}"#,
                s = seen.display()
            ),
        )
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runs_a_turn_and_ends_the_client_when_done() {
        let dir = tempfile::tempdir().unwrap();
        let seen = dir.path().join("seen");
        let bin = fake_hermes(dir.path(), &seen, false);
        let ev = tokio::time::timeout(std::time::Duration::from_secs(10), collect(HermesAdapter { bin, cwd: dir.path().join("w") }.start(req()).unwrap()))
            .await
            .expect("the run ends at the prompt response, not when hermes exits");
        assert!(matches!(&ev[0], ChatEvent::Init { session_id: Some(s), .. } if s == "s1"));
        assert!(matches!(&ev[1], ChatEvent::Text { text, .. } if text == "Hi"));
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { ok: true, result: Some(r), .. } if r == "Hi"));
        assert_eq!(std::fs::read_to_string(format!("{}.args", seen.display())).unwrap().trim(), "acp");
        let sent = std::fs::read_to_string(format!("{}.in", seen.display())).unwrap();
        assert_eq!(sent.lines().count(), 3);
        assert!(sent.lines().nth(1).unwrap().contains("Bearer t0k"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_unconfirmed_stop_says_the_turn_may_go_on() {
        let dir = tempfile::tempdir().unwrap();
        let seen = dir.path().join("seen");
        let bin = fake_hermes_with(dir.path(), &seen, Cancel::Ignore);
        // as HermesAdapter::start, with a short grace so the fake does not linger
        let mut h = launch(
            Launch {
                agent: "Hermes",
                bin,
                args: vec!["acp".into()],
                env: vec![],
                cwd: dir.path().into(),
                stdin: Stdin::Interactive(vec![initialize()]),
                secrets: vec![],
                idle: None,
                stop_grace: std::time::Duration::from_millis(300),
            },
            Box::new(AcpTurn::new(&req(), dir.path(), "r1")),
        )
        .unwrap();
        assert!(matches!(h.events.recv().await.unwrap(), ChatEvent::Init { .. }));
        h.stop();
        let ev = tokio::time::timeout(std::time::Duration::from_secs(10), collect(h)).await.unwrap();
        assert_eq!(ev.len(), 1);
        assert!(matches!(&ev[0], ChatEvent::Done { ok: false, error: Some(e), .. } if e.starts_with("Hermes did not confirm the stop")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_cancels_the_session_before_killing() {
        let dir = tempfile::tempdir().unwrap();
        let seen = dir.path().join("seen");
        let bin = fake_hermes(dir.path(), &seen, true);
        let mut h = HermesAdapter { bin, cwd: dir.path().into() }.start(req()).unwrap();
        assert!(matches!(h.events.recv().await.unwrap(), ChatEvent::Init { .. }));
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        h.stop();
        let ev = tokio::time::timeout(std::time::Duration::from_secs(10), collect(h)).await.unwrap();
        assert_eq!(ev.len(), 1);
        assert!(matches!(&ev[0], ChatEvent::Done { error: Some(e), .. } if e == "Stopped"));
        let sent = std::fs::read_to_string(format!("{}.in", seen.display())).unwrap();
        assert!(sent.lines().last().unwrap().contains("session/cancel"), "{sent}");
    }
}
