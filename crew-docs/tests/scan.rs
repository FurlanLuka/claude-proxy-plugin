mod common;

use std::collections::BTreeSet;

use common::*;
use crew_docs::agents::llm::{LlmError, Task};
use crew_docs::map::model::{DocStatus, EntryKind, UnitState};
use crew_docs::testing::{Failure, ScriptedLlm};

#[test]
fn full_scan_writes_every_doc_with_one_or_three_workers() {
    for workers in [1, 3] {
        let fixture = Fixture::task_app();
        let llm = fake();

        let summary = scan(&fixture.config(&["api"], workers), Some(&llm));
        let state = fixture.state();

        assert!(summary.entries >= 4, "workers={workers}: {summary:?}");
        assert_eq!(summary.failed, 0);
        assert_eq!(summary.written, summary.entries);
        assert!(summary.dollars > 0.0, "every call is priced");
        assert!((state.tokens.values().map(|d| d.dollars).sum::<f64>() - summary.dollars).abs() < 1e-9);
        assert!(state.entries.values().all(|e| e.doc == DocStatus::Written));
        assert!(state.units.values().filter(|u| u.entry.is_some()).all(|u| u.state == UnitState::Green));
        assert!(state.entries.values().any(|e| e.kind() == EntryKind::System));
        assert_ne!(fixture.owner("tasks.js#createTask"), fixture.owner("reminders.js#remindTask"));
        assert_eq!(fixture.owner("tasks.js#createTask"), fixture.owner("tasks.js#updateTask"));
        assert!(!state.run.running);

        for (path, text) in fixture.docs() {
            let slug = path.file_stem().unwrap().to_string_lossy().into_owned();
            assert!(text.contains(&ScriptedLlm::marker(&slug)), "{} lacks its own prose", path.display());
        }

        assert!(path_text(&fixture.output().join("overview.md")).contains(&ScriptedLlm::marker("overview")));
        assert_eq!(tasks(&llm.calls()).iter().filter(|t| **t == Task::Lead).count(), 1);
    }
}

#[test]
fn catch_up_rewrites_only_the_entry_whose_code_changed() {
    let fixture = Fixture::task_app();
    let llm = fake();
    let config = fixture.config(&["api"], 3);
    scan(&config, Some(&llm));
    let reminders = fixture.owner("reminders.js#remindTask");
    let before = fixture.docs();
    llm.clear_calls();

    fixture.commit(
        "api",
        &[("reminders.js", "function remindTask() {\n  const due = findDue()\n  if (due.length) sendEmail(due)\n  log()\n}\n\nfunction findDue() {\n  return db()\n}\n")],
    );
    scan(&config, Some(&llm));

    assert_eq!(writer_keys(&llm.calls()), vec![reminders.clone()]);
    assert!(!tasks(&llm.calls()).contains(&Task::Lead));

    for ((path, old), (_, new)) in before.iter().zip(fixture.docs()) {
        if !path.ends_with(format!("{reminders}.md")) {
            assert_eq!(old, &new, "{} changed", path.display());
        }
    }
}

#[test]
fn small_edits_go_to_the_small_model_with_the_old_doc() {
    let fixture = Fixture::task_app();
    let llm = fake();
    let config = fixture.config(&["api"], 1);
    fixture.commit(
        "api",
        &[("reminders.js", "function remindTask() {\n  const due = findDue()\n  sendEmail(due)\n  log()\n  log()\n  log()\n  log()\n  log()\n  log()\n  log()\n  log()\n}\n\nfunction findDue() {\n  return db()\n}\n")],
    );
    scan(&config, Some(&llm));
    llm.clear_calls();

    fixture.commit(
        "api",
        &[("reminders.js", "function remindTask() {\n  const due = findDue()\n  sendEmail(due)\n  log()\n  log()\n  log()\n  log()\n  log()\n  log()\n  log()\n  log()\n}\n\nfunction findDue() {\n  return db() || []\n}\n")],
    );
    scan(&config, Some(&llm));

    let calls = llm.calls();
    let writes: Vec<_> = calls.iter().filter(|c| matches!(c.task, Task::Writer | Task::SmallWriter)).collect();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].task, Task::SmallWriter);
    assert_eq!(writes[0].model, "claude-haiku-5-5");
}

#[test]
fn comment_only_change_costs_nothing() {
    let fixture = Fixture::task_app();
    let llm = fake();
    let config = fixture.config(&["api"], 3);
    scan(&config, Some(&llm));
    llm.clear_calls();

    fixture.commit(
        "api",
        &[("reminders.js", "// Sends reminders.\nfunction remindTask() {\n  // the due ones\n  const due = findDue()\n  sendEmail(due)\n  log()\n}\n\nfunction findDue() {\n  return db()\n}\n")],
    );
    let summary = scan(&config, Some(&llm));

    assert_eq!(llm.calls(), vec![]);
    assert_eq!(summary.written, 0);
}

#[test]
fn a_commit_touching_only_the_map_moves_the_commit_and_costs_nothing() {
    let fixture = Fixture::task_app();
    let llm = fake();
    let mut config = fixture.config(&["api"], 3);
    config.output = fixture.repo("api").join("docs-map");
    scan(&config, Some(&llm));
    llm.clear_calls();

    fixture.git("api", &["add", "-A"]);
    fixture.git("api", &["commit", "-q", "-m", "commit the map"]);
    scan(&config, Some(&llm));

    let state = crew_docs::map::store::load(&config.output).unwrap().unwrap();
    let head = crew_docs::git::resolve_commit(&config.sources[0].path, "main").unwrap();
    assert_eq!(llm.calls(), vec![]);
    assert_eq!(state.sources[0].last_commit.as_deref(), Some(head.as_str()));
    assert!(state.units.keys().all(|id| !id.contains("docs-map")));
}

#[test]
fn moved_file_keeps_its_claims_without_calls() {
    let fixture = Fixture::task_app();
    let llm = fake();
    let config = fixture.config(&["api"], 3);
    scan(&config, Some(&llm));
    let owner = fixture.owner("reminders.js#remindTask");
    llm.clear_calls();

    fixture.git("api", &["mv", "reminders.js", "remind.js"]);
    fixture.git("api", &["commit", "-q", "-m", "move"]);
    scan(&config, Some(&llm));

    assert_eq!(fixture.owner("remind.js#remindTask"), owner);
    assert_eq!(writer_keys(&llm.calls()), Vec::<String>::new());
    assert!(fixture.docs().iter().any(|(_, text)| text.contains("remind.js")));
}

#[test]
fn renamed_function_keeps_its_entry() {
    let fixture = Fixture::task_app();
    let llm = fake();
    let config = fixture.config(&["api"], 3);
    scan(&config, Some(&llm));
    let owner = fixture.owner("reminders.js#findDue");
    llm.clear_calls();

    fixture.commit(
        "api",
        &[("reminders.js", "function remindTask() {\n  const due = findDueTasks()\n  sendEmail(due)\n  log()\n}\n\nfunction findDueTasks() {\n  return db() || []\n}\n")],
    );
    scan(&config, Some(&llm));

    assert!(tasks(&llm.calls()).contains(&Task::Rename));
    assert_eq!(fixture.owner("reminders.js#findDueTasks"), owner);
    assert_eq!(writer_keys(&llm.calls()), vec![owner]);
}

#[test]
fn failures_retry_once_then_turn_red_and_the_next_run_retries_only_those() {
    // A first scan learns the slugs the scripted lead gives each entry.
    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 3);
    let probe = fake();
    scan(&config, Some(&probe));
    let reminders = fixture.owner("reminders.js#remindTask");
    let tasks_entry = fixture.owner("tasks.js#createTask");
    let export = fixture.owner("export.js#exportCsv");

    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 3);
    let llm = fake();
    llm.fail(Task::Writer, &reminders, vec![Failure::Error(LlmError::Refused("cyber".into())), Failure::Error(LlmError::Refused("cyber".into()))]);
    llm.fail(Task::Writer, &tasks_entry, vec![Failure::BadAnswer]);
    llm.fail(Task::Writer, &export, vec![Failure::Error(LlmError::Truncated)]);

    let summary = scan(&config, Some(&llm));
    let state = fixture.state();

    assert_eq!(summary.failed, 1);
    assert_eq!(state.entries[&reminders].doc, DocStatus::Failed);
    assert!(state.entries[&reminders].error.as_deref().unwrap().contains("declined"));
    assert!(state.units.values().filter(|u| u.entry.as_deref() == Some(reminders.as_str())).all(|u| u.state == UnitState::Red));
    assert_eq!(state.entries[&tasks_entry].doc, DocStatus::Written);
    assert_eq!(state.entries[&export].doc, DocStatus::Written);
    assert_eq!(llm.calls().iter().filter(|c| c.key == tasks_entry).count(), 2);
    assert_eq!(llm.calls().iter().filter(|c| c.key == reminders && c.task == Task::Writer).count(), 2);
    let export_calls: Vec<u32> = llm.calls().iter().filter(|c| c.key == export && c.task == Task::Writer).map(|c| c.max_tokens).collect();
    assert_eq!(export_calls.len(), 2);
    assert_eq!(export_calls[1], export_calls[0] * 2);
    // Cut off is not the writer's fault: it is asked the same thing again, not told to write less.
    let export_prompts: Vec<String> = llm.calls().into_iter().filter(|c| c.key == export && c.task == Task::Writer).map(|c| c.prompt).collect();
    assert_eq!(export_prompts[0], export_prompts[1]);
    assert!(llm.calls().iter().filter(|c| c.key == tasks_entry).nth(1).unwrap().prompt.contains("inventedFunction"));

    llm.clear_calls();
    let again = scan(&config, Some(&llm));

    assert_eq!(writer_keys(&llm.calls()), vec![reminders.clone()]);
    assert_eq!(again.failed, 0);
    assert_eq!(fixture.state().entries[&reminders].doc, DocStatus::Written);
}

#[test]
fn naming_code_another_entry_owns_keeps_the_doc_without_a_second_call() {
    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 3);
    let probe = fake();
    scan(&config, Some(&probe));
    let reminders = fixture.owner("reminders.js#remindTask");

    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 3);
    let llm = fake();
    llm.fail(Task::Writer, &reminders, vec![Failure::NamesOtherCode("exportCsv".into())]);

    let summary = scan(&config, Some(&llm));
    let entry = &fixture.state().entries[&reminders];

    assert_eq!(summary.failed, 0);
    assert_eq!(llm.calls().iter().filter(|c| c.key == reminders && c.task == Task::Writer).count(), 1);
    // The name stays in the text, no longer marked as this entry's code.
    assert_eq!(entry.how_it_works.as_deref(), Some("It hands over to exportCsv."));
}

#[test]
fn an_interrupted_run_resumes_where_it_stopped() {
    let fixture = Fixture::task_app();
    let llm = fake();
    let config = fixture.config(&["api"], 3);
    scan(&config, Some(&llm));
    let reminders = fixture.owner("reminders.js#remindTask");

    let mut state = fixture.state();
    for unit in state.units.values_mut().filter(|u| u.entry.as_deref() == Some(reminders.as_str())) {
        unit.written_fingerprint = None;
    }
    state.entries.get_mut(&reminders).unwrap().doc = DocStatus::Pending;
    state.run.running = true;
    crew_docs::map::store::save_state(&config.output, &state).unwrap();
    llm.clear_calls();

    scan(&config, Some(&llm));

    assert_eq!(writer_keys(&llm.calls()), vec![reminders]);
    assert!(!fixture.state().run.running);
}

#[test]
fn map_only_drafts_then_a_real_scan_runs_the_lead() {
    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 3);

    let summary = scan(&config, None);
    let draft = fixture.state();

    assert_eq!(summary.calls, 0);
    assert!(draft.sources[0].lead_pending);
    assert!(draft.entries.values().all(|e| e.provisional && e.what_it_does.is_none()));
    assert!(!fixture.docs().is_empty());

    let llm = fake();
    scan(&config, Some(&llm));
    let state = fixture.state();

    assert!(tasks(&llm.calls()).contains(&Task::Lead));
    assert!(!state.sources[0].lead_pending);
    assert!(state.entries.values().all(|e| !e.provisional && e.doc == DocStatus::Written));
    assert!(state.entries.keys().all(|slug| slug.starts_with("e-")), "{:?}", state.entries.keys());
}

#[test]
fn a_readable_first_doc_is_kept_when_the_second_answer_is_worse_or_never_arrives() {
    let probe_fixture = Fixture::task_app();
    scan(&probe_fixture.config(&["api"], 3), Some(&fake()));
    let reminders = probe_fixture.owner("reminders.js#remindTask");
    let tasks_entry = probe_fixture.owner("tasks.js#createTask");
    let export = probe_fixture.owner("export.js#exportCsv");

    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 3);
    let llm = fake();
    llm.fail(Task::Writer, &reminders, vec![Failure::BadAnswer, Failure::Error(LlmError::Refused("x".into()))]);
    llm.fail(Task::Writer, &tasks_entry, vec![Failure::BadAnswer, Failure::Error(LlmError::Transport("reset".into()))]);
    llm.fail(Task::Writer, &export, vec![Failure::Error(LlmError::Truncated), Failure::Error(LlmError::Truncated)]);

    let summary = scan(&config, Some(&llm));
    let state = fixture.state();

    for slug in [&reminders, &tasks_entry] {
        let entry = &state.entries[slug];

        assert_eq!(entry.doc, DocStatus::Written, "{slug}");
        assert_eq!(entry.what_it_does.as_deref(), Some("Made up."));
        // The name it made up stays as plain text: the doc does not present it as this entry's code.
        assert_eq!(entry.how_it_works.as_deref(), Some("Calls inventedFunction."));
    }

    assert_eq!(summary.failed, 1);
    assert_eq!(state.entries[&export].doc, DocStatus::Failed);
    assert!(state.entries[&export].error.as_deref().unwrap().contains("cut off"));
}

#[test]
fn a_failed_lead_keeps_the_draft_and_retries_next_time() {
    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 3);
    let llm = fake();
    llm.fail(Task::Lead, "api", vec![Failure::BadAnswer, Failure::BadAnswer]);

    scan(&config, Some(&llm));
    assert!(fixture.state().sources[0].lead_pending);
    assert!(fixture.state().entries.values().all(|e| e.provisional));
    // A draft is not worth a writer: its boundaries are redrawn first.
    assert!(!tasks(&llm.calls()).contains(&Task::Writer));

    llm.clear_calls();
    scan(&config, Some(&llm));

    assert!(tasks(&llm.calls()).contains(&Task::Lead));
    assert!(!fixture.state().sources[0].lead_pending);
}

#[test]
fn a_second_repo_attaches_to_the_first_by_shared_route() {
    let fixture = Fixture::task_app();
    crew_docs::git::test_support::init_repo(
        &fixture.repo("ios"),
        "main",
        &[
            (
                "App/RemindClient.swift",
                "final class RemindClient {\n    func remind(id: String) async throws {\n        try await APIClient.shared.request(method: \"POST\", path: \"/tasks/:id/remind\")\n    }\n}\n",
            ),
            (
                "App/RemindButton.swift",
                "import SwiftUI\n\nstruct RemindButton: View {\n    let client = RemindClient()\n    var body: some View {\n        Button(\"Remind\") { Task { try? await client.remind(id: \"1\") } }\n    }\n}\n",
            ),
            (
                "App/APIClient.swift",
                "final class APIClient {\n    static let shared = APIClient()\n    func request(method: String, path: String) async throws {}\n}\n",
            ),
        ],
    );
    let config = fixture.config(&["api", "ios"], 3);
    let llm = fake();

    scan(&config, Some(&llm));
    let state = fixture.state();
    let reminders = fixture.owner("reminders.js#remindTask");

    assert_eq!(fixture.owner("RemindClient.swift#RemindClient.remind"), reminders);
    assert!(state.entries[&reminders].sources.contains(&"ios".to_string()));
    assert!(state.links.iter().any(|l| l.reason.contains("/tasks/") && (l.from == reminders || l.to == reminders)));
}

#[test]
fn rewritten_history_is_handled_by_comparing_code() {
    let fixture = Fixture::task_app();
    let llm = fake();
    let config = fixture.config(&["api"], 3);
    scan(&config, Some(&llm));
    let owner = fixture.owner("export.js#exportCsv");
    llm.clear_calls();

    std::fs::write(fixture.repo("api").join("export.js"), "function exportCsv() { toCsv(); log(); return 1 }\nfunction toCsv() { return 'a,b' }\n").unwrap();
    fixture.git("api", &["add", "-A"]);
    fixture.git("api", &["commit", "-q", "--amend", "-m", "rewritten"]);
    scan(&config, Some(&llm));

    assert_eq!(writer_keys(&llm.calls()), vec![owner]);
}

#[test]
fn network_errors_are_not_retried_by_the_writer_and_a_bad_key_stops_the_run() {
    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 1);
    let probe = fake();
    scan(&config, Some(&probe));
    let reminders = fixture.owner("reminders.js#remindTask");
    let export = fixture.owner("export.js#exportCsv");

    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 1);
    let llm = fake();
    llm.fail(Task::Writer, &reminders, vec![Failure::Error(LlmError::Transport("reset".into()))]);
    scan(&config, Some(&llm));
    assert_eq!(llm.calls().iter().filter(|c| c.key == reminders).count(), 1);
    assert_eq!(fixture.state().entries[&reminders].doc, DocStatus::Failed);

    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 1);
    let llm = fake();
    llm.fail(Task::Writer, &export, vec![Failure::Error(LlmError::Auth("revoked".into()))]);
    let quiet = |_: &str| {};
    let error = crew_docs::pipeline::scan::run(&config, &crew_docs::pipeline::run::ScanOptions { llm: Some(&llm), progress: &quiet, gate: None, part_chars: None, checker: None })
        .unwrap_err();
    let state = fixture.state();

    assert!(format!("{error:#}").contains("revoked"));
    assert_eq!(state.entries[&export].doc, DocStatus::Pending);
    assert!(state.entries.values().any(|e| e.doc == DocStatus::Pending && e.slug != export), "the rest stays queued");
    assert!(!state.run.running);
    assert_eq!(state.run.phase, "failed");
}

#[test]
fn a_failed_rename_call_still_finishes_and_rewrites() {
    let fixture = Fixture::task_app();
    let llm = fake();
    let config = fixture.config(&["api"], 3);
    scan(&config, Some(&llm));
    let owner = fixture.owner("reminders.js#findDue");
    llm.fail(Task::Rename, &owner, vec![Failure::Error(LlmError::Http { status: 500, message: "down".into() })]);
    llm.clear_calls();

    fixture.commit(
        "api",
        &[("reminders.js", "function remindTask() {\n  const due = findDueTasks()\n  sendEmail(due)\n  log()\n}\n\nfunction findDueTasks() {\n  return db() || []\n}\n")],
    );
    let summary = scan(&config, Some(&llm));

    assert_eq!(summary.failed, 0);
    assert_eq!(fixture.owner("reminders.js#findDueTasks"), owner);
    assert_eq!(writer_keys(&llm.calls()), vec![owner]);
}

#[test]
fn draft_docs_are_replaced_not_left_behind() {
    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 3);
    scan(&config, None);
    scan(&config, Some(&fake()));

    let state = fixture.state();
    let mut stems: Vec<String> =
        fixture.docs().iter().map(|(p, _)| p.file_stem().unwrap().to_string_lossy().into_owned()).collect();
    stems.sort();

    assert_eq!(stems, state.entries.keys().cloned().collect::<Vec<_>>());
}

#[test]
fn deleting_a_features_code_removes_its_doc_and_refreshes_the_overview() {
    let fixture = Fixture::task_app();
    let llm = fake();
    let config = fixture.config(&["api"], 3);
    scan(&config, Some(&llm));
    let export = fixture.owner("export.js#exportCsv");
    llm.clear_calls();

    fixture.git("api", &["rm", "-q", "export.js"]);
    fixture.commit(
        "api",
        &[("routes.js", "app.post('/tasks', createTask)\napp.put('/tasks/:id', updateTask)\napp.post('/tasks/:id/remind', remindTask)\n")],
    );
    scan(&config, Some(&llm));
    let state = fixture.state();

    assert!(!state.entries.contains_key(&export));
    assert!(fixture.docs().iter().all(|(p, _)| !p.ends_with(format!("{export}.md"))));
    assert!(tasks(&llm.calls()).contains(&Task::Overview));
}

#[test]
fn a_repo_added_later_attaches_to_the_existing_map() {
    let fixture = Fixture::task_app();
    let llm = fake();
    scan(&fixture.config(&["api"], 3), Some(&llm));
    let reminders = fixture.owner("reminders.js#remindTask");
    let before = fixture.docs();
    crew_docs::git::test_support::init_repo(
        &fixture.repo("ios"),
        "main",
        &[
            (
                "App/RemindClient.swift",
                "final class RemindClient {\n    func remind(id: String) async throws {\n        try await APIClient.shared.request(method: \"POST\", path: \"/tasks/\\(id)/remind\")\n    }\n}\n",
            ),
            (
                "App/RemindButton.swift",
                "import SwiftUI\n\nstruct RemindButton: View {\n    let client = RemindClient()\n    var body: some View {\n        Button(\"Remind\") { Task { try? await client.remind(id: \"1\") } }\n    }\n}\n",
            ),
        ],
    );
    llm.clear_calls();

    scan(&fixture.config(&["api", "ios"], 3), Some(&llm));
    let calls = llm.calls();
    let lead = calls.iter().find(|c| c.task == Task::Lead).expect("the new repo goes to the lead");

    assert_eq!(lead.key, "ios");
    assert!(lead.prompt.contains(&reminders) && lead.prompt.contains("/tasks/*/remind"), "evidence reaches the lead");
    assert_eq!(fixture.owner("RemindClient.swift#RemindClient.remind"), reminders);

    for ((path, old), (_, new)) in before.iter().zip(fixture.docs()) {
        if !path.ends_with(format!("{reminders}.md")) {
            assert_eq!(old, &new, "{} changed", path.display());
        }
    }
}

#[test]
fn declining_the_estimate_spends_nothing_and_approving_asks_once() {
    use crew_docs::pipeline::cost::CostGate;
    use crew_docs::pipeline::run::ScanOptions;
    use crew_docs::pipeline::scan::run;
    use std::sync::Mutex;

    let quiet = |_: &str| {};
    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 3);
    let llm = fake();
    let no = |_: &str| false;
    let gate = CostGate::new(0.0, &no);

    let error = run(&config, &ScanOptions { llm: Some(&llm), progress: &quiet, gate: Some(&gate), part_chars: None, checker: None }).unwrap_err();

    assert!(format!("{error:#}").contains('$'), "{error:#}");
    assert!(llm.calls().is_empty());
    assert!(!fixture.state().run.running);

    let questions = Mutex::new(Vec::new());
    let yes = |q: &str| {
        questions.lock().unwrap().push(q.to_string());
        true
    };
    let gate = CostGate::new(0.0, &yes);
    run(&config, &ScanOptions { llm: Some(&llm), progress: &quiet, gate: Some(&gate), part_chars: None, checker: None }).unwrap();

    let asked = questions.lock().unwrap().clone();
    assert_eq!(asked.len(), 1, "the backfill is priced once, up front: {asked:?}");
    assert!(asked[0].starts_with("api: placing"), "{asked:?}");
    assert!(!llm.calls().is_empty());
}

#[test]
fn include_maps_only_the_chosen_files() {
    let fixture = Fixture::task_app();
    let mut config = fixture.config(&["api"], 1);
    config.sources[0].include = vec!["reminders.js".into()];

    scan(&config, None);

    let state = fixture.state();
    assert!(!state.units.is_empty());
    assert!(state.units.values().all(|u| u.path == "reminders.js"), "{:?}", state.units.keys().collect::<Vec<_>>());
}

#[test]
fn a_file_pulled_in_by_its_caller_goes_back_to_its_folders_entry_before_any_doc_is_written() {
    let fixture = Fixture::task_app();
    // Large enough that the folder's shares mean something: the rule ignores a folder of a few lines.
    let invoice = format!("function createInvoice() {{\n{}  db()\n}}\n", "  step()\n".repeat(420));
    crew_docs::git::test_support::init_repo(
        &fixture.repo("shop"),
        "main",
        &[
            ("routes.js", "app.post('/orders', placeOrder)\napp.post('/invoices', createInvoice)\n"),
            ("orders/place.js", "function placeOrder() {\n  checkStock()\n  reserve()\n  formatReceipt()\n}\n\nfunction checkStock() {\n  return db()\n}\n\nfunction reserve() {\n  return db()\n}\n"),
            ("billing/invoice.js", invoice.as_str()),
            // Only the orders feature calls it, so the call graph hands it to orders.
            ("billing/receipt.js", "function formatReceipt() {\n  return 'receipt'\n}\n"),
        ],
    );
    let config = fixture.config(&["shop"], 3);
    let llm = fake();
    scan(&config, Some(&llm));
    let owner = fixture.owner("billing/receipt.js#formatReceipt");

    assert_eq!(owner, fixture.owner("billing/invoice.js#createInvoice"));
    assert_ne!(owner, fixture.owner("orders/place.js#placeOrder"));
    // Moved before writing: each entry's doc was written once, with the file already in place.
    let writers = llm.calls().iter().filter(|c| c.task == Task::Writer).count();
    assert_eq!(writers, fixture.state().entries.len());

    llm.clear_calls();
    scan(&config, Some(&llm));

    assert!(llm.calls().is_empty(), "{:?}", tasks(&llm.calls()));
    assert_eq!(fixture.owner("billing/receipt.js#formatReceipt"), owner);
}

/// A shop with an orders feature and a billing feature, and one billing file only orders calls.
fn shop(fixture: &Fixture) -> crew_docs::config::Config {
    let invoice = format!("function createInvoice() {{\n{}  db()\n}}\n", "  step()\n".repeat(60));
    let receipt = format!("function formatReceipt() {{\n{}  return 'receipt'\n}}\n", "  line()\n".repeat(40));
    let place = format!("function placeOrder() {{\n{}  formatReceipt()\n}}\n", "  reserve()\n".repeat(60));

    crew_docs::git::test_support::init_repo(
        &fixture.repo("shop"),
        "main",
        &[
            ("routes.js", "app.post('/orders', placeOrder)\napp.post('/invoices', createInvoice)\n"),
            ("orders/place.js", place.as_str()),
            ("billing/invoice.js", invoice.as_str()),
            ("billing/receipt.js", receipt.as_str()),
        ],
    );

    fixture.config(&["shop"], 3)
}

#[test]
fn the_decision_model_is_asked_once_about_new_entries_and_never_again() {
    let fixture = Fixture::task_app();
    let config = shop(&fixture);
    let (llm, checker) = (fake(), crew_docs::testing::ScriptedChecker::new());
    let billing = "billing/invoice.js#createInvoice";
    // Its doc fails on the first scan, so the entry is still unwritten on the second.
    let probe = Fixture::task_app();
    scan(&shop(&probe), Some(&fake()));
    llm.fail(Task::Writer, &probe.owner(billing), vec![Failure::Error(LlmError::Refused("x".into())), Failure::Error(LlmError::Refused("x".into()))]);

    common::scan_checked(&config, &llm, &checker);
    let asked = checker.asked();
    let owner = fixture.owner("billing/receipt.js#formatReceipt");

    // 42 lines in a folder billing does not plainly own (60%): only the decision model moves it.
    assert!(asked > 0);
    assert_eq!(owner, fixture.owner(billing));
    assert_eq!(fixture.state().entries[&owner].doc, DocStatus::Failed);

    common::scan_checked(&config, &llm, &checker);

    // Names and paths go to the decision model; what the code says never does.
    let sent = checker.sent().join("\n");
    assert!(sent.contains("billing/receipt.js") && sent.contains("formatReceipt"), "{sent}");
    assert!(!sent.contains("'receipt'") && !sent.contains("line()") && !sent.contains("reserve()"), "{sent}");

    assert_eq!(checker.asked(), asked, "entries from an earlier scan are not asked about again, written or not");
    assert_eq!(fixture.owner("billing/receipt.js#formatReceipt"), owner);
    assert_eq!(fixture.state().entries[&owner].doc, DocStatus::Written);
}

#[test]
fn a_decision_model_that_refuses_its_key_is_dropped_and_the_scan_finishes() {
    let fixture = Fixture::task_app();
    let mut config = shop(&fixture);
    // One question at a time: side by side, each worker may have a question out when the refusal lands.
    config.workers = 1;
    let (llm, checker) = (fake(), crew_docs::testing::ScriptedChecker::refusing_its_key());

    let said = common::scan_checked(&config, &llm, &checker);
    let state = fixture.state();

    assert_eq!(checker.asked(), 1, "one refusal is enough");
    assert!(said.iter().any(|line| line.contains("stopped asking the decision model")), "{said:?}");
    assert!(state.entries.values().all(|e| e.doc == DocStatus::Written));
    // Nothing was answered, so nothing moved.
    assert_eq!(fixture.owner("billing/receipt.js#formatReceipt"), fixture.owner("orders/place.js#placeOrder"));
}

#[test]
fn a_second_look_the_decision_model_cut_short_is_taken_again_only_at_entries_still_without_a_doc() {
    let fixture = Fixture::task_app();
    let mut config = shop(&fixture);
    config.workers = 1;
    let (billing, orders, receipt) = ("billing/invoice.js#createInvoice", "orders/place.js#placeOrder", "billing/receipt.js#formatReceipt");
    // Two docs fail on the first scan, so two entries are still unwritten on the second.
    let probe = Fixture::task_app();
    scan(&shop(&probe), Some(&fake()));
    let unwritten = [probe.owner(billing), probe.owner(orders)];
    let llm = fake();

    for slug in &unwritten {
        llm.fail(Task::Writer, slug, vec![Failure::Error(LlmError::Refused("x".into())); 2]);
    }

    common::scan_checked(&config, &llm, &crew_docs::testing::ScriptedChecker::refusing_its_key());
    let state = fixture.state();

    assert!(state.entries.values().all(|e| !e.looked), "a look that stopped partway is not a look taken");
    assert!(unwritten.iter().all(|slug| state.entries[slug].doc == DocStatus::Failed));
    assert_eq!(fixture.owner(receipt), fixture.owner(orders));

    let checker = crew_docs::testing::ScriptedChecker::new();
    common::scan_checked(&config, &llm, &checker);
    let asked = checker.asked();
    let state = fixture.state();

    assert!(asked > 0, "the two entries with no doc are looked at again");
    assert_eq!(fixture.owner(receipt), fixture.owner(billing));
    assert!(state.entries.values().all(|e| e.doc == DocStatus::Written));
    // A doc written in the scan whose look stopped stands: its entry is never asked about.
    assert_eq!(state.entries.values().filter(|e| e.looked).map(|e| &e.slug).collect::<BTreeSet<_>>(), unwritten.iter().collect());

    common::scan_checked(&config, &llm, &checker);

    assert_eq!(checker.asked(), asked);
}

#[test]
fn a_route_file_goes_to_the_entry_most_of_its_handlers_belong_to() {
    let fixture = Fixture::task_app();
    scan(&fixture.config(&["api"], 3), Some(&fake()));

    // Two of its four routes start in the tasks feature; reminders and export have one each.
    assert_eq!(fixture.owner("routes.js#"), fixture.owner("tasks.js#createTask"));
}

#[test]
fn a_map_of_drafts_says_so_in_its_overview() {
    let fixture = Fixture::task_app();
    scan(&fixture.config(&["api"], 3), None);
    let overview = path_text(&fixture.output().join("overview.md"));

    assert!(overview.contains("## Not mapped yet"), "{overview}");
    assert!(!overview.contains("](features/"), "{overview}");
}

#[test]
fn a_narrower_include_on_an_existing_map_is_refused_and_deletes_nothing() {
    let fixture = Fixture::task_app();
    let mut config = fixture.config(&["api"], 1);
    scan(&config, None);
    let before = fixture.state().units.len();

    config.sources[0].include = vec!["reminders.js".into()];
    let quiet = |_: &str| {};
    let error = crew_docs::pipeline::scan::run(&config, &crew_docs::pipeline::run::ScanOptions { llm: None, progress: &quiet, gate: None, part_chars: None, checker: None })
        .unwrap_err()
        .to_string();

    assert!(error.contains("Scanning would delete their docs"), "{error}");
    assert_eq!(fixture.state().units.len(), before);
}

#[test]
fn areas_get_a_plain_page_that_is_rewritten_only_when_their_entries_text_changes() {
    let fixture = Fixture::task_app();
    let llm = fake();
    let config = fixture.config(&["api"], 3);
    scan(&config, Some(&llm));

    let page = path_text(&fixture.output().join("areas/core.md"));
    let area_calls = |llm: &crew_docs::testing::ScriptedLlm| tasks(&llm.calls()).into_iter().filter(|t| *t == Task::Area).count();
    assert!(page.contains("groups related features"), "{page}");
    assert!(page.contains("## Features"));
    assert_eq!(area_calls(&llm), 1);

    let reminders = fixture.owner("reminders.js#remindTask");
    let doc = path_text(&fixture.output().join(format!("features/{reminders}.md")));
    assert!(doc.contains("area: [Core](../areas/core.md)"), "{doc}");
    assert!(doc.contains("## How it works\n\nSomeone starts it, and it does one thing at a time.\n\n## Technical details"), "{doc}");
    assert!(path_text(&fixture.output().join("overview.md")).contains("## Product areas"));

    // A code change rewrites the doc, but the fake writes the same plain text, so the area page stays.
    llm.clear_calls();
    fixture.commit("api", &[("reminders.js", "function remindTask() {\n  const due = findDue()\n  sendEmail(due)\n  log()\n  log()\n}\n\nfunction findDue() {\n  return db()\n}\n")]);
    scan(&config, Some(&llm));
    assert!(!writer_keys(&llm.calls()).is_empty());
    assert_eq!(area_calls(&llm), 0);
}

#[test]
fn with_nothing_left_in_the_budget_even_the_overview_is_not_written() {
    use crew_docs::pipeline::cost::{CostGate, SpendRefused};
    use crew_docs::pipeline::run::ScanOptions;

    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 1);
    scan(&config, Some(&fake()));
    let mut state = fixture.state();
    state.overview_stale = true;
    crew_docs::map::store::save_state(&fixture.output(), &state).unwrap();
    let month = &crew_docs::util::today()[..7];
    let gate = CostGate::budget(state.month_spend(month), month);
    let llm = fake();
    let quiet = |_: &str| {};

    let error = crew_docs::pipeline::scan::run(&config, &ScanOptions { llm: Some(&llm), progress: &quiet, gate: Some(&gate), part_chars: None, checker: None })
        .unwrap_err();

    assert!(error.downcast_ref::<SpendRefused>().is_some(), "{error:#}");
    assert!(!tasks(&llm.calls()).contains(&Task::Overview));
}

#[test]
fn with_nothing_left_in_the_budget_renamed_code_is_not_asked_about() {
    use crew_docs::pipeline::cost::{CostGate, SpendRefused};
    use crew_docs::pipeline::run::ScanOptions;

    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 1);
    scan(&config, Some(&fake()));
    fixture.commit(
        "api",
        &[("reminders.js", "function remindTask() {\n  const due = findDueTasks()\n  sendEmail(due)\n  log()\n}\n\nfunction findDueTasks() {\n  return db() || []\n}\n")],
    );
    let month = &crew_docs::util::today()[..7];
    let gate = CostGate::budget(fixture.state().month_spend(month), month);
    let llm = fake();
    let quiet = |_: &str| {};

    let error = crew_docs::pipeline::scan::run(&config, &ScanOptions { llm: Some(&llm), progress: &quiet, gate: Some(&gate), part_chars: None, checker: None })
        .unwrap_err();

    assert!(error.downcast_ref::<SpendRefused>().is_some(), "{error:#}");
    assert!(llm.calls().is_empty(), "{:?}", tasks(&llm.calls()));

    // The refused run forgot nothing: with money again, the rename is matched and the entry keeps its code.
    let owner = fixture.owner("reminders.js#findDue");
    scan(&config, Some(&llm));

    assert!(tasks(&llm.calls()).contains(&Task::Rename), "{:?}", tasks(&llm.calls()));
    assert_eq!(fixture.owner("reminders.js#findDueTasks"), owner);
}

#[test]
fn a_rejected_key_stops_at_the_rename_question_and_the_next_scan_asks_it_again() {
    let fixture = Fixture::task_app();
    let llm = fake();
    let config = fixture.config(&["api"], 1);
    scan(&config, Some(&llm));
    let owner = fixture.owner("reminders.js#findDue");
    llm.fail(Task::Rename, &owner, vec![Failure::Error(LlmError::Auth("bad key".into()))]);
    llm.clear_calls();
    fixture.commit(
        "api",
        &[("reminders.js", "function remindTask() {\n  const due = findDueTasks()\n  sendEmail(due)\n  log()\n}\n\nfunction findDueTasks() {\n  return db() || []\n}\n")],
    );
    let quiet = |_: &str| {};
    let options = crew_docs::pipeline::run::ScanOptions { llm: Some(&llm), progress: &quiet, gate: None, part_chars: None, checker: None };

    let error = crew_docs::pipeline::scan::run(&config, &options).unwrap_err();

    assert!(matches!(error.downcast_ref::<LlmError>(), Some(LlmError::Auth(_))), "{error:#}");
    assert_eq!(tasks(&llm.calls()), vec![Task::Rename], "nothing is asked after the key is refused");

    scan(&config, Some(&llm));

    assert_eq!(fixture.owner("reminders.js#findDueTasks"), owner);
}

#[test]
fn a_scan_does_not_start_while_another_holds_the_map() {
    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 1);
    let llm = fake();
    let quiet = |_: &str| {};
    let options = crew_docs::pipeline::run::ScanOptions { llm: Some(&llm), progress: &quiet, gate: None, part_chars: None, checker: None };
    let held = crew_docs::pipeline::lock::Lock::acquire(&fixture.output()).unwrap();

    let error = crew_docs::pipeline::scan::run(&config, &options).unwrap_err();

    assert!(error.to_string().contains("another crew-docs scan"), "{error:#}");
    assert!(llm.calls().is_empty());
    assert!(!crew_docs::map::store::state_path(&fixture.output()).exists());

    drop(held);
    crew_docs::pipeline::scan::run(&config, &options).unwrap();
}

fn keys(llm: &ScriptedLlm, task: Task) -> Vec<String> {
    let mut keys: Vec<String> = llm.calls().into_iter().filter(|c| c.task == task).map(|c| c.key).collect();
    keys.sort();
    keys
}

/// Every feature page under an area, by file name.
fn feature_pages(fixture: &Fixture, area: &str) -> Vec<(String, String)> {
    let mut pages: Vec<(String, String)> = std::fs::read_dir(fixture.output().join("areas").join(area))
        .map(|dir| dir.flatten().map(|f| (f.file_name().to_string_lossy().into_owned(), path_text(&f.path()))).collect())
        .unwrap_or_default();
    pages.sort();
    pages
}

#[test]
fn parts_are_grouped_into_features_with_a_page_each() {
    let fixture = Fixture::task_app();
    let llm = fake();
    let config = fixture.config(&["api"], 3);
    scan(&config, Some(&llm));
    let state = fixture.state();
    let (tasks_entry, reminders) = (fixture.owner("tasks.js#createTask"), fixture.owner("reminders.js#remindTask"));

    // The scripted grouping puts parts whose names start alike in one feature.
    assert_eq!(state.features.keys().collect::<Vec<_>>(), vec!["core/get", "core/lib", "core/post"]);
    assert_eq!(state.feature_members("core/post").iter().map(|e| e.slug.clone()).collect::<Vec<_>>(), vec![tasks_entry, reminders.clone()]);
    assert!(state.entries.values().all(|e| e.group.is_some()), "every part with an area is in a feature");
    assert!(state.features.values().all(|f| f.doc == DocStatus::Written && f.area == "core"));
    assert!(!state.has_unwritten_work());

    let calls = llm.calls();
    let grouping: Vec<_> = calls.iter().filter(|c| c.task == Task::Features).collect();
    assert_eq!(grouping.len(), 1, "one call per area");
    assert_eq!((grouping[0].key.as_str(), grouping[0].model.as_str()), ("core", config.models.lead.as_str()));
    assert!(!grouping[0].prompt.contains("current feature:"), "a first grouping has nothing to keep");
    assert_eq!(keys(&llm, Task::FeaturePage), vec!["core/get", "core/lib", "core/post"]);
    assert!(calls.iter().filter(|c| c.task == Task::FeaturePage).all(|c| c.model == config.models.writer));

    for (name, page) in feature_pages(&fixture, "core") {
        let id = format!("core/{}", name.trim_end_matches(".md"));
        assert!(page.contains(&ScriptedLlm::marker(&id)), "{name} lacks its own prose: {page}");
    }

    let page = path_text(&fixture.output().join("areas/core/post.md"));
    assert!(page.contains("Feature · area: [Core](../core.md) · 2 parts"), "{page}");
    assert!(page.contains(&format!("- [POST /tasks/:id/remind](../../features/{reminders}.md)")), "{page}");

    let part = path_text(&fixture.output().join(format!("features/{reminders}.md")));
    assert!(part.contains("area: [Core](../areas/core.md) · part of [POST](../areas/core/post.md)"), "{part}");

    let overview = path_text(&fixture.output().join("overview.md"));
    assert!(overview.contains("3 features · 4 parts"), "{overview}");
    assert!(overview.contains(&format!("- [POST](areas/core/post.md): MARK[core/post] is one thing people do with the product.\n  - [POST /tasks](features/{}.md)", fixture.owner("tasks.js#createTask"))), "{overview}");

    // The area page and the overview are written from the features.
    let area_prompt = &calls.iter().find(|c| c.task == Task::Area).unwrap().prompt;
    let overview_prompt = &calls.iter().find(|c| c.task == Task::Overview).unwrap().prompt;
    assert!(area_prompt.contains("- feature: POST: MARK[core/post] is one thing people do with the product.\n  - part: POST /tasks (feature)"), "{area_prompt}");
    assert!(overview_prompt.contains("Area: Core\n- GET: MARK[core/get] is one thing people do with the product. (parts: GET /export)"), "{overview_prompt}");
}

#[test]
fn a_second_scan_of_an_unchanged_map_makes_no_calls_and_touches_no_page() {
    let fixture = Fixture::task_app();
    let llm = fake();
    let config = fixture.config(&["api"], 3);
    scan(&config, Some(&llm));
    let (features, pages) = (fixture.state().features, feature_pages(&fixture, "core"));
    llm.clear_calls();

    let summary = scan(&config, Some(&llm));

    assert_eq!(llm.calls(), vec![]);
    assert_eq!(summary.dollars, 0.0);
    assert_eq!(fixture.state().features, features);
    assert_eq!(feature_pages(&fixture, "core"), pages);
}

#[test]
fn a_rejected_grouping_is_asked_for_once_more_and_the_second_answer_is_taken() {
    let fixture = Fixture::task_app();
    let llm = fake();
    llm.fail(Task::Features, "core", vec![Failure::BadAnswer]);

    scan(&fixture.config(&["api"], 3), Some(&llm));
    let prompts: Vec<String> = llm.calls().into_iter().filter(|c| c.task == Task::Features).map(|c| c.prompt).collect();

    assert_eq!(prompts.len(), 2);
    assert!(prompts[1].starts_with(&prompts[0]) && prompts[1].contains("unknown part invented-part") && prompts[1].contains("is not placed"), "{}", prompts[1]);
    assert_eq!(fixture.state().features.len(), 3);
    assert!(!fixture.state().has_unwritten_work());
}

#[test]
fn an_area_whose_first_grouping_fails_twice_gets_no_page_until_the_next_run_groups_it() {
    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 3);
    let llm = fake();
    llm.fail(Task::Features, "core", vec![Failure::BadAnswer, Failure::BadAnswer]);

    let summary = scan(&config, Some(&llm));
    let state = fixture.state();

    assert_eq!(summary.failed, 0, "the docs are fine");
    assert_eq!(keys(&llm, Task::Features), vec!["core", "core"], "one retry, no more");
    assert_eq!(keys(&llm, Task::FeaturePage), Vec::<String>::new());
    assert_eq!(keys(&llm, Task::Area), Vec::<String>::new());
    assert!(state.features.is_empty() && state.areas["core"].grouped_from.is_none());
    assert!(state.entries.values().all(|e| e.group.is_none()));
    assert!(feature_pages(&fixture, "core").is_empty());
    assert!(state.has_unwritten_work(), "serve runs again for it");
    // The parts are listed under their area all the same.
    assert!(path_text(&fixture.output().join("areas/core.md")).contains("## Parts\n\n- [GET /export]"));

    llm.clear_calls();
    scan(&config, Some(&llm));

    assert_eq!(keys(&llm, Task::Features), vec!["core"]);
    assert_eq!(keys(&llm, Task::Area), vec!["core"]);
    assert_eq!(writer_keys(&llm.calls()), Vec::<String>::new());
    assert_eq!(fixture.state().features.len(), 3);
    assert!(!fixture.state().has_unwritten_work());
}

#[test]
fn an_area_whose_grouping_keeps_failing_is_not_charged_an_overview_on_every_scan() {
    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 3);
    let llm = fake();
    llm.fail(Task::Features, "core", vec![Failure::BadAnswer; 4]);
    scan(&config, Some(&llm));

    assert_eq!(keys(&llm, Task::Overview), vec!["overview"], "the docs are new");

    llm.clear_calls();
    scan(&config, Some(&llm));

    assert_eq!(keys(&llm, Task::Features), vec!["core", "core"], "the grouping is tried again");
    assert_eq!(llm.calls().len(), 2, "no area page is written, so nothing the overview shows changed: {:?}", tasks(&llm.calls()));

    llm.clear_calls();
    scan(&config, Some(&llm));

    assert_eq!(keys(&llm, Task::Area), vec!["core"]);
    assert_eq!(keys(&llm, Task::Overview), vec!["overview"], "the features are new");
    assert!(!fixture.state().has_unwritten_work());
}

/// A second commit for the task app: an invoices feature of its own.
const INVOICES: &[(&str, &str)] = &[
    (
        "routes.js",
        "app.post('/tasks', createTask)\napp.put('/tasks/:id', updateTask)\napp.post('/tasks/:id/remind', remindTask)\napp.get('/export', exportCsv)\napp.post('/invoices', createInvoice)\n",
    ),
    ("billing.js", "function createInvoice() {\n  const lines = invoiceLines()\n  return total(lines)\n}\n\nfunction invoiceLines() {\n  return [1, 2]\n}\n\nfunction total(lines) {\n  return lines.length\n}\n"),
];

#[test]
fn a_regrouping_that_fails_twice_keeps_the_features_the_area_had() {
    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 3);
    let llm = fake();
    scan(&config, Some(&llm));
    let before = fixture.state();
    let pages = feature_pages(&fixture, "core");
    llm.clear_calls();
    llm.fail(Task::Features, "core", vec![Failure::BadAnswer, Failure::BadAnswer]);

    fixture.commit("api", INVOICES);
    scan(&config, Some(&llm));
    let state = fixture.state();
    let invoices = fixture.owner("billing.js#createInvoice");
    let asked: Vec<String> = llm.calls().into_iter().filter(|c| c.task == Task::Features).map(|c| c.prompt).collect();

    assert!(!before.entries.contains_key(&invoices), "the new code is an entry of its own");
    assert_eq!(asked.len(), 2);
    assert!(asked[0].contains("  current feature: POST\n"), "a regrouping is shown what to keep: {}", asked[0]);
    assert_eq!(state.features, before.features);
    assert_eq!(feature_pages(&fixture, "core"), pages);
    assert_eq!(keys(&llm, Task::FeaturePage), Vec::<String>::new());
    assert_eq!(keys(&llm, Task::Area), Vec::<String>::new());

    for (slug, entry) in &before.entries {
        assert_eq!(state.entries[slug].group, entry.group, "{slug}");
    }

    assert_eq!(state.entries[&invoices].area.as_deref(), Some("Core"));
    assert_eq!(state.entries[&invoices].group, None);
    assert!(path_text(&fixture.output().join("areas/core.md")).contains(&format!("- Not in a feature yet\n  - [POST /invoices](../features/{invoices}.md)")));
    assert!(state.has_unwritten_work());

    llm.clear_calls();
    scan(&config, Some(&llm));

    assert_eq!(keys(&llm, Task::Features), vec!["core"]);
    assert_eq!(fixture.state().entries[&invoices].group.as_deref(), Some("POST"));
    assert_eq!(keys(&llm, Task::FeaturePage), vec!["core/post"], "only the feature that gained a part");
    assert!(!fixture.state().has_unwritten_work());
}

#[test]
fn a_regrouping_that_renames_a_feature_moves_its_page_and_leaves_nothing_under_the_old_name() {
    const RENAMED: &str = "Tasks and reminders";

    // The grouping the script gives once the invoices are in, with its "POST" feature under a new name.
    let probe = Fixture::task_app();
    let probe_config = probe.config(&["api"], 3);
    scan(&probe_config, Some(&fake()));
    probe.commit("api", INVOICES);
    scan(&probe_config, Some(&fake()));
    let mut parts: std::collections::BTreeMap<String, Vec<String>> = Default::default();

    for entry in probe.state().entries.values() {
        let name = match entry.group.as_deref() {
            Some("POST") => RENAMED,
            Some(other) => other,
            None => panic!("{} is in no feature", entry.slug),
        };
        parts.entry(name.to_string()).or_default().push(entry.slug.clone());
    }

    let features: Vec<serde_json::Value> = parts.iter().map(|(name, parts)| serde_json::json!({ "name": name, "parts": parts })).collect();

    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 3);
    let llm = fake();
    scan(&config, Some(&llm));
    let old_page = fixture.output().join("areas/core/post.md");
    assert!(old_page.exists() && fixture.state().features.contains_key("core/post"));
    llm.clear_calls();
    llm.fail(Task::Features, "core", vec![Failure::Reply(serde_json::json!({ "features": features }))]);

    fixture.commit("api", INVOICES);
    scan(&config, Some(&llm));
    let state = fixture.state();
    let members: Vec<String> = state.feature_members("core/tasks-and-reminders").iter().map(|e| e.slug.clone()).collect();

    assert_eq!(keys(&llm, Task::Features), vec!["core"], "the answer was taken as given");
    assert_eq!(state.features.keys().collect::<Vec<_>>(), vec!["core/get", "core/lib", "core/tasks-and-reminders"]);
    assert_eq!(members.len(), 3, "{members:?}");
    assert!(!old_page.exists(), "the page under the old name is gone");
    assert_eq!(feature_pages(&fixture, "core").iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), vec!["get.md", "lib.md", "tasks-and-reminders.md"]);
    assert!(path_text(&fixture.output().join("areas/core/tasks-and-reminders.md")).contains(&ScriptedLlm::marker("core/tasks-and-reminders")));
    assert_eq!(keys(&llm, Task::FeaturePage), vec!["core/tasks-and-reminders"], "the features that kept their name and parts keep their page");
    assert_eq!(state.features["core/tasks-and-reminders"].doc, DocStatus::Written);
    assert!(state.entries.values().all(|e| e.group.as_deref() != Some("POST")));

    for slug in &members {
        let part = path_text(&fixture.output().join(format!("features/{slug}.md")));
        assert!(part.contains(&format!("part of [{RENAMED}](../areas/core/tasks-and-reminders.md)")), "{part}");
    }

    for page in ["overview.md", "areas/core.md"] {
        let text = path_text(&fixture.output().join(page));
        assert!(text.contains("tasks-and-reminders.md") && !text.contains("post.md"), "{page}: {text}");
    }

    assert!(!std::fs::read_to_string(fixture.output().join("state.json")).unwrap().contains("core/post"));
    assert!(!state.has_unwritten_work());
}

/// An area answer: the entries in `tasks` go to "Tasks", every other entry of `state` to "Platform".
fn sorted_in_two(state: &crew_docs::map::model::State, tasks: &[&String]) -> Failure {
    let assignments: Vec<serde_json::Value> = state
        .entries
        .keys()
        .map(|slug| serde_json::json!({ "slug": slug, "area": if tasks.contains(&slug) { "Tasks" } else { "Platform" } }))
        .collect();

    Failure::Reply(serde_json::json!({ "assignments": assignments }))
}

/// The task app scanned into two areas: its tasks and reminders in "Tasks", export and the shared
/// code in "Platform".
fn task_app_in_two_areas() -> (Fixture, crew_docs::config::Config, ScriptedLlm) {
    // The slugs the scripted lead gives are the same on every scan of the same code.
    let probe = Fixture::task_app();
    scan(&probe.config(&["api"], 3), Some(&fake()));
    let tasks = [probe.owner("tasks.js#createTask"), probe.owner("reminders.js#remindTask")];

    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 3);
    let llm = fake();
    llm.fail(Task::Taxonomy, "areas", vec![sorted_in_two(&probe.state(), &tasks.iter().collect::<Vec<_>>())]);
    scan(&config, Some(&llm));
    llm.clear_calls();

    (fixture, config, llm)
}

#[test]
fn a_new_part_in_one_area_leaves_the_other_areas_features_and_pages_untouched() {
    let probe = Fixture::task_app();
    let probe_config = probe.config(&["api"], 3);
    scan(&probe_config, Some(&fake()));
    probe.commit("api", INVOICES);
    scan(&probe_config, Some(&fake()));
    let tasks = [probe.owner("tasks.js#createTask"), probe.owner("reminders.js#remindTask"), probe.owner("billing.js#createInvoice")];

    let (fixture, config, llm) = task_app_in_two_areas();
    let before = fixture.state();
    let platform_pages = feature_pages(&fixture, "platform");
    let platform_page = path_text(&fixture.output().join("areas/platform.md"));

    assert_eq!(before.features.keys().collect::<Vec<_>>(), vec!["platform/get", "platform/lib", "tasks/post"]);
    assert_eq!(platform_pages.len(), 2);

    // The entry list changed, so every entry is sorted again; the new one lands in Tasks.
    llm.fail(Task::Taxonomy, "areas", vec![sorted_in_two(&probe.state(), &tasks.iter().collect::<Vec<_>>())]);
    fixture.commit("api", INVOICES);
    scan(&config, Some(&llm));
    let state = fixture.state();

    assert_eq!(keys(&llm, Task::Taxonomy), vec!["areas"]);
    assert_eq!(state.entries[&tasks[2]].area.as_deref(), Some("Tasks"));
    assert_eq!(keys(&llm, Task::Features), vec!["tasks"], "only the area that gained a part is grouped again");
    assert_eq!(keys(&llm, Task::FeaturePage), vec!["tasks/post"]);
    assert_eq!(keys(&llm, Task::Area), vec!["tasks"]);
    assert_eq!(state.feature_members("tasks/post").len(), 3);

    for id in ["platform/get", "platform/lib"] {
        assert_eq!(state.features[id], before.features[id], "{id}");
    }

    for entry in before.entries.values().filter(|e| e.area.as_deref() == Some("Platform")) {
        assert_eq!(state.entries[&entry.slug].group, entry.group, "sorting into areas keeps {}'s feature", entry.slug);
    }

    assert_eq!(state.areas["platform"], before.areas["platform"]);
    assert_eq!(feature_pages(&fixture, "platform"), platform_pages);
    assert_eq!(path_text(&fixture.output().join("areas/platform.md")), platform_page);
}

#[test]
fn a_part_whose_text_changes_rewrites_only_its_feature_page_its_area_page_and_the_overview() {
    let (fixture, config, llm) = task_app_in_two_areas();
    let reminders = fixture.owner("reminders.js#remindTask");
    let platform_pages = feature_pages(&fixture, "platform");
    let new_doc = serde_json::json!({
        "what_it_does": "Reminders now go out a day early.",
        "walkthrough": "The day before a task is due, its owner gets an email.",
        "how_it_works": "It runs the code below in order.",
        "functions_mentioned": []
    });
    llm.fail(Task::Writer, &reminders, vec![Failure::Reply(new_doc.clone())]);
    llm.fail(Task::SmallWriter, &reminders, vec![Failure::Reply(new_doc)]);

    fixture.commit("api", &[("reminders.js", "function remindTask() {\n  const due = findDue()\n  if (due.length) sendEmail(due)\n  log()\n}\n\nfunction findDue() {\n  return db()\n}\n")]);
    scan(&config, Some(&llm));

    assert_eq!(writer_keys(&llm.calls()), vec![reminders.clone()]);
    assert_eq!(keys(&llm, Task::FeaturePage), vec!["tasks/post"]);
    assert_eq!(keys(&llm, Task::Area), vec!["tasks"]);
    assert_eq!(keys(&llm, Task::Overview), vec!["overview"]);
    assert_eq!(llm.calls().len(), 4, "{:?}", tasks(&llm.calls()));
    assert!(llm.calls().iter().find(|c| c.task == Task::FeaturePage).unwrap().prompt.contains("Reminders now go out a day early."));
    assert_eq!(feature_pages(&fixture, "platform"), platform_pages);
    assert!(!fixture.state().has_unwritten_work());
}

#[test]
fn a_part_that_moves_to_another_area_leaves_no_feature_page_behind() {
    let (fixture, config, llm) = task_app_in_two_areas();
    let export = fixture.owner("export.js#exportCsv");
    let mut state = fixture.state();
    let mut tasks: Vec<&String> = state.entries.values().filter(|e| e.area.as_deref() == Some("Tasks")).map(|e| &e.slug).collect();
    tasks.push(&export);

    assert!(fixture.output().join("areas/platform/get.md").exists());
    assert_eq!(state.entries[&export].group.as_deref(), Some("GET"));

    // The next sorting puts the export with the tasks.
    llm.fail(Task::Taxonomy, "areas", vec![sorted_in_two(&state, &tasks)]);
    state.taxonomy_from = None;
    crew_docs::map::store::save_state(&config.output, &state).unwrap();
    scan(&config, Some(&llm));
    let state = fixture.state();

    assert_eq!(state.features.keys().collect::<Vec<_>>(), vec!["platform/lib", "tasks/get", "tasks/post"]);
    assert!(!fixture.output().join("areas/platform/get.md").exists());
    assert!(fixture.output().join("areas/tasks/get.md").exists());
    assert_eq!(keys(&llm, Task::Features), vec!["platform", "tasks"], "both areas changed");
    assert_eq!(keys(&llm, Task::FeaturePage), vec!["tasks/get"]);
    assert!(path_text(&fixture.output().join(format!("features/{export}.md"))).contains("part of [GET](../areas/tasks/get.md)"));
    assert!(!fixture.state().has_unwritten_work());
}

#[test]
fn a_feature_whose_last_part_is_deleted_loses_its_page() {
    let (fixture, config, llm) = task_app_in_two_areas();
    let export = fixture.owner("export.js#exportCsv");
    let pages = feature_pages(&fixture, "tasks");
    let mut left = fixture.state();
    left.entries.remove(&export);
    let tasks: Vec<&String> = left.entries.values().filter(|e| e.area.as_deref() == Some("Tasks")).map(|e| &e.slug).collect();
    llm.fail(Task::Taxonomy, "areas", vec![sorted_in_two(&left, &tasks)]);

    fixture.git("api", &["rm", "-q", "export.js"]);
    fixture.commit(
        "api",
        &[("routes.js", "app.post('/tasks', createTask)\napp.put('/tasks/:id', updateTask)\napp.post('/tasks/:id/remind', remindTask)\n")],
    );
    scan(&config, Some(&llm));

    assert_eq!(fixture.state().features.keys().collect::<Vec<_>>(), vec!["platform/lib", "tasks/post"]);
    assert!(!fixture.output().join("areas/platform/get.md").exists());
    assert!(fixture.output().join("areas/platform/lib.md").exists());
    assert_eq!(feature_pages(&fixture, "tasks"), pages);
    assert!(!path_text(&fixture.output().join("overview.md")).contains("areas/platform/get.md"));
    assert!(!fixture.state().has_unwritten_work());
}

#[test]
fn a_map_from_before_features_is_grouped_with_no_doc_pending_and_the_budget_gate_prices_it_first() {
    use crew_docs::pipeline::cost::{tail_cost, CostGate, SpendRefused, Tail};
    use crew_docs::pipeline::run::ScanOptions;

    let fixture = Fixture::task_app();
    let config = fixture.config(&["api"], 3);
    scan(&config, Some(&fake()));
    forget_features(&config.output);
    let state = fixture.state();
    // The area page and the overview fit in what is left; with the grouping and the feature pages
    // (at least one for every two parts) they do not.
    let rest = Tail { entries: state.entries.len(), areas: 1, ..Tail::default() };
    let whole = Tail { group_areas: 1, feature_pages: state.entries.len() / 2, ..rest };
    let (rest, whole) = (tail_cost(&config.models, &rest), tail_cost(&config.models, &whole));
    let month = &crew_docs::util::today()[..7];
    let gate = CostGate::budget(state.month_spend(month) + (rest + whole) / 2.0, month);
    let llm = fake();
    let quiet = |_: &str| {};

    let error = crew_docs::pipeline::scan::run(&config, &ScanOptions { llm: Some(&llm), progress: &quiet, gate: Some(&gate), part_chars: None, checker: None })
        .unwrap_err();
    let refused = error.downcast_ref::<SpendRefused>().unwrap_or_else(|| panic!("{error:#}"));

    assert!(rest < refused.left && refused.left < whole, "{refused:?}");
    assert!((refused.estimate - whole).abs() < 1e-9, "{refused:?}");
    assert!(llm.calls().is_empty(), "{:?}", tasks(&llm.calls()));
    assert!(fixture.state().run.paused);

    scan(&config, Some(&llm));
    let grouping = llm.calls().into_iter().find(|c| c.task == Task::Features).expect("the area is grouped");

    assert!(!grouping.prompt.contains(OLD_GROUP), "what the parts carried before was never a feature");
    assert_eq!(keys(&llm, Task::FeaturePage), vec!["core/get", "core/lib", "core/post"]);
    assert_eq!(keys(&llm, Task::Area), vec!["core"]);
    assert!(!tasks(&llm.calls()).iter().any(|t| matches!(t, Task::Lead | Task::Writer | Task::SmallWriter | Task::Taxonomy)), "{:?}", tasks(&llm.calls()));
    assert!(fixture.state().entries.values().all(|e| e.group.as_deref() != Some(OLD_GROUP)));
    assert!(!fixture.state().has_unwritten_work());
}

#[test]
fn a_run_stopped_before_the_second_look_takes_it_on_the_next_run_and_only_once() {
    let fixture = Fixture::task_app();
    let config = shop(&fixture);
    let (llm, checker) = (fake(), crew_docs::testing::ScriptedChecker::new());
    scan(&config, Some(&llm));
    let billing = "billing/invoice.js#createInvoice";

    // What a run stopped right after drawing boundaries leaves: entries placed, none looked at, no doc.
    let mut state = fixture.state();

    for entry in state.entries.values_mut() {
        entry.looked = false;
        entry.doc = DocStatus::Pending;
        entry.what_it_does = None;
        entry.walkthrough = None;
        entry.how_it_works = None;
    }

    for unit in state.units.values_mut() {
        unit.written_fingerprint = None;
    }

    state.run.running = true;
    crew_docs::map::store::save_state(&config.output, &state).unwrap();
    assert_ne!(fixture.owner("billing/receipt.js#formatReceipt"), fixture.owner(billing), "without the decision model the file stays");
    llm.clear_calls();

    common::scan_checked(&config, &llm, &checker);
    let asked = checker.asked();
    let state = fixture.state();

    assert!(!tasks(&llm.calls()).contains(&Task::Lead), "nothing was drawn in this run");
    assert!(asked > 0, "the look is owed to the entries, not to the run that drew them");
    assert_eq!(fixture.owner("billing/receipt.js#formatReceipt"), fixture.owner(billing));
    assert!(state.entries.values().all(|e| e.looked && e.doc == DocStatus::Written));

    common::scan_checked(&config, &llm, &checker);

    assert_eq!(checker.asked(), asked);
}

#[test]
fn a_first_scan_marks_every_entry_as_looked_at_with_or_without_a_model() {
    let fixture = Fixture::task_app();
    scan(&fixture.config(&["api"], 3), Some(&fake()));

    assert!(fixture.state().entries.values().all(|e| e.looked));

    // Drafts are redrawn before anything is written for them, so the look waits for the real entries.
    let drafts = Fixture::task_app();
    scan(&drafts.config(&["api"], 3), None);

    assert!(drafts.state().entries.values().all(|e| e.provisional && !e.looked));
}
