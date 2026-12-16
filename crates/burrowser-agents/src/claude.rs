//! Claude Code adapter pieces: the headless command line and the stream-json parser.
//!
//! `claude -p --output-format stream-json --verbose` prints one JSON object per line:
//! `system/init` (session id, model, MCP server status), `assistant` messages with text and
//! `tool_use` blocks, `user` messages with `tool_result` blocks, and a final `result`.

use crate::types::ChatEvent;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// What Claude Code says when `--resume` names a session it cannot find (2.x, measured).
pub const MISSING_SESSION: &str = "No conversation found with session ID";

/// Name of Burrowser's server inside the injected MCP config; tools show up as `mcp__burrowser__*`.
pub const SERVER: &str = "burrowser";

/// Options for one headless run.
pub struct ClaudeRun<'a> {
    /// Identities the agent may use (display names).
    pub identities: &'a [String],
    /// Path of a private (0600) MCP config file; the token never goes on the command line.
    pub mcp_config: &'a std::path::Path,
    pub resume: Option<&'a str>,
    /// English name of the language the person reads; None for English.
    pub person_language: Option<&'a str>,
    /// Set when the run works inside a project folder (sandboxed, with file tools).
    pub project: Option<ClaudeProject<'a>>,
}

/// Project-mode options.
pub struct ClaudeProject<'a> {
    /// The project folder (the run's working directory).
    pub path: &'a Path,
    /// Folders and files the agent must not read at all (Burrowser's data, the person's private places).
    pub deny_read: &'a [PathBuf],
    /// Burrowser's data dir: also closed to Edit and Write (it holds the MCP token).
    pub data_dir: &'a Path,
}

/// JSON-quoted names joined by ", ": `"Shop", "Work"`.
fn quoted(names: &[String]) -> String {
    names.iter().map(|n| serde_json::to_string(n).expect("string serializes")).collect::<Vec<_>>().join(", ")
}

/// Which identities the agent may use and how to pick one. Every adapter's instructions start
/// with this; Burrowser refuses the other identities whatever the agent tries.
pub fn identity_rules(identities: &[String]) -> String {
    match identities {
        [one] => {
            let name = quoted(std::slice::from_ref(one));
            format!(
                "Use the Burrowser profile {name}: call open_profile with profile {name} before browsing, \
reuse the sessionId it returns, and call close_profile when you are finished."
            )
        }
        many => format!(
            "You may use these Burrowser profiles, and only these: {}. Each is a separate browser with its own sign-ins. \
For each part of the task pick the profile that fits it (for example the one already signed in to the site, or the one \
the person named; call list_profiles to see them again), call open_profile with that profile before browsing, \
reuse the sessionId it returns, and call close_profile on each one when you are finished with it.",
            quoted(many)
        ),
    }
}

/// The instructions appended to Claude Code's system prompt for a Burrowser run.
pub fn system_prompt(identities: &[String], person_language: Option<&str>) -> String {
    let mut s = format!(
        "You are working through Burrowser, a real browser that keeps the person's sign-ins. {} \
The browser window stays hidden. When a page needs the person (a sign-in you have no credentials for, \
an unusual check), call request_human with a short reason and wait. \
Never confirm a payment, purchase or public post yourself: ask the person with request_human.",
        identity_rules(identities)
    );
    if let Some(l) = person_language {
        s.push(' ');
        s.push_str(&language_rule(l));
    }
    s
}

/// The sentence that tells the agent which language the person reads.
pub fn language_rule(language: &str) -> String {
    format!("The person reads {language}. Write anything meant for them, including your final summary, in {language}.")
}

/// Extra instructions for a run inside a project folder.
pub fn project_system_prompt(identities: &[String], person_language: Option<&str>) -> String {
    let (base, language) = (system_prompt(identities, None), person_language.map(language_rule));
    let mut s = format!(
        "{} Your working directory is the person's project folder. Read AGENTS.md or CLAUDE.md there first if it exists. \
For anything in a browser use only Burrowser's tools; never start a browser yourself or use any other browser tool. \
Files the browser downloads are saved in the downloads/ folder of the project.",
        base
    );
    if let Some(l) = language {
        s.push(' ');
        s.push_str(&l);
    }
    s
}

/// The `--settings` JSON for a project run: system sandbox with open network, no reading of the
/// private folders (the sandbox rule covers shell commands, the `Read` deny rule covers the Read
/// tool), and no auto memory in the person's own Claude folder. The project's own agent config
/// (`.mcp.json`, `.claude/`) is loaded on the next run and could start unsandboxed servers or widen
/// the rules, so the agent changing it goes to the person (`ask`) and shell commands cannot write it;
/// Burrowser's data dir is not writable from the shell either (a project may contain it).
///
/// Windows has no such sandbox, and Claude Code refuses to start when one is required there. Every
/// shell command goes to the person instead; the `Read`, `Edit` and `Write` rules are the same.
pub fn project_settings(project: &Path, deny_read: &[PathBuf], data_dir: &Path) -> String {
    // A denied folder that holds the project (a project in ~/Documents) would lock the agent out
    // of its own files, so it is dropped; everything else in the list still applies.
    let denied: Vec<&PathBuf> = deny_read.iter().filter(|p| usable(p) && !project.starts_with(p)).collect();
    let dirs: Vec<String> = denied.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    // `path/**` covers a folder's contents, the bare path covers a single file such as ~/.netrc
    let mut rules: Vec<String> = denied.iter().flat_map(|p| [rule("Read", p), exact("Read", p)]).collect();
    if usable(data_dir) {
        rules.push(rule("Edit", data_dir));
        rules.push(rule("Write", data_dir));
    }
    let mut ask = vec![];
    let mut deny_write = vec![];
    if usable(project) {
        let root = rule_path(&project.to_string_lossy(), cfg!(windows));
        for tool in ["Edit", "Write"] {
            ask.push(format!("{tool}(//{root}/.mcp.json)"));
        }
        for tool in ["Edit", "Write"] {
            ask.push(format!("{tool}(//{root}/.claude/**)"));
        }
        deny_write.extend([project.join(".mcp.json"), project.join(".claude")].map(|p| p.to_string_lossy().into_owned()));
    }
    if usable(data_dir) {
        deny_write.push(data_dir.to_string_lossy().into_owned());
    }
    if cfg!(windows) {
        ask.extend(["Bash", "PowerShell"].map(String::from));
    }
    let mut settings = json!({
        "permissions": { "deny": rules, "ask": ask },
        "autoMemoryEnabled": false
    });
    if !cfg!(windows) {
        settings["sandbox"] = json!({
            "enabled": true,
            "failIfUnavailable": true,
            "autoAllowBashIfSandboxed": true,
            "network": { "allowedDomains": ["*"] },
            "filesystem": { "denyRead": dirs, "denyWrite": deny_write }
        });
    }
    settings.to_string()
}

/// Only absolute, non-root paths may become deny entries: a relative path would mean something
/// else in the project folder, and `/` would be a rule for the whole disk.
fn usable(p: &Path) -> bool {
    p.is_absolute() && p.components().count() > 1
}

/// A path as permission rules write it after the leading "//". Claude Code matches Windows paths in
/// POSIX form: `C:\Users\me` is `/c/Users/me`, and a rule with backslashes or `C:` matches nothing.
fn rule_path(p: &str, windows: bool) -> String {
    if !windows {
        return p.trim_matches('/').to_string();
    }
    let p = p.strip_prefix(r"\\?\").unwrap_or(p).replace('\\', "/");
    match p.split_once(':') {
        Some((drive, rest)) if drive.len() == 1 => format!("{}/{}", drive.to_ascii_lowercase(), rest.trim_matches('/')),
        _ => p.trim_matches('/').to_string(),
    }
}

/// `Tool(//abs/path/**)`: a rule path starting with "//" is an absolute path.
fn rule(tool: &str, p: &Path) -> String {
    format!("{tool}(//{}/**)", rule_path(&p.to_string_lossy(), cfg!(windows)))
}

/// `Tool(//abs/path)`: the path itself, for a single file.
fn exact(tool: &str, p: &Path) -> String {
    format!("{tool}(//{})", rule_path(&p.to_string_lossy(), cfg!(windows)))
}

/// Arguments after the `claude` executable. The prompt itself goes to stdin so it can never
/// be mistaken for a flag and is not swallowed by variadic options like `--allowedTools`.
///
/// Containment (checked against `claude --help`, 2.1.x):
/// - `--setting-sources ""` loads no user, project or local settings, so a person's
///   `bypassPermissions` default or broad `Bash(*)` allow rules do not apply to this run;
/// - `--tools ""` turns off every built-in tool (shell, file edits, web fetch);
/// - `--strict-mcp-config` plus `--mcp-config` loads only Burrowser's server;
/// - `--permission-mode dontAsk` and `--permission-prompts none` deny anything not allowed
///   up front, and `--allowedTools mcp__burrowser` allows only Burrowser's tools.
pub fn args(run: &ClaudeRun<'_>) -> Vec<String> {
    let strs = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    let mut a = strs(&["-p", "--output-format", "stream-json", "--verbose"]);
    match &run.project {
        None => a.extend(strs(&[
            "--setting-sources",
            "",
            "--tools",
            "",
            "--permission-mode",
            "dontAsk",
            "--permission-prompts",
            "none",
            "--strict-mcp-config",
            "--mcp-config",
        ])),
        // Project mode: the person's own settings stay out (only the project's), the system
        // sandbox contains shell commands, file edits inside the project are accepted, and
        // anything else goes to Burrowser's permission prompt tool.
        Some(p) => {
            a.extend(strs(&["--setting-sources", "project", "--permission-mode", "acceptEdits", "--settings"]));
            a.push(project_settings(p.path, p.deny_read, p.data_dir));
            a.extend(strs(&["--permission-prompt-tool", &format!("mcp__{SERVER}__permission_prompt"), "--strict-mcp-config", "--mcp-config"]));
        }
    }
    a.push(run.mcp_config.to_string_lossy().into_owned());
    a.push("--allowedTools".into());
    a.push(format!("mcp__{SERVER}"));
    if run.project.is_some() {
        a.push("WebFetch".into());
        a.push("WebSearch".into());
    }
    a.push("--append-system-prompt".into());
    a.push(if run.project.is_some() { project_system_prompt(run.identities, run.person_language) } else { system_prompt(run.identities, run.person_language) });
    if let Some(id) = run.resume {
        a.push("--resume".into());
        a.push(id.into());
    }
    a
}

/// Turns stream-json lines into normalized events. Unknown lines are ignored.
#[derive(Default)]
pub struct StreamParser {
    text_seq: u32,
}

impl StreamParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_line(&mut self, line: &str) -> Vec<ChatEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            return vec![];
        };
        let s = |v: &Value| v.as_str().map(str::to_string);
        match v["type"].as_str() {
            Some("system") if v["subtype"] == "init" => {
                let mcp_ok = v["mcp_servers"].as_array().and_then(|list| {
                    list.iter().find(|m| m["name"] == SERVER).map(|m| m["status"] == "connected")
                });
                vec![ChatEvent::Init { session_id: s(&v["session_id"]), model: s(&v["model"]), mcp_ok }]
            }
            Some("assistant") => {
                let msg_id = v["message"]["id"].as_str().unwrap_or("msg").to_string();
                let mut out = vec![];
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    match block["type"].as_str() {
                        Some("text") => {
                            let text = block["text"].as_str().unwrap_or_default();
                            if text.trim().is_empty() {
                                continue;
                            }
                            self.text_seq += 1;
                            out.push(ChatEvent::Text { id: format!("{msg_id}:{}", self.text_seq), text: text.to_string() });
                        }
                        Some("tool_use") => out.push(ChatEvent::Tool {
                            id: block["id"].as_str().unwrap_or_default().to_string(),
                            name: block["name"].as_str().unwrap_or_default().to_string(),
                            input: block["input"].clone(),
                        }),
                        _ => {}
                    }
                }
                out
            }
            Some("user") => v["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|b| b["type"] == "tool_result")
                .map(|b| ChatEvent::ToolResult {
                    id: b["tool_use_id"].as_str().unwrap_or_default().to_string(),
                    ok: !b["is_error"].as_bool().unwrap_or(false),
                    output: result_text(&b["content"]),
                })
                .collect(),
            Some("result") => {
                let is_error = v["is_error"].as_bool().unwrap_or(false) || v["subtype"] != "success";
                // `--resume` of a session Claude cannot find: named by its startup failure reason, so
                // the fresh-start fallback does not depend on the wording of `errors`
                let resume_lost = v["startup_failure_reason"] == "resume_target_not_found";
                let error = is_error.then(|| {
                    if resume_lost {
                        return format!("{MISSING_SESSION}: {}", v["session_id"].as_str().unwrap_or_default());
                    }
                    let errors: Vec<&str> = v["errors"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                    s(&v["result"])
                        .filter(|r| !r.is_empty())
                        .or_else(|| (!errors.is_empty()).then(|| errors.join("\n")))
                        .unwrap_or_else(|| v["subtype"].as_str().unwrap_or("error").replace('_', " "))
                });
                vec![ChatEvent::Done {
                    ok: !is_error,
                    result: if is_error { None } else { s(&v["result"]) },
                    error,
                    cost_usd: v["total_cost_usd"].as_f64(),
                    duration_ms: v["duration_ms"].as_u64(),
                    session_id: s(&v["session_id"]),
                }]
            }
            _ => vec![],
        }
    }
}

/// tool_result content is either a string or a list of content blocks.
fn result_text(content: &Value) -> Option<String> {
    match content {
        Value::String(s) => Some(s.clone()),
        Value::Array(blocks) => {
            let parts: Vec<&str> = blocks.iter().filter_map(|b| b["text"].as_str()).collect();
            if parts.is_empty() {
                None
            } else {
                Some(parts.join("\n"))
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const INBOX: &str = include_str!("../fixtures/claude-inbox.jsonl");
    const FAILED: &str = include_str!("../fixtures/claude-mcp-failed.jsonl");

    fn parse_all(s: &str) -> Vec<ChatEvent> {
        let mut p = StreamParser::new();
        s.lines().flat_map(|l| p.push_line(l)).collect()
    }

    fn flag(a: &[String], name: &str) -> Option<String> {
        a.iter().position(|x| x == name).map(|i| a[i + 1].clone())
    }

    #[test]
    fn args_point_at_the_config_file_and_never_carry_the_token() {
        let p = std::path::Path::new("/data/claude-mcp-1.json");
        let a = args(&ClaudeRun { identities: &w(), mcp_config: p, resume: None, person_language: None, project: None });
        assert_eq!(&a[..4], ["-p", "--output-format", "stream-json", "--verbose"]);
        assert_eq!(flag(&a, "--mcp-config").as_deref(), Some("/data/claude-mcp-1.json"));
        assert!(a.contains(&"--strict-mcp-config".to_string()));
        assert!(!a.iter().any(|x| x.contains("Bearer") || x.contains("mcpServers")));
        assert_eq!(flag(&a, "--allowedTools").as_deref(), Some("mcp__burrowser"));
        assert!(flag(&a, "--append-system-prompt").unwrap().contains("\"Work\""));
        assert!(!a.contains(&"--resume".to_string()));
    }

    #[test]
    fn args_ignore_the_persons_settings_and_built_in_tools() {
        let a = args(&ClaudeRun { identities: &w(), mcp_config: std::path::Path::new("c.json"), resume: None, person_language: None, project: None });
        assert_eq!(flag(&a, "--setting-sources").as_deref(), Some(""));
        assert_eq!(flag(&a, "--tools").as_deref(), Some(""));
        assert_eq!(flag(&a, "--permission-mode").as_deref(), Some("dontAsk"));
        assert_eq!(flag(&a, "--permission-prompts").as_deref(), Some("none"));
        assert!(!a.iter().any(|x| x.contains("bypassPermissions") || x.contains("dangerously")));
    }

    #[test]
    fn args_resume_a_session() {
        let a = args(&ClaudeRun { identities: &w(), mcp_config: std::path::Path::new("c.json"), resume: Some("abc"), person_language: None, project: None });
        assert_eq!(flag(&a, "--resume").as_deref(), Some("abc"));
    }

    fn private_dirs() -> Vec<PathBuf> {
        vec![PathBuf::from("/Users/me/Library/Application Support/Burrowser 数据"), PathBuf::from("/Users/me/.ssh"), PathBuf::from("/Users/me/.aws")]
    }

    fn project_args(dirs: &[PathBuf]) -> Vec<String> {
        args(&ClaudeRun {
            identities: &w(),
            mcp_config: std::path::Path::new("c.json"),
            resume: Some("abc"),
            person_language: None,
            project: Some(ClaudeProject {
                path: Path::new("/Users/me/My Project"),
                deny_read: dirs,
                data_dir: Path::new("/Users/me/Library/Application Support/Burrowser 数据"),
            }),
        })
    }

    #[cfg(unix)]
    fn settings_of(a: &[String]) -> Value {
        serde_json::from_str(&flag(a, "--settings").unwrap()).unwrap()
    }

    #[test]
    fn project_mode_uses_the_sandbox_and_the_prompt_tool() {
        let a = project_args(&private_dirs());
        assert!(!a.contains(&"--tools".to_string()));
        assert!(!a.contains(&"--permission-prompts".to_string()));
        assert_eq!(flag(&a, "--permission-mode").as_deref(), Some("acceptEdits"));
        assert_eq!(flag(&a, "--setting-sources").as_deref(), Some("project"));
        assert_eq!(flag(&a, "--permission-prompt-tool").as_deref(), Some("mcp__burrowser__permission_prompt"));
        assert!(a.contains(&"--strict-mcp-config".to_string()));
        assert_eq!(flag(&a, "--mcp-config").as_deref(), Some("c.json"));
        assert_eq!(flag(&a, "--resume").as_deref(), Some("abc"));
        let sp = flag(&a, "--append-system-prompt").unwrap();
        assert!(sp.contains("AGENTS.md") && sp.contains("downloads/") && sp.contains("only Burrowser's tools"), "{sp}");
        assert!(!a.iter().any(|x| x.contains("Bearer") || x.contains("bypassPermissions")));
    }

    #[cfg(unix)]
    #[test]
    fn project_mode_settings_deny_reading_private_folders() {
        let s = settings_of(&project_args(&private_dirs()));
        assert_eq!(s["sandbox"]["enabled"], true);
        assert_eq!(s["sandbox"]["failIfUnavailable"], true);
        assert_eq!(s["sandbox"]["autoAllowBashIfSandboxed"], true);
        assert_eq!(s["sandbox"]["network"]["allowedDomains"], json!(["*"]));
        assert_eq!(
            s["sandbox"]["filesystem"]["denyRead"],
            json!(["/Users/me/Library/Application Support/Burrowser 数据", "/Users/me/.ssh", "/Users/me/.aws"])
        );
    }

    #[cfg(unix)]
    #[test]
    fn project_mode_never_emits_rules_for_relative_or_root_paths() {
        let dirs = vec![PathBuf::from("/"), PathBuf::from(""), PathBuf::from(".ssh"), PathBuf::from("/Users/me/.aws")];
        let a = args(&ClaudeRun {
            identities: &w(),
            mcp_config: Path::new("c.json"),
            resume: None,
            person_language: None,
            project: Some(ClaudeProject { path: Path::new(""), deny_read: &dirs, data_dir: Path::new("") }),
        });
        let s = settings_of(&a);
        assert_eq!(s["sandbox"]["filesystem"]["denyRead"], json!(["/Users/me/.aws"]));
        assert_eq!(s["permissions"]["deny"], json!(["Read(//Users/me/.aws/**)", "Read(//Users/me/.aws)"]));
        assert_eq!(s["permissions"]["ask"], json!([]));
        assert_eq!(s["sandbox"]["filesystem"]["denyWrite"], json!([]));
    }

    #[cfg(unix)]
    #[test]
    fn project_mode_asks_before_changing_the_projects_agent_config() {
        let s = settings_of(&project_args(&private_dirs()));
        // written by the agent, .mcp.json and .claude/ would run unsandboxed or widen rules next run
        assert_eq!(
            s["permissions"]["ask"],
            json!([
                "Edit(//Users/me/My Project/.mcp.json)",
                "Write(//Users/me/My Project/.mcp.json)",
                "Edit(//Users/me/My Project/.claude/**)",
                "Write(//Users/me/My Project/.claude/**)"
            ])
        );
        // shell commands cannot write them either, nor Burrowser's data (a project may contain it)
        assert_eq!(
            s["sandbox"]["filesystem"]["denyWrite"],
            json!([
                "/Users/me/My Project/.mcp.json",
                "/Users/me/My Project/.claude",
                "/Users/me/Library/Application Support/Burrowser 数据"
            ])
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_denied_folder_that_holds_the_project_is_dropped() {
        let deny = vec![PathBuf::from("/Users/me/Documents"), PathBuf::from("/Users/me/.ssh"), PathBuf::from("/Users/me/.netrc")];
        let s: Value = serde_json::from_str(&project_settings(Path::new("/Users/me/Documents/site"), &deny, Path::new(""))).unwrap();
        assert_eq!(s["sandbox"]["filesystem"]["denyRead"], json!(["/Users/me/.ssh", "/Users/me/.netrc"]));
        assert_eq!(
            s["permissions"]["deny"],
            json!(["Read(//Users/me/.ssh/**)", "Read(//Users/me/.ssh)", "Read(//Users/me/.netrc/**)", "Read(//Users/me/.netrc)"])
        );
        // a project next to a denied folder keeps the folder denied (prefix of the name is not enough)
        let s: Value = serde_json::from_str(&project_settings(Path::new("/Users/me/Documents2"), &deny, Path::new(""))).unwrap();
        assert_eq!(s["sandbox"]["filesystem"]["denyRead"][0], "/Users/me/Documents");
    }

    #[test]
    fn rule_paths_are_posix_on_windows() {
        assert_eq!(rule_path(r"C:\Users\me\.ssh", true), "c/Users/me/.ssh");
        assert_eq!(rule_path(r"\\?\D:\My Project", true), "d/My Project");
        assert_eq!(rule_path("C:/Users/me/", true), "c/Users/me");
        assert_eq!(rule_path("/Users/me/a\\b", false), "Users/me/a\\b", "a backslash is an ordinary character elsewhere");
    }

    #[cfg(windows)]
    #[test]
    fn project_mode_denies_private_folders_on_windows() {
        let deny = vec![PathBuf::from(r"C:\Users\me\.ssh"), PathBuf::from(r"C:\"), PathBuf::from(r"C:\Users\me\Documents")];
        let s: Value = serde_json::from_str(&project_settings(Path::new(r"C:\Users\me\Documents\site"), &deny, Path::new(r"C:\Data"))).unwrap();
        assert_eq!(s["permissions"]["deny"], json!(["Read(//c/Users/me/.ssh/**)", "Read(//c/Users/me/.ssh)", "Edit(//c/Data/**)", "Write(//c/Data/**)"]));
        let ask = s["permissions"]["ask"].as_array().unwrap();
        assert_eq!(ask[0], "Edit(//c/Users/me/Documents/site/.mcp.json)");
        // no sandbox to hold shell commands, and requiring one stops Claude Code from starting
        assert!(s.get("sandbox").is_none());
        assert!(ask.contains(&json!("Bash")) && ask.contains(&json!("PowerShell")));
    }

    #[test]
    fn project_mode_allows_web_tools() {
        let a = project_args(&[]);
        let i = a.iter().position(|x| x == "--allowedTools").unwrap();
        assert_eq!(&a[i + 1..i + 4], ["mcp__burrowser", "WebFetch", "WebSearch"]);
    }

    #[cfg(unix)]
    #[test]
    fn project_mode_denies_reading_private_folders_outright() {
        let s = settings_of(&project_args(&private_dirs()));
        assert_eq!(
            s["permissions"]["deny"],
            json!([
                "Read(//Users/me/Library/Application Support/Burrowser 数据/**)",
                "Read(//Users/me/Library/Application Support/Burrowser 数据)",
                "Read(//Users/me/.ssh/**)",
                "Read(//Users/me/.ssh)",
                "Read(//Users/me/.aws/**)",
                "Read(//Users/me/.aws)",
                "Edit(//Users/me/Library/Application Support/Burrowser 数据/**)",
                "Write(//Users/me/Library/Application Support/Burrowser 数据/**)"
            ])
        );
        assert_eq!(s["autoMemoryEnabled"], false);
    }

    #[test]
    fn outside_projects_args_are_unchanged() {
        let a = args(&ClaudeRun { identities: &w(), mcp_config: std::path::Path::new("c.json"), resume: Some("abc"), person_language: None, project: None });
        let expected: Vec<String> = [
            "-p", "--output-format", "stream-json", "--verbose", "--setting-sources", "", "--tools", "", "--permission-mode", "dontAsk",
            "--permission-prompts", "none", "--strict-mcp-config", "--mcp-config", "c.json", "--allowedTools", "mcp__burrowser",
            "--append-system-prompt",
        ]
        .iter()
        .map(|s| s.to_string())
        .chain([system_prompt(&w(), None), "--resume".into(), "abc".into()])
        .collect();
        assert_eq!(a, expected);
    }

    fn w() -> Vec<String> {
        vec!["Work".into()]
    }

    #[test]
    fn system_prompt_names_the_persons_language() {
        const BASELINE: &str = "You are working through Burrowser, a real browser that keeps the person's sign-ins. \
Use the Burrowser profile \"Shop\": call open_profile with profile \"Shop\" before browsing, \
reuse the sessionId it returns, and call close_profile when you are finished. \
The browser window stays hidden. When a page needs the person (a sign-in you have no credentials for, \
an unusual check), call request_human with a short reason and wait. \
Never confirm a payment, purchase or public post yourself: ask the person with request_human.";
        let s = system_prompt(&["Shop".into()], Some("German"));
        assert!(s.ends_with("The person reads German. Write anything meant for them, including your final summary, in German."));
        assert_eq!(system_prompt(&["Shop".into()], None), BASELINE);
        assert!(s.starts_with(BASELINE));
        assert!(project_system_prompt(&["Shop".into()], Some("German")).ends_with("in German."));
        assert!(!project_system_prompt(&["Shop".into()], None).contains("The person reads"));
    }

    #[test]
    fn args_carry_the_persons_language_in_the_system_prompt() {
        let c = std::path::Path::new("c.json");
        let a = args(&ClaudeRun { identities: &w(), mcp_config: c, resume: None, person_language: Some("German"), project: None });
        let sp = flag(&a, "--append-system-prompt").unwrap();
        assert!(sp.ends_with(&language_rule("German")), "{sp}");
        let a = args(&ClaudeRun { identities: &w(), mcp_config: c, resume: None, person_language: None, project: None });
        assert!(!flag(&a, "--append-system-prompt").unwrap().contains("The person reads"));
    }

    #[test]
    fn system_prompt_names_the_identity_and_the_rules() {
        let s = system_prompt(&["Shop".into()], None);
        assert!(s.contains("open_profile with profile \"Shop\""));
        assert!(s.contains("request_human"));
        assert!(s.to_lowercase().contains("payment"));
        assert!(s.contains("public post"));
    }

    #[test]
    fn system_prompt_names_every_allowed_identity_and_says_to_pick_per_step() {
        let s = system_prompt(&["Shop".into(), "Work \"A\"".into(), "Personal".into()], None);
        assert!(s.contains(r#"only these: "Shop", "Work \"A\"", "Personal"."#), "{s}");
        assert!(s.contains("pick the profile that fits"));
        assert!(s.contains("open_profile with that profile"));
        assert!(s.contains("list_profiles"));
        // the rules about the person stay
        assert!(s.contains("request_human"));
        assert!(s.contains("Never confirm a payment, purchase or public post yourself"));
    }

    #[test]
    fn parses_init_with_mcp_status() {
        let ev = parse_all(INBOX);
        assert_eq!(
            ev[0],
            ChatEvent::Init {
                session_id: Some("7f3c2a10-5b7e-4d0a-9c1e-2b8f4e6d9a01".into()),
                model: Some("claude-sonnet-4-5".into()),
                mcp_ok: Some(true),
            }
        );
        let failed = parse_all(FAILED);
        assert!(matches!(&failed[0], ChatEvent::Init { mcp_ok: Some(false), .. }));
    }

    #[test]
    fn parses_text_tool_calls_and_results_in_order() {
        let ev = parse_all(INBOX);
        let kinds: Vec<&str> = ev
            .iter()
            .map(|e| match e {
                ChatEvent::Init { .. } => "init",
                ChatEvent::Text { .. } => "text",
                ChatEvent::Tool { .. } => "tool",
                ChatEvent::ToolResult { .. } => "result",
                ChatEvent::Done { .. } => "done",
                ChatEvent::Notice { .. } => "notice",
                ChatEvent::Permission { .. } | ChatEvent::PermissionAnswered { .. } => "permission",
                ChatEvent::Download { .. } => "download",
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "init", "text", "tool", "result", "tool", "result", "text", "tool", "result", "tool", "result", "tool",
                "result", "text", "done"
            ]
        );
        assert_eq!(
            ev[2],
            ChatEvent::Tool {
                id: "toolu_01".into(),
                name: "mcp__burrowser__open_profile".into(),
                input: json!({ "profile": "Work" }),
            }
        );
        // tool_result content may be an array of text blocks or a plain string
        assert_eq!(
            ev[3],
            ChatEvent::ToolResult {
                id: "toolu_01".into(),
                ok: true,
                output: Some("{\"sessionId\":\"s1\",\"profile\":\"Work\"}".into()),
            }
        );
        assert!(matches!(&ev[12], ChatEvent::ToolResult { output: Some(o), .. } if o.contains("Priya")));
    }

    #[test]
    fn text_ids_are_unique_even_within_one_message() {
        let ev = parse_all(INBOX);
        let ids: Vec<&String> = ev
            .iter()
            .filter_map(|e| if let ChatEvent::Text { id, .. } = e { Some(id) } else { None })
            .collect();
        let mut dedup = ids.clone();
        dedup.dedup();
        assert_eq!(ids.len(), 3);
        assert_eq!(dedup.len(), 3);
    }

    #[test]
    fn parses_the_final_result() {
        let ev = parse_all(INBOX);
        assert_eq!(
            ev.last().unwrap(),
            &ChatEvent::Done {
                ok: true,
                result: Some("You have three new messages from recruiters.".into()),
                error: None,
                cost_usd: Some(0.0841),
                duration_ms: Some(48210),
                session_id: Some("7f3c2a10-5b7e-4d0a-9c1e-2b8f4e6d9a01".into()),
            }
        );
        let failed = parse_all(FAILED);
        assert!(matches!(failed.last().unwrap(), ChatEvent::Done { ok: false, error: Some(e), .. } if e.contains("error during execution")));
        // startup failures name themselves in `errors` (measured with `--resume` of an unknown session)
        let missing = parse_all(r#"{"type":"result","subtype":"error_during_execution","is_error":true,"session_id":"old-1","errors":["No conversation found with session ID: old-1"]}"#);
        assert!(matches!(missing.last().unwrap(), ChatEvent::Done { ok: false, error: Some(e), .. } if e == "No conversation found with session ID: old-1"), "{missing:?}");
    }

    #[test]
    fn marks_error_tool_results() {
        let mut p = StreamParser::new();
        let ev = p.push_line(
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t9","is_error":true,"content":"unknown session: s9"}]}}"#,
        );
        assert_eq!(ev, vec![ChatEvent::ToolResult { id: "t9".into(), ok: false, output: Some("unknown session: s9".into()) }]);
    }

    #[test]
    fn ignores_blank_garbage_and_unknown_lines() {
        let mut p = StreamParser::new();
        assert!(p.push_line("").is_empty());
        assert!(p.push_line("not json").is_empty());
        assert!(p.push_line(r#"{"type":"system","subtype":"compact_boundary"}"#).is_empty());
        assert!(p.push_line(r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"hm"}]}}"#).is_empty());
    }
}
