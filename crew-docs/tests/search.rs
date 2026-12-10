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
    assert!(area["groups"].is_null(), "{area}");
    assert!(area["features"][0]["what_it_is"].as_str().unwrap().contains("MARK[core/"), "{area}");
    assert!(area["features"][0]["parts"][0]["description"].is_string(), "{area}");
    assert_eq!(area["parts"], serde_json::json!([]), "every entry of a grouped area is under a feature");
    assert_eq!((areas[0]["features"].as_u64(), areas[0]["parts"].as_u64(), areas[0]["systems"].as_u64()), (Some(3), Some(3), Some(1)), "{areas}");
    assert_eq!(meta["repos"], serde_json::json!(["api"]));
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
    assert!(other["parts"].as_array().unwrap().iter().any(|e| e["id"] == export.as_str()), "{other}");
}

#[test]
fn an_area_with_no_features_lists_its_parts() {
    let (_fixture, view, reminders, _) = arranged();

    let (status, alpha) = get(view.port(), "/areas/alpha");
    let (_, areas) = get(view.port(), "/areas");
    let listed = areas.as_array().unwrap().iter().find(|a| a["id"] == "alpha").unwrap();

    assert_eq!(status, 200, "{alpha}");
    assert_eq!(alpha["features"], serde_json::json!([]), "Alpha was never grouped");
    assert_eq!(alpha["parts"].as_array().unwrap().len(), 1, "{alpha}");
    assert_eq!((&alpha["parts"][0]["id"], &alpha["parts"][0]["kind"]), (&Value::from(reminders.as_str()), &Value::from("part")));
    assert!(alpha["parts"][0]["description"].is_string());
    assert_eq!((listed["features"].as_u64(), listed["parts"].as_u64()), (Some(0), Some(1)), "{listed}");
}

#[test]
fn meta_counts_features_and_the_parts_under_them() {
    let (_fixture, view) = mapped();

    let (_, meta) = get(view.port(), "/meta");

    assert_eq!((meta["features"].as_u64(), meta["parts"].as_u64(), meta["systems"].as_u64(), meta["areas"].as_u64()), (Some(3), Some(3), Some(1), Some(1)), "{meta}");
}

/// The task app with one feature page rewritten by hand, so a test knows a word only that page has.
fn with_feature_page(id: &str, what: &str, how: &str) -> (Fixture, View) {
    let fixture = Fixture::task_app();
    scan(&fixture.config(&["api"], 1), Some(&fake()));
    let mut state = fixture.state();
    let feature = state.features.get_mut(id).unwrap();
    feature.what_it_is = Some(what.into());
    feature.how_it_works = Some(how.into());
    store::save_state(&fixture.output(), &state).unwrap();
    let view = View::start(fixture.output(), 0).unwrap();

    (fixture, view)
}

#[test]
fn a_feature_is_found_by_a_word_only_its_page_has() {
    let (fixture, view) = with_feature_page("core/post", "People add tasks.", "Intro.\n\n### Nudging\n\nA late task lands on the waitlist.");
    let reminders = fixture.owner("reminders.js#remindTask");

    let (_, search) = get(view.port(), "/search?q=waitlist");
    let first = &search["results"][0];

    assert_eq!(search["counts"]["docs"], 1, "{search}");
    assert_eq!((&first["id"], &first["kind"], &first["route"]), (&Value::from("core/post"), &Value::from("feature"), &Value::from("/features/core/post")), "{first}");
    assert_eq!(first["area"]["id"], "core");
    assert!(first["parts"].as_array().unwrap().iter().any(|p| p["id"] == reminders.as_str() && p["kind"] == "part"), "{first}");
    assert_eq!((&first["match"]["passage"]["section"], &first["match"]["passage"]["heading"]), (&Value::from("how_it_works"), &Value::from("Nudging")));

    let (status, page) = get(view.port(), first["route"].as_str().unwrap());
    let part = page["how_it_works_parts"].as_array().unwrap().iter().find(|p| p["part"] == first["match"]["passage"]["part"]).unwrap();
    assert_eq!(status, 200, "{page}");
    assert_eq!(part["heading"], "Nudging", "the result opens the same part of the page");
}

#[test]
fn a_feature_comes_before_its_part_when_both_match() {
    const PART_NAME: &str = "A way to remind the owner";

    // The part carries the word in its name and its route, the feature only in its walkthrough. The
    // part's name sorts before the feature's ("POST"), so the names alone would list the part first.
    let fixture = Fixture::task_app();
    scan(&fixture.config(&["api"], 1), Some(&fake()));
    let reminders = fixture.owner("reminders.js#remindTask");
    let mut state = fixture.state();
    state.entries.get_mut(&reminders).unwrap().name = PART_NAME.into();
    let feature = state.features.get_mut("core/post").unwrap();
    feature.what_it_is = Some("People add tasks.".into());
    feature.how_it_works = Some("Someone can remind the owner of a task.".into());
    store::save_state(&fixture.output(), &state).unwrap();
    let view = View::start(fixture.output(), 0).unwrap();

    let (_, search) = get(view.port(), "/search?q=remind");
    let results = search["results"].as_array().unwrap();
    let part = results.iter().find(|r| r["id"] == reminders.as_str()).expect("the part matches too");

    assert_eq!((&results[0]["id"], &results[0]["kind"]), (&Value::from("core/post"), &Value::from("feature")), "{search}");
    assert_eq!(results[0]["score"], part["score"], "a tie the names would settle the other way");
    assert_eq!((&part["name"], &part["kind"], &part["feature_id"], &part["group"], &part["route"]), (&Value::from(PART_NAME), &Value::from("part"), &Value::from("core/post"), &Value::from("POST"), &Value::from(format!("/docs/{reminders}"))), "{part}");
}

#[test]
fn a_feature_page_comes_whole_with_its_parts() {
    let (fixture, view) = mapped();
    let reminders = fixture.owner("reminders.js#remindTask");

    let (status, page) = get(view.port(), "/features/core/post");
    let (_, doc) = get(view.port(), &format!("/docs/{reminders}"));

    assert_eq!(status, 200, "{page}");
    assert_eq!((&page["id"], &page["name"], &page["kind"]), (&Value::from("core/post"), &Value::from("POST"), &Value::from("feature")));
    assert_eq!(page["area"], serde_json::json!({ "id": "core", "name": "Core" }));
    assert!(page["what_it_is"].as_str().unwrap().contains("MARK[core/post]"));
    assert_eq!(page["worth_knowing"], serde_json::json!(["Everyone can use it."]));
    assert!(page["how_it_works_parts"].is_array() && page["lines"].as_u64().unwrap() > 0 && page["repos"][0] == "api");
    assert_eq!(page["parts"].as_array().unwrap().len(), 2, "{page}");
    assert!(page["parts"].as_array().unwrap().iter().any(|p| p["id"] == reminders.as_str() && p["kind"] == "part" && p["description"].is_string()));
    assert_eq!((&doc["feature_id"], &doc["group"], &doc["kind"]), (&Value::from("core/post"), &Value::from("POST"), &Value::from("part")), "a part names its feature");
}

#[test]
fn an_unknown_feature_is_not_found_and_an_id_leaving_the_folder_is_refused() {
    let (_fixture, view) = mapped();

    assert_eq!(get(view.port(), "/features/core/no-such-feature").0, 404);
    assert_eq!(get(view.port(), "/features/no-such-area/post").0, 404);

    for bad in ["/features/../state.json", "/features/core/..", "/features/%2e%2e/post", "/features/core/%2e%2e%2fstate", "/features/core/Post", "/features/core/post.md"] {
        let (status, body) = get(view.port(), bad);

        assert_eq!(status, 400, "{bad}: {body}");
        assert!(body["error"].is_string());
    }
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
    assert!(text.contains("  part of areas/core/post.md (POST)"), "{text}");
}

fn read_doc(port: u16, path: &str) -> Value {
    let body = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "read_doc", "arguments": { "path": path } } });

    post(port, "/mcp", &body.to_string())["result"].clone()
}

#[test]
fn agents_read_a_feature_page_and_cannot_read_outside_the_map() {
    let (_fixture, view) = mapped();

    let page = read_doc(view.port(), "areas/core/post.md");
    let text = page["content"][0]["text"].as_str().unwrap();

    assert_eq!(page["isError"], false, "{page}");
    assert!(text.starts_with("# POST") && text.contains("## What it is") && text.contains("## Parts"), "{text}");

    for bad in ["areas/core/../../state.json", "areas/../state.json", "areas/core/../../crew-docs.log"] {
        assert_eq!(read_doc(view.port(), bad)["isError"], true, "{bad}");
    }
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
