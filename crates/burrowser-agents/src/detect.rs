//! Finds installed agents: executables on PATH (plus the usual install folders, because an app
//! started from Finder or the Start menu gets a minimal PATH), app bundles and config files.

use crate::login_path::{self, LoginPath};
use crate::types::{AgentId, AgentInfo, ChatSupport};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Mac,
    Windows,
    Linux,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::Mac
        } else if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Linux
        }
    }
}

/// What detection needs to know about the host.
#[derive(Debug, Clone)]
pub struct HostEnv {
    pub platform: Platform,
    pub home: PathBuf,
    pub path: Vec<PathBuf>,
    /// %APPDATA% on Windows.
    pub appdata: Option<PathBuf>,
    /// Where to re-read the login-shell PATH when something is not found. `None` in tests and on
    /// Windows.
    pub login: Option<&'static LoginPath>,
    /// Burrowser's own executable, for agents that can only start a local program.
    pub app: Option<PathBuf>,
}

/// Where Burrowser can be started from later. An AppImage runs from a mount that is gone after it
/// quits, so there the image file itself is used.
fn own_executable() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE").map(PathBuf::from).or_else(|| std::env::current_exe().ok())
}

impl HostEnv {
    /// PATH is the login-shell PATH first, then the current one.
    pub fn from_process(home: PathBuf) -> Self {
        let login = login_path::system();
        let current = login_path::process_path();
        let path = match login {
            Some(l) => login_path::merge_paths(&l.get(), &current),
            None => current,
        };
        let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
        Self { platform: Platform::current(), home, path, appdata, login, app: own_executable() }
    }

    /// Re-reads the login-shell PATH once. `None` when there is nothing to re-read.
    fn refreshed(&self) -> Option<HostEnv> {
        let fresh = self.login?.refresh();
        let mut next = self.clone();
        next.path = login_path::merge_paths(&fresh, &self.path);
        Some(next)
    }
}

/// Read-only file system view, faked in tests.
pub trait Probe {
    fn is_file(&self, p: &Path) -> bool;
    fn is_dir(&self, p: &Path) -> bool;
    fn read(&self, p: &Path) -> Option<String>;
    fn list_dir(&self, p: &Path) -> Vec<PathBuf>;
}

pub struct RealProbe;

impl Probe for RealProbe {
    fn is_file(&self, p: &Path) -> bool {
        p.is_file()
    }
    fn is_dir(&self, p: &Path) -> bool {
        p.is_dir()
    }
    fn read(&self, p: &Path) -> Option<String> {
        std::fs::read_to_string(p).ok()
    }
    fn list_dir(&self, p: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(p).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default()
    }
}

/// The file Burrowser writes (or reads to tell whether it is connected) for each agent.
pub fn config_path(id: AgentId, env: &HostEnv) -> PathBuf {
    let h = &env.home;
    match id {
        AgentId::Claude => h.join(".claude.json"),
        AgentId::Codex => h.join(".codex").join("config.toml"),
        AgentId::Gemini => h.join(".gemini").join("settings.json"),
        AgentId::Cursor => h.join(".cursor").join("mcp.json"),
        AgentId::OpenClaw => h.join(".openclaw").join("openclaw.json"),
        AgentId::Hermes => h.join(".hermes").join("config.yaml"),
        AgentId::OpenCode => h.join(".config").join("opencode").join("opencode.json"),
        AgentId::ClaudeDesktop => match env.platform {
            Platform::Mac => h.join("Library/Application Support/Claude/claude_desktop_config.json"),
            Platform::Windows => env
                .appdata
                .clone()
                .unwrap_or_else(|| h.join("AppData/Roaming"))
                .join("Claude/claude_desktop_config.json"),
            Platform::Linux => h.join(".config/Claude/claude_desktop_config.json"),
        },
        AgentId::Copilot => h.join(".copilot").join("mcp-config.json"),
        AgentId::Grok => h.join(".grok").join("config.toml"),
        AgentId::Qwen => h.join(".qwen").join("settings.json"),
        AgentId::Windsurf => match env.platform {
            Platform::Windows => env.appdata.clone().unwrap_or_else(|| h.join("AppData/Roaming")),
            _ => h.join(".config"),
        }
        .join("devin")
        .join("mcp_config.json"),
        AgentId::Cline => h.join(".cline/data/settings/cline_mcp_settings.json"),
        AgentId::Kiro => h.join(".kiro").join("settings").join("mcp.json"),
    }
}

/// Claude Desktop from the Windows package keeps its files inside the package's own folder.
const CLAUDE_PACKAGE: &str = "AppData/Local/Packages/Claude_pzs8sxrjxfjjc";

/// The config file actually in use: OpenCode reads `opencode.jsonc` when it exists, and the
/// packaged Claude Desktop on Windows reads the copy in its package folder.
pub fn resolve_config_path(id: AgentId, env: &HostEnv, probe: &dyn Probe) -> PathBuf {
    let p = config_path(id, env);
    if id == AgentId::OpenCode {
        let c = p.with_extension("jsonc");
        if probe.is_file(&c) {
            return c;
        }
    }
    if id == AgentId::ClaudeDesktop && env.platform == Platform::Windows {
        let package = env.home.join(CLAUDE_PACKAGE);
        if probe.is_dir(&package) {
            return package.join("LocalCache/Roaming/Claude/claude_desktop_config.json");
        }
    }
    p
}

struct Spec {
    id: AgentId,
    bins: &'static [&'static str],
    mac_apps: &'static [&'static str],
    win_apps: &'static [&'static str],
    /// Folder whose presence suggests the agent was used here.
    config_dir: &'static str,
    connectable: bool,
    /// Burrowser can run chats with it.
    chat: bool,
    containment_note: Option<&'static str>,
    note: Option<&'static str>,
    docs_url: &'static str,
    install_command: Option<&'static str>,
}

const SPECS: [Spec; 14] = [
    Spec {
        id: AgentId::Claude,
        bins: &["claude"],
        mac_apps: &[],
        win_apps: &[],
        config_dir: ".claude",
        connectable: true,
        chat: true,
        containment_note: None,
        note: None,
        docs_url: "https://code.claude.com/docs/en/setup",
        // https://code.claude.com/docs/en/setup (native installer for macOS, Linux, WSL)
        install_command: Some("curl -fsSL https://claude.ai/install.sh | bash"),
    },
    Spec {
        id: AgentId::Codex,
        bins: &["codex"],
        mac_apps: &[],
        win_apps: &[],
        config_dir: ".codex",
        connectable: true,
        chat: true,
        containment_note: Some(crate::codex::CONTAINMENT_NOTE),
        note: None,
        docs_url: "https://github.com/openai/codex",
        // https://github.com/openai/codex#readme (the first install option)
        install_command: Some("curl -fsSL https://chatgpt.com/codex/install.sh | sh"),
    },
    Spec {
        id: AgentId::Gemini,
        bins: &["gemini"],
        mac_apps: &[],
        win_apps: &[],
        config_dir: ".gemini",
        connectable: true,
        chat: true,
        containment_note: Some(crate::acp::GEMINI_NOTE),
        note: None,
        docs_url: "https://github.com/google-gemini/gemini-cli",
        install_command: Some("npm i -g @google/gemini-cli"),
    },
    Spec {
        id: AgentId::Cursor,
        bins: &["cursor-agent", "cursor"],
        mac_apps: &["/Applications/Cursor.app"],
        win_apps: &["Programs/cursor/Cursor.exe"],
        config_dir: ".cursor",
        connectable: true,
        chat: false,
        containment_note: None,
        note: Some("Expected to work. Not verified with Cursor yet."),
        docs_url: "https://cursor.com/docs/mcp",
        install_command: None,
    },
    Spec {
        id: AgentId::OpenClaw,
        bins: &["openclaw"],
        mac_apps: &[],
        win_apps: &[],
        config_dir: ".openclaw",
        connectable: true,
        chat: true,
        containment_note: Some(crate::openclaw::CONTAINMENT_NOTE),
        note: None,
        docs_url: "https://docs.openclaw.ai/cli/mcp",
        // https://github.com/openclaw/openclaw#readme
        install_command: Some("curl -fsSL https://openclaw.ai/install.sh | bash"),
    },
    Spec {
        id: AgentId::Hermes,
        bins: &["hermes"],
        mac_apps: &[],
        win_apps: &[],
        config_dir: ".hermes",
        connectable: true,
        chat: true,
        containment_note: Some(crate::hermes::CONTAINMENT_NOTE),
        note: None,
        docs_url: "https://hermes-agent.nousresearch.com/docs/user-guide/features/mcp",
        // https://github.com/NousResearch/hermes-agent#readme
        install_command: Some("curl -fsSL https://hermes-agent.nousresearch.com/install.sh | bash"),
    },
    Spec {
        id: AgentId::ClaudeDesktop,
        bins: &[],
        mac_apps: &["/Applications/Claude.app"],
        win_apps: &["AnthropicClaude/Claude.exe", "Packages/Claude_pzs8sxrjxfjjc"],
        config_dir: "",
        connectable: true,
        chat: false,
        containment_note: None,
        note: Some("After connecting, quit and reopen Claude Desktop."),
        docs_url: "https://modelcontextprotocol.io/docs/develop/connect-local-servers",
        install_command: None,
    },
    Spec {
        id: AgentId::OpenCode,
        bins: &["opencode"],
        mac_apps: &[],
        win_apps: &[],
        config_dir: ".config/opencode",
        connectable: true,
        chat: true,
        containment_note: Some(crate::opencode::CONTAINMENT_NOTE),
        note: None,
        docs_url: "https://opencode.ai/docs/mcp-servers/",
        // https://opencode.ai/docs. The docs now point at /v2/install; Burrowser's adapter is
        // written against the v1 CLI, and /install still serves it (README of the v1 branch).
        install_command: Some("curl -fsSL https://opencode.ai/install | bash"),
    },
    Spec {
        id: AgentId::Copilot,
        bins: &["copilot"],
        mac_apps: &["/Applications/Visual Studio Code.app"],
        win_apps: &["Programs/Microsoft VS Code/Code.exe"],
        config_dir: ".copilot",
        connectable: true,
        chat: true,
        containment_note: Some(crate::acp::COPILOT_NOTE),
        note: None,
        docs_url: "https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/add-mcp-servers",
        install_command: Some("npm i -g @github/copilot"),
    },
    Spec {
        id: AgentId::Grok,
        bins: &["grok"],
        mac_apps: &[],
        win_apps: &[],
        config_dir: ".grok",
        connectable: true,
        chat: true,
        containment_note: Some(crate::acp::GROK_NOTE),
        note: None,
        docs_url: "https://docs.x.ai/build/features/mcp-servers",
        install_command: Some("curl -fsSL https://x.ai/cli/install.sh | bash"),
    },
    Spec {
        id: AgentId::Qwen,
        bins: &["qwen"],
        mac_apps: &[],
        win_apps: &[],
        config_dir: ".qwen",
        connectable: true,
        chat: true,
        containment_note: Some(crate::acp::QWEN_NOTE),
        note: None,
        docs_url: "https://qwenlm.github.io/qwen-code-docs/en/users/features/mcp/",
        install_command: Some("npm i -g @qwen-code/qwen-code"),
    },
    Spec {
        id: AgentId::Windsurf,
        bins: &["windsurf"],
        mac_apps: &["/Applications/Windsurf.app"],
        win_apps: &["Programs/Windsurf/Windsurf.exe"],
        config_dir: ".codeium/windsurf",
        connectable: true,
        chat: false,
        containment_note: None,
        note: Some("Expected to work. Not verified with Windsurf yet."),
        docs_url: "https://docs.windsurf.com/plugins/cascade/mcp",
        install_command: None,
    },
    Spec {
        id: AgentId::Cline,
        bins: &["cline"],
        mac_apps: &[],
        win_apps: &[],
        config_dir: ".cline",
        connectable: true,
        chat: false,
        containment_note: None,
        note: Some("Expected to work. Not verified with Cline yet."),
        docs_url: "https://docs.cline.bot/mcp/configuring-mcp-servers",
        install_command: Some("npm i -g cline"),
    },
    Spec {
        id: AgentId::Kiro,
        bins: &["kiro-cli", "kiro"],
        mac_apps: &["/Applications/Kiro.app"],
        win_apps: &["Programs/Kiro/Kiro.exe"],
        config_dir: ".kiro",
        connectable: true,
        chat: false,
        containment_note: None,
        note: Some("Expected to work. Not verified with Kiro yet."),
        docs_url: "https://kiro.dev/docs/mcp/configuration/",
        install_command: None,
    },
];

/// Looks for one of `names` on PATH and in the usual install folders. When nothing is found the
/// login-shell PATH is re-read once and the search repeated (the agent may have just been
/// installed).
pub fn find_bin(env: &HostEnv, probe: &dyn Probe, names: &[&str]) -> Option<PathBuf> {
    find_bin_in(env, probe, names).or_else(|| find_bin_in(&env.refreshed()?, probe, names))
}

fn find_bin_in(env: &HostEnv, probe: &dyn Probe, names: &[&str]) -> Option<PathBuf> {
    let h = &env.home;
    let mut dirs: Vec<PathBuf> = env.path.clone();
    dirs.push(h.join(".local/bin"));
    match env.platform {
        Platform::Windows => {
            if let Some(a) = &env.appdata {
                dirs.push(a.join("npm"));
            }
        }
        _ => {
            for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
                dirs.push(PathBuf::from(d));
            }
        }
    }
    for d in [".npm-global/bin", ".bun/bin", ".volta/bin", ".cargo/bin", ".hermes/bin", ".grok/bin", ".openclaw/bin", ".opencode/bin"] {
        dirs.push(h.join(d));
    }
    // nvm keeps one bin folder per Node version
    let mut nvm = probe.list_dir(&h.join(".nvm/versions/node"));
    nvm.sort();
    nvm.reverse();
    dirs.extend(nvm.into_iter().map(|v| v.join("bin")));

    let exts: &[&str] = if env.platform == Platform::Windows { &[".exe", ".cmd", ".bat"] } else { &[""] };
    for dir in &dirs {
        for name in names {
            for ext in exts {
                let p = dir.join(format!("{name}{ext}"));
                if probe.is_file(&p) {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// The official one-line install command for `id`, when there is one for this platform.
pub fn install_command(id: AgentId, platform: Platform) -> Option<&'static str> {
    SPECS
        .iter()
        .find(|s| s.id == id)
        .and_then(|s| s.install_command)
        .filter(|c| platform != Platform::Windows || !c.starts_with("curl"))
}

/// "<Agent> is not installed on this computer", plus the install command when known.
pub fn not_installed_message(id: AgentId) -> String {
    match install_command(id, Platform::current()) {
        Some(c) => format!("{} is not installed on this computer. To install it, run: {c}", id.name()),
        None => format!("{} is not installed on this computer.", id.name()),
    }
}

/// Whether the agent's config text already has a `burrowser` MCP entry.
pub fn is_connected(id: AgentId, config: &str) -> bool {
    let json_has = |top: &str| {
        serde_json::from_str::<serde_json::Value>(config)
            .map(|v| v.get(top).and_then(|m| m.get("burrowser")).is_some())
            .unwrap_or(false)
    };
    match id {
        AgentId::Claude
        | AgentId::Gemini
        | AgentId::Cursor
        | AgentId::ClaudeDesktop
        | AgentId::Copilot
        | AgentId::Qwen
        | AgentId::Windsurf
        | AgentId::Cline
        | AgentId::Kiro => json_has("mcpServers"),
        AgentId::Codex | AgentId::Grok => config
            .parse::<toml_edit::DocumentMut>()
            .map(|d| d.get("mcp_servers").and_then(|m| m.get("burrowser")).is_some())
            .unwrap_or(false),
        AgentId::Hermes => yaml_child_line(config, "mcp_servers", "burrowser").is_some(),
        // opencode.jsonc may hold comments and trailing commas
        AgentId::OpenCode => serde_json::from_str::<serde_json::Value>(&strip_jsonc(config))
            .map(|v| v.get("mcp").and_then(|m| m.get("burrowser")).is_some())
            .unwrap_or(false),
        // JSON5: no parser here; look for a burrowser key after the servers key.
        AgentId::OpenClaw => config
            .find("servers")
            .map(|i| {
                let rest = &config[i..];
                rest.contains("burrowser:") || rest.contains("\"burrowser\"") || rest.contains("'burrowser'")
            })
            .unwrap_or(false),
    }
}

/// Whether the agent's `burrowser` entry names another local port than Burrowser listens on.
pub fn points_elsewhere(id: AgentId, config: &str, port: u16) -> bool {
    let json = |text: &str, top: &str| {
        serde_json::from_str::<serde_json::Value>(text).ok().and_then(|v| v.get(top)?.get("burrowser").map(|e| e.to_string()))
    };
    let entry = match id {
        AgentId::Codex | AgentId::Grok => config
            .parse::<toml_edit::DocumentMut>()
            .ok()
            .and_then(|d| d.get("mcp_servers")?.get("burrowser")?.get("url")?.as_str().map(str::to_string)),
        AgentId::Hermes => yaml_child_line(config, "mcp_servers", "burrowser")
            .map(|(at, _)| config.lines().skip(at + 1).find(|l| l.trim_start().starts_with("url:")).unwrap_or_default().to_string()),
        AgentId::OpenCode => json(&strip_jsonc(config), "mcp"),
        AgentId::OpenClaw => config.find("servers").and_then(|i| config[i..].find("burrowser").map(|n| config[i + n..].to_string())),
        _ => json(config, "mcpServers"),
    };
    entry.and_then(|e| local_port(&e)).is_some_and(|p| p != port)
}

/// The port of the first `http://127.0.0.1:<port>/mcp` (or localhost) in the text.
fn local_port(text: &str) -> Option<u16> {
    let at = ["http://127.0.0.1:", "http://localhost:"].iter().filter_map(|h| text.find(h).map(|i| i + h.len())).min()?;
    let digits: String = text[at..].chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Removes `//` and `/* */` comments outside strings, and commas before `}` or `]`, so JSONC
/// can be read with a JSON parser. Only for reading; Burrowser never writes the result back.
pub(crate) fn strip_jsonc(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut in_str = false;
    while i < c.len() {
        let ch = c[i];
        if in_str {
            out.push(ch);
            if ch == '\\' && i + 1 < c.len() {
                out.push(c[i + 1]);
                i += 1;
            } else if ch == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match ch {
            '"' => {
                in_str = true;
                out.push(ch);
            }
            '/' if c.get(i + 1) == Some(&'/') => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '/' if c.get(i + 1) == Some(&'*') => {
                i += 2;
                while i < c.len() && !(c[i] == '*' && c.get(i + 1) == Some(&'/')) {
                    i += 1;
                }
                i += 2;
                continue;
            }
            ',' => {
                let mut j = i + 1;
                while j < c.len() && c[j].is_whitespace() {
                    j += 1;
                }
                if !matches!(c.get(j), Some('}') | Some(']')) {
                    out.push(ch);
                }
            }
            _ => out.push(ch),
        }
        i += 1;
    }
    out
}

/// Drops a trailing YAML comment (`key:  # note`). Quotes are not tracked; Burrowser only
/// looks at key lines, where a `#` after whitespace always starts a comment.
pub(crate) fn yaml_uncomment(line: &str) -> &str {
    if line.trim_start().starts_with('#') {
        return "";
    }
    let b = line.as_bytes();
    for i in 1..b.len() {
        if b[i] == b'#' && (b[i - 1] == b' ' || b[i - 1] == b'\t') {
            return line[..i].trim_end();
        }
    }
    line.trim_end()
}

/// True when the line is `<key>:` with nothing but an optional comment after it.
pub(crate) fn yaml_is_header(line: &str, key: &str) -> bool {
    yaml_uncomment(line).trim_start() == format!("{key}:")
}

/// Finds `  <child>:` directly under a top-level `<top>:` key. Returns its line index and indent.
pub(crate) fn yaml_child_line(text: &str, top: &str, child: &str) -> Option<(usize, usize)> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.iter().position(|l| !l.starts_with([' ', '\t']) && yaml_is_header(l, top))?;
    let mut child_indent: Option<usize> = None;
    for (i, l) in lines.iter().enumerate().skip(start + 1) {
        if l.trim().is_empty() || l.trim_start().starts_with('#') {
            continue;
        }
        let indent = l.len() - l.trim_start().len();
        if indent == 0 {
            break;
        }
        let ci = *child_indent.get_or_insert(indent);
        if indent == ci && yaml_is_header(l, child) {
            return Some((i, indent));
        }
    }
    None
}

/// Pulls a version number out of `--version` output, e.g. "2.1.211 (Claude Code)" -> "2.1.211".
pub fn parse_version(out: &str) -> Option<String> {
    out.split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .map(|w| w.trim_start_matches('v'))
        .find(|w| {
            let mut parts = w.split('.');
            w.contains('.') && parts.all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        })
        .map(str::to_string)
}

/// Runs `<bin> --version` with a short timeout.
pub fn version_of(bin: &Path) -> Option<String> {
    let mut child = std::process::Command::new(bin)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(40)),
            _ => {
                let _ = child.kill();
                return None;
            }
        }
    }
    let mut out = String::new();
    std::io::Read::read_to_string(child.stdout.as_mut()?, &mut out).ok()?;
    parse_version(&out)
}

/// A path the way its system writes it (joined paths may mix both slashes on Windows).
fn shown_path(platform: Platform, p: &Path) -> String {
    let s = p.display().to_string();
    if platform == Platform::Windows { s.replace('/', "\\") } else { s }
}

/// Detects every known agent. Versions are left empty; fill them with [`version_of`].
pub fn detect(env: &HostEnv, probe: &dyn Probe) -> Vec<AgentInfo> {
    // the shell is re-read at most once per call, however many agents are missing
    let mut retry: Option<Option<HostEnv>> = None;
    SPECS
        .iter()
        .map(|spec| {
            let mut evidence = vec![];
            let mut bin = find_bin_in(env, probe, spec.bins);
            if bin.is_none() && !spec.bins.is_empty() {
                let next = retry.get_or_insert_with(|| env.refreshed());
                bin = next.as_ref().and_then(|e| find_bin_in(e, probe, spec.bins));
            }
            if let Some(b) = &bin {
                evidence.push(shown_path(env.platform, b));
            }
            let apps: Vec<PathBuf> = match env.platform {
                Platform::Mac => spec.mac_apps.iter().map(PathBuf::from).collect(),
                Platform::Windows => {
                    let local = env.home.join("AppData/Local");
                    spec.win_apps.iter().map(|a| local.join(a)).collect()
                }
                Platform::Linux => vec![],
            };
            let app = apps.into_iter().find(|a| probe.is_dir(a) || probe.is_file(a));
            if let Some(a) = &app {
                evidence.push(shown_path(env.platform, a));
            }
            let installed = bin.is_some() || app.is_some();
            let cfg = resolve_config_path(spec.id, env, probe);
            let config_text = probe.read(&cfg);
            if !installed {
                let dir = env.home.join(spec.config_dir);
                if !spec.config_dir.is_empty() && probe.is_dir(&dir) {
                    evidence.push(shown_path(env.platform, &dir));
                }
            }
            AgentInfo {
                id: spec.id,
                name: spec.id.name().to_string(),
                installed,
                evidence,
                bin: bin.as_ref().map(|b| b.display().to_string()),
                version: None,
                connected: config_text.map(|t| is_connected(spec.id, &t)).unwrap_or(false),
                connectable: spec.connectable,
                // chatting needs the command-line program, not only the app
                chat: if spec.chat && (bin.is_some() || !installed) { ChatSupport::Ready } else { ChatSupport::External },
                note: spec.note.map(str::to_string),
                containment_note: spec.containment_note.map(str::to_string),
                docs_url: spec.docs_url.to_string(),
                // the one-line installers are shell scripts; Windows gets the install guide instead
                install_command: install_command(spec.id, env.platform).map(str::to_string),
            }
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    #[derive(Default)]
    pub struct FakeFs {
        pub files: BTreeMap<PathBuf, String>,
        pub dirs: BTreeSet<PathBuf>,
    }

    impl FakeFs {
        pub fn file(mut self, p: &str, content: &str) -> Self {
            let p = PathBuf::from(p);
            let mut a = p.parent();
            while let Some(d) = a {
                self.dirs.insert(d.to_path_buf());
                a = d.parent();
            }
            self.files.insert(p, content.to_string());
            self
        }
        pub fn dir(mut self, p: &str) -> Self {
            self.dirs.insert(PathBuf::from(p));
            self
        }
    }

    impl Probe for FakeFs {
        fn is_file(&self, p: &Path) -> bool {
            self.files.contains_key(p)
        }
        fn is_dir(&self, p: &Path) -> bool {
            self.dirs.contains(p)
        }
        fn read(&self, p: &Path) -> Option<String> {
            self.files.get(p).cloned()
        }
        fn list_dir(&self, p: &Path) -> Vec<PathBuf> {
            let mut out: BTreeSet<PathBuf> = BTreeSet::new();
            for k in self.files.keys().chain(self.dirs.iter()) {
                if let Ok(rest) = k.strip_prefix(p) {
                    if let Some(first) = rest.components().next() {
                        out.insert(p.join(first));
                    }
                }
            }
            out.into_iter().collect()
        }
    }

    pub fn mac_env() -> HostEnv {
        HostEnv {
            platform: Platform::Mac,
            home: PathBuf::from("/Users/me"),
            path: vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
            appdata: None,
            login: None,
            app: Some(PathBuf::from("/Applications/Burrowser.app/Contents/MacOS/burrowser")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;

    fn get(list: &[AgentInfo], id: AgentId) -> &AgentInfo {
        list.iter().find(|a| a.id == id).unwrap()
    }

    #[test]
    fn nothing_installed_reports_every_agent_as_missing() {
        let list = detect(&mac_env(), &FakeFs::default());
        assert_eq!(list.len(), AgentId::ALL.len());
        assert!(list.iter().all(|a| !a.installed && !a.connected));
        let claude = get(&list, AgentId::Claude);
        assert_eq!(claude.chat, ChatSupport::Ready);
        assert_eq!(claude.install_command.as_deref(), Some("curl -fsSL https://claude.ai/install.sh | bash"));
        let ready: Vec<AgentId> = list.iter().filter(|a| a.chat == ChatSupport::Ready).map(|a| a.id).collect();
        use AgentId::*;
        assert_eq!(ready, [Claude, Codex, Gemini, OpenClaw, Hermes, OpenCode, Copilot, Grok, Qwen]);
        assert!(claude.containment_note.is_none());
        assert!(list.iter().filter(|a| a.id != AgentId::Claude && a.chat == ChatSupport::Ready).all(|a| a.containment_note.is_some()));
    }

    #[cfg(unix)]
    #[test]
    fn finds_claude_in_local_bin_even_when_path_is_minimal() {
        let fs = FakeFs::default().file("/Users/me/.local/bin/claude", "");
        let list = detect(&mac_env(), &fs);
        let c = get(&list, AgentId::Claude);
        assert!(c.installed);
        assert_eq!(c.bin.as_deref(), Some("/Users/me/.local/bin/claude"));
        assert!(c.evidence.contains(&"/Users/me/.local/bin/claude".to_string()));
    }

    #[cfg(unix)]
    fn leaked(results: Vec<Option<&'static str>>) -> (&'static LoginPath, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let lp = LoginPath::new(Box::new(move || {
            let i = c.fetch_add(1, Ordering::SeqCst);
            results.get(i).copied().flatten().map(str::to_string)
        }));
        (Box::leak(Box::new(lp)), calls)
    }

    #[cfg(unix)]
    #[test]
    fn a_miss_refreshes_the_login_path_once_and_retries() {
        // first probe: the shell does not know /fresh yet; second probe (after the miss): it does
        let (lp, calls) = leaked(vec![Some("/usr/bin"), Some("/fresh/bin:/usr/bin")]);
        let mut env = mac_env();
        env.path = lp.get();
        env.login = Some(lp);
        let fs = FakeFs::default().file("/fresh/bin/claude", "");
        assert_eq!(find_bin(&env, &fs, &["claude"]).as_deref(), Some(Path::new("/fresh/bin/claude")));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        // a hit never re-reads the shell
        let fs = FakeFs::default().file("/usr/bin/codex", "");
        assert!(find_bin(&env, &fs, &["codex"]).is_some());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[cfg(unix)]
    #[test]
    fn detect_refreshes_once_for_all_missing_agents() {
        let (lp, calls) = leaked(vec![Some("/usr/bin"), Some("/fresh/bin")]);
        let mut env = mac_env();
        env.path = lp.get();
        env.login = Some(lp);
        let fs = FakeFs::default().file("/fresh/bin/codex", "");
        let list = detect(&env, &fs);
        assert!(get(&list, AgentId::Codex).installed);
        assert!(!get(&list, AgentId::Claude).installed);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn every_chat_agent_offers_an_install_command_except_on_windows() {
        let list = detect(&mac_env(), &FakeFs::default());
        for a in list.iter().filter(|a| a.chat == ChatSupport::Ready) {
            assert!(a.install_command.is_some(), "{:?}", a.id);
        }
        let mut win = mac_env();
        win.platform = Platform::Windows;
        assert!(get(&detect(&win, &FakeFs::default()), AgentId::Claude).install_command.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn finds_binaries_on_path_and_under_nvm() {
        let mut env = mac_env();
        env.path.push(PathBuf::from("/opt/tools"));
        let fs = FakeFs::default()
            .file("/opt/tools/codex", "")
            .file("/Users/me/.nvm/versions/node/v24.1.0/bin/gemini", "");
        let list = detect(&env, &fs);
        assert_eq!(get(&list, AgentId::Codex).bin.as_deref(), Some("/opt/tools/codex"));
        assert_eq!(get(&list, AgentId::Gemini).bin.as_deref(), Some("/Users/me/.nvm/versions/node/v24.1.0/bin/gemini"));
    }

    #[test]
    fn windows_binaries_need_an_extension() {
        let env = HostEnv {
            platform: Platform::Windows,
            home: PathBuf::from("C:/Users/me"),
            path: vec![PathBuf::from("C:/tools")],
            appdata: Some(PathBuf::from("C:/Users/me/AppData/Roaming")),
            login: None,
            app: None,
        };
        let fs = FakeFs::default().file("C:/tools/hermes.exe", "").file("C:/tools/codex.cmd", "");
        let list = detect(&env, &fs);
        assert_eq!(get(&list, AgentId::Hermes).bin.as_deref().map(Path::new), Some(Path::new("C:/tools/hermes.exe")));
        assert_eq!(get(&list, AgentId::Codex).bin.as_deref().map(Path::new), Some(Path::new("C:/tools/codex.cmd")));
        assert_eq!(
            config_path(AgentId::ClaudeDesktop, &env),
            PathBuf::from("C:/Users/me/AppData/Roaming/Claude/claude_desktop_config.json")
        );
    }

    #[test]
    fn app_bundles_count_as_installed() {
        let fs = FakeFs::default().dir("/Applications/Cursor.app").dir("/Applications/Claude.app");
        let list = detect(&mac_env(), &fs);
        assert!(get(&list, AgentId::Cursor).installed);
        let desktop = get(&list, AgentId::ClaudeDesktop);
        assert!(desktop.installed);
        assert!(desktop.connectable);
        assert_eq!(desktop.chat, ChatSupport::External);
    }

    #[test]
    fn the_store_version_of_claude_desktop_keeps_its_config_in_its_package() {
        let mut env = mac_env();
        env.platform = Platform::Windows;
        env.home = PathBuf::from("C:/Users/me");
        env.appdata = Some(PathBuf::from("C:/Users/me/AppData/Roaming"));
        let roaming = PathBuf::from("C:/Users/me/AppData/Local/Packages/Claude_pzs8sxrjxfjjc/LocalCache/Roaming/Claude");
        let fs = FakeFs::default().file(
            "C:/Users/me/AppData/Local/Packages/Claude_pzs8sxrjxfjjc/LocalCache/Roaming/Claude/claude_desktop_config.json",
            r#"{"mcpServers":{"burrowser":{}}}"#,
        );
        assert_eq!(resolve_config_path(AgentId::ClaudeDesktop, &env, &fs), roaming.join("claude_desktop_config.json"));
        let list = detect(&env, &fs);
        assert!(get(&list, AgentId::ClaudeDesktop).installed);
        assert!(get(&list, AgentId::ClaudeDesktop).connected);
    }

    #[test]
    fn copilot_in_vs_code_can_be_connected_but_only_its_cli_can_chat() {
        let fs = FakeFs::default().dir("/Applications/Visual Studio Code.app");
        let list = detect(&mac_env(), &fs);
        let c = get(&list, AgentId::Copilot);
        assert!(c.installed && c.connectable);
        assert_eq!(c.chat, ChatSupport::External);
        let fs = fs.file("/usr/bin/copilot", "");
        assert_eq!(get(&detect(&mac_env(), &fs), AgentId::Copilot).chat, ChatSupport::Ready);
    }

    #[cfg(unix)]
    #[test]
    fn finds_the_newer_agents_and_their_configs() {
        let fs = FakeFs::default()
            .file("/Users/me/.grok/bin/grok", "")
            .file("/Users/me/.grok/config.toml", "[mcp_servers.burrowser]\nurl = \"x\"\n")
            .file("/usr/bin/qwen", "")
            .file("/Users/me/.qwen/settings.json", r#"{"mcpServers":{"burrowser":{"httpUrl":"x"}}}"#)
            .file("/usr/bin/cline", "")
            .dir("/Applications/Windsurf.app")
            .dir("/Applications/Kiro.app");
        let list = detect(&mac_env(), &fs);
        for id in [AgentId::Grok, AgentId::Qwen, AgentId::Cline, AgentId::Windsurf, AgentId::Kiro] {
            assert!(get(&list, id).installed && get(&list, id).connectable, "{id:?}");
        }
        assert!(get(&list, AgentId::Grok).connected && get(&list, AgentId::Qwen).connected);
        assert!(!get(&list, AgentId::Kiro).connected);
    }

    #[cfg(unix)]
    #[test]
    fn an_entry_with_an_old_port_points_elsewhere() {
        let cases = [
            (AgentId::Claude, r#"{"mcpServers":{"burrowser":{"type":"http","url":"http://127.0.0.1:PORT/mcp"}}}"#),
            (AgentId::Gemini, r#"{"mcpServers":{"burrowser":{"httpUrl":"http://127.0.0.1:PORT/mcp"}}}"#),
            (AgentId::Windsurf, r#"{"mcpServers":{"burrowser":{"serverUrl":"http://localhost:PORT/mcp"}}}"#),
            (AgentId::Codex, "[mcp_servers.burrowser]\nurl = \"http://127.0.0.1:PORT/mcp\"\n"),
            (AgentId::Hermes, "mcp_servers:\n  other:\n    url: \"http://127.0.0.1:9/mcp\"\n  burrowser:\n    url: \"http://127.0.0.1:PORT/mcp\"\n"),
            (AgentId::OpenCode, r#"{"mcp":{"burrowser":{"type":"remote","url":"http://127.0.0.1:PORT/mcp"}}}"#),
            (AgentId::OpenClaw, "{ mcp: { servers: { burrowser: { url: 'http://127.0.0.1:PORT/mcp' } } } }"),
        ];
        for (id, text) in cases {
            let text = text.replace("PORT", "47800");
            assert!(!points_elsewhere(id, &text, 47800), "{id:?}");
            assert!(points_elsewhere(id, &text, 27800), "{id:?}");
        }
        // another server's port says nothing about Burrowser's entry
        let other = r#"{"mcpServers":{"figma":{"url":"http://127.0.0.1:3845/mcp"},"burrowser":{"command":"/x/burrowser","args":["--mcp"]}}}"#;
        assert!(!points_elsewhere(AgentId::ClaudeDesktop, other, 47800));
        assert!(!points_elsewhere(AgentId::Claude, "not json", 47800));
    }

    #[test]
    fn windows_paths_are_shown_with_backslashes_only() {
        assert_eq!(shown_path(Platform::Windows, Path::new(r"C:\Users\me\.local/bin\claude.exe")), r"C:\Users\me\.local\bin\claude.exe");
        assert_eq!(shown_path(Platform::Mac, Path::new("/Users/me/.local/bin/claude")), "/Users/me/.local/bin/claude");
    }

    #[test]
    fn a_config_folder_alone_is_evidence_but_not_installed() {
        let fs = FakeFs::default().dir("/Users/me/.hermes");
        let h = detect(&mac_env(), &fs).into_iter().find(|a| a.id == AgentId::Hermes).unwrap();
        assert!(!h.installed);
        // joined with the separator of the computer that runs the test
        assert_eq!(h.evidence, vec![Path::new("/Users/me").join(".hermes").display().to_string()]);
    }

    #[test]
    fn reads_connection_state_from_each_config_format() {
        let fs = FakeFs::default()
            .file("/Users/me/.local/bin/claude", "")
            .file("/Users/me/.claude.json", r#"{"mcpServers":{"burrowser":{"type":"http"}}}"#)
            .file("/usr/bin/codex", "")
            .file("/Users/me/.codex/config.toml", "[mcp_servers.burrowser]\nurl = \"x\"\n")
            .file("/usr/bin/gemini", "")
            .file("/Users/me/.gemini/settings.json", r#"{"mcpServers":{"other":{}}}"#)
            .file("/usr/bin/hermes", "")
            .file("/Users/me/.hermes/config.yaml", "model: x\nmcp_servers:\n  burrowser:\n    url: x\n");
        let list = detect(&mac_env(), &fs);
        assert!(get(&list, AgentId::Claude).connected);
        assert!(get(&list, AgentId::Codex).connected);
        assert!(!get(&list, AgentId::Gemini).connected);
        assert!(get(&list, AgentId::Hermes).connected);
    }

    #[test]
    fn is_connected_ignores_mentions_outside_the_mcp_section() {
        assert!(!is_connected(AgentId::Claude, r#"{"projects":{"/x/burrowser":{}}}"#));
        assert!(!is_connected(AgentId::Claude, "not json"));
        assert!(!is_connected(AgentId::Codex, "[projects.\"/x/burrowser\"]\n"));
        assert!(is_connected(AgentId::Codex, "[mcp_servers.\"burrowser\"]\nurl = \"x\"\n"));
        assert!(!is_connected(AgentId::Hermes, "notes: burrowser\n"));
        assert!(is_connected(AgentId::OpenClaw, "{ mcp: { servers: { burrowser: { url: 'x' } } } }"));
        assert!(is_connected(AgentId::Cursor, r#"{"mcpServers":{"burrowser":{"url":"x"}}}"#));
    }

    #[cfg(unix)]
    #[test]
    fn finds_opencode_in_its_install_folder_and_reads_jsonc() {
        let fs = FakeFs::default()
            .file("/Users/me/.opencode/bin/opencode", "")
            .file(
                "/Users/me/.config/opencode/opencode.jsonc",
                "{\n  // my setup\n  \"$schema\": \"https://opencode.ai/config.json\",\n  \"mcp\": { \"burrowser\": { \"url\": \"http://x/*y*/\", }, },\n}\n",
            );
        let env = mac_env();
        let o = detect(&env, &fs).into_iter().find(|a| a.id == AgentId::OpenCode).unwrap();
        assert!(o.installed);
        assert_eq!(o.bin.as_deref(), Some("/Users/me/.opencode/bin/opencode"));
        assert!(o.connected);
        assert_eq!(resolve_config_path(AgentId::OpenCode, &env, &fs), PathBuf::from("/Users/me/.config/opencode/opencode.jsonc"));
        assert_eq!(resolve_config_path(AgentId::OpenCode, &env, &FakeFs::default()), PathBuf::from("/Users/me/.config/opencode/opencode.json"));
        assert!(!is_connected(AgentId::OpenCode, r#"{"mcp":{"other":{}},"note":"burrowser // not a comment"}"#));
        assert_eq!(strip_jsonc(r#"{"a":"x//y", /* c */ "b":[1,],}"#), r#"{"a":"x//y",  "b":[1]}"#);
    }

    #[test]
    fn parses_versions() {
        assert_eq!(parse_version("2.1.211 (Claude Code)\n").as_deref(), Some("2.1.211"));
        assert_eq!(parse_version("codex-cli 0.98.0").as_deref(), Some("0.98.0"));
        assert_eq!(parse_version("Hermes Agent v1.4\n").as_deref(), Some("1.4"));
        assert_eq!(parse_version("no digits"), None);
    }
}
