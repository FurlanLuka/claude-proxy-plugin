//! The map as an MCP server for agents: JSON-RPC over plain HTTP POSTs (MCP's Streamable HTTP, answered
//! with JSON, no event stream, no sessions). Two tools: search the docs, read one. Feature pages are the
//! level to read first; the parts under them carry the code-level detail.

use std::path::Path;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use tracing::{info, warn};

use crate::map::model::EntryKind;
use crate::map::store::{AREAS_FOLDER, OVERVIEW_FILE};
use crate::search::index::{DocKind, Index, Section};
use crate::search::rank;
use crate::util::slugify;

/// Matches returned when the agent does not say, and the most it may ask for.
const DEFAULT_LIMIT: usize = 8;
const MAX_LIMIT: usize = 20;

/// The map's search index, built on demand; the error says why there is none.
pub type IndexSource<'a> = &'a dyn Fn() -> std::result::Result<Arc<Index>, String>;

/// Protocol versions this server speaks, newest first. A client asking for another gets the newest.
const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Docs for this product's code: what exists, how it works, and what to reuse. \
Before planning a change, read overview.md with read_doc, then search_docs for what you will touch. \
Read a feature page (areas/<area>/<feature>.md) first: it says what the feature is and lists its parts. \
Then read_doc the parts and systems you need for code-level detail: each ends with the exact functions \
and files it covers.";

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// Answers one POSTed message. `None` for a notification, which gets no reply.
pub fn handle(output: &Path, index: IndexSource, body: &[u8]) -> Option<Value> {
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
        "tools/call" => call_tool(output, index, &params),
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
            "description": "Find the docs about something in the product: features, the technical parts each feature is made of, shared systems, product areas. Returns the best matches with their path, kind, a short summary and the passage that matched. A feature match lists its parts; a part match names its feature. Read the feature page first, then its parts for code-level detail.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words to look for, e.g. \"invoice reminders\" or a function name." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "description": "How many matches, 8 if left out." }
                },
                "required": ["query"]
            }
        },
        {
            "name": "read_doc",
            "description": "Read one doc in full: overview.md, or a path search_docs returned. A feature page (areas/<area>/<feature>.md) explains the feature in plain words and links its parts; a part (features/<name>.md) or system (systems/<name>.md) names the functions and files.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string", "description": "overview.md, areas/<area>.md, areas/<area>/<feature>.md, features/<name>.md or systems/<name>.md" } },
                "required": ["path"]
            }
        }
    ])
}

fn call_tool(output: &Path, index: IndexSource, params: &Value) -> std::result::Result<Value, (i64, String)> {
    let name = params.get("name").and_then(Value::as_str).ok_or((INVALID_PARAMS, "tools/call needs a tool name".to_string()))?;
    let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);

    match name {
        "search_docs" => {
            let query = arguments.get("query").and_then(Value::as_str).ok_or((INVALID_PARAMS, "search_docs needs a query".to_string()))?;
            let limit = arguments.get("limit").and_then(Value::as_u64).map_or(DEFAULT_LIMIT, |l| l as usize).clamp(1, MAX_LIMIT);
            let index = match index() {
                Ok(index) => index,
                Err(reason) => return Ok(text_result(&format!("No map to search: {reason}"), true)),
            };
            let text = search_text(&index, query, limit);

            Ok(text_result(&text, false))
        }
        "read_doc" => {
            let path = arguments.get("path").and_then(Value::as_str).ok_or((INVALID_PARAMS, "read_doc needs a path".to_string()))?;

            match read_doc(output, path) {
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

/// Where a doc's Markdown is, as `read_doc` takes it.
fn doc_path(kind: DocKind, id: &str) -> String {
    match kind {
        DocKind::Feature => format!("{AREAS_FOLDER}/{id}.md"),
        DocKind::Part => format!("{}/{id}.md", EntryKind::Feature.folder()),
        DocKind::System => format!("{}/{id}.md", EntryKind::System.folder()),
        DocKind::Area => format!("{AREAS_FOLDER}/{id}.md"),
        DocKind::Overview => OVERVIEW_FILE.to_string(),
    }
}

/// The best written docs for `query`, as text an agent reads: path, kind and name, the plain summary,
/// and the passage that matched.
fn search_text(index: &Index, query: &str, limit: usize) -> String {
    let (terms, corrections) = rank::prepare(index, query, false);
    let (hits, matched) = rank::search_docs(index, &terms, |doc| doc.written);
    info!(query, limit, results = hits.len(), "mcp search");

    if hits.is_empty() {
        return format!("No doc mentions {query:?}. Read overview.md for the list of every feature and system, or try other words.");
    }

    let mut out = String::new();

    for c in &corrections {
        out.push_str(&format!("Searched for {:?} instead of {:?}.\n", c.to, c.from));
    }

    if matched == rank::Matched::Some {
        out.push_str("No doc mentions every word; these mention some.\n");
    }

    if !out.is_empty() {
        out.push('\n');
    }

    for hit in hits.iter().take(limit) {
        let doc = &index.docs[hit.doc];
        let summary = doc.passages.iter().find(|p| p.section == Section::What).map(|p| rank::snippet(&p.text, 0)).unwrap_or_default();
        out.push_str(&format!("{} ({}): {}\n", doc_path(doc.kind, &doc.id), doc.kind.as_str(), doc.name));

        if !summary.is_empty() {
            out.push_str(&format!("  {summary}\n"));
        }

        if let Some(passage) = &hit.passage {
            out.push_str(&format!("  > {}\n", passage.snippet));
        }

        if let Some(feature) = &doc.feature_id {
            out.push_str(&format!("  part of {} ({})\n", doc_path(DocKind::Feature, feature), doc.group));
        }

        if !doc.parts.is_empty() {
            let parts: Vec<String> = doc.parts.iter().map(|p| doc_path(p.kind, &p.id)).collect();
            out.push_str(&format!("  parts: {}\n", parts.join(", ")));
        }

        out.push('\n');
    }

    out
}

/// Whether `path` names a doc of the map: the overview, a page in one of the map's own folders, or a
/// feature page in its area's folder. Every folder and file name must be a clean slug.
fn is_doc_path(path: &str) -> bool {
    if path == OVERVIEW_FILE {
        return true;
    }

    let clean = |slug: &&str| !slug.is_empty() && slugify(slug) == **slug;
    let Some(stem) = path.strip_suffix(".md") else { return false };
    let segments: Vec<&str> = stem.split('/').collect();

    match segments.as_slice() {
        [folder, slug] => [AREAS_FOLDER, EntryKind::Feature.folder(), EntryKind::System.folder()].contains(folder) && clean(slug),
        [folder, area, feature] => *folder == AREAS_FOLDER && clean(area) && clean(feature),
        _ => false,
    }
}

/// Reads one doc by its path in the map. Only paths [`is_doc_path`] allows: an agent's path is never
/// joined onto the folder as given.
pub fn read_doc(output: &Path, path: &str) -> Result<String> {
    if !is_doc_path(path) {
        bail!("no doc at {path:?}: use overview.md or a path from search_docs, like areas/<area>/<feature>.md or features/<name>.md");
    }

    std::fs::read_to_string(output.join(path)).with_context(|| format!("no doc at {path}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::map::model::{feature_id, Area, DocStatus, Entry, Feature, State};

    fn map() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("features")).unwrap();
        std::fs::write(dir.path().join("features/reminders.md"), "# Due-date reminders\n\n## What it does\n\nEmails a reminder when a task is due.\n").unwrap();
        std::fs::write(dir.path().join("overview.md"), "# Map overview\n\n## Summary\n\nA task tracker.\n").unwrap();
        std::fs::create_dir_all(dir.path().join("areas/tasks")).unwrap();
        std::fs::write(dir.path().join("areas/tasks/nudges.md"), "# Nudges\n\n## What it is\n\nPeople are nudged before a task is late.\n").unwrap();
        dir
    }

    fn index() -> Arc<Index> {
        let mut state = State::new();
        let entry = |slug: &str, name: &str, what: &str, doc| Entry {
            slug: slug.into(),
            name: name.into(),
            what_it_does: Some(what.into()),
            doc,
            ..Entry::default()
        };
        state.entries.insert("reminders".into(), entry("reminders", "Due-date reminders", "Emails a reminder when a task is due.", DocStatus::Written));
        // Planned but never written: no prose, so no Markdown to read.
        let mut digest = entry("digest", "Reminder digest", "", DocStatus::Pending);
        digest.what_it_does = None;
        state.entries.insert("digest".into(), digest);
        // Waiting to be rewritten: its last prose and its file are still there.
        state.entries.insert("snooze".into(), entry("snooze", "Reminder snoozing", "Snoozes a reminder email.", DocStatus::Pending));
        // The reminders entry is the one part of the feature "Nudges".
        let nudges = feature_id("tasks", "Nudges");
        let reminders = state.entries.get_mut("reminders").unwrap();
        reminders.area = Some("Tasks".into());
        reminders.group = Some("Nudges".into());
        state.areas.insert("tasks".into(), Area { slug: "tasks".into(), name: "Tasks".into(), grouped_from: Some("x".into()), ..Area::default() });
        state.features.insert(
            nudges.clone(),
            Feature { id: nudges, name: "Nudges".into(), area: "tasks".into(), what_it_is: Some("People are nudged before a task is late.".into()), ..Feature::default() },
        );
        state.overview = Some(crate::map::model::Overview { summary: "A task tracker that emails reminders.".into(), ..Default::default() });

        Arc::new(Index::build(&state))
    }

    fn call(dir: &Path, message: Value) -> Value {
        let built = index();
        let source = move || Ok(built.clone());
        handle(dir, &source, message.to_string().as_bytes()).expect("a reply")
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
        let text = found["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("overview.md (overview): Map overview"), "{text}");
        assert!(!text.contains("digest"), "a doc never written is not offered: {text}");
        assert!(text.contains("features/snooze.md"), "a doc waiting for a rewrite still is: {text}");
        let read = call(dir.path(), json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "read_doc", "arguments": { "path": "features/reminders.md" } } }));
        let refused = call(dir.path(), json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "read_doc", "arguments": { "path": "../state.json" } } }));

        assert!(text.contains("features/reminders.md (part): Due-date reminders"), "{text}");
        assert!(text.contains("  part of areas/tasks/nudges.md (Nudges)"), "a part names its feature: {text}");
        assert!(read["result"]["content"][0]["text"].as_str().unwrap().starts_with("# Due-date reminders"));
        assert_eq!(refused["result"]["isError"], true);
    }

    fn tool(dir: &Path, name: &str, arguments: Value) -> Value {
        call(dir, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } }))["result"].clone()
    }

    #[test]
    fn a_feature_page_is_found_and_read_by_its_path() {
        let dir = map();

        let found = tool(dir.path(), "search_docs", json!({ "query": "nudged" }));
        let text = found["content"][0]["text"].as_str().unwrap();
        let read = tool(dir.path(), "read_doc", json!({ "path": "areas/tasks/nudges.md" }));

        assert!(text.starts_with("areas/tasks/nudges.md (feature): Nudges"), "{text}");
        assert!(text.contains("  parts: features/reminders.md"), "a feature lists the parts to open next: {text}");
        assert_eq!(read["isError"], false, "{read}");
        assert!(read["content"][0]["text"].as_str().unwrap().starts_with("# Nudges"));
    }

    #[test]
    fn a_feature_path_cannot_leave_the_map() {
        let dir = map();
        std::fs::write(dir.path().join("state.json"), "{}").unwrap();
        std::fs::write(dir.path().join("areas/tasks/Notes.md"), "x").unwrap();

        for bad in ["areas/../state.json", "areas/tasks/../../state.json", "areas/../features/reminders.md", "areas/tasks/../nudges.md", "areas//nudges.md", "areas/tasks/.md", "areas/tasks/Notes.md", "features/tasks/nudges.md", "areas/tasks/nudges/more.md", "areas/tasks/nudges"] {
            let refused = tool(dir.path(), "read_doc", json!({ "path": bad }));

            assert!(!is_doc_path(bad), "{bad}");
            assert_eq!(refused["isError"], true, "{bad}");
            assert!(refused["content"][0]["text"].as_str().unwrap().contains("use overview.md"), "{bad}: refused before any file is opened");
        }
    }

    #[test]
    fn the_tools_say_to_read_features_before_parts() {
        let dir = map();
        let listed = call(dir.path(), json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }));
        let started = call(dir.path(), json!({ "jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {} }));

        for text in [listed["result"]["tools"][0]["description"].as_str().unwrap(), listed["result"]["tools"][1]["description"].as_str().unwrap(), started["result"]["instructions"].as_str().unwrap()] {
            assert!(text.contains("feature") && text.contains("part"), "{text}");
            assert!(!text.contains("group"), "{text}");
        }

        assert!(listed["result"]["tools"][1]["inputSchema"]["properties"]["path"]["description"].as_str().unwrap().contains("areas/<area>/<feature>.md"));
    }

    #[test]
    fn bad_messages_get_json_rpc_errors() {
        let dir = map();

        let built = index();
        let source = move || Ok(built.clone());
        assert_eq!(handle(dir.path(), &source, b"{nope").unwrap()["error"]["code"], PARSE_ERROR);
        assert_eq!(call(dir.path(), json!([{ "jsonrpc": "2.0", "id": 1, "method": "ping" }]))["error"]["code"], INVALID_REQUEST);
        assert_eq!(call(dir.path(), json!({ "jsonrpc": "2.0", "id": 1, "method": "resources/list" }))["error"]["code"], METHOD_NOT_FOUND);
        assert_eq!(call(dir.path(), json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "search_docs", "arguments": {} } }))["error"]["code"], INVALID_PARAMS);
    }

    #[test]
    fn notifications_get_no_reply() {
        let source = || Err("no map".to_string());
        assert!(handle(map().path(), &source, br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());
    }

    #[test]
    fn without_a_map_search_says_so() {
        let source = || Err("no map yet: run crew-docs scan".to_string());
        let message = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "search_docs", "arguments": { "query": "x" } } });

        let reply = handle(map().path(), &source, message.to_string().as_bytes()).unwrap();

        assert_eq!(reply["result"]["isError"], true);
        assert!(reply["result"]["content"][0]["text"].as_str().unwrap().contains("no map yet"));
    }

    #[test]
    fn only_map_docs_can_be_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("features")).unwrap();
        std::fs::write(dir.path().join("features/tasks.md"), "# Tasks\n").unwrap();
        std::fs::write(dir.path().join("overview.md"), "# Map overview\n").unwrap();
        std::fs::write(dir.path().join("state.json"), "{}").unwrap();

        assert_eq!(read_doc(dir.path(), "features/tasks.md").unwrap(), "# Tasks\n");
        assert!(read_doc(dir.path(), "overview.md").is_ok());

        for bad in ["state.json", "../state.json", "features/../state.json", "/etc/passwd", "features/Tasks.md", "secrets/x.md", "features/.md", "features/missing.md"] {
            assert!(read_doc(dir.path(), bad).is_err(), "{bad}");
        }
    }
}
