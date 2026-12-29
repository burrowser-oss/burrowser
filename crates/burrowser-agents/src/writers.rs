//! Writes Burrowser's MCP entry into each agent's own config, the way that agent documents it.
//! Every change is planned first (exact file content or command line) so the person can
//! review it, then applied. Existing files are backed up next to themselves before writing.

use crate::detect::{resolve_config_path, HostEnv, Probe};
use crate::types::{mask_tokens, AgentError, AgentId, AgentInfo, ConnectPlan, ConnectStep, McpEndpoint};
use serde_json::{json, Value};
use std::path::Path;

/// Starts Burrowser as a stdio MCP server that passes everything on to the running app.
pub const BRIDGE_ARG: &str = "--mcp-bridge";

/// Runs external commands; faked in tests.
pub trait CommandRunner {
    /// Returns Err(detail) when the command could not run or exited non-zero.
    fn run(&self, argv: &[String]) -> Result<(), String>;
}

pub struct RealRunner;

impl CommandRunner for RealRunner {
    fn run(&self, argv: &[String]) -> Result<(), String> {
        let (bin, rest) = argv.split_first().ok_or("empty command")?;
        let out = std::process::Command::new(bin)
            .args(rest)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(())
        } else {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let out_s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            Err(if err.is_empty() { out_s } else { err })
        }
    }
}

/// `[mcp_servers.burrowser]` with `url` and a static header table: `http_headers` in Codex's
/// `config.toml`, `headers` in Grok Build's.
pub fn toml_entry(before: &str, headers_key: &str, ep: &McpEndpoint) -> Result<String, String> {
    use toml_edit::{value, DocumentMut, InlineTable, Item, Table};
    let mut doc: DocumentMut = before.parse().map_err(|e: toml_edit::TomlError| e.to_string())?;
    if doc.get("mcp_servers").is_none() {
        let mut t = Table::new();
        t.set_implicit(true);
        doc.insert("mcp_servers", Item::Table(t));
    }
    let servers = doc["mcp_servers"].as_table_mut().ok_or("mcp_servers is not a table")?;
    let mut entry = Table::new();
    entry.insert("url", value(ep.url.as_str()));
    let mut headers = InlineTable::new();
    headers.insert("Authorization", ep.bearer().into());
    entry.insert(headers_key, value(headers));
    servers.insert("burrowser", Item::Table(entry));
    let mut out = doc.to_string();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

/// Sets `<top>.burrowser = entry` in a JSON config, keeping every other key and their order.
pub fn json_entry(before: &str, top: &str, entry: Value) -> Result<String, String> {
    let mut root: Value = if before.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(before).map_err(|e| e.to_string())?
    };
    let obj = root.as_object_mut().ok_or("the top level is not an object")?;
    let servers = obj.entry(top).or_insert_with(|| json!({}));
    let servers = servers.as_object_mut().ok_or_else(|| format!("{top} is not an object"))?;
    servers.insert("burrowser".into(), entry);
    let mut out = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    out.push('\n');
    Ok(out)
}

/// Hermes `config.yaml`: `mcp_servers.burrowser` with `url` and `headers`. Text edit so the
/// person's comments and layout survive. A non-empty inline (flow) `mcp_servers` value is
/// refused rather than guessed at.
pub fn hermes_yaml(before: &str, ep: &McpEndpoint) -> Result<String, String> {
    use crate::detect::{yaml_child_line, yaml_uncomment};
    let q = |s: &str| serde_json::to_string(s).expect("string serializes");
    let block = |ind: usize| {
        let p = " ".repeat(ind);
        format!(
            "{p}burrowser:\n{p}{p}url: {}\n{p}{p}headers:\n{p}{p}{p}Authorization: {}\n",
            q(&ep.url),
            q(&ep.bearer())
        )
    };
    let mut lines: Vec<String> = before.lines().map(str::to_string).collect();
    // the top-level key, with whatever follows it on the same line
    let top = lines.iter().position(|l| !l.starts_with([' ', '\t']) && yaml_uncomment(l).starts_with("mcp_servers:"));
    if let Some(t) = top {
        let rest = yaml_uncomment(&lines[t])["mcp_servers:".len()..].trim().to_string();
        match rest.as_str() {
            "" => {}
            // an empty inline map or null becomes a block mapping
            "{}" | "null" | "~" => lines[t] = "mcp_servers:".into(),
            _ => {
                return Err(format!(
                    "mcp_servers is written on one line ({rest}). Burrowser only edits the block form, so it left the file alone."
                ))
            }
        }
    }
    // drop an existing entry and everything nested under it
    if let Some((at, indent)) = yaml_child_line(&lines.join("\n"), "mcp_servers", "burrowser") {
        let mut end = at + 1;
        while end < lines.len() {
            let l = &lines[end];
            let ind = l.len() - l.trim_start().len();
            if !l.trim().is_empty() && ind <= indent {
                break;
            }
            end += 1;
        }
        // keep blank lines that separate it from the next sibling
        while end > at + 1 && lines[end - 1].trim().is_empty() {
            end -= 1;
        }
        lines.drain(at..end);
    }
    let Some(top) = top else {
        let mut out = before.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("mcp_servers:\n");
        out.push_str(&block(2));
        return Ok(out);
    };
    // match the indent of existing children (default 2)
    let indent = lines[top + 1..]
        .iter()
        .take_while(|l| l.trim().is_empty() || l.starts_with([' ', '\t']) || l.trim_start().starts_with('#'))
        .find(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .map(|l| l.len() - l.trim_start().len())
        .filter(|&i| i > 0)
        .unwrap_or(2);
    let mut out = String::new();
    for (i, l) in lines.iter().enumerate() {
        out.push_str(l);
        out.push('\n');
        if i == top {
            out.push_str(&block(indent));
        }
    }
    Ok(out)
}

/// Quotes argv for display the way a POSIX shell would read it.
pub fn shell_display(argv: &[String]) -> String {
    argv.iter()
        .map(|a| {
            let safe = !a.is_empty()
                && a.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c));
            if safe {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Plans the change for one agent. `info` comes from detection (binary path, connection state).
pub fn plan(info: &AgentInfo, env: &HostEnv, probe: &dyn Probe, ep: &McpEndpoint) -> Result<ConnectPlan, AgentError> {
    let name = info.id.name();
    if !info.connectable {
        return Err(AgentError::NotConnectable(name));
    }
    if !info.installed {
        return Err(AgentError::NotInstalled(name));
    }
    let bin = info.bin.clone().unwrap_or_else(|| name.to_lowercase());
    // Show the bare command name; run the resolved path.
    let shown = |argv: &[String], label: &str| {
        let mut d = argv.to_vec();
        d[0] = label.to_string();
        shell_display(&d)
    };
    let cmd = |parts: &[&str]| -> Vec<String> {
        std::iter::once(bin.clone()).chain(parts.iter().map(|s| s.to_string())).collect()
    };
    let path = resolve_config_path(info.id, env, probe);
    let before = probe.read(&path).unwrap_or_default();
    let unparseable = |format: &'static str, detail: String| AgentError::Unparseable {
        path: path.display().to_string(),
        format,
        detail,
    };
    let file = |after: String| ConnectStep::File { path: path.display().to_string(), before: before.clone(), after };

    let steps = match info.id {
        AgentId::Claude => {
            let mut steps = vec![];
            if info.connected {
                // `claude mcp add` refuses an existing name, so the old entry goes first. If the
                // add then fails, the old entry is put back from ~/.claude.json.
                let old = serde_json::from_str::<Value>(&before)
                    .ok()
                    .and_then(|v| v["mcpServers"].get("burrowser").cloned())
                    .filter(|v| v.is_object());
                let undo = old.map(|o| cmd(&["mcp", "add-json", "--scope", "user", "burrowser", &o.to_string()]));
                let rm = cmd(&["mcp", "remove", "--scope", "user", "burrowser"]);
                steps.push(ConnectStep::Command { display: shown(&rm, "claude"), argv: rm, undo });
            }
            // The CLI is Claude Code's documented way to add a user-scope server; ~/.claude.json
            // is rewritten by Claude Code itself while it runs, so editing it here could be lost.
            let bearer = format!("Authorization: {}", ep.bearer());
            let add = cmd(&["mcp", "add", "--scope", "user", "--transport", "http", "burrowser", &ep.url, "--header", &bearer]);
            steps.push(ConnectStep::Command { display: shown(&add, "claude"), argv: add, undo: None });
            steps
        }
        AgentId::OpenClaw => {
            let cfg = json!({ "url": ep.url, "transport": "streamable-http", "headers": { "Authorization": ep.bearer() } });
            let set = cmd(&["mcp", "set", "burrowser", &cfg.to_string()]);
            // OpenClaw documents only its CLI for MCP servers.
            vec![ConnectStep::Command { display: shown(&set, "openclaw"), argv: set, undo: None }]
        }
        AgentId::Codex => vec![file(toml_entry(&before, "http_headers", ep).map_err(|e| unparseable("TOML", e))?)],
        AgentId::Grok => vec![file(toml_entry(&before, "headers", ep).map_err(|e| unparseable("TOML", e))?)],
        AgentId::Hermes => vec![file(hermes_yaml(&before, ep).map_err(|e| unparseable("YAML", e))?)],
        AgentId::OpenCode => {
            // OpenCode 1.x shape: `mcp.<name>` with `type: remote`. `oauth: false` stops it from
            // starting an OAuth flow when the token is refused. A file with comments (JSONC) is
            // refused like any unparseable file, so the person's comments are never dropped.
            let entry = json!({
                "type": "remote",
                "url": ep.url,
                "enabled": true,
                "oauth": false,
                "headers": { "Authorization": ep.bearer() }
            });
            vec![file(json_entry(&before, "mcp", entry).map_err(|e| unparseable("JSON", e))?)]
        }
        // the rest keep a JSON file with `mcpServers`
        id => {
            let headers = json!({ "Authorization": ep.bearer() });
            let entry = match id {
                AgentId::Gemini | AgentId::Qwen => json!({ "httpUrl": ep.url, "headers": headers }),
                AgentId::Copilot => json!({ "type": "http", "url": ep.url, "headers": headers, "tools": ["*"] }),
                AgentId::Windsurf => json!({ "serverUrl": ep.url, "headers": headers }),
                AgentId::Cline => json!({ "type": "streamableHttp", "url": ep.url, "headers": headers }),
                // Its config file can only start local programs, so it starts Burrowser as a bridge
                // to the running app. The bridge reads the token itself; none is written here.
                AgentId::ClaudeDesktop => {
                    let app = env.app.as_ref().ok_or(AgentError::NotConnectable(name))?;
                    json!({ "command": app.display().to_string(), "args": [BRIDGE_ARG] })
                }
                _ => json!({ "url": ep.url, "headers": headers }),
            };
            vec![file(json_entry(&before, "mcpServers", entry).map_err(|e| unparseable("JSON", e))?)]
        }
    };
    Ok(ConnectPlan::new(info.id, steps, ep.token.clone()))
}

/// Applies exactly the plan the person reviewed. Every file must still hold the content shown
/// as `before`; otherwise nothing is touched. Files are backed up (write-once) and replaced
/// atomically; commands run in order. If a step fails, the steps already done are undone.
pub fn apply(plan: &ConnectPlan, runner: &dyn CommandRunner) -> Result<(), AgentError> {
    for step in &plan.steps {
        if let ConnectStep::File { path, before, .. } = step {
            let now = match std::fs::read_to_string(path) {
                Ok(s) => s,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(source) => return Err(AgentError::Write { path: path.clone(), source }),
            };
            if &now != before {
                return Err(AgentError::Changed { path: path.clone() });
            }
        }
    }
    let mut done: Vec<&ConnectStep> = vec![];
    for step in &plan.steps {
        let res = match step {
            ConnectStep::File { path, before, after } => write_with_backup(Path::new(path), before, after),
            ConnectStep::Command { argv, display, .. } => runner.run(argv).map_err(|detail| AgentError::Command {
                // never echo a secret back: not from the command line, not from the CLI's own output
                command: mask_tokens(display, &plan.secret),
                detail: mask_tokens(&detail, &plan.secret),
            }),
        };
        if let Err(e) = res {
            rollback(&done, runner);
            return Err(e);
        }
        done.push(step);
    }
    Ok(())
}

fn rollback(done: &[&ConnectStep], runner: &dyn CommandRunner) {
    for step in done.iter().rev() {
        match step {
            ConnectStep::File { path, before, .. } => {
                let p = Path::new(path);
                let _ = if before.is_empty() { std::fs::remove_file(p) } else { write_atomic(p, before) };
            }
            ConnectStep::Command { undo: Some(u), .. } => {
                let _ = runner.run(u);
            }
            ConnectStep::Command { .. } => {}
        }
    }
}

fn write_with_backup(path: &Path, before: &str, content: &str) -> Result<(), AgentError> {
    let werr = |source| AgentError::Write { path: path.display().to_string(), source };
    if path.exists() {
        backup(path, before).map_err(werr)?;
    }
    write_atomic(path, content).map_err(werr)
}

/// `<file>.burrowser-backup-<unix seconds>`, created new; an existing backup is never replaced.
fn backup(path: &Path, content: &str) -> std::io::Result<std::path::PathBuf> {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    for n in 0..1000 {
        let mut name = path.as_os_str().to_owned();
        name.push(if n == 0 { format!(".burrowser-backup-{secs}") } else { format!(".burrowser-backup-{secs}-{n}") });
        let b = std::path::PathBuf::from(name);
        match create_private(&b) {
            Ok(mut f) => {
                use std::io::Write;
                f.write_all(content.as_bytes())?;
                f.sync_all()?;
                return Ok(b);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "too many backups"))
}

fn create_private(p: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(p)
}

/// Writes through a temp file in the same folder, fsyncs it and renames it over the target,
/// so a crash leaves either the old or the new file. New files are 0600; an existing file
/// keeps its permissions.
pub fn write_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    use std::io::Write;
    // A symlinked config (dotfiles repos) is written through to its target; the link stays.
    let resolved;
    let path = match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            resolved = std::fs::canonicalize(path).or_else(|_| {
                // dangling link: write where it points
                let t = std::fs::read_link(path)?;
                Ok::<_, std::io::Error>(if t.is_absolute() { t } else { path.parent().unwrap_or(Path::new(".")).join(t) })
            })?;
            resolved.as_path()
        }
        _ => path,
    };
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let keep = std::fs::metadata(path).ok().map(|m| m.permissions());
    let base = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let tmp = dir.join(format!(".{base}.burrowser-tmp-{}-{nanos}", std::process::id()));
    let res = (|| {
        let mut f = create_private(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
        if let Some(p) = keep {
            std::fs::set_permissions(&tmp, p)?;
        }
        std::fs::rename(&tmp, path)?;
        #[cfg(unix)]
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::{detect, fake::*};
    use std::cell::RefCell;

    fn ep() -> McpEndpoint {
        McpEndpoint::local(47800, "t0k")
    }

    #[test]
    fn codex_adds_a_section_to_an_empty_file() {
        let out = toml_entry("", "http_headers", &ep()).unwrap();
        assert_eq!(
            out,
            "[mcp_servers.burrowser]\nurl = \"http://127.0.0.1:47800/mcp\"\nhttp_headers = { Authorization = \"Bearer t0k\" }\n"
        );
    }

    #[test]
    fn codex_keeps_other_settings_and_replaces_an_old_entry() {
        let before = "# my settings\nmodel = \"o4\"\n\n[mcp_servers.burrowser]\nurl = \"http://old\"\nbearer_token_env_var = \"X\"\n\n[mcp_servers.other]\ncommand = \"x\"\n";
        let out = toml_entry(before, "http_headers", &ep()).unwrap();
        assert!(out.starts_with("# my settings\nmodel = \"o4\"\n"));
        assert!(out.contains("[mcp_servers.other]\ncommand = \"x\"\n"));
        assert!(!out.contains("http://old"));
        assert!(!out.contains("bearer_token_env_var"));
        let doc: toml_edit::DocumentMut = out.parse().unwrap();
        assert_eq!(doc["mcp_servers"]["burrowser"]["url"].as_str(), Some("http://127.0.0.1:47800/mcp"));
        assert_eq!(doc["mcp_servers"]["burrowser"]["http_headers"]["Authorization"].as_str(), Some("Bearer t0k"));
    }

    #[test]
    fn codex_refuses_broken_toml() {
        assert!(toml_entry("[[[nope", "http_headers", &ep()).is_err());
    }

    #[test]
    fn json_entry_creates_the_file_content() {
        let out = json_entry("", "mcpServers", json!({ "url": "u" })).unwrap();
        assert_eq!(out, "{\n  \"mcpServers\": {\n    \"burrowser\": {\n      \"url\": \"u\"\n    }\n  }\n}\n");
    }

    #[test]
    fn json_entry_keeps_other_keys_in_order() {
        let before = r#"{"theme":"dark","mcpServers":{"a":{"url":"x"},"burrowser":{"old":true}},"z":1}"#;
        let out = json_entry(before, "mcpServers", json!({ "httpUrl": "u" })).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["theme", "mcpServers", "z"]);
        assert_eq!(v["mcpServers"]["a"]["url"], "x");
        assert_eq!(v["mcpServers"]["burrowser"], json!({ "httpUrl": "u" }));
    }

    #[test]
    fn json_entry_refuses_invalid_json_and_non_objects() {
        assert!(json_entry("{nope", "mcpServers", json!({})).is_err());
        assert!(json_entry("[]", "mcpServers", json!({})).is_err());
        assert!(json_entry(r#"{"mcpServers":3}"#, "mcpServers", json!({})).is_err());
    }

    #[test]
    fn hermes_appends_a_section_when_missing() {
        let out = hermes_yaml("model: hermes-4\n", &ep()).unwrap();
        assert_eq!(
            out,
            "model: hermes-4\nmcp_servers:\n  burrowser:\n    url: \"http://127.0.0.1:47800/mcp\"\n    headers:\n      Authorization: \"Bearer t0k\"\n"
        );
        assert_eq!(
            hermes_yaml("", &ep()).unwrap(),
            "mcp_servers:\n  burrowser:\n    url: \"http://127.0.0.1:47800/mcp\"\n    headers:\n      Authorization: \"Bearer t0k\"\n"
        );
    }

    #[test]
    fn hermes_replaces_an_old_entry_and_keeps_siblings_and_comments() {
        let before = "# keep me\nmcp_servers:\n    github:\n        command: gh\n    burrowser:\n        url: http://old\n        headers:\n            Authorization: old\n\n    fs:\n        command: fs\nmodel: x\n";
        let out = hermes_yaml(before, &ep()).unwrap();
        assert_eq!(
            out,
            "# keep me\nmcp_servers:\n    burrowser:\n        url: \"http://127.0.0.1:47800/mcp\"\n        headers:\n            Authorization: \"Bearer t0k\"\n    github:\n        command: gh\n\n    fs:\n        command: fs\nmodel: x\n"
        );
    }

    #[test]
    fn hermes_handles_an_inline_empty_map() {
        let out = hermes_yaml("mcp_servers: {}\nmodel: x\n", &ep()).unwrap();
        assert!(out.starts_with("mcp_servers:\n  burrowser:\n"));
        assert!(out.ends_with("model: x\n"));
    }

    #[test]
    fn hermes_accepts_a_commented_header_and_replaces_a_commented_entry() {
        let before = "mcp_servers:  # my servers\n  burrowser:   # old\n    url: http://old\n  gh:\n    command: gh\n";
        let out = hermes_yaml(before, &ep()).unwrap();
        assert_eq!(
            out,
            "mcp_servers:  # my servers\n  burrowser:\n    url: \"http://127.0.0.1:47800/mcp\"\n    headers:\n      Authorization: \"Bearer t0k\"\n  gh:\n    command: gh\n"
        );
        assert!(!out.contains("http://old"));
    }

    #[test]
    fn hermes_refuses_a_non_empty_flow_map() {
        assert!(hermes_yaml("mcp_servers: {gh: {command: gh}}\n", &ep()).is_err());
        assert!(hermes_yaml("mcp_servers: [a]\n", &ep()).is_err());
        let fs = installed_env().file("/Users/me/.hermes/config.yaml", "mcp_servers: {gh: {command: gh}}\n");
        assert!(matches!(plan_for(&fs, AgentId::Hermes), Err(AgentError::Unparseable { format: "YAML", .. })));
    }

    #[test]
    fn shell_display_quotes_what_needs_quoting() {
        let argv: Vec<String> = ["claude", "mcp", "add", "--header", "Authorization: Bearer t0k", "it's"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(shell_display(&argv), r#"claude mcp add --header 'Authorization: Bearer t0k' 'it'\''s'"#);
    }

    fn installed_env() -> FakeFs {
        FakeFs::default()
            .file("/Users/me/.local/bin/claude", "")
            .file("/usr/bin/codex", "")
            .file("/usr/bin/gemini", "")
            .file("/usr/bin/openclaw", "")
            .file("/usr/bin/hermes", "")
            .dir("/Applications/Cursor.app")
            .dir("/Applications/Claude.app")
    }

    fn plan_for(fs: &FakeFs, id: AgentId) -> Result<ConnectPlan, AgentError> {
        let env = mac_env();
        let info = detect(&env, fs).into_iter().find(|a| a.id == id).unwrap();
        plan(&info, &env, fs, &ep())
    }

    #[cfg(unix)]
    #[test]
    fn claude_plan_is_the_documented_command_in_user_scope() {
        let p = plan_for(&installed_env(), AgentId::Claude).unwrap();
        assert_eq!(p.secret, "t0k");
        assert_eq!(p.steps.len(), 1);
        let ConnectStep::Command { argv, display, .. } = &p.steps[0] else { panic!() };
        assert_eq!(
            argv,
            &[
                "/Users/me/.local/bin/claude",
                "mcp",
                "add",
                "--scope",
                "user",
                "--transport",
                "http",
                "burrowser",
                "http://127.0.0.1:47800/mcp",
                "--header",
                "Authorization: Bearer t0k"
            ]
        );
        assert_eq!(display, "claude mcp add --scope user --transport http burrowser http://127.0.0.1:47800/mcp --header 'Authorization: Bearer t0k'");
    }

    #[test]
    fn claude_plan_removes_an_existing_entry_first() {
        let fs = installed_env().file("/Users/me/.claude.json", r#"{"mcpServers":{"burrowser":{}}}"#);
        let p = plan_for(&fs, AgentId::Claude).unwrap();
        assert_eq!(p.steps.len(), 2);
        let ConnectStep::Command { display, .. } = &p.steps[0] else { panic!() };
        assert_eq!(display, "claude mcp remove --scope user burrowser");
    }

    #[cfg(unix)]
    #[test]
    fn file_plans_show_before_and_after() {
        let fs = installed_env().file("/Users/me/.gemini/settings.json", "{\"theme\":\"x\"}");
        let p = plan_for(&fs, AgentId::Gemini).unwrap();
        let ConnectStep::File { path, before, after } = &p.steps[0] else { panic!() };
        assert_eq!(path, "/Users/me/.gemini/settings.json");
        assert_eq!(before, "{\"theme\":\"x\"}");
        let v: Value = serde_json::from_str(after).unwrap();
        assert_eq!(v["mcpServers"]["burrowser"], json!({ "httpUrl": "http://127.0.0.1:47800/mcp", "headers": { "Authorization": "Bearer t0k" } }));

        let p = plan_for(&installed_env(), AgentId::Cursor).unwrap();
        let ConnectStep::File { path, before, after } = &p.steps[0] else { panic!() };
        assert_eq!(path, "/Users/me/.cursor/mcp.json");
        assert_eq!(before, "");
        let v: Value = serde_json::from_str(after).unwrap();
        assert_eq!(v["mcpServers"]["burrowser"]["url"], "http://127.0.0.1:47800/mcp");

        let p = plan_for(&installed_env(), AgentId::Codex).unwrap();
        assert!(matches!(&p.steps[0], ConnectStep::File { path, .. } if path == "/Users/me/.codex/config.toml"));
        let p = plan_for(&installed_env(), AgentId::Hermes).unwrap();
        assert!(matches!(&p.steps[0], ConnectStep::File { path, .. } if path == "/Users/me/.hermes/config.yaml"));
    }

    #[cfg(unix)]
    #[test]
    fn opencode_plan_adds_a_remote_server_and_refuses_comments() {
        let fs = installed_env().file("/usr/bin/opencode", "").file("/Users/me/.config/opencode/opencode.json", "{\"theme\":\"x\"}");
        let p = plan_for(&fs, AgentId::OpenCode).unwrap();
        let ConnectStep::File { path, after, .. } = &p.steps[0] else { panic!() };
        assert_eq!(path, "/Users/me/.config/opencode/opencode.json");
        let v: Value = serde_json::from_str(after).unwrap();
        assert_eq!(v["theme"], "x");
        assert_eq!(
            v["mcp"]["burrowser"],
            json!({ "type": "remote", "url": "http://127.0.0.1:47800/mcp", "enabled": true, "oauth": false, "headers": { "Authorization": "Bearer t0k" } })
        );
        // a jsonc file is the one OpenCode reads; with comments it is left alone
        let fs = installed_env().file("/usr/bin/opencode", "").file("/Users/me/.config/opencode/opencode.jsonc", "{\n // mine\n}\n");
        assert!(matches!(plan_for(&fs, AgentId::OpenCode), Err(AgentError::Unparseable { path, .. }) if path.ends_with("opencode.jsonc")));
        let fs = installed_env().file("/usr/bin/opencode", "").file("/Users/me/.config/opencode/opencode.jsonc", "{\"model\":\"a/b\"}");
        let ConnectStep::File { path, .. } = &plan_for(&fs, AgentId::OpenCode).unwrap().steps[0] else { panic!() };
        assert!(path.ends_with("opencode.jsonc"));
    }

    #[cfg(unix)]
    #[test]
    fn openclaw_plan_uses_its_cli_with_streamable_http() {
        let p = plan_for(&installed_env(), AgentId::OpenClaw).unwrap();
        let ConnectStep::Command { argv, .. } = &p.steps[0] else { panic!() };
        assert_eq!(&argv[..4], ["/usr/bin/openclaw", "mcp", "set", "burrowser"]);
        let v: Value = serde_json::from_str(&argv[4]).unwrap();
        assert_eq!(v, json!({ "url": "http://127.0.0.1:47800/mcp", "transport": "streamable-http", "headers": { "Authorization": "Bearer t0k" } }));
    }

    #[test]
    fn refuses_agents_that_are_missing_or_not_connectable() {
        assert!(matches!(plan_for(&FakeFs::default(), AgentId::Codex), Err(AgentError::NotInstalled(_))));
    }

    #[cfg(unix)]
    fn file_entry(fs: &FakeFs, id: AgentId, at: &str) -> Value {
        let p = plan_for(fs, id).unwrap();
        let ConnectStep::File { path, after, .. } = &p.steps[0] else { panic!() };
        assert_eq!(path, at);
        serde_json::from_str::<Value>(after).unwrap()["mcpServers"]["burrowser"].clone()
    }

    #[cfg(unix)]
    #[test]
    fn claude_desktop_starts_burrowser_as_its_bridge_and_gets_no_token() {
        let at = "/Users/me/Library/Application Support/Claude/claude_desktop_config.json";
        let entry = file_entry(&installed_env(), AgentId::ClaudeDesktop, at);
        assert_eq!(entry, json!({ "command": "/Applications/Burrowser.app/Contents/MacOS/burrowser", "args": ["--mcp-bridge"] }));
        // where Burrowser runs from is unknown: nothing useful can be written
        let mut env = mac_env();
        let info = detect(&env, &installed_env()).into_iter().find(|a| a.id == AgentId::ClaudeDesktop).unwrap();
        env.app = None;
        assert!(matches!(plan(&info, &env, &installed_env(), &ep()), Err(AgentError::NotConnectable(_))));
    }

    #[cfg(unix)]
    #[test]
    fn the_newer_agents_get_the_entry_their_own_docs_describe() {
        let fs = FakeFs::default()
            .file("/usr/bin/copilot", "")
            .file("/usr/bin/qwen", "")
            .file("/usr/bin/cline", "")
            .file("/usr/bin/grok", "")
            .dir("/Applications/Windsurf.app")
            .dir("/Applications/Kiro.app");
        let (url, headers) = ("http://127.0.0.1:47800/mcp", json!({ "Authorization": "Bearer t0k" }));
        assert_eq!(
            file_entry(&fs, AgentId::Copilot, "/Users/me/.copilot/mcp-config.json"),
            json!({ "type": "http", "url": url, "headers": headers, "tools": ["*"] })
        );
        assert_eq!(file_entry(&fs, AgentId::Qwen, "/Users/me/.qwen/settings.json"), json!({ "httpUrl": url, "headers": headers }));
        assert_eq!(file_entry(&fs, AgentId::Windsurf, "/Users/me/.config/devin/mcp_config.json"), json!({ "serverUrl": url, "headers": headers }));
        assert_eq!(
            file_entry(&fs, AgentId::Cline, "/Users/me/.cline/data/settings/cline_mcp_settings.json"),
            json!({ "type": "streamableHttp", "url": url, "headers": headers })
        );
        assert_eq!(file_entry(&fs, AgentId::Kiro, "/Users/me/.kiro/settings/mcp.json"), json!({ "url": url, "headers": headers }));
        let p = plan_for(&fs, AgentId::Grok).unwrap();
        let ConnectStep::File { path, after, .. } = &p.steps[0] else { panic!() };
        assert_eq!(path, "/Users/me/.grok/config.toml");
        assert_eq!(after, "[mcp_servers.burrowser]\nurl = \"http://127.0.0.1:47800/mcp\"\nheaders = { Authorization = \"Bearer t0k\" }\n");
    }

    #[test]
    fn broken_config_files_are_left_alone() {
        let fs = installed_env().file("/Users/me/.gemini/settings.json", "{ broken");
        assert!(matches!(plan_for(&fs, AgentId::Gemini), Err(AgentError::Unparseable { .. })));
    }

    struct Recorder(RefCell<Vec<Vec<String>>>, Option<String>);
    impl CommandRunner for Recorder {
        fn run(&self, argv: &[String]) -> Result<(), String> {
            self.0.borrow_mut().push(argv.to_vec());
            match &self.1 {
                Some(e) => Err(e.clone()),
                None => Ok(()),
            }
        }
    }

    fn backups(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".burrowser-backup-"))
            .collect();
        v.sort();
        v
    }

    fn file_plan(path: &Path, before: &str, after: &str) -> ConnectPlan {
        ConnectPlan::new(
            AgentId::Gemini,
            vec![ConnectStep::File { path: path.display().to_string(), before: before.into(), after: after.into() }],
            "t".into(),
        )
    }

    #[test]
    fn apply_writes_files_with_a_backup_and_runs_commands() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sub/settings.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "old").unwrap();
        let plan = ConnectPlan::new(
            AgentId::Gemini,
            vec![
                ConnectStep::File { path: file.display().to_string(), before: "old".into(), after: "new".into() },
                ConnectStep::Command { argv: vec!["x".into(), "y".into()], display: "x y".into(), undo: None },
            ],
            "t".into(),
        );
        let rec = Recorder(RefCell::new(vec![]), None);
        apply(&plan, &rec).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        let b = backups(file.parent().unwrap());
        assert_eq!(b.len(), 1);
        assert_eq!(std::fs::read_to_string(file.parent().unwrap().join(&b[0])).unwrap(), "old");
        assert_eq!(rec.0.borrow().as_slice(), [vec!["x".to_string(), "y".to_string()]]);
        // no temp files left behind
        assert_eq!(std::fs::read_dir(file.parent().unwrap()).unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn new_files_are_private_and_existing_files_keep_their_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let fresh = dir.path().join("new/dir/mcp.json");
        apply(&file_plan(&fresh, "", "{}"), &Recorder(RefCell::new(vec![]), None)).unwrap();
        assert_eq!(std::fs::read_to_string(&fresh).unwrap(), "{}");
        assert_eq!(std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777, 0o600);

        let shared = dir.path().join("shared.json");
        std::fs::write(&shared, "a").unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o644)).unwrap();
        apply(&file_plan(&shared, "a", "b"), &Recorder(RefCell::new(vec![]), None)).unwrap();
        assert_eq!(std::fs::metadata(&shared).unwrap().permissions().mode() & 0o777, 0o644);
        let b = backups(dir.path());
        assert_eq!(std::fs::metadata(dir.path().join(&b[0])).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn backups_are_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("c.toml");
        std::fs::write(&f, "one").unwrap();
        apply(&file_plan(&f, "one", "two"), &Recorder(RefCell::new(vec![]), None)).unwrap();
        apply(&file_plan(&f, "two", "three"), &Recorder(RefCell::new(vec![]), None)).unwrap();
        let b = backups(dir.path());
        assert_eq!(b.len(), 2);
        let contents: Vec<String> = b.iter().map(|n| std::fs::read_to_string(dir.path().join(n)).unwrap()).collect();
        assert!(contents.contains(&"one".to_string()) && contents.contains(&"two".to_string()));
    }

    #[test]
    fn a_file_that_changed_after_review_is_refused_and_nothing_runs() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("c.json");
        std::fs::write(&f, "edited meanwhile").unwrap();
        let mut plan = file_plan(&f, "as reviewed", "new");
        plan.steps.push(ConnectStep::Command { argv: vec!["x".into()], display: "x".into(), undo: None });
        let rec = Recorder(RefCell::new(vec![]), None);
        let err = apply(&plan, &rec).unwrap_err();
        assert!(matches!(err, AgentError::Changed { .. }));
        assert!(err.to_string().contains("changed after you reviewed it"));
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "edited meanwhile");
        assert!(rec.0.borrow().is_empty());
        assert!(backups(dir.path()).is_empty());
    }

    #[test]
    fn plan_ids_follow_the_content_and_masking_hides_tokens() {
        let a = ConnectPlan::new(AgentId::Cursor, vec![ConnectStep::File { path: "p".into(), before: "".into(), after: "Bearer t0k".into() }], "t0k".into());
        let b = ConnectPlan::new(AgentId::Cursor, vec![ConnectStep::File { path: "p".into(), before: "x".into(), after: "Bearer t0k".into() }], "t0k".into());
        assert_ne!(a.id, b.id);
        assert_eq!(a.id, ConnectPlan::new(a.agent_id, a.steps.clone(), "t0k".into()).id);

        let secret = "0123456789abcdef0123456789abcdef";
        let old = "ffffffffffffffffffffffffffff9999";
        let p = ConnectPlan::new(
            AgentId::Claude,
            vec![
                ConnectStep::File { path: "p".into(), before: format!("Authorization = \"Bearer {old}\""), after: format!("Bearer {secret}") },
                ConnectStep::Command { argv: vec!["claude".into(), secret.into()], display: format!("claude --header 'Authorization: Bearer {secret}'"), undo: Some(vec![old.into()]) },
            ],
            secret.into(),
        );
        let m = p.masked();
        let json = serde_json::to_string(&m).unwrap();
        assert!(!json.contains(secret) && !json.contains(old), "{json}");
        assert!(json.contains("cdef") && json.contains("9999"));
        assert_eq!(m.id, p.id);
        assert!(m.secret.is_empty());
    }

    #[test]
    fn claude_reconnect_puts_the_old_entry_back_when_add_fails() {
        let fs = installed_env().file("/Users/me/.claude.json", r#"{"mcpServers":{"burrowser":{"type":"http","url":"http://old"}}}"#);
        let p = plan_for(&fs, AgentId::Claude).unwrap();
        let ConnectStep::Command { undo: Some(undo), .. } = &p.steps[0] else { panic!("remove has an undo") };
        assert_eq!(&undo[1..6], ["mcp", "add-json", "--scope", "user", "burrowser"]);
        assert_eq!(serde_json::from_str::<Value>(&undo[6]).unwrap()["url"], "http://old");

        struct FailAdd(RefCell<Vec<Vec<String>>>);
        impl CommandRunner for FailAdd {
            fn run(&self, argv: &[String]) -> Result<(), String> {
                self.0.borrow_mut().push(argv.to_vec());
                if argv[2] == "add" { Err("network".into()) } else { Ok(()) }
            }
        }
        let r = FailAdd(RefCell::new(vec![]));
        assert!(apply(&p, &r).is_err());
        let ran: Vec<String> = r.0.borrow().iter().map(|a| a[2].clone()).collect();
        assert_eq!(ran, ["remove", "add", "add-json"]);
    }

    #[test]
    fn a_failing_openclaw_command_never_shows_the_token() {
        let secret = "0123456789abcdef0123456789abcdef";
        let ep = McpEndpoint::local(47800, secret);
        let env = mac_env();
        let fs = installed_env();
        let info = detect(&env, &fs).into_iter().find(|a| a.id == AgentId::OpenClaw).unwrap();
        let p = plan(&info, &env, &fs, &ep).unwrap();
        // the CLI echoes its arguments back in its error output
        let ConnectStep::Command { argv, .. } = &p.steps[0] else { panic!() };
        let echoed = format!("invalid config: {}", argv[4]);
        let err = apply(&p, &Recorder(RefCell::new(vec![]), Some(echoed))).unwrap_err();
        let text = err.to_string();
        assert!(!text.contains(secret), "{text}");
        assert!(text.contains("openclaw mcp set burrowser"));
        assert!(text.contains("cdef"));
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_configs_are_written_through_and_stay_links() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("dotfiles/mcp.json");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, "old").unwrap();
        let link = dir.path().join("mcp.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        apply(&file_plan(&link, "old", "new"), &Recorder(RefCell::new(vec![]), None)).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_symlink_is_written_where_it_points() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("dotfiles")).unwrap();
        let link = dir.path().join("mcp.json");
        // relative target that does not exist yet
        std::os::unix::fs::symlink("dotfiles/mcp.json", &link).unwrap();
        apply(&file_plan(&link, "", "{}"), &Recorder(RefCell::new(vec![]), None)).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(dir.path().join("dotfiles/mcp.json")).unwrap(), "{}");
    }

    #[test]
    fn apply_reports_a_failed_command() {
        let plan = ConnectPlan::new(
            AgentId::Claude,
            vec![ConnectStep::Command { argv: vec!["claude".into()], display: "claude mcp add".into(), undo: None }],
            "0123456789abcdef".into(),
        );
        let rec = Recorder(RefCell::new(vec![]), Some("already exists".into()));
        let err = apply(&plan, &rec).unwrap_err();
        assert_eq!(err.to_string(), "`claude mcp add` failed: already exists");
    }
}
