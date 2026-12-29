use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AgentId {
    #[serde(rename = "claude")]
    Claude,
    #[serde(rename = "codex")]
    Codex,
    #[serde(rename = "gemini")]
    Gemini,
    #[serde(rename = "cursor")]
    Cursor,
    #[serde(rename = "openclaw")]
    OpenClaw,
    #[serde(rename = "hermes")]
    Hermes,
    #[serde(rename = "claude-desktop")]
    ClaudeDesktop,
    #[serde(rename = "opencode")]
    OpenCode,
    #[serde(rename = "copilot")]
    Copilot,
    #[serde(rename = "grok")]
    Grok,
    #[serde(rename = "qwen")]
    Qwen,
    #[serde(rename = "windsurf")]
    Windsurf,
    #[serde(rename = "cline")]
    Cline,
    #[serde(rename = "kiro")]
    Kiro,
}

impl AgentId {
    pub const ALL: [AgentId; 14] = [
        AgentId::Claude,
        AgentId::Codex,
        AgentId::Gemini,
        AgentId::Cursor,
        AgentId::OpenClaw,
        AgentId::Hermes,
        AgentId::ClaudeDesktop,
        AgentId::OpenCode,
        AgentId::Copilot,
        AgentId::Grok,
        AgentId::Qwen,
        AgentId::Windsurf,
        AgentId::Cline,
        AgentId::Kiro,
    ];

    pub fn name(self) -> &'static str {
        match self {
            AgentId::Claude => "Claude Code",
            AgentId::Codex => "Codex",
            AgentId::Gemini => "Gemini CLI",
            AgentId::Cursor => "Cursor",
            AgentId::OpenClaw => "OpenClaw",
            AgentId::Hermes => "Hermes",
            AgentId::ClaudeDesktop => "Claude Desktop",
            AgentId::OpenCode => "OpenCode",
            AgentId::Copilot => "GitHub Copilot",
            AgentId::Grok => "Grok Build",
            AgentId::Qwen => "Qwen Code",
            AgentId::Windsurf => "Windsurf",
            AgentId::Cline => "Cline",
            AgentId::Kiro => "Kiro",
        }
    }
}

/// Whether Burrowser can drive conversations with this agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatSupport {
    Ready,
    /// Connectable through MCP; the conversation happens in the agent's own app.
    External,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInfo {
    pub id: AgentId,
    pub name: String,
    pub installed: bool,
    /// Paths that prove it is here (binary, app bundle, config).
    pub evidence: Vec<String>,
    /// Resolved executable, when one was found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Burrowser's MCP entry is present in its config.
    pub connected: bool,
    /// Burrowser can write the entry for this agent.
    pub connectable: bool,
    pub chat: ChatSupport,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// What a chat run with this agent cannot fully restrict or do, shown under the agent
    /// picker in Chat. None when there is nothing to say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub containment_note: Option<String>,
    pub docs_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_command: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ConnectStep {
    /// Write `after` to `path` (shown with `before` for the preview).
    File { path: String, before: String, after: String },
    /// Run `argv`; `display` is the command line as shown to the person.
    ///
    /// The agent's CLI is the only documented way to register the server for some agents
    /// (`claude mcp add --header`, `openclaw mcp set`), so the token is on that one short-lived
    /// command line, visible to other processes of the same user for the moment it runs.
    Command {
        argv: Vec<String>,
        display: String,
        /// Puts things back if a later step fails (for example re-adding a removed entry).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        undo: Option<Vec<String>>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectPlan {
    /// Content hash of the plan; connecting must name the plan the person confirmed.
    pub id: String,
    pub agent_id: AgentId,
    pub steps: Vec<ConnectStep>,
    /// The secret that appears in the steps. Empty in a masked plan.
    pub secret: String,
}

impl ConnectPlan {
    pub fn new(agent_id: AgentId, steps: Vec<ConnectStep>, secret: String) -> Self {
        let mut p = Self { id: String::new(), agent_id, steps, secret };
        p.id = p.content_id();
        p
    }

    /// FNV-1a over everything that will be written or run.
    fn content_id(&self) -> String {
        let mut h: u64 = 0xcbf29ce484222325;
        let mut eat = |s: &str| {
            for b in s.bytes().chain(std::iter::once(0)) {
                h ^= b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
        };
        eat(self.agent_id.name());
        for st in &self.steps {
            match st {
                ConnectStep::File { path, before, after } => {
                    eat("file");
                    eat(path);
                    eat(before);
                    eat(after);
                }
                ConnectStep::Command { argv, .. } => {
                    eat("cmd");
                    argv.iter().for_each(|a| eat(a));
                }
            }
        }
        format!("{h:016x}")
    }

    /// The plan as the webview may see it: tokens masked, argv and undo dropped.
    pub fn masked(&self) -> ConnectPlan {
        let m = |t: &str| mask_tokens(t, &self.secret);
        ConnectPlan {
            id: self.id.clone(),
            agent_id: self.agent_id,
            secret: String::new(),
            steps: self
                .steps
                .iter()
                .map(|s| match s {
                    ConnectStep::File { path, before, after } => ConnectStep::File { path: path.clone(), before: m(before), after: m(after) },
                    ConnectStep::Command { display, .. } => ConnectStep::Command { argv: vec![], display: m(display), undo: None },
                })
                .collect(),
        }
    }
}

/// Masks `secret` and any other bearer token (old entries in a config file, tokens a CLI
/// echoes back) as bullets plus the last four characters. A bearer token is any run of at
/// least 8 characters after `Bearer ` up to whitespace or a quote.
pub fn mask_tokens(text: &str, secret: &str) -> String {
    let mut out = if secret.is_empty() { text.to_string() } else { text.replace(secret, &dots(secret)) };
    let mut res = String::with_capacity(out.len());
    while let Some(i) = out.find("Bearer ") {
        let start = i + "Bearer ".len();
        let len: usize = out[start..]
            .chars()
            .take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | '`' | '\\'))
            .map(char::len_utf8)
            .sum();
        res.push_str(&out[..start]);
        let tok = &out[start..start + len];
        if tok.chars().count() >= 8 && !tok.starts_with('\u{2022}') {
            res.push_str(&dots(tok));
        } else {
            res.push_str(tok);
        }
        out = out[start + len..].to_string();
    }
    res.push_str(&out);
    res
}

/// Six bullets and the last four characters (char-safe).
fn dots(t: &str) -> String {
    let n = t.chars().count();
    let tail: String = t.chars().skip(n.saturating_sub(4)).collect();
    format!("\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}{tail}")
}

#[cfg(test)]
mod mask_tests {
    use super::mask_tokens;

    #[test]
    fn masks_any_bearer_token_and_is_char_safe() {
        assert_eq!(mask_tokens("Authorization: Bearer abc.def+ghi/jk=", ""), "Authorization: Bearer \u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}/jk=");
        assert_eq!(mask_tokens(r#""Bearer 12345678""#, ""), "\"Bearer \u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}5678\"");
        assert_eq!(mask_tokens("Bearer short", ""), "Bearer short");
        // multibyte characters at the tail do not panic
        let m = mask_tokens("Bearer t\u{f6}k\u{e9}n\u{2603}\u{2603}\u{2603}", "");
        assert!(m.ends_with("n\u{2603}\u{2603}\u{2603}"));
        // a literal secret anywhere, even short ones
        assert_eq!(mask_tokens("x=t0k", "t0k"), "x=\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}t0k");
        assert_eq!(mask_tokens("plain", ""), "plain");
    }
}

/// Normalized conversation events, shared by every adapter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum ChatEvent {
    Init {
        #[serde(skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// Burrowser's MCP server status as the agent sees it.
        #[serde(skip_serializing_if = "Option::is_none")]
        mcp_ok: Option<bool>,
    },
    Text {
        id: String,
        text: String,
    },
    Tool {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        output: Option<String>,
    },
    Done {
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        result: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cost_usd: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    /// A note for the person, sent by Burrowser itself at the start of a run (not by the agent).
    Notice {
        text: String,
    },
    /// The agent asks the person to allow a tool call (sent by Burrowser, not by the agent).
    Permission {
        id: String,
        tool: String,
        input: Value,
    },
    /// A permission request was answered. `reason` says why it was not allowed: "declined",
    /// "stopped", "closed" or "cancelled".
    PermissionAnswered {
        id: String,
        allowed: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// The browser finished a download the run started (sent by Burrowser, not by the agent).
    /// `path` is absolute.
    Download {
        path: String,
    },
}

/// Where Burrowser's MCP server is and how to authenticate to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpEndpoint {
    pub url: String,
    pub token: String,
}

impl McpEndpoint {
    pub fn local(port: u16, token: impl Into<String>) -> Self {
        Self { url: format!("http://127.0.0.1:{port}/mcp"), token: token.into() }
    }

    pub fn bearer(&self) -> String {
        format!("Bearer {}", self.token)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("{0} is not installed")]
    NotInstalled(&'static str),
    #[error("{0} cannot be connected automatically yet")]
    NotConnectable(&'static str),
    #[error("{path} is not valid {format}, so Burrowser left it unchanged: {detail}")]
    Unparseable { path: String, format: &'static str, detail: String },
    #[error("could not write {path}: {source}")]
    Write { path: String, source: std::io::Error },
    #[error("`{command}` failed: {detail}")]
    Command { command: String, detail: String },
    #[error("{path} changed after you reviewed it, so Burrowser did not touch it. Review the new preview and connect again.")]
    Changed { path: String },
    #[error("This preview is out of date. Review it again and connect.")]
    UnknownPlan,
    #[error("could not start {agent}: {detail}")]
    Spawn { agent: &'static str, detail: String },
}

#[cfg(test)]
mod event_tests {
    use super::ChatEvent;
    use serde_json::json;

    #[test]
    fn permission_events_go_to_the_ui_tagged_and_camel_cased() {
        let ask = ChatEvent::Permission { id: "t1".into(), tool: "Bash".into(), input: json!({ "command": "ls" }) };
        assert_eq!(serde_json::to_value(&ask).unwrap(), json!({ "type": "permission", "id": "t1", "tool": "Bash", "input": { "command": "ls" } }));
        let no = ChatEvent::PermissionAnswered { id: "t1".into(), allowed: false, reason: Some("stopped".into()) };
        assert_eq!(serde_json::to_value(&no).unwrap(), json!({ "type": "permission_answered", "id": "t1", "allowed": false, "reason": "stopped" }));
        let yes = ChatEvent::PermissionAnswered { id: "t1".into(), allowed: true, reason: None };
        assert_eq!(serde_json::to_value(&yes).unwrap(), json!({ "type": "permission_answered", "id": "t1", "allowed": true }));
    }
    #[test]
    fn a_download_goes_to_the_ui_with_its_path_as_is() {
        let path = "/Users/x/My Project \u{9879}/downloads/a b.pdf";
        let ev = ChatEvent::Download { path: path.into() };
        assert_eq!(serde_json::to_value(&ev).unwrap(), json!({ "type": "download", "path": path }));
    }
}
