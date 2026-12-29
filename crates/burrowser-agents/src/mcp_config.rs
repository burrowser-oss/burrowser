//! The MCP config JSON a client pastes to reach Burrowser (tray "Copy MCP config").

pub const MCP_PORT: u16 = 47800;

/// The MCP config block shown in the app and in the docs; keep it stable so pasted configs stay
/// valid.
pub fn build_mcp_config(token: &str, url: &str) -> String {
    let auth = serde_json::to_string(&format!("Bearer {token}")).expect("string serializes");
    format!(
        r#"{{"mcpServers":{{"burrowser":{{"type":"http","url":"{url}","headers":{{"Authorization":{auth}}}}}}}}}"#
    )
}

/// The `mcpServers` object as a JSON value (for `claude --mcp-config` and previews).
pub fn mcp_config_value(url: &str, token: &str) -> serde_json::Value {
    serde_json::json!({
        "mcpServers": {
            "burrowser": { "type": "http", "url": url, "headers": { "Authorization": format!("Bearer {token}") } }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn produces_the_exact_config_string() {
        assert_eq!(
            build_mcp_config("abc123", "http://127.0.0.1:47800/mcp"),
            r#"{"mcpServers":{"burrowser":{"type":"http","url":"http://127.0.0.1:47800/mcp","headers":{"Authorization":"Bearer abc123"}}}}"#
        );
    }

    #[test]
    fn escapes_the_token_as_json() {
        let s = build_mcp_config("a\"b", "http://127.0.0.1:1/mcp");
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["mcpServers"]["burrowser"]["headers"]["Authorization"], "Bearer a\"b");
    }
}
