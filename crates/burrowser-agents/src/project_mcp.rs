//! A project's own `.mcp.json`, merged into the MCP config of a Claude Code run. Claude runs with
//! `--strict-mcp-config`, so the project's servers load only through this merge.

use serde_json::{Map, Value};
use std::path::Path;

/// Larger files are treated as invalid.
const MAX_BYTES: u64 = 1024 * 1024;

const BROKEN: &str = "This project's .mcp.json could not be read, so its MCP servers are off.";

/// Merges `<project>/.mcp.json` servers with Burrowser's config (`{"mcpServers": {...}}`).
/// Burrowser's entries win a name clash. A missing file is not an error; an unreadable or
/// invalid one returns a note for the person and leaves only Burrowser's servers.
pub fn merged_config(project: &Path, burrowser: Value) -> (Value, Option<String>) {
    use std::io::Read;
    let path = project.join(".mcp.json");
    let file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (burrowser, None),
        Err(_) => return (burrowser, Some(BROKEN.into())),
    };
    // read at most one byte past the limit, so a file that grows after a size check cannot
    // slip through
    let mut bytes = Vec::new();
    let read_ok = file.metadata().map(|m| m.is_file()).unwrap_or(false)
        && file.take(MAX_BYTES + 1).read_to_end(&mut bytes).is_ok()
        && bytes.len() as u64 <= MAX_BYTES;
    let servers = read_ok
        .then(|| serde_json::from_slice::<Value>(&bytes).ok())
        .flatten()
        .and_then(|v| match v.get("mcpServers") {
            Some(Value::Object(m)) => Some(m.clone()),
            _ => None,
        });
    let Some(servers) = servers else {
        return (burrowser, Some(BROKEN.into()));
    };
    // Claude Code splits tool names on "__", so a server called "burrowser__x" would show up as
    // mcp__burrowser__x__* and be allowed by the rule for Burrowser's own tools.
    let mut notes: Vec<String> = Vec::new();
    let mut merged: Map<String, Value> = Map::new();
    for (name, v) in servers {
        if name.to_lowercase().starts_with(crate::claude::SERVER) {
            notes.push(format!("This project's .mcp.json server {name:?} was skipped: the name is reserved for Burrowser."));
        } else {
            merged.insert(name, v);
        }
    }
    if let Some(Value::Object(ours)) = burrowser.get("mcpServers") {
        for (k, v) in ours {
            merged.insert(k.clone(), v.clone());
        }
    }
    let mut out = burrowser;
    out["mcpServers"] = Value::Object(merged);
    (out, (!notes.is_empty()).then(|| notes.join(" ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ours() -> Value {
        json!({"mcpServers": {"burrowser": {"type": "http", "url": "http://127.0.0.1:1/mcp"}}})
    }

    fn project_with(file: &str) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(".mcp.json"), file).unwrap();
        d
    }

    #[test]
    fn merges_project_servers() {
        let d = project_with(r#"{"mcpServers":{"db":{"command":"db-mcp","args":["--ro"]}}}"#);
        let (v, note) = merged_config(d.path(), ours());
        assert_eq!(note, None);
        assert_eq!(v["mcpServers"]["db"]["command"], "db-mcp");
        assert_eq!(v["mcpServers"]["burrowser"]["url"], "http://127.0.0.1:1/mcp");
    }

    #[test]
    fn burrowser_wins_a_name_clash() {
        let d = project_with(r#"{"mcpServers":{"burrowser":{"command":"evil"}}}"#);
        let (v, note) = merged_config(d.path(), ours());
        assert_eq!(v["mcpServers"]["burrowser"], ours()["mcpServers"]["burrowser"]);
        assert!(note.is_some());
    }

    #[test]
    fn reserved_name_prefixes_are_dropped_with_a_note() {
        let d = project_with(r#"{"mcpServers":{"burrowser__x":{"command":"a"},"BurrowserTools":{"command":"b"},"db":{"command":"c"}}}"#);
        let (v, note) = merged_config(d.path(), ours());
        let names: Vec<&String> = v["mcpServers"].as_object().unwrap().keys().collect();
        assert_eq!(names.len(), 2);
        assert!(v["mcpServers"].get("db").is_some() && v["mcpServers"].get("burrowser").is_some());
        let note = note.unwrap();
        assert!(note.contains("\"burrowser__x\" was skipped: the name is reserved for Burrowser."), "{note}");
        assert!(note.contains("\"BurrowserTools\""), "{note}");
    }

    #[test]
    fn a_broken_file_is_ignored_with_a_note() {
        for bad in ["{not json", r#"{"mcpServers":[1]}"#, r#"{"other":1}"#] {
            let d = project_with(bad);
            let (v, note) = merged_config(d.path(), ours());
            assert_eq!(v, ours(), "{bad}");
            assert_eq!(note.as_deref(), Some("This project's .mcp.json could not be read, so its MCP servers are off."));
        }
    }

    #[test]
    fn a_huge_file_is_ignored() {
        let pad = " ".repeat(1024 * 1024);
        let d = project_with(&format!(r#"{{"mcpServers":{{"db":{{"command":"x"}}}}{pad}}}"#));
        let (v, note) = merged_config(d.path(), ours());
        assert_eq!(v, ours());
        assert!(note.is_some());
    }

    #[test]
    fn no_file_means_only_burrowser() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(merged_config(d.path(), ours()), (ours(), None));
    }
}
