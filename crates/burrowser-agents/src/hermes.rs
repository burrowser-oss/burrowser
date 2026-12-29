//! Hermes adapter: `hermes acp`, driven by the shared ACP client in `acp.rs`.
//!
//! Nothing is written to the person's Hermes config. Hermes uses the person's own model and
//! credentials. `session/cancel` really stops the turn (killing the client alone would not: the
//! turn runs in the Hermes gateway).
//!
//! Hermes keeps its own tools (files, terminal, web) in an ACP session; they cannot be turned
//! off per session. Burrowser runs it in an empty folder of its own and declines every
//! permission request (edits, risky commands).

use crate::acp::{initialize, AcpTurn};
use crate::run::{launch, run_tag, AgentAdapter, Launch, RunHandle, RunRequest, Stdin, STOP_GRACE};
use crate::types::{AgentError, AgentId};
use std::path::PathBuf;

pub const CONTAINMENT_NOTE: &str = "Hermes keeps its own file, terminal and web tools in these chats; Burrowser declines anything that asks permission. Hermes stops waiting on a browser action after 5 minutes.";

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
        let parser = AcpTurn::new(AgentId::Hermes, &req, &self.cwd, run_tag());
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
    use crate::acp::hermes_tool_name as tool_name;
    use crate::claude::language_rule;
    use serde_json::{json, Value};
    use crate::types::ChatEvent;
    use crate::run::LineParser;
    use crate::run::tests_support::*;

    /// Captured from Hermes Agent 0.23.3 (`hermes acp`) during implementation: a new session,
    /// echo, fail, a streamed answer. Long picker and command-list updates were dropped, and a
    /// `session/set_model` reply the capture needed (id 3) removed, so the prompt reply is id 3.
    const TURN: &str = include_str!("../fixtures/hermes-acp.jsonl");

    fn turn(resume: Option<&str>) -> AcpTurn {
        let mut r = req();
        r.resume = resume.map(str::to_string);
        AcpTurn::new(AgentId::Hermes, &r, std::path::Path::new("/w"), "r1")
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
        let mut p = AcpTurn::new(AgentId::Hermes, &r, std::path::Path::new("/w"), "r1");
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
            Box::new(AcpTurn::new(AgentId::Hermes, &req(), dir.path(), "r1")),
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
