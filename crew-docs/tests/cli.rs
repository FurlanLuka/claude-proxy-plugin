mod common;

use std::process::{Command, Output};

use common::TASK_APP;
use crew_docs::git::test_support::init_repo;

fn crew_docs(dir: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_crew-docs"))
        .current_dir(dir)
        .args(args)
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn zero_setup_maps_the_repo_it_runs_in_following_master_when_there_is_no_main() {
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path(), "master", TASK_APP);

    let output = crew_docs(dir.path(), &["scan", "--map-only", "--no-view"]);

    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stderr(&output).contains("@ master"));
    assert!(dir.path().join("docs-map/state.json").exists());
    assert!(dir.path().join("docs-map/overview.md").exists());
    assert!(dir.path().join("docs-map/.gitignore").exists());
}

#[test]
fn config_paths_are_relative_to_the_config_file() {
    let dir = tempfile::tempdir().unwrap();
    init_repo(&dir.path().join("repos/api"), "main", TASK_APP);
    std::fs::create_dir_all(dir.path().join("docs")).unwrap();
    std::fs::write(
        dir.path().join("docs/crew-docs.json"),
        r#"{ "output": "map", "sources": [{ "name": "api", "path": "../repos/api" }] }"#,
    )
    .unwrap();

    let output = crew_docs(dir.path(), &["scan", "--config", "docs/crew-docs.json", "--map-only", "--no-view"]);

    assert!(output.status.success(), "{}", stderr(&output));
    assert!(dir.path().join("docs/map/state.json").exists());
}

#[test]
fn without_credentials_a_real_scan_explains_what_to_do() {
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path(), "main", TASK_APP);

    let output = crew_docs(dir.path(), &["scan", "--no-view"]);

    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("ANTHROPIC_API_KEY"));
    assert!(stderr(&output).contains("--map-only"));
    assert!(!dir.path().join("docs-map/state.json").exists());
}

#[test]
fn view_needs_a_map_first() {
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path(), "main", TASK_APP);

    let output = crew_docs(dir.path(), &["view"]);

    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("run crew-docs scan first"));
}

#[test]
fn outside_a_repo_without_config_it_says_so() {
    let dir = tempfile::tempdir().unwrap();

    let output = crew_docs(dir.path(), &["scan", "--map-only"]);

    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("not inside a git repo"));
}

#[test]
fn serve_refuses_a_source_without_a_url() {
    let dir = tempfile::tempdir().unwrap();
    init_repo(&dir.path().join("api"), "main", TASK_APP);
    std::fs::write(
        dir.path().join("crew-docs.json"),
        r#"{ "sources": [{ "path": "api" }], "server": { "monthly_budget_dollars": 10 } }"#,
    )
    .unwrap();

    let output = crew_docs(dir.path(), &["serve"]);

    assert!(!output.status.success());
    assert!(stderr(&output).contains("has no \"url\""), "{}", stderr(&output));
}

#[test]
fn serve_refuses_to_run_without_a_budget() {
    let dir = tempfile::tempdir().unwrap();
    init_repo(&dir.path().join("work"), "main", TASK_APP);
    std::fs::write(
        dir.path().join("crew-docs.json"),
        format!(r#"{{ "sources": [{{ "url": "{}" }}] }}"#, dir.path().join("work").display()),
    )
    .unwrap();

    let output = crew_docs(dir.path(), &["serve"]);

    assert!(!output.status.success());
    assert!(stderr(&output).contains("monthly_budget_dollars"), "{}", stderr(&output));
}
