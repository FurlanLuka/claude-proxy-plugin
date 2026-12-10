//! The sync page's data end to end: a scripted scan writes a real map, and /sync reports on it.

mod common;

use std::io::{Read, Write};
use std::net::TcpStream;

use common::*;
use crew_docs::agents::llm::{LlmError, Task};
use crew_docs::pipeline::run::ScanOptions;
use crew_docs::pipeline::scan;
use crew_docs::testing::Failure;
use crew_docs::view::server::View;
use serde_json::Value;

fn sync(port: u16) -> Value {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(stream, "GET /sync HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    assert!(raw.starts_with("HTTP/1.1 200"), "{raw}");

    serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap()
}

#[test]
fn a_finished_sync_reports_every_step_its_spend_and_its_times() {
    let fixture = Fixture::task_app();
    scan(&fixture.config(&["api"], 1), Some(&fake()));
    let view = View::start(fixture.output(), 0).unwrap();

    let body = sync(view.port());

    assert_eq!(body["status"], "up_to_date", "{body}");
    assert_eq!(body["run"]["step"], 5, "the overview was the last step");
    assert!(body["spend"]["dollars"].as_f64().unwrap() > 0.0);
    assert!(body["spend"]["calls"].as_u64().unwrap() > 0);
    assert!(body["run"]["started_at"].as_u64().unwrap() <= body["run"]["finished_at"].as_u64().unwrap());
    assert_eq!(body["recorded"], true);
    assert_eq!(body["repos"][0]["status"], "mapped");
    assert!(body["repos"][0]["total_lines"].as_u64().unwrap() > 0);
    assert!(body["docs"].as_array().unwrap().iter().all(|d| d["status"] == "written"));
    assert!(body.get("units").is_none(), "no per-function records");
}

#[test]
fn a_sync_that_stops_on_an_error_says_so() {
    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 1);
    scan(&config, Some(&fake()));
    fixture.commit("api", &[("export.js", "function exportCsv() { toCsv(); audit() }\nfunction toCsv() { return 'a' }\nfunction audit() { return 2 }\n")]);
    let export = fixture.owner("export.js#exportCsv");
    let llm = fake();
    llm.fail(Task::Writer, &export, vec![Failure::Error(LlmError::Auth("the API key was rejected".into()))]);
    llm.fail(Task::SmallWriter, &export, vec![Failure::Error(LlmError::Auth("the API key was rejected".into()))]);
    let quiet = |_: &str| {};
    assert!(scan::run(&config, &ScanOptions { llm: Some(&llm), progress: &quiet, gate: None, part_chars: None, checker: None }).is_err());
    let view = View::start(fixture.output(), 0).unwrap();

    let body = sync(view.port());

    assert_eq!(body["status"], "failed", "{body}");
    assert!(body["run"]["message"].as_str().unwrap().contains("API key"), "{body}");
    assert_eq!(body["run"]["step"], 2, "it stopped while writing docs");
    assert!(body["docs"].as_array().unwrap().iter().any(|d| d["status"] == "waiting"), "the unwritten doc waits for the next sync");
}
