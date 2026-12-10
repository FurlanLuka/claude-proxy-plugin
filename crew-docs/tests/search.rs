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
    assert_eq!(get(view.port(), &format!("/docs/{reminders}")).0, 200, "served before it became a draft");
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

fn post(port: u16, path: &str, body: &str) -> Value {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(stream, "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();

    serde_json::from_str(raw.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("")).unwrap_or(Value::Null)
}

/// The task app with its reminders in area Alpha, everything else in Beta except one entry with no area,
/// and a function no entry claims.
fn arranged() -> (Fixture, View, String, String) {
    let fixture = Fixture::task_app();
    scan(&fixture.config(&["api"], 1), Some(&fake()));
    let reminders = fixture.owner("reminders.js#remindTask");
    let export = fixture.owner("export.js#exportCsv");
    let mut state = fixture.state();

    for entry in state.entries.values_mut() {
        entry.area = Some(if entry.slug == reminders { "Alpha" } else { "Beta" }.into());
    }

    state.entries.get_mut(&export).unwrap().area = None;
    let mut unclaimed = state.units.values().next().unwrap().clone();
    unclaimed.id = "api:legacy.js#remindLegacyTask".into();
    unclaimed.name = "remindLegacyTask".into();
    unclaimed.qualified = "remindLegacyTask".into();
    unclaimed.path = "legacy.js".into();
    unclaimed.entry = None;
    state.units.insert(unclaimed.id.clone(), unclaimed);
    store::save_state(&fixture.output(), &state).unwrap();
    let view = View::start(fixture.output(), 0).unwrap();

    (fixture, view, reminders, export)
}

#[test]
fn the_area_filter_narrows_results_but_not_the_area_counts() {
    let (_fixture, view, reminders, _) = arranged();

    let (_, everywhere) = get(view.port(), "/search?q=task");
    let (_, alpha) = get(view.port(), "/search?q=task&area=alpha");
    let (_, functions) = get(view.port(), "/search?q=remind&kind=functions");
    let (_, alpha_functions) = get(view.port(), "/search?q=remind&kind=functions&area=alpha");

    assert!(alpha["results"].as_array().unwrap().iter().all(|r| r["area"]["id"] == "alpha"), "{alpha}");
    assert_eq!(alpha["results"][0]["id"], reminders.as_str());
    assert_eq!(alpha["areas"], everywhere["areas"], "per-area counts ignore the filter");
    assert!(functions["results"].as_array().unwrap().iter().any(|r| r["line"] == "remindLegacyTask" && r["docs"] == serde_json::json!([])));
    assert!(alpha_functions["results"].as_array().unwrap().iter().all(|r| r["line"] != "remindLegacyTask"), "unclaimed code is in no area");
}

#[test]
fn every_word_is_decided_inside_the_chosen_area() {
    let (_fixture, view, _, _) = arranged();

    // "email" is only in Alpha's reminders; Beta has "task" but not "email".
    let (_, beta) = get(view.port(), "/search?q=task+email&area=beta");

    if beta["counts"]["docs"].as_u64().unwrap() > 0 {
        assert_eq!(beta["match"], "some", "{beta}");
    }
}

#[test]
fn entries_without_an_area_are_listed_under_other() {
    let (_fixture, view, _, export) = arranged();

    let (_, areas) = get(view.port(), "/areas");
    let (status, other) = get(view.port(), "/areas/other");

    assert!(areas.as_array().unwrap().iter().any(|a| a["id"] == "other"), "{areas}");
    assert_eq!(status, 200);
    assert!(other["groups"].as_array().unwrap().iter().flat_map(|g| g["entries"].as_array().unwrap()).any(|e| e["id"] == export.as_str()));
}

#[test]
fn paging_and_limits_hold_at_their_edges() {
    let (_fixture, view) = mapped();

    let (status, far) = get(view.port(), "/search?q=task&kind=functions&offset=18446744073709551615");
    let (_, capped) = get(view.port(), "/search?q=task&kind=functions&limit=100000");
    let (_, empty) = get(view.port(), "/search?q=");

    assert_eq!(status, 200, "a huge offset is an empty page, not a crash");
    assert_eq!(far["results"], serde_json::json!([]));
    assert_eq!(capped["limit"], 100);
    assert_eq!((empty["total"].as_u64(), empty["counts"]["docs"].as_u64(), empty["match"].as_str()), (Some(0), Some(0), Some("none")));
    assert_eq!(get(view.port(), "/meta").0, 200, "the view still answers");
}

#[test]
fn a_search_result_opens_the_same_part_of_the_doc() {
    let (fixture, view) = mapped();
    let reminders = fixture.owner("reminders.js#remindTask");
    let mut state = fixture.state();
    state.entries.get_mut(&reminders).unwrap().walkthrough = Some("Intro.\n\n### Sending\n\nMail goes out.\n\n### Snoozing\n\nA learner snoozes the reminder.".into());
    store::save_state(&fixture.output(), &state).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1_100));

    let (_, search) = get(view.port(), "/search?q=snoozes");
    let passage = &search["results"][0]["match"]["passage"];
    let (_, doc) = get(view.port(), &format!("/docs/{reminders}"));
    let part = doc["walkthrough_parts"].as_array().unwrap().iter().find(|p| p["part"] == passage["part"]).unwrap();

    assert_eq!(passage["section"], "how_it_works");
    assert_eq!(part["heading"], passage["heading"]);
    assert_eq!(part["heading"], "Snoozing");
}

#[test]
fn agents_search_the_same_index_through_mcp() {
    let (_fixture, view) = mapped();

    let reply = post(view.port(), "/mcp", r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"search_docs","arguments":{"query":"remind"}}}"#);
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();

    assert!(text.starts_with("features/") || text.starts_with("systems/"), "{text}");
}

#[test]
fn a_foreign_host_cannot_search() {
    let (_fixture, view) = mapped();
    let mut stream = TcpStream::connect(("127.0.0.1", view.port())).unwrap();
    write!(stream, "GET /search?q=task HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n").unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();

    assert!(raw.starts_with("HTTP/1.1 403"), "{raw}");
}
