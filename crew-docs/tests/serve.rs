//! The server end to end: a bare repo stands in for the team's remote, the scripted model for the real
//! one, and each check runs at a moment the test picks.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::*;
use crew_docs::git::test_support::{commit_files, init_repo, run};
use crew_docs::map::model::DocStatus;
use crew_docs::map::store;
use crew_docs::serve::run::{self as serve, Checked, Server};
use crew_docs::util::DAY_MS;
use crew_docs::testing::ScriptedLlm;
use crew_docs::util::now_ms;
use crew_docs::agents::llm::{LlmError, Task};
use crew_docs::testing::Failure;
use crew_docs::view::server::View;

const MINUTE_MS: u64 = 60_000;

/// Noon UTC on the 10th of this month: checks a few minutes apart never straddle a month's end, and
/// spend the scans record under today's date falls in the same month.
fn mid_month() -> u64 {
    let now = now_ms();
    let day_of_month: u64 = crew_docs::util::civil_date(now / DAY_MS)[8..].parse().unwrap();

    (now / DAY_MS - (day_of_month - 1) + 9) * DAY_MS + 12 * 60 * MINUTE_MS
}

/// Leaves `left` dollars of `budget` in the month of `at`.
fn spend_down_to(map: &Path, at: u64, budget: f64, left: f64) {
    let mut state = store::load(map).unwrap().unwrap();
    let day = crew_docs::util::civil_date(at / DAY_MS);
    let spent = state.month_spend(&day[..7]);
    state.add_calls(&day, 0, 0, budget - spent - left, 1);
    store::save_state(map, &state).unwrap();
}

/// A working repo the test commits in, the bare "remote" it pushes to, and a server folder whose
/// config points at the remote.
struct Team {
    dir: tempfile::TempDir,
}

impl Team {
    fn new(budget: f64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        init_repo(&dir.path().join("work"), "main", TASK_APP);
        run(dir.path(), &["clone", "-q", "--bare", "work", "api.git"]);
        run(&dir.path().join("work"), &["remote", "add", "origin", "../api.git"]);
        std::fs::create_dir_all(dir.path().join("server")).unwrap();
        std::fs::write(
            dir.path().join("server/crew-docs.json"),
            format!(
                r#"{{ "output": "map", "sources": [{{ "name": "api", "url": "{}" }}], "server": {{ "monthly_budget_dollars": {budget} }} }}"#,
                dir.path().join("api.git").display()
            ),
        )
        .unwrap();

        Self { dir }
    }

    fn server_dir(&self) -> PathBuf {
        self.dir.path().join("server")
    }

    fn map(&self) -> PathBuf {
        self.server_dir().join("map")
    }

    fn server<'a>(&self, llm: &'a ScriptedLlm) -> Server<'a> {
        let budget = crew_docs::config::check_serve(&self.server_dir(), None).unwrap();
        Server::new(serve::prepare(&self.server_dir(), None).unwrap(), budget, llm)
    }

    /// Commits in the working repo and pushes to the remote.
    fn push(&self, files: &[(&str, &str)]) -> String {
        let work = self.dir.path().join("work");
        commit_files(&work, files, "change");
        run(&work, &["push", "-q", "--force", "origin", "main"]);
        git_out(&work, &["rev-parse", "HEAD"])
    }

    fn map_log(&self) -> Vec<String> {
        git_out(&self.map(), &["log", "--format=%s"]).lines().map(String::from).collect()
    }
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn short(commit: &str) -> &str {
    &commit[..7]
}

#[test]
fn the_first_check_clones_maps_and_commits_then_quiet_checks_do_nothing() {
    let team = Team::new(50.0);
    let llm = fake();
    let mut server = team.server(&llm);
    let head = git_out(&team.dir.path().join("work"), &["rev-parse", "HEAD"]);
    let now = mid_month();

    let first = server.check(now);

    assert!(matches!(first, Checked::Ran { written, failed: 0 } if written > 0), "{first:?}");
    assert!(team.server_dir().join("repos/api").exists());
    assert_eq!(team.map_log(), vec![format!("Update docs: api@{}", short(&head))]);
    let committed = git_out(&team.map(), &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(committed.contains("state.json"));
    assert!(!committed.contains("crew-docs.log") && !committed.contains(".crew-docs.lock"), "{committed}");

    llm.clear_calls();
    let quiet = server.check(now + 5 * MINUTE_MS);

    assert_eq!(quiet, Checked::Skipped);
    assert!(llm.calls().is_empty());
    assert_eq!(team.map_log().len(), 1);
    assert_eq!(server.status().lock().unwrap().last_result, "nothing new");
}

#[test]
fn a_new_commit_on_the_remote_is_caught_up_and_committed() {
    let team = Team::new(50.0);
    let llm = fake();
    let mut server = team.server(&llm);
    let now = mid_month();
    server.check(now);
    let before = std::fs::read_to_string(team.map().join("state.json")).unwrap();

    let head = team.push(&[("export.js", "function exportCsv() { toCsv(); log(); audit() }\nfunction toCsv() { return 'a,b,c' }\nfunction audit() { return 1 }\n")]);
    llm.clear_calls();
    let caught_up = server.check(now + 5 * MINUTE_MS);

    assert!(matches!(caught_up, Checked::Ran { written, .. } if written >= 1), "{caught_up:?}");
    assert!(!writer_keys(&llm.calls()).is_empty());
    assert_eq!(team.map_log()[0], format!("Update docs: api@{}", short(&head)));
    assert_ne!(std::fs::read_to_string(team.map().join("state.json")).unwrap(), before);
    assert!(git_out(&team.map(), &["show", "--name-only", "--format=", "HEAD"]).lines().any(|f| f.ends_with(".md")));
}

#[test]
fn a_wider_include_after_a_restart_backfills_with_no_new_commit() {
    let team = Team::new(50.0);
    let llm = fake();
    let now = mid_month();
    let config_path = team.server_dir().join("crew-docs.json");
    let full = std::fs::read_to_string(&config_path).unwrap();
    std::fs::write(&config_path, full.replace(r#""name": "api","#, r#""name": "api", "include": ["export.js", "lib/**"],"#)).unwrap();
    team.server(&llm).check(now);
    let units_before = store::load(&team.map()).unwrap().unwrap().units.len();
    assert!(!store::load(&team.map()).unwrap().unwrap().units.keys().any(|id| id.contains("reminders.js")));

    std::fs::write(&config_path, full).unwrap();
    let mut restarted = team.server(&llm);
    llm.clear_calls();
    let backfill = restarted.check(now + 5 * MINUTE_MS);

    assert!(matches!(backfill, Checked::Ran { written, failed: 0 } if written > 0), "{backfill:?}");
    let state = store::load(&team.map()).unwrap().unwrap();
    assert!(state.units.len() > units_before);
    assert!(state.units.keys().any(|id| id.contains("reminders.js")));
    assert_eq!(team.map_log().len(), 2);

    llm.clear_calls();
    assert_eq!(restarted.check(now + 10 * MINUTE_MS), Checked::Skipped);
    assert!(llm.calls().is_empty());
}

#[test]
fn a_narrower_include_after_a_restart_fails_once_and_deletes_nothing() {
    let team = Team::new(50.0);
    let llm = fake();
    let now = mid_month();
    team.server(&llm).check(now);
    let units_before = store::load(&team.map()).unwrap().unwrap().units.len();

    let config_path = team.server_dir().join("crew-docs.json");
    let full = std::fs::read_to_string(&config_path).unwrap();
    std::fs::write(&config_path, full.replace(r#""name": "api","#, r#""name": "api", "include": ["export.js"],"#)).unwrap();
    let mut restarted = team.server(&llm);

    assert_eq!(restarted.check(now + 5 * MINUTE_MS), Checked::RunFailed);
    let error = restarted.status().lock().unwrap().last_error.clone().unwrap_or_default();
    assert!(error.contains("Scanning would delete their docs"), "{error}");
    assert_eq!(store::load(&team.map()).unwrap().unwrap().units.len(), units_before);
    assert_eq!(restarted.check(now + 10 * MINUTE_MS), Checked::Skipped);
}

#[test]
fn work_left_uncommitted_is_saved_without_a_run() {
    let team = Team::new(50.0);
    let llm = fake();
    let mut server = team.server(&llm);
    let now = mid_month();
    server.check(now);
    // As if the process died between writing a doc and committing it.
    std::fs::write(team.map().join("overview.md"), "# Map overview\n\nwritten just before a crash\n").unwrap();

    llm.clear_calls();
    let checked = server.check(now + 5 * MINUTE_MS);

    assert_eq!(checked, Checked::Skipped);
    assert!(llm.calls().is_empty());
    assert_eq!(team.map_log()[0], "Save docs left by an interrupted run");
}

#[test]
fn a_spent_budget_pauses_until_next_month() {
    let team = Team::new(5.0);
    let llm = fake();
    let mut server = team.server(&llm);
    let now = mid_month();
    server.check(now);

    // Someone spent nearly all of this month's budget.
    spend_down_to(&team.map(), now, 5.0, 0.000_1);
    team.push(&[("export.js", "function exportCsv() { toCsv(); audit() }\nfunction toCsv() { return 'a' }\nfunction audit() { return 2 }\n")]);
    llm.clear_calls();

    assert_eq!(server.check(now + 5 * MINUTE_MS), Checked::Paused);
    let status = server.status().lock().unwrap().clone();
    let paused = status.paused.clone().expect("paused in the status");
    assert!(paused.left < 0.001 && paused.needs > paused.left, "{paused:?}");
    assert!(status.month_spend > 4.99);

    let view = View::serve(team.map(), "127.0.0.1:0".parse().unwrap(), &[], server.status()).unwrap();
    let served = http_get(view.port(), "/server.json");
    assert!(served.contains("\"paused\":{\"needs\""), "{served}");

    assert_eq!(server.check(now + 10 * MINUTE_MS), Checked::Paused);
    assert!(llm.calls().is_empty(), "a paused server makes no model calls");

    let next_month = now + 32 * DAY_MS;
    let resumed = server.check(next_month);

    assert!(matches!(resumed, Checked::Ran { .. }), "{resumed:?}");
    assert!(!llm.calls().is_empty());
    assert!(server.status().lock().unwrap().paused.is_none());
}

#[test]
fn docs_held_back_by_the_budget_are_written_next_month_with_no_new_code() {
    let team = Team::new(5.0);
    let llm = fake();
    let mut server = team.server(&llm);
    let now = mid_month();
    server.check(now);

    // The boundaries already cover the head; only a doc is left, as when writing was refused after
    // the boundaries were drawn.
    let mut state = store::load(&team.map()).unwrap().unwrap();
    let slug = state.entries.keys().next().unwrap().clone();
    state.entries.get_mut(&slug).unwrap().doc = DocStatus::Pending;
    store::save_state(&team.map(), &state).unwrap();
    spend_down_to(&team.map(), now, 5.0, 0.000_1);
    let covered = state.sources[0].last_commit.clone();
    llm.clear_calls();

    assert_eq!(server.check(now + 5 * MINUTE_MS), Checked::Paused);
    assert!(llm.calls().is_empty());
    assert_eq!(store::load(&team.map()).unwrap().unwrap().sources[0].last_commit, covered);

    let resumed = server.check(now + 32 * DAY_MS);

    assert!(matches!(resumed, Checked::Ran { written, .. } if written >= 1), "{resumed:?}");
    assert_eq!(store::load(&team.map()).unwrap().unwrap().entries[&slug].doc, DocStatus::Written);
}

#[test]
fn a_restart_on_a_map_from_before_features_groups_it_within_the_budget_with_no_new_commit() {
    let team = Team::new(50.0);
    let llm = fake();
    let now = mid_month();
    team.server(&llm).check(now);
    forget_features(&team.map());
    let covered = store::load(&team.map()).unwrap().unwrap().sources[0].last_commit.clone();
    let spent = store::load(&team.map()).unwrap().unwrap().month_spend(&serve::month_of(now));

    let mut restarted = team.server(&llm);
    llm.clear_calls();
    let upgraded = restarted.check(now + 5 * MINUTE_MS);
    let state = store::load(&team.map()).unwrap().unwrap();
    let status = restarted.status().lock().unwrap().clone();
    let asked = tasks(&llm.calls());

    assert_eq!(upgraded, Checked::Ran { written: 0, failed: 0 }, "no part doc is written again");
    assert!(asked.contains(&Task::Features) && asked.contains(&Task::FeaturePage) && asked.contains(&Task::Area), "{asked:?}");
    assert!(!asked.iter().any(|t| matches!(t, Task::Lead | Task::Writer | Task::SmallWriter)), "{asked:?}");
    assert_eq!(state.features.len(), 3);
    assert!(state.features.values().all(|f| f.doc == DocStatus::Written) && !state.has_unwritten_work());
    assert_eq!(state.sources[0].last_commit, covered, "the code did not move");
    assert!(status.last_result.starts_with("updated: 0 docs written, 0 failed, $"), "{}", status.last_result);
    assert!(status.month_spend > spent && status.month_spend < 50.0, "the monthly budget is the consent: {status:?}");
    assert!(git_out(&team.map(), &["show", "--name-only", "--format=", "HEAD"]).lines().any(|f| f.starts_with("areas/core/")));

    llm.clear_calls();
    assert_eq!(restarted.check(now + 10 * MINUTE_MS), Checked::Skipped);
    assert!(llm.calls().is_empty());
}

#[test]
fn a_doc_the_model_always_fails_is_not_paid_for_every_check() {
    let team = Team::new(50.0);
    let llm = fake();
    let mut server = team.server(&llm);
    let now = mid_month();
    server.check(now);

    let mut state = store::load(&team.map()).unwrap().unwrap();
    let slug = state.entries.keys().next().unwrap().clone();
    state.entries.get_mut(&slug).unwrap().doc = DocStatus::Failed;
    store::save_state(&team.map(), &state).unwrap();
    let refusals = || vec![Failure::Error(LlmError::Refused("no".into())); 20];
    llm.fail(Task::Writer, &slug, refusals());
    llm.fail(Task::SmallWriter, &slug, refusals());
    llm.clear_calls();

    // The last run made progress, so the leftover gets one more try.
    let retried = server.check(now + 5 * MINUTE_MS);
    assert_eq!(retried, Checked::Ran { written: 0, failed: 1 });
    assert!(!llm.calls().is_empty());

    llm.clear_calls();
    assert_eq!(server.check(now + 10 * MINUTE_MS), Checked::Skipped);
    assert_eq!(server.check(now + 6 * 60 * MINUTE_MS), Checked::Skipped);
    assert!(llm.calls().is_empty(), "no paid retry within the day");

    let next_day = server.check(now + DAY_MS + 10 * MINUTE_MS);
    assert!(matches!(next_day, Checked::Ran { .. }), "{next_day:?}");
    assert!(!llm.calls().is_empty());
}

#[test]
fn an_unreachable_remote_is_reported_and_the_next_check_recovers() {
    let team = Team::new(50.0);
    let llm = fake();
    let mut server = team.server(&llm);
    let now = mid_month();
    server.check(now);
    let remote = team.dir.path().join("api.git");
    let parked = team.dir.path().join("parked.git");
    std::fs::rename(&remote, &parked).unwrap();

    assert_eq!(server.check(now + 5 * MINUTE_MS), Checked::FetchFailed);
    assert!(server.status().lock().unwrap().fetch_error.as_deref().is_some_and(|e| e.contains("fetching api")));

    std::fs::rename(&parked, &remote).unwrap();
    team.push(&[("export.js", "function exportCsv() { return 3 }\n")]);

    assert!(matches!(server.check(now + 10 * MINUTE_MS), Checked::Ran { .. }));
    assert!(server.status().lock().unwrap().fetch_error.is_none());
}

#[test]
fn a_force_pushed_branch_is_followed() {
    let team = Team::new(50.0);
    let llm = fake();
    let mut server = team.server(&llm);
    let now = mid_month();
    team.push(&[("export.js", "function exportCsv() { return 1 }\n")]);
    server.check(now);

    let work = team.dir.path().join("work");
    run(&work, &["reset", "-q", "--hard", "HEAD~1"]);
    let head = team.push(&[("old.js", "function legacy() { return 2 }\n")]);

    let checked = server.check(now + 5 * MINUTE_MS);

    assert!(matches!(checked, Checked::Ran { .. }), "{checked:?}");
    assert_eq!(team.map_log()[0], format!("Update docs: api@{}", short(&head)));
}

#[test]
fn the_map_is_pushed_to_its_remote() {
    let team = Team::new(50.0);
    let llm = fake();
    let mut server = team.server(&llm);
    let now = mid_month();
    server.check(now);
    run(team.dir.path(), &["init", "-q", "--bare", "docs.git"]);
    run(&team.map(), &["remote", "add", "origin", &team.dir.path().join("docs.git").to_string_lossy()]);

    server.check(now + 5 * MINUTE_MS);
    let branch = git_out(&team.map(), &["symbolic-ref", "--short", "HEAD"]);

    assert_eq!(git_out(&team.dir.path().join("docs.git"), &["rev-parse", &branch]), git_out(&team.map(), &["rev-parse", "HEAD"]));
    assert_eq!(server.status().lock().unwrap().unpushed, 0);
}

fn http_get(port: u16, path: &str) -> String {
    use std::io::{Read, Write};

    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(stream, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    raw
}
