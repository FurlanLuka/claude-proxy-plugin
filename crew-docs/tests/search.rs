//! The search API end to end: a scripted scan writes a real map, and the view answers over HTTP.

mod common;

use std::io::{Read, Write};
use std::net::TcpStream;

use common::*;
use crew_docs::map::store;
use crew_docs::view::server::View;
use serde_json::Value;

fn get(port: u16, path: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(stream, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let status = raw[9..12].parse().unwrap();
    let body = raw.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");

    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

/// The task app, mapped by the scripted model, served on a free port.
fn mapped() -> (Fixture, View) {
    let fixture = Fixture::task_app();
    scan(&fixture.config(&["api"], 1), Some(&fake()));
    let view = View::start(fixture.output(), 0).unwrap();

    (fixture, view)
}

#[test]
fn searching_finds_the_doc_and_says_where_it_matched() {
    let (fixture, view) = mapped();
    let reminders = fixture.owner("reminders.js#remindTask");

    let (status, body) = get(view.port(), "/search?q=how+do+tasks+get+reminded");

    assert_eq!(status, 200, "{body}");
    assert_eq!(body["results"][0]["id"], reminders.as_str(), "{body}");
    assert_eq!(body["terms"], serde_json::json!(["task", "get", "remind"]), "stemmed, question words dropped");
    assert!(["all", "some"].contains(&body["match"].as_str().unwrap()));
    assert!(body["counts"]["docs"].as_u64().unwrap() >= 1);
    assert!(body["counts"]["functions"].is_u64() && body["counts"]["routes"].is_u64() && body["counts"]["files"].is_u64());
    assert!(body["areas"].as_array().unwrap().iter().any(|a| a["docs"].as_u64().unwrap() > 0));

    let first = &body["results"][0];
    assert!(first["area"]["id"].is_string() && first["repos"][0] == "api");
    assert!(first["match"]["code"]["line"].is_string() || first["match"]["passage"]["snippet"].is_string(), "{first}");
}

#[test]
fn code_tabs_page_through_functions_routes_and_files() {
    let (fixture, view) = mapped();

    let (_, functions) = get(view.port(), "/search?q=task&kind=functions&limit=2");
    let (_, rest) = get(view.port(), "/search?q=task&kind=functions&limit=2&offset=2");
    let (_, routes) = get(view.port(), "/search?q=remind&kind=routes");
    let (_, files) = get(view.port(), "/search?q=reminders&kind=files");

    assert_eq!(functions["kind"], "functions");
    assert_eq!(functions["results"].as_array().unwrap().len(), 2);
    assert!(functions["total"].as_u64().unwrap() > 2);
    assert_ne!(functions["results"][0], rest["results"][0]);
    assert!(functions["results"][0]["file"].as_str().unwrap().starts_with("api:"));
    assert_eq!(routes["results"][0]["line"], "POST /tasks/:id/remind");
    assert_eq!(routes["results"][0]["docs"][0]["id"], fixture.owner("reminders.js#remindTask").as_str());
    assert_eq!(files["results"][0]["line"], "api:reminders.js");
}

#[test]
fn a_typo_is_corrected_unless_asked_to_search_as_typed() {
    let (_fixture, view) = mapped();

    let (_, corrected) = get(view.port(), "/search?q=remindr");
    let (_, as_typed) = get(view.port(), "/search?q=remindr&as_typed=1");

    assert_eq!(corrected["corrected"][0]["from"], "remindr", "{corrected}");
    assert!(corrected["counts"]["docs"].as_u64().unwrap() > 0);
    assert_eq!(as_typed["corrected"], serde_json::json!([]));
    assert_eq!(as_typed["match"], "none");
}

#[test]
fn one_doc_comes_whole_with_its_parts_and_connections() {
    let (fixture, view) = mapped();
    let reminders = fixture.owner("reminders.js#remindTask");

    let (status, doc) = get(view.port(), &format!("/docs/{reminders}"));

    assert_eq!(status, 200, "{doc}");
    assert_eq!(doc["entry_points"][0]["label"], "POST /tasks/:id/remind");
    assert!(doc["files"].as_array().unwrap().iter().any(|f| f == "api:reminders.js"));
    assert!(doc["lines"].as_u64().unwrap() > 0);
    assert!(doc["what_it_does"].is_string() && doc["walkthrough_parts"].is_array() && doc["technical_parts"].is_array());
    assert!(!doc["uses"].as_array().unwrap().is_empty(), "reminders lean on mail and the database: {doc}");
    assert!(doc["uses"][0]["count"].as_u64().unwrap() > 0);

    let (status, _) = get(view.port(), "/docs/nothing-like-this");
    assert_eq!(status, 404);
}

#[test]
fn draft_docs_are_never_served() {
    let (fixture, view) = mapped();
    let reminders = fixture.owner("reminders.js#remindTask");
    let mut state = fixture.state();
    state.entries.get_mut(&reminders).unwrap().provisional = true;
    store::save_state(&fixture.output(), &state).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1_100));

    let (status, _) = get(view.port(), &format!("/docs/{reminders}"));
    let (_, search) = get(view.port(), "/search?q=reminders");

    assert_eq!(status, 404, "the index was rebuilt after state.json changed");
    assert!(search["results"].as_array().unwrap().iter().all(|r| r["id"] != reminders.as_str()));
}

#[test]
fn areas_meta_and_errors() {
    let (_fixture, view) = mapped();

    let (_, areas) = get(view.port(), "/areas");
    let first = areas[0]["id"].as_str().unwrap().to_string();
    let (status, area) = get(view.port(), &format!("/areas/{first}"));
    let (_, meta) = get(view.port(), "/meta");

    assert_eq!(status, 200);
    assert!(area["groups"][0]["entries"][0]["description"].is_string(), "{area}");
    assert_eq!(meta["repos"], serde_json::json!(["api"]));
    assert!(meta["features"].as_u64().unwrap() >= 1);
    assert!(!meta["examples"].as_array().unwrap().is_empty());

    assert_eq!(get(view.port(), "/areas/no-such-area").0, 404);
    assert_eq!(get(view.port(), "/search?q=%zz").0, 400);
    assert_eq!(get(view.port(), "/search?q=x&kind=everything").0, 400);
    assert_eq!(get(view.port(), "/search?q=x&limit=lots").0, 400);
}

#[test]
fn a_missing_map_or_one_from_another_version_is_said_plainly() {
    let dir = tempfile::tempdir().unwrap();
    let view = View::start(dir.path().to_path_buf(), 0).unwrap();

    let (status, body) = get(view.port(), "/search?q=x");
    assert_eq!(status, 404);
    assert!(body["error"].as_str().unwrap().contains("no map"));

    std::fs::write(dir.path().join("state.json"), r#"{"version": 99}"#).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    let (status, body) = get(view.port(), "/meta");
    assert_eq!(status, 409, "{body}");
}
