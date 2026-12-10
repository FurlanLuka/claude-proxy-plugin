use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::graph::entry_points::EntryPoint;
use crate::graph::reach::{Corpus, Graph};
use crate::map::model::{DocStatus, EntryKind, State, UnitRecord, UnitState, DOC_FORMAT};
use crate::parse::units::UnitKind;

/// A rewrite this small, with no new code in the entry, goes to the small model with the old doc.
pub const SMALL_CHANGE_SHARE: f64 = 0.2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoneUnit {
    pub id: String,
    pub entry: Option<String>,
    pub source: String,
    pub path: String,
    pub qualified: String,
    pub written_fingerprint: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub new_units: Vec<String>,
    pub gone: Vec<GoneUnit>,
}

/// Moves claims of renamed files to their new path, so a `git mv` keeps every unit's owner and its
/// written fingerprint.
pub fn apply_renames(state: &mut State, source: &str, renames: &HashMap<String, String>) {
    if renames.is_empty() {
        return;
    }

    let moved: Vec<String> = state
        .units
        .values()
        .filter(|u| u.source == source && renames.contains_key(&u.path))
        .map(|u| u.id.clone())
        .collect();

    // Every moved record leaves before any arrives: when one commit renames a to b and b to c, a's
    // record must not land on b's while b's is still there.
    let records: Vec<UnitRecord> = moved.iter().filter_map(|id| state.units.remove(id)).collect();

    for mut record in records {
        let new_path = renames[&record.path].clone();
        let rest = record.id.split_once('#').map(|(_, r)| r).unwrap_or("").to_string();
        record.id = format!("{source}:{new_path}#{rest}");
        record.path = new_path;
        state.units.insert(record.id.clone(), record);
    }
}

/// Brings `state.units` in line with a fresh parse: updates known units (keeping their claim and the
/// fingerprint their doc was written for), adds new ones unclaimed, removes what is gone. Entries that
/// lost code are marked for a rewrite.
pub fn sync_units(state: &mut State, corpus: &Corpus) -> SyncReport {
    let mut report = SyncReport::default();
    let mut present = HashSet::new();

    for i in 0..corpus.len() {
        let unit = corpus.unit(i);

        if unit.is_test {
            continue;
        }

        present.insert(unit.id.clone());
        let file_level = corpus.file_of(i).file_level;

        match state.units.get_mut(&unit.id) {
            Some(record) => {
                record.name = unit.name.clone();
                record.qualified = unit.qualified.clone();
                record.kind = unit.kind;
                record.start_line = unit.start_line;
                record.end_line = unit.end_line;
                record.lines = unit.own_lines;
                record.fingerprint = unit.fingerprint.clone();
                record.deprecated = unit.deprecated;
                record.file_level = file_level;
            }
            None => {
                report.new_units.push(unit.id.clone());
                state.units.insert(
                    unit.id.clone(),
                    UnitRecord {
                        id: unit.id.clone(),
                        source: unit.source.clone(),
                        path: unit.path.clone(),
                        name: unit.name.clone(),
                        qualified: unit.qualified.clone(),
                        kind: unit.kind,
                        start_line: unit.start_line,
                        end_line: unit.end_line,
                        lines: unit.own_lines,
                        fingerprint: unit.fingerprint.clone(),
                        written_fingerprint: None,
                        entry: None,
                        state: UnitState::Grey,
                        leftover: None,
                        deprecated: unit.deprecated,
                        file_level,
                    },
                );
            }
        }
    }

    let gone_ids: Vec<String> = state
        .units
        .keys()
        .filter(|id| !present.contains(*id))
        .cloned()
        .collect();

    for id in gone_ids {
        let record = state.units.remove(&id).expect("listed above");

        if let Some(entry) = record.entry.as_ref().and_then(|slug| state.entries.get_mut(slug)) {
            entry.doc = DocStatus::Pending;
        }

        report.gone.push(GoneUnit {
            id,
            entry: record.entry,
            source: record.source,
            path: record.path,
            qualified: record.qualified,
            written_fingerprint: record.written_fingerprint,
        });
    }

    report.new_units.sort();
    report
}

/// One entry that lost units while new, unowned units appeared in the same files: maybe renames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameCase {
    pub entry: String,
    pub gone: Vec<GoneUnit>,
    pub new_units: Vec<String>,
}

pub fn rename_cases(state: &State, report: &SyncReport) -> Vec<RenameCase> {
    let mut by_entry: BTreeMap<String, Vec<GoneUnit>> = BTreeMap::new();

    for gone in &report.gone {
        if let Some(entry) = &gone.entry {
            if state.entries.contains_key(entry) {
                by_entry.entry(entry.clone()).or_default().push(gone.clone());
            }
        }
    }

    by_entry
        .into_iter()
        .filter_map(|(entry, gone)| {
            let files: BTreeSet<(&str, &str)> =
                gone.iter().map(|g| (g.source.as_str(), g.path.as_str())).collect();
            let new_units: Vec<String> = report
                .new_units
                .iter()
                .filter(|id| {
                    state.units.get(*id).is_some_and(|u| {
                        u.entry.is_none() && files.contains(&(u.source.as_str(), u.path.as_str()))
                    })
                })
                .cloned()
                .collect();

            (!new_units.is_empty()).then_some(RenameCase { entry, gone, new_units })
        })
        .collect()
}

/// Gives each matched new unit the old unit's entry and written fingerprint: a pure rename stays
/// green, a rename with an edit turns orange.
pub fn apply_rename_pairs(state: &mut State, case: &RenameCase, pairs: &[(String, String)]) -> usize {
    let mut applied = 0;

    for (old, new) in pairs {
        let Some(gone) = case.gone.iter().find(|g| &g.id == old) else { continue };

        if !case.new_units.contains(new) {
            continue;
        }

        if let Some(unit) = state.units.get_mut(new) {
            if unit.entry.is_none() {
                unit.entry = Some(case.entry.clone());
                unit.written_fingerprint = gone.written_fingerprint.clone();
                applied += 1;
            }
        }
    }

    applied
}

/// Attaches unowned units without a model call where the graph leaves no doubt:
/// 1. every entry point reaching the unit belongs to one entry;
/// 2. every claimed neighbour (caller or callee) belongs to one entry — repeated, so a chain of new
///    helpers follows its caller in;
/// 3. a file that only registers or mounts handlers goes to the entry most of them belong to;
/// 4. a new entry point whose reach is mostly one existing feature's code joins that feature.
///
/// Returns the attached (unit id, entry slug) pairs.
pub fn attach_deterministic(
    state: &mut State,
    corpus: &Corpus,
    graph: &Graph,
    entry_points: &[EntryPoint],
    reach: &[Vec<usize>],
    sources: &BTreeSet<String>,
) -> Vec<(String, String)> {
    let owner = |state: &State, u: usize| -> Option<String> {
        state.units.get(&corpus.unit(u).id).and_then(|r| r.entry.clone())
    };
    let is_open = |state: &State, u: usize| -> bool {
        let unit = corpus.unit(u);

        !unit.is_test
            && sources.contains(&unit.source)
            && state.units.get(&unit.id).is_some_and(|r| r.entry.is_none())
    };
    let mut attached = Vec::new();

    let ep_entry: Vec<Option<String>> = entry_points
        .iter()
        .map(|ep| {
            let owners: BTreeSet<String> = ep.seeds.iter().filter_map(|&s| owner(state, s)).collect();
            (owners.len() == 1).then(|| owners.into_iter().next().expect("one owner"))
        })
        .collect();

    let mut reached_by: HashMap<usize, BTreeSet<Option<String>>> = HashMap::new();

    for (e, units) in reach.iter().enumerate() {
        for &u in units {
            reached_by.entry(u).or_default().insert(ep_entry[e].clone());
        }
    }

    for (&u, entries) in &reached_by {
        if !is_open(state, u) || entries.len() != 1 {
            continue;
        }

        if let Some(Some(slug)) = entries.iter().next() {
            attached.push((corpus.unit(u).id.clone(), slug.clone()));
        }
    }

    for (id, slug) in &attached {
        if let Some(unit) = state.units.get_mut(id) {
            unit.entry = Some(slug.clone());
        }
    }

    loop {
        let mut round = Vec::new();

        for u in 0..corpus.len() {
            if !is_open(state, u) {
                continue;
            }

            let neighbours: BTreeSet<String> = graph.out[u]
                .iter()
                .chain(graph.incoming[u].iter())
                .filter(|&&v| !corpus.unit(v).is_test)
                .filter_map(|&v| owner(state, v))
                .collect();

            if neighbours.len() == 1 {
                round.push((corpus.unit(u).id.clone(), neighbours.into_iter().next().expect("one")));
            }
        }

        if round.is_empty() {
            break;
        }

        for (id, slug) in &round {
            if let Some(unit) = state.units.get_mut(id) {
                unit.entry = Some(slug.clone());
            }
        }

        attached.extend(round);
    }

    // A file that only registers routes, jobs or commands for several entries is wiring: it goes to
    // the entry most of what it registers belongs to, and never becomes an entry of its own. A file
    // that mounts such files follows them, so the pass repeats until nothing moves.
    let wiring = crate::graph::entry_points::wiring_files(corpus, graph, entry_points);

    loop {
        let mut round = Vec::new();

        for &u in &wiring {
            let unit = corpus.unit(u);

            if !is_open(state, u) {
                continue;
            }

            let mut owners: BTreeMap<String, usize> = BTreeMap::new();

            // What it registers by name, and what it mounts.
            let registered = entry_points
                .iter()
                .filter(|ep| ep.kind.registers() && ep.source == unit.source && ep.path == unit.path)
                .flat_map(|ep| ep.seeds.iter());

            for &v in registered.chain(&graph.out[u]).collect::<BTreeSet<_>>() {
                if let Some(slug) = owner(state, v) {
                    *owners.entry(slug).or_default() += 1;
                }
            }

            if let Some((slug, _)) = owners.into_iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0))) {
                round.push((corpus.unit(u).id.clone(), slug));
            }
        }

        if round.is_empty() {
            break;
        }

        for (id, slug) in &round {
            state.units.get_mut(id).expect("open unit exists").entry = Some(slug.clone());
        }

        attached.extend(round);
    }

    for (e, ep) in entry_points.iter().enumerate() {
        if ep_entry[e].is_some() || !ep.seeds.iter().all(|&s| is_open(state, s)) {
            continue;
        }

        let mut features: BTreeMap<String, usize> = BTreeMap::new();

        for &u in &reach[e] {
            if let Some(slug) = owner(state, u) {
                if state.entries.get(&slug).map(|en| en.kind()) == Some(EntryKind::Feature) {
                    *features.entry(slug).or_default() += 1;
                }
            }
        }

        if features.len() != 1 {
            continue;
        }

        let (slug, count) = features.into_iter().next().expect("one feature");

        if count * 2 < reach[e].len() {
            continue;
        }

        for &u in &reach[e] {
            if is_open(state, u) {
                let id = corpus.unit(u).id.clone();
                state.units.get_mut(&id).expect("open unit exists").entry = Some(slug.clone());
                attached.push((id, slug.clone()));
            }
        }
    }

    attached.sort();
    attached
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriterSize {
    Small,
    Full,
}

/// Small: the entry has a doc already, gained no units, and at most a fifth of its lines changed.
pub fn writer_size(state: &State, slug: &str) -> WriterSize {
    let Some(entry) = state.entries.get(slug) else {
        return WriterSize::Full;
    };

    // A doc in an older format is written afresh: an update keeps the old text, which is what changed.
    if entry.what_it_does.is_none() || entry.format != DOC_FORMAT {
        return WriterSize::Full;
    }

    let mut total = 0u64;
    let mut changed = 0u64;

    for unit in state.units_of(slug) {
        total += u64::from(unit.lines);

        match &unit.written_fingerprint {
            None => return WriterSize::Full,
            Some(fp) if fp != &unit.fingerprint => changed += u64::from(unit.lines),
            Some(_) => {}
        }
    }

    if total > 0 && (changed as f64) <= (total as f64) * SMALL_CHANGE_SHARE {
        WriterSize::Small
    } else {
        WriterSize::Full
    }
}

/// Drops entries left with no code. Returns them so their docs can be deleted.
pub fn remove_empty_entries(state: &mut State) -> Vec<(String, EntryKind)> {
    let owned: HashSet<String> = state.units.values().filter_map(|u| u.entry.clone()).collect();
    let empty: Vec<String> = state
        .entries
        .keys()
        .filter(|slug| !owned.contains(*slug))
        .cloned()
        .collect();

    empty
        .into_iter()
        .filter_map(|slug| state.entries.remove(&slug).map(|e| (slug, e.kind())))
        .collect()
}

/// Methods a language calls on its own (destructors, defaults, formatting): nothing in the code calls
/// them by name, so the graph sees them as dead.
const IMPLICIT_METHODS: &[&str] = &[
    "drop", "default", "fmt", "clone", "eq", "ne", "hash", "deref", "deref_mut", "from", "into", "partial_cmp",
    "cmp", "next", "__init__", "__str__", "__repr__", "__eq__", "__hash__", "toString", "equals", "hashCode",
    "description", "deinit", "constructor", "body",
];

/// Gives a file's top level (imports, registrations) and its implicitly called methods to the entry that
/// owns most of the file, so they are neither "dead" nor unclaimed. Returns how many were claimed.
pub fn claim_by_file(state: &mut State) -> usize {
    let mut lines_by_owner: HashMap<(String, String), BTreeMap<String, u64>> = HashMap::new();

    for unit in state.units.values() {
        if let Some(entry) = &unit.entry {
            *lines_by_owner
                .entry((unit.source.clone(), unit.path.clone()))
                .or_default()
                .entry(entry.clone())
                .or_default() += u64::from(unit.lines.max(1));
        }
    }

    let mut claimed = 0;

    for unit in state.units.values_mut() {
        let eligible = unit.entry.is_none()
            && (unit.name == crate::parse::units::TOP_LEVEL
                || unit.kind == UnitKind::Extension
                || IMPLICIT_METHODS.contains(&unit.name.as_str()));
        let Some(owners) = lines_by_owner.get(&(unit.source.clone(), unit.path.clone())) else { continue };

        if !eligible {
            continue;
        }

        let owner = owners.iter().max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0))).map(|(slug, _)| slug.clone());
        unit.entry = owner;
        unit.leftover = None;
        unit.written_fingerprint = None;
        claimed += 1;
    }

    claimed
}

/// Forgets the script-made boundaries of a source, so the lead draws them from scratch. Draft entries
/// left with no code are removed and returned, so their docs can be deleted and their slugs reused.
pub fn drop_provisional(state: &mut State, source: &str) -> Vec<(String, EntryKind)> {
    let provisional: HashSet<String> = state
        .entries
        .values()
        .filter(|e| e.provisional)
        .map(|e| e.slug.clone())
        .collect();

    for unit in state.units.values_mut().filter(|u| u.source == source) {
        if unit.entry.as_ref().is_some_and(|e| provisional.contains(e)) {
            unit.entry = None;
            unit.written_fingerprint = None;
        }

        unit.leftover = None;
    }

    let owned: HashSet<String> = state.units.values().filter_map(|u| u.entry.clone()).collect();
    let empty: Vec<String> = provisional.into_iter().filter(|slug| !owned.contains(slug)).collect();

    empty
        .into_iter()
        .filter_map(|slug| state.entries.remove(&slug).map(|e| (slug, e.kind())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::model::Entry;
    use crate::parse::units::UnitKind;

    fn record(id: &str, path: &str, entry: Option<&str>, fp: &str, written: Option<&str>, lines: u32) -> UnitRecord {
        UnitRecord {
            id: id.into(),
            source: "api".into(),
            path: path.into(),
            name: id.into(),
            qualified: id.into(),
            kind: UnitKind::Function,
            start_line: 1,
            end_line: 1,
            lines,
            fingerprint: fp.into(),
            written_fingerprint: written.map(Into::into),
            entry: entry.map(Into::into),
            state: UnitState::Grey,
            leftover: None,
            deprecated: false,
            file_level: false,
        }
    }

    fn entry(slug: &str, written: bool) -> Entry {
        Entry {
            slug: slug.into(),
            kind: Some(EntryKind::Feature),
            what_it_does: written.then(|| "does".to_string()),
            doc: if written { DocStatus::Written } else { DocStatus::Pending },
            ..Entry::default()
        }
    }

    #[test]
    fn renamed_file_keeps_claims_and_fingerprint() {
        let mut state = State::new();
        state.units.insert("api:a.py#f~fn".into(), record("api:a.py#f~fn", "a.py", Some("t"), "1", Some("1"), 3));

        apply_renames(&mut state, "api", &HashMap::from([("a.py".to_string(), "lib/a.py".to_string())]));

        let moved = &state.units["api:lib/a.py#f~fn"];
        assert_eq!(moved.path, "lib/a.py");
        assert_eq!(moved.entry.as_deref(), Some("t"));
        assert_eq!(moved.written_fingerprint.as_deref(), Some("1"));
    }

    #[test]
    fn rename_pairs_carry_the_old_claim() {
        let mut state = State::new();
        state.entries.insert("t".into(), entry("t", true));
        state.units.insert("api:a.py#new~fn".into(), record("api:a.py#new~fn", "a.py", None, "1", None, 3));
        let report = SyncReport {
            new_units: vec!["api:a.py#new~fn".into()],
            gone: vec![GoneUnit {
                id: "api:a.py#old~fn".into(),
                entry: Some("t".into()),
                source: "api".into(),
                path: "a.py".into(),
                qualified: "old".into(),
                written_fingerprint: Some("1".into()),
            }],
        };

        let cases = rename_cases(&state, &report);
        let applied = apply_rename_pairs(&mut state, &cases[0], &[("api:a.py#old~fn".into(), "api:a.py#new~fn".into())]);
        state.refresh_unit_states();

        assert_eq!(applied, 1);
        assert_eq!(state.units["api:a.py#new~fn"].state, UnitState::Green);
    }

    #[test]
    fn writer_size_small_only_for_small_edits_without_new_units() {
        let mut state = State::new();
        state.entries.insert("t".into(), entry("t", true));
        state.units.insert("a".into(), record("a", "a.py", Some("t"), "2", Some("1"), 2));
        state.units.insert("b".into(), record("b", "a.py", Some("t"), "1", Some("1"), 20));

        // Written in an older format: the whole doc is redone, however little code changed.
        assert_eq!(writer_size(&state, "t"), WriterSize::Full);

        state.entries.get_mut("t").unwrap().format = DOC_FORMAT;
        assert_eq!(writer_size(&state, "t"), WriterSize::Small);

        state.units.get_mut("b").unwrap().fingerprint = "9".into();
        assert_eq!(writer_size(&state, "t"), WriterSize::Full);

        state.units.get_mut("b").unwrap().fingerprint = "1".into();
        state.units.insert("c".into(), record("c", "a.py", Some("t"), "1", None, 1));
        assert_eq!(writer_size(&state, "t"), WriterSize::Full);
    }

    #[test]
    fn file_tops_and_implicit_methods_follow_the_files_main_owner() {
        let mut state = State::new();
        state.units.insert("a".into(), record("a", "a.rs", Some("big"), "1", None, 10));
        state.units.insert("b".into(), record("b", "a.rs", Some("small"), "1", None, 2));
        let mut top = record("top", "a.rs", None, "1", None, 3);
        top.name = crate::parse::units::TOP_LEVEL.into();
        let mut drop_fn = record("drop", "a.rs", None, "1", None, 3);
        drop_fn.name = "drop".into();
        let mut dead = record("dead", "a.rs", None, "1", None, 3);
        dead.name = "unused_helper".into();
        for unit in [top, drop_fn, dead] {
            state.units.insert(unit.id.clone(), unit);
        }

        assert_eq!(claim_by_file(&mut state), 2);
        assert_eq!(state.units["top"].entry.as_deref(), Some("big"));
        assert_eq!(state.units["drop"].entry.as_deref(), Some("big"));
        assert_eq!(state.units["dead"].entry, None);
    }

    #[test]
    fn empty_entries_are_removed_and_provisional_claims_dropped() {
        let mut state = State::new();
        state.entries.insert("keep".into(), entry("keep", true));
        state.entries.insert("gone".into(), entry("gone", true));
        let mut provisional = entry("p", false);
        provisional.provisional = true;
        state.entries.insert("p".into(), provisional);
        state.units.insert("a".into(), record("a", "a.py", Some("keep"), "1", None, 1));
        state.units.insert("b".into(), record("b", "b.py", Some("p"), "1", None, 1));

        let dropped = drop_provisional(&mut state, "api");
        let removed = remove_empty_entries(&mut state);

        assert_eq!(state.units["b"].entry, None);
        assert_eq!(dropped.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(), vec!["p"]);
        assert_eq!(removed.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(), vec!["gone"]);
    }
}
