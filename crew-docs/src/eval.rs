//! Prompt evals: runs the real pipeline and prompts on small fixture repos and grades the resulting
//! map with plain checks, no model judge. Each case lives in `evals/<case>/`:
//!
//! - `case.json`: source order, the expectations, and an optional second commit;
//! - `<source>/…`: the fixture files of each source, committed as the first commit;
//! - `after/<source>/…`: files written for the second commit (with `delete` in `case.json`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use serde::Deserialize;

use crate::agents::llm::{Llm, LlmError, LlmRequest, LlmResponse};
use crate::config::{Config, Models, Source};
use crate::map::model::{DocStatus, EntryKind, State, UnitRecord};
use crate::pipeline::run::ScanOptions;
use crate::pipeline::scan;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    #[serde(default)]
    pub description: String,
    pub sources: Vec<String>,
    /// A sibling case whose source folders this case maps, when it only changes how they are mapped.
    #[serde(default)]
    pub fixtures: Option<String>,
    /// Boundary part size in characters. Set low, the lead decides this small fixture in several
    /// parts that cannot see each other, as it does for a large repo, and the join step runs.
    #[serde(default)]
    pub part_chars: Option<usize>,
    #[serde(default)]
    pub after: Option<After>,
    pub expect: Expect,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct After {
    /// source → paths to delete in the second commit.
    #[serde(default)]
    pub delete: BTreeMap<String, Vec<String>>,
}

/// Unit references are `source:path#qualified`, e.g. `api:src/tasks.ts#createTask`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    #[serde(default)]
    pub together: Vec<Vec<String>>,
    #[serde(default)]
    pub apart: Vec<[String; 2]>,
    #[serde(default)]
    pub systems: Vec<String>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub docs: Vec<DocExpect>,
    /// After the second commit: each new unit landed in the entry its old name was in.
    #[serde(default)]
    pub renamed: Vec<[String; 2]>,
    #[serde(default)]
    pub overview_names_all: bool,
    /// The most features a sensible map of this case has: more means it was cut too fine. Graded
    /// twice: the feature entries the lead drew, and the product features they are grouped into.
    /// Features that hold only systems are machinery and do not count.
    #[serde(default)]
    pub max_features: Option<usize>,
    /// The entry that owns `unit` is named with the product's own word, and not a paraphrase of it.
    #[serde(default)]
    pub named: Vec<NameExpect>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NameExpect {
    pub unit: String,
    /// The name contains this (case-insensitive).
    pub contains: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocExpect {
    /// The entry that owns this unit.
    pub unit: String,
    /// "What it does" contains at least one of these (case-insensitive).
    #[serde(default)]
    pub any_words: Vec<String>,
    /// "How it works" names each of these.
    #[serde(default)]
    pub mentions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Default, Clone)]
pub struct RunTotals {
    pub calls: u64,
    pub input: u64,
    pub output: u64,
    pub per_task: BTreeMap<&'static str, u64>,
}

/// Counts calls and tokens per task on top of any model.
pub struct Recording<'a> {
    inner: &'a dyn Llm,
    totals: Mutex<RunTotals>,
}

impl<'a> Recording<'a> {
    pub fn new(inner: &'a dyn Llm) -> Self {
        Self { inner, totals: Mutex::new(RunTotals::default()) }
    }

    pub fn totals(&self) -> RunTotals {
        self.totals.lock().expect("lock").clone()
    }
}

impl Llm for Recording<'_> {
    fn throttled(&self) -> u64 {
        self.inner.throttled()
    }

    fn call(&self, request: &LlmRequest) -> Result<LlmResponse, LlmError> {
        let result = self.inner.call(request);
        let usage = result.as_ref().map(|r| r.usage).unwrap_or_default();
        let mut totals = self.totals.lock().expect("lock");
        totals.calls += 1;
        totals.input += usage.input;
        totals.output += usage.output;
        *totals.per_task.entry(request.task.name()).or_default() += 1;
        result
    }
}

pub fn load_case(dir: &Path) -> Result<Case> {
    let path = dir.join("case.json");
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

pub fn case_dirs(root: &Path, only: Option<&str>) -> Result<Vec<PathBuf>> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
        .with_context(|| format!("reading {}", root.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("case.json").exists())
        .filter(|p| only.is_none_or(|name| p.file_name().is_some_and(|f| f == name)))
        .collect();
    dirs.sort();

    if dirs.is_empty() {
        bail!("no eval cases found in {}", root.display());
    }

    Ok(dirs)
}

/// Runs one case once in a temporary folder and grades it.
pub fn run_case(dir: &Path, llm: &dyn Llm, models: &Models) -> Result<(Vec<Check>, RunTotals)> {
    let case = load_case(dir)?;
    let work = tempfile::tempdir().context("creating a temp folder")?;
    let recording = Recording::new(llm);
    let quiet = |_: &str| {};
    let mut sources = Vec::new();
    let fixtures = fixtures_dir(dir, &case);

    for name in &case.sources {
        let repo = work.path().join(name);
        copy_tree(&fixtures.join(name), &repo)?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        commit_all(&repo, "fixture")?;
        sources.push(Source { name: name.clone(), path: repo, branch: "main".into(), include: Vec::new(), url: None });
    }

    let config = Config {
        output: work.path().join("map"),
        sources,
        exclude: Vec::new(),
        entry_points: Vec::new(),
        models: models.clone(),
        workers: 3,
        max_workers: 9,
        server: Default::default(),
    };
    scan::run(&config, &ScanOptions { llm: Some(&recording), progress: &quiet, gate: None, part_chars: case.part_chars, checker: None })?;
    let first = crate::map::store::load(&config.output)?.context("first scan saved no map")?;
    let mut last = first.clone();

    if let Some(after) = &case.after {
        for source in &config.sources {
            let overlay = dir.join("after").join(&source.name);

            if overlay.exists() {
                copy_tree(&overlay, &source.path)?;
            }

            for path in after.delete.get(&source.name).into_iter().flatten() {
                std::fs::remove_file(source.path.join(path)).with_context(|| format!("deleting {path}"))?;
            }

            commit_all(&source.path, "change")?;
        }

        scan::run(&config, &ScanOptions { llm: Some(&recording), progress: &quiet, gate: None, part_chars: case.part_chars, checker: None })?;
        last = crate::map::store::load(&config.output)?.context("second scan saved no map")?;
    }

    // The model's own overview text: the rendered file lists every entry anyway.
    let overview = last.overview.as_ref().map(|o| format!("{}\n{}", o.summary, o.how_it_connects)).unwrap_or_default();

    Ok((grade(&case.expect, &first, &last, &overview), recording.totals()))
}

/// Where a case's source folders live: its own folder, or the sibling case it borrows them from.
fn fixtures_dir(dir: &Path, case: &Case) -> PathBuf {
    match &case.fixtures {
        Some(sibling) => dir.parent().unwrap_or(dir).join(sibling),
        None => dir.to_path_buf(),
    }
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    for entry in std::fs::read_dir(from).with_context(|| format!("reading {}", from.display()))? {
        let entry = entry?;
        let target = to.join(entry.file_name());

        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::create_dir_all(to)?;
            std::fs::copy(entry.path(), &target)?;
        }
    }

    Ok(())
}

fn git(dir: &Path, args: &[&str]) -> Result<()> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=crew-docs-eval", "-c", "user.email=eval@example.com", "-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .context("running git")?;

    if !output.status.success() {
        bail!("git {args:?}: {}", String::from_utf8_lossy(&output.stderr).trim());
    }

    Ok(())
}

fn commit_all(dir: &Path, message: &str) -> Result<()> {
    git(dir, &["add", "-A"])?;
    git(dir, &["commit", "-q", "--allow-empty", "-m", message])
}

fn find<'a>(state: &'a State, reference: &str) -> Option<&'a UnitRecord> {
    let prefix = format!("{reference}~");
    state.units.values().find(|u| u.id.starts_with(&prefix))
}

fn owner(state: &State, reference: &str) -> Result<String, String> {
    match find(state, reference) {
        None => Err(format!("{reference} not found in the map")),
        Some(unit) => unit.entry.clone().ok_or_else(|| format!("{reference} belongs to no entry")),
    }
}

fn check(name: String, result: Result<String, String>) -> Check {
    match result {
        Ok(detail) => Check { name, passed: true, detail },
        Err(detail) => Check { name, passed: false, detail },
    }
}

/// Plain checks over the map: boundaries after the first scan, docs and renames after the last.
pub fn grade(expect: &Expect, first: &State, last: &State, overview: &str) -> Vec<Check> {
    let mut checks = Vec::new();

    for group in &expect.together {
        checks.push(check(format!("lead: together {}", group.join(" + ")), {
            let owners: Result<Vec<String>, String> = group.iter().map(|r| owner(first, r)).collect();
            owners.and_then(|o| {
                if o.windows(2).all(|w| w[0] == w[1]) {
                    Ok(format!("all in {}", o[0]))
                } else {
                    Err(format!("split across {}", o.join(", ")))
                }
            })
        }));
    }

    for [a, b] in &expect.apart {
        checks.push(check(format!("lead: apart {a} / {b}"), {
            owner(first, a).and_then(|x| {
                owner(first, b).and_then(|y| if x != y { Ok(format!("{x} / {y}")) } else { Err(format!("both in {x}")) })
            })
        }));
    }

    for (wanted, refs) in [(EntryKind::System, &expect.systems), (EntryKind::Feature, &expect.features)] {
        for reference in refs {
            checks.push(check(format!("lead: {reference} is a {}", format!("{wanted:?}").to_lowercase()), {
                owner(first, reference).and_then(|slug| {
                    let kind = first.entries.get(&slug).map(|e| e.kind());

                    if kind == Some(wanted) {
                        Ok(slug)
                    } else {
                        Err(format!("{slug} is a {kind:?}"))
                    }
                })
            }));
        }
    }

    checks.push(check("lead: every group placed by the lead".into(), {
        let pending: Vec<&str> = first.sources.iter().filter(|s| s.lead_pending).map(|s| s.name.as_str()).collect();

        if pending.is_empty() {
            Ok("no fallback".into())
        } else {
            Err(format!("fell back to the script for {}", pending.join(", ")))
        }
    }));

    for named in &expect.named {
        checks.push(check(format!("lead: the entry of {} is named with \"{}\"", named.unit, named.contains), {
            owner(first, &named.unit).and_then(|slug| {
                let name = &first.entries[&slug].name;

                match name.to_lowercase().contains(&named.contains.to_lowercase()) {
                    true => Ok(name.clone()),
                    false => Err(format!("named \"{name}\"")),
                }
            })
        }));
    }

    if let Some(most) = expect.max_features {
        let at_most = |features: Vec<&str>| match features.len() <= most {
            true => Ok(format!("{} features", features.len())),
            false => Err(format!("{} features: {}", features.len(), features.join(", "))),
        };

        checks.push(check(format!("lead: at most {most} features"), at_most(feature_entries(first))));
        checks.push(check(format!("grouping: at most {most} features"), at_most(product_features(first))));
    }

    checks.push(check("writer: every doc passes the name check".into(), {
        let failed: Vec<String> = last
            .entries
            .values()
            .filter(|e| e.doc != DocStatus::Written)
            .map(|e| format!("{} ({})", e.slug, e.error.clone().unwrap_or_else(|| format!("{:?}", e.doc))))
            .collect();

        if failed.is_empty() {
            Ok(format!("{} docs", last.entries.len()))
        } else {
            Err(failed.join("; "))
        }
    }));

    for doc in &expect.docs {
        checks.push(check(format!("writer: doc for {}", doc.unit), {
            owner(last, &doc.unit).and_then(|slug| {
                let entry = &last.entries[&slug];
                let what = entry.what_it_does.clone().unwrap_or_default().to_lowercase();
                let how = entry.how_it_works.clone().unwrap_or_default();

                if !doc.any_words.is_empty() && !doc.any_words.iter().any(|w| what.contains(&w.to_lowercase())) {
                    return Err(format!("\"what it does\" has none of {:?}: {what}", doc.any_words));
                }

                match doc.mentions.iter().find(|m| !how.contains(m.as_str())) {
                    Some(missing) => Err(format!("\"how it works\" never names {missing}")),
                    None => Ok(slug),
                }
            })
        }));
    }

    for [old, new] in &expect.renamed {
        checks.push(check(format!("rename: {old} → {new}"), {
            owner(first, old).and_then(|before| {
                owner(last, new).and_then(|after| {
                    if before == after {
                        Ok(after)
                    } else {
                        Err(format!("was in {before}, now in {after}"))
                    }
                })
            })
        }));
    }

    if expect.overview_names_all {
        checks.push(check("overview: names every entry".into(), {
            let missing: Vec<&str> = last
                .entries
                .values()
                .filter(|e| !overview.contains(&e.name))
                .map(|e| e.name.as_str())
                .collect();

            if missing.is_empty() {
                Ok(format!("{} entries", last.entries.len()))
            } else {
                Err(format!("missing {}", missing.join(", ")))
            }
        }));
    }

    checks
}

/// The entries the lead drew as features, by slug: what it cut the code into before any grouping.
fn feature_entries(state: &State) -> Vec<&str> {
    state.entries.values().filter(|e| e.kind() == EntryKind::Feature).map(|e| e.slug.as_str()).collect()
}

/// What a product person would count as the map's features: each feature with at least one
/// feature-kind part, by name. A feature-kind entry no feature holds counts as one of its own, so a
/// map whose grouping failed cannot pass by having none.
fn product_features(state: &State) -> Vec<&str> {
    let is_feature = |e: &&crate::map::model::Entry| e.kind() == EntryKind::Feature;
    let grouped = state.features.values().filter(|f| state.feature_members(&f.id).iter().any(is_feature)).map(|f| f.name.as_str());
    let loose = state.settled_entries().filter(is_feature).filter(|e| state.feature_of(e).is_none()).map(|e| e.slug.as_str());

    grouped.chain(loose).collect()
}

/// Pass counts per check over several runs.
#[derive(Debug, Default)]
pub struct Report {
    pub checks: BTreeMap<String, (u32, u32, String)>,
    pub totals: RunTotals,
    pub errors: Vec<String>,
}

impl Report {
    pub fn add(&mut self, checks: Vec<Check>, totals: RunTotals) {
        for c in checks {
            let row = self.checks.entry(c.name).or_insert((0, 0, String::new()));
            row.1 += 1;

            if c.passed {
                row.0 += 1;
            } else {
                row.2 = c.detail;
            }
        }

        self.totals.calls += totals.calls;
        self.totals.input += totals.input;
        self.totals.output += totals.output;

        for (task, n) in totals.per_task {
            *self.totals.per_task.entry(task).or_default() += n;
        }
    }

    pub fn passed(&self) -> bool {
        self.errors.is_empty() && self.checks.values().all(|(p, n, _)| p == n)
    }

    pub fn print(&self, case: &str) {
        println!("\n{case}");

        for (name, (passed, runs, last_failure)) in &self.checks {
            let mark = if passed == runs { "pass" } else { "FAIL" };
            println!("  {mark} {passed}/{runs}  {name}");

            if passed != runs {
                println!("         last failure: {last_failure}");
            }
        }

        for error in &self.errors {
            println!("  ERROR {error}");
        }

        let per_task: Vec<String> = self.totals.per_task.iter().map(|(t, n)| format!("{t} {n}")).collect();
        println!(
            "  {} calls ({}), {} input + {} output tokens",
            self.totals.calls,
            per_task.join(", "),
            self.totals.input,
            self.totals.output
        );
    }
}

/// Runs every case (or one) `runs` times. Returns whether everything passed.
pub fn run(root: &Path, only: Option<&str>, runs: u32, llm: &dyn Llm, models: &Models) -> Result<bool> {
    let mut all_passed = true;

    for dir in case_dirs(root, only)? {
        let name = dir.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        let mut report = Report::default();

        for _ in 0..runs.max(1) {
            match run_case(&dir, llm, models) {
                Ok((checks, totals)) => report.add(checks, totals),
                Err(e) => report.errors.push(format!("{e:#}")),
            }
        }

        report.print(&name);
        all_passed &= report.passed();
    }

    Ok(all_passed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::model::Entry;

    fn unit(id: &str, entry: Option<&str>) -> UnitRecord {
        UnitRecord { id: format!("{id}~fn"), entry: entry.map(str::to_string), ..UnitRecord::default() }
    }

    fn state(units: &[(&str, Option<&str>)], entries: &[(&str, EntryKind)]) -> State {
        let mut s = State::new();

        for (id, entry) in units {
            s.units.insert(format!("{id}~fn"), unit(id, *entry));
        }

        for (slug, kind) in entries {
            s.entries.insert(
                slug.to_string(),
                Entry {
                    slug: slug.to_string(),
                    name: slug.to_string(),
                    kind: Some(*kind),
                    doc: DocStatus::Written,
                    what_it_does: Some("Sends reminder emails.".into()),
                    how_it_works: Some("`findDue` then `send`.".into()),
                    ..Entry::default()
                },
            );
        }

        s
    }

    fn expect() -> Expect {
        Expect {
            together: vec![vec!["api:t.js#create".into(), "api:t.js#update".into()]],
            apart: vec![["api:t.js#create".into(), "api:r.js#remind".into()]],
            systems: vec!["api:m.js#send".into()],
            docs: vec![DocExpect { unit: "api:r.js#remind".into(), any_words: vec!["remind".into()], mentions: vec!["findDue".into()] }],
            overview_names_all: true,
            ..Expect::default()
        }
    }

    #[test]
    fn a_right_map_passes_every_check() {
        let s = state(
            &[("api:t.js#create", Some("tasks")), ("api:t.js#update", Some("tasks")), ("api:r.js#remind", Some("reminders")), ("api:m.js#send", Some("mail"))],
            &[("tasks", EntryKind::Feature), ("reminders", EntryKind::Feature), ("mail", EntryKind::System)],
        );

        let checks = grade(&expect(), &s, &s, "tasks reminders mail");

        assert!(checks.iter().all(|c| c.passed), "{checks:#?}");
    }

    #[test]
    fn a_wrong_grouping_fails_the_right_checks() {
        let s = state(
            &[("api:t.js#create", Some("tasks")), ("api:t.js#update", Some("other")), ("api:r.js#remind", Some("tasks")), ("api:m.js#send", Some("mail"))],
            &[("tasks", EntryKind::Feature), ("other", EntryKind::Feature), ("mail", EntryKind::Feature)],
        );

        let failed: Vec<String> = grade(&expect(), &s, &s, "tasks").into_iter().filter(|c| !c.passed).map(|c| c.name).collect();

        assert!(failed.iter().any(|n| n.starts_with("lead: together")));
        assert!(failed.iter().any(|n| n.starts_with("lead: apart")));
        assert!(failed.iter().any(|n| n.contains("is a system")));
        assert!(failed.iter().any(|n| n.starts_with("overview")));
    }

    #[test]
    fn max_features_bounds_the_leads_feature_entries_and_the_product_features_apart() {
        let mut s = state(&[], &[("slots", EntryKind::Feature), ("confirm", EntryKind::Feature), ("queue", EntryKind::Feature), ("mail", EntryKind::System), ("export", EntryKind::Feature)]);

        for (slug, feature) in [("slots", "Table booking"), ("confirm", "Table booking"), ("queue", "Waitlist"), ("mail", "Sending mail")] {
            let entry = s.entries.get_mut(slug).unwrap();
            entry.area = Some("Bookings".into());
            entry.group = Some(feature.into());
        }

        s.sync_areas();
        s.areas.get_mut("bookings").unwrap().grouped_from = Some("h".into());
        s.sync_features();

        // Two features with feature parts, and one feature entry that is in none; the mail feature is machinery.
        assert_eq!(product_features(&s), vec!["Table booking", "Waitlist", "export"]);

        let graded = |label: &str, most| {
            let expect = Expect { max_features: Some(most), ..Expect::default() };
            grade(&expect, &s, &s, "").into_iter().find(|c| c.name == format!("{label}: at most {most} features")).unwrap().passed
        };

        assert!(graded("grouping", 3));
        assert!(!graded("grouping", 2));
        // The lead drew four feature entries, however few features they were grouped into.
        assert!(graded("lead", 4));
        assert!(!graded("lead", 3));
    }

    #[test]
    fn shipped_cases_parse() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("evals");

        for dir in case_dirs(&root, None).unwrap() {
            let case = load_case(&dir).unwrap();

            for source in &case.sources {
                assert!(fixtures_dir(&dir, &case).join(source).is_dir(), "{} lacks {source}/", dir.display());
            }
        }
    }

    #[test]
    fn harness_runs_end_to_end_with_the_scripted_model() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("evals");
        let fake = crate::testing::ScriptedLlm::new();

        for dir in case_dirs(&root, None).unwrap() {
            let (checks, totals) = run_case(&dir, &fake, &Models::default()).unwrap();
            let named = |prefix: &str| checks.iter().find(|c| c.name.starts_with(prefix)).unwrap();

            assert!(totals.calls > 0);
            assert!(named("writer: every doc").passed, "{}: {checks:#?}", dir.display());
            assert!(named("lead: every group").passed, "{}: {checks:#?}", dir.display());
        }
    }
}
