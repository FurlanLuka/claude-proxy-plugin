#![allow(dead_code)]

use std::path::{Path, PathBuf};

use crew_docs::agents::llm::{Llm, Task};
use crew_docs::config::{Config, Models, Source};
use crew_docs::git::test_support::{commit_files, init_repo, run};
use crew_docs::map::model::State;
use crew_docs::map::store;
use crew_docs::pipeline::run::ScanOptions;
use crew_docs::pipeline::scan::{self, ScanSummary};
use crew_docs::testing::{Call, ScriptedLlm};

pub const TASK_APP: &[(&str, &str)] = &[
    (
        "routes.js",
        "app.post('/tasks', createTask)\napp.put('/tasks/:id', updateTask)\napp.post('/tasks/:id/remind', remindTask)\napp.get('/export', exportCsv)\n",
    ),
    (
        "tasks.js",
        "function createTask() { validateTask(); saveTask(); log() }\nfunction updateTask() { validateTask(); saveTask(); log() }\nfunction saveTask() { db() }\nfunction validateTask() { return true }\n",
    ),
    (
        "reminders.js",
        "function remindTask() {\n  const due = findDue()\n  sendEmail(due)\n  log()\n}\n\nfunction findDue() {\n  return db()\n}\n",
    ),
    ("export.js", "function exportCsv() { toCsv(); log() }\nfunction toCsv() { return 'a,b' }\n"),
    ("lib/email.js", "function sendEmail(to) { db(); return to }\n"),
    ("lib/db.js", "function db() { return [] }\nfunction log() { return null }\n"),
    ("old.js", "function legacy() { return 1 }\n"),
];

pub struct Fixture {
    pub dir: tempfile::TempDir,
}

impl Fixture {
    pub fn task_app() -> Self {
        let dir = tempfile::tempdir().unwrap();
        init_repo(&dir.path().join("api"), "main", TASK_APP);
        Self { dir }
    }

    pub fn repo(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    pub fn output(&self) -> PathBuf {
        self.dir.path().join("map")
    }

    pub fn config(&self, sources: &[&str], workers: usize) -> Config {
        Config {
            output: self.output(),
            sources: sources
                .iter()
                .map(|name| Source { name: name.to_string(), path: self.repo(name).canonicalize().unwrap(), branch: "main".into(), include: Vec::new(), url: None })
                .collect(),
            exclude: Vec::new(),
            entry_points: Vec::new(),
            models: Models::default(),
            workers,
            max_workers: workers,
            server: Default::default(),
        }
    }

    pub fn commit(&self, source: &str, files: &[(&str, &str)]) {
        commit_files(&self.repo(source), files, "change");
    }

    pub fn git(&self, source: &str, args: &[&str]) {
        run(&self.repo(source), args);
    }

    pub fn state(&self) -> State {
        store::load(&self.output()).unwrap().expect("a saved map")
    }

    /// The entry that owns the unit whose id contains `needle`.
    pub fn owner(&self, needle: &str) -> String {
        let state = self.state();
        let unit = state.units.values().find(|u| u.id.contains(needle)).unwrap_or_else(|| panic!("no unit {needle}"));
        unit.entry.clone().unwrap_or_else(|| panic!("{needle} has no entry"))
    }

    pub fn docs(&self) -> Vec<(PathBuf, String)> {
        let mut docs = Vec::new();

        for folder in ["features", "systems"] {
            let dir = self.output().join(folder);

            if let Ok(read) = std::fs::read_dir(&dir) {
                for entry in read.flatten() {
                    docs.push((entry.path(), std::fs::read_to_string(entry.path()).unwrap()));
                }
            }
        }

        docs.sort();
        docs
    }
}

pub fn scan(config: &Config, llm: Option<&dyn Llm>) -> ScanSummary {
    let quiet = |_: &str| {};
    scan::run(config, &ScanOptions { llm, progress: &quiet, gate: None, part_chars: None, checker: None }).unwrap()
}

/// A scan with the scripted model and a decision model for the second look. Returns what the scan
/// reported as it went.
pub fn scan_checked(config: &Config, llm: &ScriptedLlm, checker: &crew_docs::testing::ScriptedChecker) -> Vec<String> {
    let said = std::sync::Mutex::new(Vec::new());
    let progress = |line: &str| said.lock().unwrap().push(line.to_string());

    scan::run(config, &ScanOptions { llm: Some(llm), progress: &progress, gate: None, part_chars: None, checker: Some(checker) }).unwrap();
    said.into_inner().unwrap()
}

pub fn writer_keys(calls: &[Call]) -> Vec<String> {
    let mut keys: Vec<String> = calls
        .iter()
        .filter(|c| matches!(c.task, Task::Writer | Task::SmallWriter))
        .map(|c| c.key.clone())
        .collect();
    keys.sort();
    keys
}

pub fn tasks(calls: &[Call]) -> Vec<Task> {
    calls.iter().map(|c| c.task).collect()
}

pub fn fake() -> ScriptedLlm {
    ScriptedLlm::new()
}

pub fn path_text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// Turns a scanned map into what a version before features left: areas never grouped, no feature
/// or page of one, each part under the group the old sorting gave it, and area pages in an older format.
pub fn forget_features(output: &Path) {
    let mut state = store::load(output).unwrap().expect("a saved map");
    let areas: Vec<String> = state.areas.keys().cloned().collect();
    state.features.clear();

    for area in state.areas.values_mut() {
        area.grouped_from = None;
        area.written_from = Some("the page's older format".into());
    }

    for entry in state.entries.values_mut() {
        entry.group = Some(OLD_GROUP.into());
    }

    store::save_state(output, &state).unwrap();

    for area in areas {
        std::fs::remove_dir_all(output.join("areas").join(area)).unwrap();
    }
}

/// The group every part carries after [`forget_features`].
pub const OLD_GROUP: &str = "An old group";
