//! The map as an MCP server for agents: JSON-RPC over plain HTTP POSTs (MCP's Streamable HTTP, answered
//! with JSON, no event stream, no sessions). Two tools: search the docs, read one.

use std::path::Path;

use serde_json::{json, Value};
use tracing::{info, warn};

use crate::view::search::{self, DEFAULT_LIMIT};

/// Protocol versions this server speaks, newest first. A client asking for another gets the newest.
const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Docs for this product's code: what exists, how it works, and what to reuse. \
Before planning a change, read overview.md with read_doc, then search_docs for the parts you will touch \
and read_doc the matches. Each feature or system doc ends with the exact functions and files it covers.";

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// Answers one POSTed message. `None` for a notification, which gets no reply.
pub fn handle(output: &Path, body: &[u8]) -> Option<Value> {
    let message: Value = match serde_json::from_slice(body) {
        Ok(message) => message,
        Err(e) => return Some(error(Value::Null, PARSE_ERROR, &format!("not JSON: {e}"))),
    };

    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return Some(error(Value::Null, INVALID_REQUEST, "expected one JSON-RPC request with a method"));
    };
    let Some(id) = message.get("id").cloned() else {
        info!(method, "mcp notification");
        return None;
    };
    let params = message.get("params").cloned().unwrap_or(Value::Null);

    let result = match method {
        "initialize" => Ok(initialize(&params)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools() })),
        "tools/call" => call_tool(output, &params),
        _ => Err((METHOD_NOT_FOUND, format!("unknown method {method}"))),
    };

    Some(match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, text)) => error(id, code, &text),
    })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn initialize(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = asked.filter(|v| PROTOCOL_VERSIONS.contains(v)).unwrap_or(PROTOCOL_VERSIONS[0]);

    json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "crew-docs", "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    })
}

fn tools() -> Value {
    json!([
        {
            "name": "search_docs",
            "description": "Find the docs about a part of the product: features, shared systems, product areas. Returns the best matches with their path, a one-line summary and a snippet.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words to look for, e.g. \"invoice reminders\" or a function name." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": search::MAX_LIMIT, "description": "How many matches, 8 if left out." }
                },
                "required": ["query"]
            }
        },
        {
            "name": "read_doc",
            "description": "Read one doc in full: overview.md, or a path search_docs returned, like features/<name>.md.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string", "description": "overview.md, areas/<name>.md, features/<name>.md or systems/<name>.md" } },
                "required": ["path"]
            }
        }
    ])
}

fn call_tool(output: &Path, params: &Value) -> Result<Value, (i64, String)> {
    let name = params.get("name").and_then(Value::as_str).ok_or((INVALID_PARAMS, "tools/call needs a tool name".to_string()))?;
    let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);

    match name {
        "search_docs" => {
            let query = arguments.get("query").and_then(Value::as_str).ok_or((INVALID_PARAMS, "search_docs needs a query".to_string()))?;
            let limit = arguments.get("limit").and_then(Value::as_u64).map(|l| l as usize).unwrap_or(DEFAULT_LIMIT);
            let hits = search::search(&search::load_docs(output), query, limit);
            info!(query, limit, results = hits.len(), "mcp search");

            Ok(text_result(&format_hits(query, &hits), false))
        }
        "read_doc" => {
            let path = arguments.get("path").and_then(Value::as_str).ok_or((INVALID_PARAMS, "read_doc needs a path".to_string()))?;

            match search::read_doc(output, path) {
                Ok(text) => {
                    info!(path, "mcp read");
                    Ok(text_result(&text, false))
                }
                Err(e) => {
                    warn!(path, error = %e, "mcp read refused");
                    Ok(text_result(&format!("{e:#}"), true))
                }
            }
        }
        _ => Err((INVALID_PARAMS, format!("unknown tool {name}"))),
    }
}

fn text_result(text: &str, is_error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

fn format_hits(query: &str, hits: &[search::Hit]) -> String {
    if hits.is_empty() {
        return format!("No doc mentions {query:?}. Read overview.md for the list of every feature and system, or try other words.");
    }

    let mut out = String::new();

    for hit in hits {
        out.push_str(&format!("{} ({}): {}\n", hit.path, hit.kind, hit.title));

        if !hit.summary.is_empty() {
            out.push_str(&format!("  {}\n", hit.summary));
        }

        out.push_str(&format!("  > {}\n\n", hit.snippet));
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("features")).unwrap();
        std::fs::write(dir.path().join("features/reminders.md"), "# Due-date reminders\n\n## What it does\n\nEmails a reminder when a task is due.\n").unwrap();
        std::fs::write(dir.path().join("overview.md"), "# Map overview\n\n## Summary\n\nA task tracker.\n").unwrap();
        dir
    }

    fn call(dir: &Path, message: Value) -> Value {
        handle(dir, message.to_string().as_bytes()).expect("a reply")
    }

    #[test]
    fn initialize_agrees_on_a_version_and_points_at_the_overview() {
        let dir = map();

        let reply = call(dir.path(), json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-03-26" } }));
        let unknown = call(dir.path(), json!({ "jsonrpc": "2.0", "id": 2, "method": "initialize", "params": { "protocolVersion": "1999-01-01" } }));

        assert_eq!(reply["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(unknown["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
        assert!(reply["result"]["instructions"].as_str().unwrap().contains("overview.md"));
        assert_eq!(reply["id"], 1);
    }

    #[test]
    fn tools_are_listed_with_their_inputs() {
        let reply = call(map().path(), json!({ "jsonrpc": "2.0", "id": "a", "method": "tools/list" }));
        let names: Vec<&str> = reply["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();

        assert_eq!(names, vec!["search_docs", "read_doc"]);
        assert_eq!(reply["result"]["tools"][0]["inputSchema"]["required"][0], "query");
    }

    #[test]
    fn search_and_read_answer_with_text() {
        let dir = map();

        let found = call(dir.path(), json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "search_docs", "arguments": { "query": "reminder email" } } }));
        let read = call(dir.path(), json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "read_doc", "arguments": { "path": "features/reminders.md" } } }));
        let refused = call(dir.path(), json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "read_doc", "arguments": { "path": "../state.json" } } }));

        assert!(found["result"]["content"][0]["text"].as_str().unwrap().starts_with("features/reminders.md (feature): Due-date reminders"));
        assert!(read["result"]["content"][0]["text"].as_str().unwrap().starts_with("# Due-date reminders"));
        assert_eq!(refused["result"]["isError"], true);
    }

    #[test]
    fn bad_messages_get_json_rpc_errors() {
        let dir = map();

        assert_eq!(handle(dir.path(), b"{nope").unwrap()["error"]["code"], PARSE_ERROR);
        assert_eq!(call(dir.path(), json!([{ "jsonrpc": "2.0", "id": 1, "method": "ping" }]))["error"]["code"], INVALID_REQUEST);
        assert_eq!(call(dir.path(), json!({ "jsonrpc": "2.0", "id": 1, "method": "resources/list" }))["error"]["code"], METHOD_NOT_FOUND);
        assert_eq!(call(dir.path(), json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "search_docs", "arguments": {} } }))["error"]["code"], INVALID_PARAMS);
    }

    #[test]
    fn notifications_get_no_reply() {
        assert!(handle(map().path(), br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());
    }
}
