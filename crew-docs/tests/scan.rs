mod common;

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
    crew_docs::git::test_support::init_repo(
        &fixture.repo("shop"),
        "main",
        &[
            ("routes.js", "app.post('/orders', placeOrder)\napp.post('/invoices', createInvoice)\n"),
            ("orders/place.js", "function placeOrder() {\n  checkStock()\n  reserve()\n  formatReceipt()\n}\n\nfunction checkStock() {\n  return db()\n}\n\nfunction reserve() {\n  return db()\n}\n"),
            ("billing/invoice.js", "function createInvoice() {\n  step0()\n  step1()\n  step2()\n  step3()\n  step4()\n  step5()\n  step6()\n  step7()\n  step8()\n  step9()\n  step10()\n  step11()\n  step12()\n  step13()\n  step14()\n  step15()\n  step16()\n  step17()\n  step18()\n  step19()\n  step20()\n  step21()\n  step22()\n  step23()\n  step24()\n  step25()\n  step26()\n  step27()\n  step28()\n  step29()\n  db()\n}\n"),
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
}
