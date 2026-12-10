//! A second look at drawn boundaries: files that sit in one entry and read as another's, and pairs of
//! entries that read as one. A decision model answers each question with a probability; the script
//! acts only where that is high, or where the folder the file lives in says the same.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use anyhow::Result;
use serde_json::{json, Value};

use crate::agents::checker::{CheckError, Checker, MAX_OPTIONS};
use crate::map::catchup;
use crate::map::decisions::MAX_ENTRY_LINES;
use crate::map::model::{DocStatus, Entry, EntryKind, State};
use crate::map::store;
use crate::parse::units::UnitKind;

/// A file smaller than this is not worth a question.
const MIN_FILE_LINES: u32 = 40;
/// Sure enough to move a file on the checker's word alone.
const MOVE_ALONE: f64 = 0.9;
/// Sure enough to move it when the file's folder mostly belongs to the same entry.
const MOVE_WITH_FOLDER: f64 = 0.6;
/// A folder belongs to an entry that holds this share of its lines.
const FOLDER_SHARE: f64 = 0.6;
/// With no model to ask, a file follows its folder only where the folder is plainly one entry's: that
/// entry holds this share of it. A flat folder several entries share proves nothing about one file.
const FOLDER_ALONE_SHARE: f64 = 0.85;
/// Shares of a folder with less code than this say nothing: in a folder of three small files, the one
/// that belongs to another entry is a tenth of it by accident.
const FOLDER_ALONE_LINES: u32 = 400;
/// An entry with at most this share of a folder is a visitor there, not a co-owner.
const STRAY_SHARE: f64 = 0.1;
/// Sure enough that two entries are one.
const MERGE: f64 = 0.8;
const DEFINITIONS_SHOWN: usize = 14;
const FOLDERS_SHOWN: usize = 4;

const OWNER: &str = "The page of the code map this file's code belongs on";
const SAME: &str = "Entry A and entry B are two pages of a product's code map. They describe the same capability and a reader would expect one page: their names read as the same thing, or their code is one flow cut in two.";

/// Part of a file's code, held by one entry, that reads as another entry's.
#[derive(Debug, Clone, PartialEq)]
pub struct Move {
    pub source: String,
    pub path: String,
    /// The definitions that move: what `from` held of the file when the question was asked.
    pub units: Vec<String>,
    pub lines: u32,
    pub from: String,
    pub to: String,
    pub confidence: f64,
    pub folder_agrees: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Merge {
    pub into: String,
    pub other: String,
    pub probability: f64,
}

#[derive(Debug, Default)]
pub struct Report {
    /// Every file the checker would place elsewhere, most sure first.
    pub flagged: Vec<Move>,
    /// The ones sure enough to act on.
    pub moves: Vec<Move>,
    pub merges: Vec<Merge>,
    pub questions: usize,
    /// Why the decision model stopped being asked before every question was, when it did.
    pub stopped: Option<String>,
}

/// Lines each entry holds of each source: (entry, source) → lines.
type Sizes = BTreeMap<(String, String), u32>;

fn entry_sizes(state: &State) -> Sizes {
    let mut sizes = Sizes::new();

    for unit in state.units.values() {
        if let Some(entry) = &unit.entry {
            *sizes.entry((entry.clone(), unit.source.clone())).or_default() += unit.lines;
        }
    }

    sizes
}

fn folder_of(path: &str) -> &str {
    path.rsplit_once('/').map(|(folder, _)| folder).unwrap_or("")
}

fn first_sentence(text: Option<&str>) -> String {
    let line = text.unwrap_or("").lines().next().unwrap_or("");

    line.split(". ").next().unwrap_or(line).chars().take(220).collect()
}

/// What a checker is told about an entry: its name, what it does when a doc says so, and where its
/// code lives.
fn card(state: &State, entry: &Entry) -> Value {
    let mut folders: BTreeMap<String, u32> = BTreeMap::new();
    let mut definitions: Vec<(u32, &str)> = Vec::new();

    for unit in state.units_of(&entry.slug).filter(|u| u.kind != UnitKind::File) {
        *folders.entry(format!("{}:{}", unit.source, folder_of(&unit.path))).or_default() += unit.lines;
        definitions.push((unit.lines, unit.qualified.as_str()));
    }

    let mut folders: Vec<(String, u32)> = folders.into_iter().collect();
    folders.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    definitions.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));

    json!({
        "name": entry.name,
        "what_it_does": first_sentence(entry.what_it_does.as_deref()),
        "folders": folders.iter().take(FOLDERS_SHOWN).map(|(f, _)| f).collect::<Vec<_>>(),
        "main_definitions": definitions.iter().take(DEFINITIONS_SHOWN).map(|(_, name)| name).collect::<Vec<_>>(),
    })
}

/// How many leading folders of `path` the entry's closest listed folder shares with it.
fn nearness(card: &Value, source: &str, path: &str) -> usize {
    let file_folder = folder_of(path);

    card["folders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|listed| listed.split_once(':').filter(|(repo, _)| *repo == source).map(|(_, folder)| folder))
        .map(|folder| folder.split('/').zip(file_folder.split('/')).take_while(|(a, b)| a == b && !a.is_empty()).count())
        .max()
        .unwrap_or(0)
}

fn describe(card: &Value) -> String {
    let folders: Vec<&str> = card["folders"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();

    format!("{}. {} Code in: {}", card["name"].as_str().unwrap_or(""), card["what_it_does"].as_str().unwrap_or(""), folders.join(", "))
}

/// Lines each entry holds in each folder, per (source, folder).
fn folder_lines(state: &State) -> BTreeMap<(String, String), BTreeMap<String, u32>> {
    let mut lines: BTreeMap<(String, String), BTreeMap<String, u32>> = BTreeMap::new();

    for unit in state.units.values() {
        if let Some(entry) = &unit.entry {
            *lines.entry((unit.source.clone(), folder_of(&unit.path).to_string())).or_default().entry(entry.clone()).or_default() += unit.lines;
        }
    }

    lines
}

/// The entry that holds most of a folder's lines, when one does.
fn folder_owner(by_entry: &BTreeMap<String, u32>) -> Option<&str> {
    let total: u32 = by_entry.values().sum();
    let (owner, most) = by_entry.iter().max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))?;

    (f64::from(*most) >= f64::from(total) * FOLDER_SHARE).then_some(owner.as_str())
}

/// Files that sit in a folder one entry mostly owns, held by an entry that has next to nothing else
/// there: code pulled in by whoever calls it. Needs no model.
fn folder_strays(state: &State, scope: Option<&BTreeSet<String>>) -> Vec<Move> {
    let folders = folder_lines(state);
    let in_scope = |slug: &str| scope.is_none_or(|scope| scope.contains(slug)) && state.entries.get(slug).is_some_and(|e| !e.provisional);
    held_files(state)
        .into_iter()
        .filter_map(|((from, source, path), Held { lines, units, .. })| {
            let by_entry = folders.get(&(source.to_string(), folder_of(path).to_string()))?;
            let owner = folder_owner(by_entry).filter(|owner| *owner != from && in_scope(owner) && in_scope(from))?;
            let total = f64::from(by_entry.values().sum::<u32>().max(1));
            let share = |slug: &str| f64::from(by_entry.get(slug).copied().unwrap_or(0)) / total;

            let plain = total >= f64::from(FOLDER_ALONE_LINES) && share(owner) >= FOLDER_ALONE_SHARE && share(from) <= STRAY_SHARE;

            plain.then(|| Move {
                source: source.to_string(),
                path: path.to_string(),
                units,
                lines,
                from: from.to_string(),
                to: owner.to_string(),
                confidence: 0.0,
                folder_agrees: true,
            })
        })
        .collect()
}

/// One question: where the code `from` holds in this file belongs.
struct FileQuestion {
    source: String,
    path: String,
    units: Vec<String>,
    lines: u32,
    from: String,
    state: Value,
    options: BTreeMap<String, String>,
}

/// What one entry holds of one file.
#[derive(Default)]
struct Held<'a> {
    lines: u32,
    units: Vec<String>,
    /// Its definitions with their sizes, for naming the largest.
    names: Vec<(u32, &'a str)>,
}

/// (entry, source, path) → what that entry holds of the file.
fn held_files(state: &State) -> BTreeMap<(&str, &str, &str), Held<'_>> {
    let mut held: BTreeMap<(&str, &str, &str), Held> = BTreeMap::new();

    for unit in state.units.values().filter(|u| u.kind != UnitKind::File) {
        if let Some(entry) = unit.entry.as_deref() {
            let part = held.entry((entry, unit.source.as_str(), unit.path.as_str())).or_default();
            part.lines += unit.lines;
            part.units.push(unit.id.clone());
            part.names.push((unit.lines, unit.qualified.as_str()));
        }
    }

    held
}

/// One question per file held by an entry in scope. Every settled entry of the repo is offered, so a
/// file that belongs to an entry outside the scope is not forced onto one inside it.
fn file_questions(state: &State, scope: Option<&BTreeSet<String>>) -> Vec<FileQuestion> {
    let settled: Vec<&Entry> = state.settled_entries().collect();
    let cards: BTreeMap<&str, Value> = settled.iter().map(|e| (e.slug.as_str(), card(state, e))).collect();
    let asked = |slug: &str| cards.contains_key(slug) && scope.is_none_or(|scope| scope.contains(slug));

    held_files(state)
        .into_iter()
        .filter(|((from, _, _), part)| asked(from) && part.lines >= MIN_FILE_LINES)
        .filter_map(|((from, source, path), Held { lines, units, mut names })| {
            // The entries this file could belong to: those with code in the same repo. When there are
            // more than one question can offer, the entry holding the file and those whose code sits
            // nearest to it are the ones offered.
            let mut in_repo: Vec<&Entry> = settled.iter().copied().filter(|e| e.sources.iter().any(|s| s == source)).collect();

            if in_repo.len() > MAX_OPTIONS {
                in_repo.sort_by_cached_key(|e| (e.slug != from, std::cmp::Reverse(nearness(&cards[e.slug.as_str()], source, path)), e.slug.as_str()));
                in_repo.truncate(MAX_OPTIONS);
            }

            let options: BTreeMap<String, String> = in_repo.iter().map(|e| (e.slug.clone(), describe(&cards[e.slug.as_str()]))).collect();
            names.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));

            (options.len() > 1 && options.contains_key(from)).then(|| FileQuestion {
                source: source.to_string(),
                path: path.to_string(),
                units,
                lines,
                from: from.to_string(),
                state: json!({ "repo": source, "file": path, "definitions": names.iter().take(DEFINITIONS_SHOWN + 1).map(|(_, n)| n).collect::<Vec<_>>() }),
                options,
            })
        })
        .collect()
}

/// Which flags are sure enough to act on, most sure first.
fn sure(flagged: &[Move]) -> Vec<Move> {
    flagged.iter().filter(|f| f.confidence >= MOVE_ALONE || (f.confidence >= MOVE_WITH_FOLDER && f.folder_agrees)).cloned().collect()
}

/// The moves, in order, that stay inside `scope`, move a file once, never grow an entry past what one
/// doc can describe, and never take most of an entry away file by file. `sizes` ends as the map would
/// be with them applied.
fn within_limits(sizes: &mut Sizes, wanted: &[Move], scope: Option<&BTreeSet<String>>) -> Vec<Move> {
    let start = sizes.clone();
    let mut moved: BTreeSet<(&str, &str)> = BTreeSet::new();
    let mut applied = Vec::new();

    for flag in wanted {
        let from = (flag.from.clone(), flag.source.clone());
        let to = (flag.to.clone(), flag.source.clone());
        let grown = sizes.get(&to).copied().unwrap_or(0) + flag.lines;
        let left = sizes.get(&from).copied().unwrap_or(0).saturating_sub(flag.lines);
        let keeps_half = left * 2 >= start.get(&from).copied().unwrap_or(0);
        let in_scope = scope.is_none_or(|scope| scope.contains(&flag.to));

        if in_scope && grown <= MAX_ENTRY_LINES && keeps_half && moved.insert((flag.source.as_str(), flag.path.as_str())) {
            sizes.insert(to, grown);
            sizes.insert(from, left);
            applied.push(flag.clone());
        }
    }

    applied
}

/// Asks a checker, and stops asking once it is clear the answers will not come: the key was refused,
/// or one call after another fails. What was answered before that still counts.
struct Asker<'a> {
    checker: &'a dyn Checker,
    stopped: AtomicBool,
    failures: AtomicUsize,
    reason: Mutex<Option<String>>,
}

/// Failures in a row after which the service is taken to be down.
const GIVE_UP_AFTER: usize = 10;

impl<'a> Asker<'a> {
    fn new(checker: &'a dyn Checker) -> Self {
        Self { checker, stopped: AtomicBool::new(false), failures: AtomicUsize::new(0), reason: Mutex::new(None) }
    }

    fn ask<R>(&self, question: impl FnOnce(&dyn Checker) -> Result<R, CheckError>) -> Option<R> {
        if self.stopped.load(Ordering::Relaxed) {
            return None;
        }

        match question(self.checker) {
            Ok(answer) => {
                self.failures.store(0, Ordering::Relaxed);
                Some(answer)
            }
            Err(error) => {
                let failures = self.failures.fetch_add(1, Ordering::Relaxed) + 1;
                tracing::warn!(error = %error, failures, "second look: question failed");

                if matches!(error, CheckError::Denied(_)) || failures >= GIVE_UP_AFTER {
                    self.stopped.store(true, Ordering::Relaxed);
                    self.reason.lock().expect("lock").get_or_insert(error.to_string());
                }

                None
            }
        }
    }

    fn stopped(&self) -> Option<String> {
        self.reason.lock().expect("lock").clone()
    }
}

/// What a second look would change, among the entries in `scope` (all of them when `None`). With a
/// checker it asks about every file and every pair of nearby entries; without one it goes by folders
/// alone. Changes nothing.
pub fn look(state: &State, checker: Option<&dyn Checker>, scope: Option<&BTreeSet<String>>, workers: usize) -> Report {
    let mut sizes = entry_sizes(state);
    let Some(checker) = checker else {
        let flagged = folder_strays(state, scope);

        return Report { moves: within_limits(&mut sizes, &flagged, scope), flagged, ..Report::default() };
    };
    let asker = Asker::new(checker);
    let folders = folder_lines(state);
    let questions = file_questions(state, scope);
    let answers = side_by_side(&questions, workers, |q| asker.ask(|c| c.choose(&q.state, OWNER, &q.options)));
    let mut flagged: Vec<Move> = questions
        .iter()
        .zip(answers)
        .filter_map(|(q, answer)| {
            let choice = answer.filter(|choice| choice.option != q.from)?;

            Some(Move {
                folder_agrees: folders.get(&(q.source.clone(), folder_of(&q.path).to_string())).and_then(folder_owner) == Some(choice.option.as_str()),
                source: q.source.clone(),
                path: q.path.clone(),
                units: q.units.clone(),
                lines: q.lines,
                from: q.from.clone(),
                to: choice.option,
                confidence: choice.confidence,
            })
        })
        .collect();
    flagged.sort_by(|a, b| b.confidence.total_cmp(&a.confidence).then(a.path.cmp(&b.path)).then(a.from.cmp(&b.from)));
    let moves = within_limits(&mut sizes, &sure(&flagged), scope);

    let pairs = entry_pairs(state, scope);
    let cards: BTreeMap<&str, Value> = state.settled_entries().map(|e| (e.slug.as_str(), card(state, e))).collect();
    let scores = side_by_side(&pairs, workers, |(a, b)| {
        asker.ask(|c| c.probability(&json!({ "entry_a": cards[a.as_str()], "entry_b": cards[b.as_str()] }), SAME))
    });
    let scored: Vec<(String, String, f64)> = pairs.iter().zip(scores).filter_map(|((a, b), p)| Some((a.clone(), b.clone(), p?))).collect();

    // Sized as the map will be once the moves are made: a file moved into an entry counts against
    // what that entry may still take in.
    Report { merges: merges_to_apply(&sizes, &scored), moves, questions: questions.len() + pairs.len(), stopped: asker.stopped(), flagged }
}

/// Pairs worth asking about: same kind, code in a shared repo, and a folder in common.
fn entry_pairs(state: &State, scope: Option<&BTreeSet<String>>) -> Vec<(String, String)> {
    let mut folders: BTreeMap<&str, BTreeSet<(&str, &str)>> = BTreeMap::new();

    for unit in state.units.values() {
        if let Some(entry) = unit.entry.as_deref() {
            let folder = folder_of(&unit.path);
            folders.entry(entry).or_default().insert((unit.source.as_str(), folder.rsplit_once('/').map(|(parent, _)| parent).unwrap_or(folder)));
        }
    }

    let settled: Vec<&Entry> = state.settled_entries().filter(|e| scope.is_none_or(|scope| scope.contains(&e.slug))).collect();
    let mut pairs = Vec::new();

    for (i, a) in settled.iter().enumerate() {
        for b in &settled[i + 1..] {
            let near = folders.get(a.slug.as_str()).zip(folders.get(b.slug.as_str())).is_some_and(|(x, y)| !x.is_disjoint(y));

            if a.kind() == b.kind() && near {
                pairs.push((a.slug.clone(), b.slug.clone()));
            }
        }
    }

    pairs
}

/// Pairs sure enough to merge, most sure first: each entry in one merge, and never past the size one
/// doc can describe. The larger entry stays.
fn merges_to_apply(sizes: &Sizes, scored: &[(String, String, f64)]) -> Vec<Merge> {
    let of = |slug: &str, source: &str| sizes.get(&(slug.to_string(), source.to_string())).copied().unwrap_or(0);
    let total = |slug: &str| -> u32 { sizes.iter().filter(|((e, _), _)| e == slug).map(|(_, n)| n).sum() };
    let fits = |a: &str, b: &str| {
        let sources: BTreeSet<&str> = sizes.keys().filter(|(e, _)| e == a || e == b).map(|(_, s)| s.as_str()).collect();

        sources.into_iter().all(|s| of(a, s) + of(b, s) <= MAX_ENTRY_LINES)
    };
    let mut ranked: Vec<&(String, String, f64)> = scored.iter().filter(|(_, _, p)| *p >= MERGE).collect();
    ranked.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)).then(a.1.cmp(&b.1)));
    let mut taken: BTreeSet<&str> = BTreeSet::new();
    let mut merges = Vec::new();

    for (a, b, probability) in ranked {
        if taken.contains(a.as_str()) || taken.contains(b.as_str()) || !fits(a, b) {
            continue;
        }

        taken.extend([a.as_str(), b.as_str()]);
        let (into, other) = if total(a) >= total(b) { (a, b) } else { (b, a) };
        merges.push(Merge { into: into.clone(), other: other.clone(), probability: *probability });
    }

    merges
}

/// Runs `ask` over `items`, `workers` at a time, keeping their order.
fn side_by_side<T: Sync, R: Send>(items: &[T], workers: usize, ask: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let chunk = items.len().div_ceil(workers.max(1)).max(1);

    std::thread::scope(|scope| {
        let handles: Vec<_> = items.chunks(chunk).map(|part| scope.spawn(|| part.iter().map(&ask).collect::<Vec<R>>())).collect();

        handles.into_iter().flat_map(|h| h.join().expect("second look worker panicked")).collect()
    })
}

/// Applies a report to a map on disk: moves and merges in `state`, and the pages of entries that are
/// gone (merged away, or left with no code) removed from `output`. Saving `state` is the caller's.
pub fn apply_to_map(state: &mut State, report: &Report, output: &Path) -> Result<()> {
    let merged_away = apply(state, report);

    for (slug, kind) in merged_away.into_iter().chain(catchup::remove_empty_entries(state)) {
        store::delete_doc(output, kind, &slug)?;
    }

    Ok(())
}

/// Applies a report's moves and merges. Every entry that gains or loses code has its doc written
/// again on the next scan. Returns the entries merged away.
fn apply(state: &mut State, report: &Report) -> Vec<(String, EntryKind)> {
    let mut touched: BTreeSet<String> = BTreeSet::new();
    let mut removed = Vec::new();

    for m in &report.moves {
        // Only what `from` still holds: an earlier move or merge may have taken it already.
        for id in &m.units {
            if let Some(unit) = state.units.get_mut(id).filter(|u| u.entry.as_deref() == Some(m.from.as_str())) {
                unit.entry = Some(m.to.clone());
                unit.written_fingerprint = None;
            }
        }

        touched.extend([m.from.clone(), m.to.clone()]);
    }

    for merge in &report.merges {
        if !state.entries.contains_key(&merge.into) {
            continue;
        }

        let Some(gone) = state.entries.remove(&merge.other) else { continue };
        removed.push((gone.slug.clone(), gone.kind()));

        for unit in state.units.values_mut().filter(|u| u.entry.as_deref() == Some(merge.other.as_str())) {
            unit.entry = Some(merge.into.clone());
            unit.written_fingerprint = None;
        }

        for link in state.links.iter_mut() {
            for end in [&mut link.from, &mut link.to] {
                if *end == merge.other {
                    *end = merge.into.clone();
                }
            }
        }

        touched.insert(merge.into.clone());
    }

    state.links.retain(|link| link.from != link.to);

    for slug in &touched {
        let sources: BTreeSet<String> = state.units_of(slug).map(|u| u.source.clone()).collect();

        if let Some(entry) = state.entries.get_mut(slug) {
            entry.doc = DocStatus::Pending;
            entry.sources.retain(|s| sources.contains(s));
            entry.sources.extend(sources.into_iter().filter(|s| !entry.sources.contains(s)).collect::<Vec<_>>());
        }
    }

    if !touched.is_empty() {
        state.overview_stale = true;
    }

    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::checker::Choice;
    use crate::map::model::{Link, UnitRecord};

    /// Answers from the file's name: a file with "billing" in its path belongs to the billing entry.
    /// Fails the questions about files whose path holds `broken`.
    struct ByName {
        confidence: f64,
        same: f64,
        broken: Option<CheckError>,
    }

    fn by_name(confidence: f64, same: f64) -> ByName {
        ByName { confidence, same, broken: None }
    }

    impl Checker for ByName {
        fn probability(&self, _: &Value, _: &str) -> Result<f64, CheckError> {
            Ok(self.same)
        }

        fn choose(&self, state: &Value, _: &str, options: &BTreeMap<String, String>) -> Result<Choice, CheckError> {
            let file = state["file"].as_str().unwrap_or("");

            if let Some(error) = self.broken.clone().filter(|_| file.contains("broken")) {
                return Err(error);
            }

            let option = options.keys().find(|slug| file.contains(slug.as_str())).or(options.keys().next()).expect("an option").clone();

            Ok(Choice { option, confidence: self.confidence })
        }
    }

    fn unit(path: &str, name: &str, entry: &str, lines: u32) -> UnitRecord {
        UnitRecord {
            id: format!("api:{path}#{name}~fn"),
            source: "api".into(),
            path: path.into(),
            name: name.into(),
            qualified: name.into(),
            kind: UnitKind::Function,
            lines,
            entry: Some(entry.into()),
            written_fingerprint: Some("w".into()),
            ..UnitRecord::default()
        }
    }

    fn add(state: &mut State, units: Vec<UnitRecord>) {
        for u in units {
            state.units.insert(u.id.clone(), u);
        }
    }

    fn entry(state: &mut State, slug: &str) {
        state.entries.insert(
            slug.into(),
            Entry { slug: slug.into(), name: slug.into(), kind: Some(EntryKind::Feature), sources: vec!["api".into()], doc: DocStatus::Written, ..Entry::default() },
        );
    }

    const REFUND: &str = "api:src/billing/refund.ts#refund~fn";

    /// Orders and billing, with one billing file that the orders entry holds: 60 of that folder's
    /// 660 lines.
    fn state() -> State {
        let mut state = State::new();
        entry(&mut state, "orders");
        entry(&mut state, "billing");
        add(
            &mut state,
            vec![
                unit("src/orders/place.ts", "placeOrder", "orders", 300),
                unit("src/orders/cancel.ts", "cancelOrder", "orders", 200),
                unit("src/billing/invoice.ts", "createInvoice", "billing", 600),
                unit("src/billing/refund.ts", "refund", "orders", 60),
            ],
        );
        state
    }

    #[test]
    fn a_repo_with_more_entries_than_one_question_holds_offers_the_nearest() {
        let mut state = state();

        // Enough entries that sort before "billing" and "orders" to push both out of an alphabetical cut.
        for n in 0..MAX_OPTIONS + 10 {
            let slug = format!("aa-{n:03}");
            entry(&mut state, &slug);
            add(&mut state, vec![unit(&format!("src/other/{slug}/main.ts"), &format!("run{n}"), &slug, 50)]);
        }

        let questions = file_questions(&state, None);
        let refund = questions.iter().find(|q| q.path == "src/billing/refund.ts").expect("the file held by a late entry is still asked about");

        assert_eq!(refund.options.len(), MAX_OPTIONS);
        assert!(refund.options.contains_key("orders"), "the entry holding the file");
        assert!(refund.options.contains_key("billing"), "the entry whose folder the file sits in");
    }

    fn flag(confidence: f64, folder_agrees: bool) -> Move {
        Move { source: "api".into(), path: "src/billing/refund.ts".into(), units: vec![REFUND.into()], lines: 60, from: "orders".into(), to: "billing".into(), confidence, folder_agrees }
    }

    fn limited(state: &State, wanted: &[Move]) -> Vec<Move> {
        within_limits(&mut entry_sizes(state), wanted, None)
    }

    #[test]
    fn a_file_moves_on_a_sure_answer_or_a_fair_one_its_folder_backs() {
        let sure_count = |confidence, folder| sure(&[flag(confidence, folder)]).len();

        assert_eq!(sure_count(0.95, false), 1);
        assert_eq!(sure_count(0.7, true), 1);
        assert_eq!(sure_count(0.7, false), 0);
        assert_eq!(sure_count(0.5, true), 0);
    }

    #[test]
    fn a_move_never_overfills_an_entry_empties_one_leaves_the_scope_or_moves_a_file_twice() {
        let mut state = state();
        assert_eq!(limited(&state, &[flag(0.99, true)]).len(), 1);

        // The same file asked about twice, with answers that point both ways: the first one stands.
        let back = Move { from: "billing".into(), to: "orders".into(), ..flag(0.99, true) };
        assert_eq!(limited(&state, &[flag(0.99, true), back]), vec![flag(0.99, true)]);

        // A target outside the scope has a written doc, which this step never changes.
        let scope: BTreeSet<String> = ["orders".to_string()].into();
        assert!(within_limits(&mut entry_sizes(&state), &[flag(0.99, true)], Some(&scope)).is_empty());

        // Taking most of an entry away file by file is a different decision from moving a stray file.
        let most = Move { path: "src/orders/place.ts".into(), lines: 300, ..flag(0.99, true) };
        let rest = Move { path: "src/orders/cancel.ts".into(), lines: 200, ..flag(0.99, true) };
        assert_eq!(limited(&state, &[most, rest]).len(), 1);

        add(&mut state, vec![unit("src/billing/ledger.ts", "ledger", "billing", MAX_ENTRY_LINES - 620)]);
        assert!(limited(&state, &[flag(0.99, true)]).is_empty(), "billing would pass the size one doc can describe");
    }

    #[test]
    fn only_sure_pairs_that_fit_one_doc_merge_and_each_entry_merges_once() {
        let mut state = state();
        entry(&mut state, "refunds");
        add(&mut state, vec![unit("src/refunds/r.ts", "r", "refunds", 50)]);
        let scored = vec![
            ("billing".to_string(), "refunds".to_string(), 0.9),
            ("orders".to_string(), "refunds".to_string(), 0.85),
            ("billing".to_string(), "orders".to_string(), 0.5),
        ];

        // The larger entry stays; refunds is spoken for, so its second match is left alone.
        assert_eq!(merges_to_apply(&entry_sizes(&state), &scored), vec![Merge { into: "billing".into(), other: "refunds".into(), probability: 0.9 }]);

        // Sized as the map will be after the moves: a file moved into billing counts against it.
        let mut sizes = entry_sizes(&state);
        sizes.insert(("billing".into(), "api".into()), MAX_ENTRY_LINES - 10);
        assert_eq!(merges_to_apply(&sizes, &scored)[0].into, "orders");
    }

    #[test]
    fn a_look_changes_nothing_and_applying_it_moves_the_file_and_asks_for_new_docs() {
        let mut state = state();
        let report = look(&state, Some(&by_name(0.95, 0.1)), None, 2);

        assert_eq!(report.moves, vec![flag(0.95, true)]);
        assert!(report.merges.is_empty() && report.stopped.is_none());
        assert_eq!(state.units[REFUND].entry.as_deref(), Some("orders"));

        assert!(apply(&mut state, &report).is_empty());

        assert_eq!(state.units[REFUND].entry.as_deref(), Some("billing"));
        assert_eq!(state.units[REFUND].written_fingerprint, None);
        assert!(state.entries.values().all(|e| e.doc == DocStatus::Pending));
        assert!(state.overview_stale);
    }

    #[test]
    fn without_a_checker_a_stray_file_follows_its_folder_and_a_shared_folder_is_left_alone() {
        let state = state();
        let report = look(&state, None, None, 1);

        assert_eq!(report.moves.len(), 1);
        assert_eq!((report.moves[0].path.as_str(), report.moves[0].to.as_str()), ("src/billing/refund.ts", "billing"));
        assert_eq!(report.questions, 0);

        // At 300 of 900 lines orders co-owns the folder, and nothing moves.
        let mut shared = self::state();
        shared.units.get_mut(REFUND).unwrap().lines = 300;
        assert!(look(&shared, None, None, 1).moves.is_empty());

        // An entry outside the scope is from an earlier run: neither end of a move.
        let scope: BTreeSet<String> = ["orders".to_string()].into();
        assert!(look(&state, None, Some(&scope), 1).moves.is_empty());
        assert!(look(&state, Some(&by_name(0.99, 0.0)), Some(&scope), 1).moves.is_empty());
    }

    #[test]
    fn questions_that_fail_are_skipped_and_a_refused_key_stops_the_asking() {
        let mut state = state();
        add(&mut state, vec![unit("src/billing/broken.ts", "broken", "orders", 45)]);

        let flaky = ByName { broken: Some(CheckError::Failed("timeout".into())), ..by_name(0.95, 0.0) };
        let report = look(&state, Some(&flaky), None, 1);
        assert_eq!(report.moves, vec![flag(0.95, true)], "the question that failed is skipped, the rest apply");
        assert!(report.stopped.is_none());

        // `broken.ts` sorts before `refund.ts`: once the key is refused nothing further is asked.
        let refused = ByName { broken: Some(CheckError::Denied(401)), ..by_name(0.95, 0.9) };
        let report = look(&state, Some(&refused), None, 1);
        assert!(report.moves.is_empty() && report.merges.is_empty());
        assert!(report.stopped.unwrap().contains("refused the key"));
    }

    #[test]
    fn a_small_folder_proves_nothing_about_one_of_its_files() {
        let mut state = State::new();
        entry(&mut state, "orders");
        entry(&mut state, "kitchen");
        // Three small files of an API layer: orders' two outweigh kitchen's one nine to one.
        add(
            &mut state,
            vec![
                unit("web/api/orders.ts", "placeOrder", "orders", 60),
                unit("web/api/endpoints.ts", "paths", "orders", 30),
                unit("web/api/kitchen.ts", "bumpTicket", "kitchen", 9),
                unit("web/pages/Kitchen.tsx", "KitchenPage", "kitchen", 300),
            ],
        );

        assert!(look(&state, None, None, 1).moves.is_empty());
    }

    #[test]
    fn a_folder_one_entry_does_not_plainly_own_moves_nothing_without_a_checker() {
        let mut state = State::new();

        for slug in ["orders", "billing", "refunds"] {
            entry(&mut state, slug);
        }

        // Billing holds 80% of the folder, refunds 15%, orders 5%: mostly billing's, not plainly.
        add(
            &mut state,
            vec![
                unit("src/pay/invoice.ts", "createInvoice", "billing", 800),
                unit("src/pay/refund.ts", "refund", "refunds", 150),
                unit("src/pay/receipt.ts", "receipt", "orders", 50),
                unit("src/orders/place.ts", "placeOrder", "orders", 400),
            ],
        );

        assert!(look(&state, None, None, 1).moves.is_empty());
    }

    #[test]
    fn after_ten_failures_in_a_row_the_checker_is_no_longer_asked() {
        struct Down(AtomicUsize);

        impl Checker for Down {
            fn probability(&self, _: &Value, _: &str) -> Result<f64, CheckError> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Err(CheckError::Failed("timeout".into()))
            }

            fn choose(&self, _: &Value, _: &str, _: &BTreeMap<String, String>) -> Result<Choice, CheckError> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Err(CheckError::Failed("timeout".into()))
            }
        }

        let mut state = state();
        add(&mut state, (0..30).map(|n| unit(&format!("src/orders/f{n}.ts"), &format!("f{n}"), "orders", 40)).collect());
        let down = Down(AtomicUsize::new(0));
        let report = look(&state, Some(&down), None, 1);

        assert_eq!(down.0.load(Ordering::Relaxed), GIVE_UP_AFTER);
        assert!(report.stopped.unwrap().contains("timeout"));
        assert!(report.moves.is_empty() && report.merges.is_empty());
    }

    #[test]
    fn a_merge_is_sized_with_the_files_that_just_moved_in() {
        let mut state = state();
        entry(&mut state, "refunds");
        // Billing stands 90 lines under the limit and refunds holds 50: they fit one doc, until the
        // 60-line file moves into billing.
        add(
            &mut state,
            vec![unit("src/billing/ledger.ts", "ledger", "billing", MAX_ENTRY_LINES - 600 - 90), unit("src/refunds/policy.ts", "policy", "refunds", 50)],
        );
        let pair = [("billing".to_string(), "refunds".to_string(), 0.9)];
        assert_eq!(merges_to_apply(&entry_sizes(&state), &pair).len(), 1);

        let report = look(&state, Some(&by_name(0.95, 0.9)), None, 1);

        assert_eq!(report.moves, vec![flag(0.95, true)]);
        assert_eq!(report.merges, vec![Merge { into: "orders".into(), other: "refunds".into(), probability: 0.9 }], "billing is full once the file is in");
    }

    #[test]
    fn applying_rebuilds_an_entrys_repos_and_removes_the_page_of_an_entry_that_is_gone() {
        let output = tempfile::tempdir().unwrap();
        let mut state = state();
        let mut web = unit("src/billing/RefundButton.tsx", "RefundButton", "orders", 50);
        web.source = "web".into();
        web.id = "web:src/billing/RefundButton.tsx#RefundButton~fn".into();
        state.entries.get_mut("orders").unwrap().sources.push("web".into());
        add(&mut state, vec![web]);
        let moved = Move { source: "web".into(), path: "src/billing/RefundButton.tsx".into(), units: vec!["web:src/billing/RefundButton.tsx#RefundButton~fn".into()], lines: 50, ..flag(0.99, true) };

        apply_to_map(&mut state, &Report { moves: vec![moved], ..Report::default() }, output.path()).unwrap();

        assert_eq!(state.entries["orders"].sources, vec!["api"]);
        assert_eq!(state.entries["billing"].sources, vec!["api", "web"]);

        let page = output.path().join("features/orders.md");
        std::fs::create_dir_all(page.parent().unwrap()).unwrap();
        std::fs::write(&page, "# orders").unwrap();
        let merge = Merge { into: "billing".into(), other: "orders".into(), probability: 0.9 };

        apply_to_map(&mut state, &Report { merges: vec![merge], ..Report::default() }, output.path()).unwrap();

        assert!(!page.exists());
        assert!(!state.entries.contains_key("orders"));
    }

    #[test]
    fn two_entries_the_checker_is_sure_are_one_become_one_and_the_other_is_reported_gone() {
        let mut state = state();
        state.links.push(Link { from: "orders".into(), to: "billing".into(), reason: "same route /pay".into() });
        state.entries.get_mut("billing").unwrap().looked = true;
        let report = look(&state, Some(&by_name(0.1, 0.9)), None, 1);

        assert_eq!(report.merges, vec![Merge { into: "billing".into(), other: "orders".into(), probability: 0.9 }]);
        assert_eq!(apply(&mut state, &report), vec![("orders".to_string(), EntryKind::Feature)]);

        assert_eq!(state.entries.keys().collect::<Vec<_>>(), vec!["billing"]);
        assert!(state.entries["billing"].looked, "the entry that stays keeps what it knew of itself");
        assert!(state.units.values().all(|u| u.entry.as_deref() == Some("billing")));
        assert!(state.links.is_empty(), "a link from an entry to itself says nothing");
    }
}
