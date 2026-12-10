use std::collections::BTreeMap;
use std::fmt::Write;

use serde::{Deserialize, Serialize};

use crate::graph::candidates::LeftoverKind;
use crate::parse::units::UnitKind;
use crate::util::{fnv1a_hex, slugify};

pub const STATE_VERSION: u32 = 1;
/// Version of what a doc's prose contains. Raise it when the writer's sections change, so existing
/// maps rewrite their docs in the new shape (the cost check asks first).
pub const DOC_FORMAT: u32 = 3;
/// The shape of an area page's summary. Raising it rewrites every area page on the next scan.
pub const AREA_FORMAT: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Feature,
    System,
}

impl EntryKind {
    pub fn folder(self) -> &'static str {
        match self {
            Self::Feature => "features",
            Self::System => "systems",
        }
    }
}

/// grey: no entry claims it. orange: claimed, doc not written for this version of the code.
/// green: doc written for exactly this code. red: its entry's doc failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum UnitState {
    #[default]
    Grey,
    Orange,
    Green,
    Red,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DocStatus {
    #[default]
    Pending,
    Written,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct State {
    pub version: u32,
    pub sources: Vec<SourceState>,
    pub entries: BTreeMap<String, Entry>,
    pub units: BTreeMap<String, UnitRecord>,
    pub links: Vec<Link>,
    pub coverage: Coverage,
    pub tokens: BTreeMap<String, TokenDay>,
    pub run: RunStatus,
    #[serde(default)]
    pub overview: Option<Overview>,
    /// Entries were written or removed since the overview was last written.
    #[serde(default)]
    pub overview_stale: bool,
    /// Product areas above the entries, keyed by slug: a plain-language page each.
    #[serde(default)]
    pub areas: BTreeMap<String, Area>,
    /// Hash of the entry list the areas were last assigned for; a different list means assign again.
    #[serde(default)]
    pub taxonomy_from: Option<String>,
}

/// A product area ("B2B platform", "Subscriptions & billing"): the top level a product person starts
/// from. Its page is written from its entries' plain sections, never from code.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct Area {
    pub slug: String,
    pub name: String,
    pub summary: Option<String>,
    /// A short paragraph per group inside the area, by group name.
    #[serde(default)]
    pub groups: BTreeMap<String, String>,
    /// Hash of the entry text the summary was written from; a different hash means rewrite it.
    pub written_from: Option<String>,
    #[serde(default)]
    pub doc: DocStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct Overview {
    pub summary: String,
    pub how_it_connects: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourceState {
    pub name: String,
    pub branch: String,
    pub last_commit: Option<String>,
    /// [`Config::scope_of`](crate::config::Config::scope_of) at `last_commit`. `None` in maps made before
    /// it was recorded: they count as unchanged until their next scan records it.
    #[serde(default)]
    pub scope: Option<String>,
    /// Boundaries so far came from the script alone (`--map-only`, or the lead failed twice); the next
    /// scan with a model reruns the lead for this source.
    #[serde(default)]
    pub lead_pending: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Entry {
    pub slug: String,
    pub name: String,
    pub kind: Option<EntryKind>,
    pub sources: Vec<String>,
    /// Made by the script without the lead; replaced on the next real scan of its sources.
    #[serde(default)]
    pub provisional: bool,
    pub what_it_does: Option<String>,
    /// How it works in plain product language: the flow, and the rules that matter, as prose.
    #[serde(default)]
    pub walkthrough: Option<String>,
    /// [`DOC_FORMAT`] the prose was written in; an older one means the doc is rewritten.
    #[serde(default)]
    pub format: u32,
    pub how_it_works: Option<String>,
    /// The product line it belongs to ("B2B / Organizations"), and optionally a finer group inside it
    /// ("Guest management"). Assigned from the written docs, not from code.
    #[serde(default)]
    pub area: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    pub doc: DocStatus,
    pub error: Option<String>,
    pub entry_points: Vec<String>,
    /// Each route entry point, by its label in `entry_points`, as a client calls it: with the prefixes
    /// of every router it is mounted under (`GET /:id` → "GET /v1/tasks/:id"). Maps scanned before this
    /// was kept have none.
    #[serde(default)]
    pub full_routes: BTreeMap<String, Vec<String>>,
    pub uses: Vec<String>,
    pub used_by: Vec<String>,
    /// How this entry uses each entry in `uses`: how many calls go there and what they call most.
    #[serde(default)]
    pub calls: BTreeMap<String, Called>,
    pub flags: Vec<String>,
    pub test_files: Vec<String>,
    pub last_changed: Option<String>,
    pub deprecated: Vec<String>,
    /// The commit of each of its repos when its prose was last written ("api@1a2b3c4d5e6f").
    #[serde(default)]
    pub written_at: Vec<String>,
}

/// The calls from one entry into another.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct Called {
    pub count: u32,
    /// The most called definitions, most called first.
    pub names: Vec<String>,
}

/// From this many calls, one entry is built on the other and not merely touching it.
pub const STRONG_CALLS: u32 = 3;

impl Entry {
    pub fn kind(&self) -> EntryKind {
        self.kind.unwrap_or(EntryKind::Feature)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UnitRecord {
    pub id: String,
    pub source: String,
    pub path: String,
    pub name: String,
    pub qualified: String,
    pub kind: UnitKind,
    pub start_line: u32,
    pub end_line: u32,
    pub lines: u32,
    pub fingerprint: String,
    pub written_fingerprint: Option<String>,
    pub entry: Option<String>,
    pub state: UnitState,
    pub leftover: Option<LeftoverKind>,
    #[serde(default)]
    pub deprecated: bool,
    #[serde(default)]
    pub file_level: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Link {
    pub from: String,
    pub to: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Coverage {
    pub total_lines: u64,
    pub claimed_lines: u64,
    pub percent: f64,
    pub per_source: BTreeMap<String, SourceCoverage>,
    pub unclaimed: Vec<UnclaimedUnit>,
    pub file_level_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct SourceCoverage {
    pub total_lines: u64,
    pub claimed_lines: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UnclaimedUnit {
    pub id: String,
    pub lines: u32,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct TokenDay {
    pub input: u64,
    pub output: u64,
    pub calls: u64,
    /// What the day's calls cost at list price. Days recorded before spend was tracked read as 0.
    #[serde(default)]
    pub dollars: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RunStatus {
    pub running: bool,
    pub map_only: bool,
    pub phase: String,
    pub message: String,
    pub active: Vec<String>,
    pub queue: Vec<String>,
    pub done: u32,
    pub total: u32,
    pub updated_ms: u64,
    /// Which step the run is at, from [`STEP_READ`] to [`STEP_OVERVIEW`].
    #[serde(default)]
    pub step: u8,
    /// The source and part whose boundaries are being drawn, while they are.
    #[serde(default)]
    pub mapping: Option<Mapping>,
    #[serde(default)]
    pub started_ms: u64,
    #[serde(default)]
    pub finished_ms: Option<u64>,
    /// The run ended with an error; `message` says which.
    #[serde(default)]
    pub failed: bool,
    /// What this run's model calls cost. Runs saved before it was kept have none.
    #[serde(default)]
    pub spend: Spend,
    /// It stopped because the monthly budget would not cover the next step, not because of a fault.
    #[serde(default)]
    pub paused: bool,
    /// Every source this run covers, in the order they are mapped, including those not mapped yet.
    #[serde(default)]
    pub sources: Vec<RunSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct RunSource {
    pub name: String,
    pub branch: String,
}

/// The steps of a run, in order (the sync page names them): read the code, draw boundaries, write
/// docs, sort into areas, write area pages, write the overview. A run may skip one with nothing to do.
pub const STEP_READ: u8 = 0;
pub const STEP_BOUNDARIES: u8 = 1;
pub const STEP_DOCS: u8 = 2;
pub const STEP_AREAS: u8 = 3;
pub const STEP_AREA_PAGES: u8 = 4;
pub const STEP_OVERVIEW: u8 = 5;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct Mapping {
    pub source: String,
    pub part: usize,
    pub parts: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Spend {
    pub dollars: f64,
    pub calls: u64,
    pub input: u64,
    pub output: u64,
}

impl State {
    pub fn new() -> Self {
        Self {
            version: STATE_VERSION,
            ..Self::default()
        }
    }

    pub fn source_mut(&mut self, name: &str, branch: &str) -> &mut SourceState {
        if let Some(i) = self.sources.iter().position(|s| s.name == name) {
            return &mut self.sources[i];
        }

        self.sources.push(SourceState {
            name: name.into(),
            branch: branch.into(),
            last_commit: None,
            scope: None,
            lead_pending: false,
        });

        self.sources.last_mut().expect("just pushed")
    }

    /// Whether `from` leans on `to`: it calls into it several times, or `to` is a system, which exists
    /// to be used. One stray call between two features is not a connection worth a reader's time.
    pub fn leans_on(&self, from: &str, to: &str) -> bool {
        let calls = self.entries.get(from).and_then(|e| e.calls.get(to)).map(|c| c.count).unwrap_or(0);

        calls >= STRONG_CALLS || (calls > 0 && self.entries.get(to).is_some_and(|e| e.kind() == EntryKind::System))
    }

    pub fn units_of<'a>(&'a self, slug: &'a str) -> impl Iterator<Item = &'a UnitRecord> + 'a {
        self.units
            .values()
            .filter(move |u| u.entry.as_deref() == Some(slug))
    }

    /// Recomputes every unit's colour from its claim, fingerprints and its entry's doc status.
    pub fn refresh_unit_states(&mut self) {
        for unit in self.units.values_mut() {
            unit.state = match unit.entry.as_ref().and_then(|slug| self.entries.get(slug)) {
                None => UnitState::Grey,
                Some(entry) if entry.doc == DocStatus::Failed => UnitState::Red,
                Some(_) if unit.written_fingerprint.as_deref() == Some(unit.fingerprint.as_str()) => {
                    UnitState::Green
                }
                Some(_) => UnitState::Orange,
            };
        }
    }

    /// Entries whose boundaries are settled. A draft, kept by the script because the boundary step
    /// failed for its part, is redrawn on the next scan: it has no doc, no area and no place in the
    /// overview until then.
    pub fn settled_entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.values().filter(|e| !e.provisional)
    }

    /// The entries of one area, in name order.
    pub fn area_members(&self, area_slug: &str) -> Vec<&Entry> {
        let mut members: Vec<&Entry> = self
            .entries
            .values()
            .filter(|e| e.area.as_deref().map(slugify).as_deref() == Some(area_slug))
            .collect();
        members.sort_by(|a, b| a.name.cmp(&b.name));
        members
    }

    /// Makes `areas` match the area names entries carry: adds new ones, renames, and removes those no
    /// entry is in any more. Returns the removed slugs so their pages can be deleted.
    pub fn sync_areas(&mut self) -> Vec<String> {
        let mut wanted: BTreeMap<String, String> = BTreeMap::new();

        for entry in self.entries.values() {
            if let Some(name) = &entry.area {
                wanted.entry(slugify(name)).or_insert_with(|| name.clone());
            }
        }

        let removed: Vec<String> = self.areas.keys().filter(|slug| !wanted.contains_key(*slug)).cloned().collect();

        for slug in &removed {
            self.areas.remove(slug);
        }

        for (slug, name) in wanted {
            let area = self.areas.entry(slug.clone()).or_insert_with(|| Area { slug, ..Area::default() });
            area.name = name;
        }

        removed
    }

    /// Fingerprint of what an area's page is written from: its entries' names and plain sections.
    pub fn area_input_hash(&self, area_slug: &str) -> String {
        let mut text = format!("format {AREA_FORMAT}\n");

        for entry in self.area_members(area_slug) {
            text.push_str(&entry.name);
            text.push('\t');
            text.push_str(entry.group.as_deref().unwrap_or(""));
            text.push('\n');
            text.push_str(entry.what_it_does.as_deref().unwrap_or(""));
            text.push('\n');

            text.push_str(entry.walkthrough.as_deref().unwrap_or(""));
            text.push('\n');
        }

        fnv1a_hex(text.as_bytes())
    }

    /// Fingerprint of what area assignment depends on: which entries exist, their names and kinds.
    pub fn taxonomy_input_hash(&self) -> String {
        let mut text = String::new();

        for entry in self.settled_entries() {
            let _ = writeln!(text, "{}\t{}\t{:?}", entry.slug, entry.name, entry.kind());
        }

        fnv1a_hex(text.as_bytes())
    }

    /// Areas need assigning when the entry list changed or a written entry has none yet.
    pub fn needs_taxonomy(&self) -> bool {
        self.taxonomy_from.as_deref() != Some(self.taxonomy_input_hash().as_str())
            || self.entries.values().any(|e| e.area.is_none() && e.what_it_does.is_some())
    }

    /// Areas whose page is missing or was written from different entry text.
    pub fn areas_needing_write(&self) -> Vec<String> {
        self.areas
            .values()
            .filter(|a| a.doc != DocStatus::Written || a.written_from.as_deref() != Some(self.area_input_hash(&a.slug).as_str()))
            .map(|a| a.slug.clone())
            .collect()
    }

    /// An entry needs its doc (re)written when it was never written, failed last time, or any unit it
    /// claims changed since.
    pub fn needs_write(&self, slug: &str) -> bool {
        let Some(entry) = self.entries.get(slug) else {
            return false;
        };

        entry.doc != DocStatus::Written
            || entry.format != DOC_FORMAT
            || self
                .units_of(slug)
                .any(|u| u.written_fingerprint.as_deref() != Some(u.fingerprint.as_str()))
    }

    /// Whether a writer should be asked for this entry now. A draft entry, drawn by the script because
    /// the boundary step failed, waits: its boundaries are redrawn on the next scan, and a doc written
    /// for a folder-shaped draft is paid for and then thrown away.
    pub fn ready_to_write(&self, slug: &str) -> bool {
        self.needs_write(slug) && self.entries.get(slug).is_some_and(|e| !e.provisional)
    }

    /// Counts calls toward their day (for the monthly budget) and toward the run in progress.
    pub fn add_calls(&mut self, day: &str, input: u64, output: u64, dollars: f64, calls: u64) {
        let entry = self.tokens.entry(day.to_string()).or_default();
        entry.input += input;
        entry.output += output;
        entry.dollars += dollars;
        entry.calls += calls;

        let run = &mut self.run.spend;
        run.input += input;
        run.output += output;
        run.dollars += dollars;
        run.calls += calls;
    }

    /// Dollars spent in one month, `YYYY-MM`.
    pub fn month_spend(&self, month: &str) -> f64 {
        self.tokens
            .iter()
            .filter(|(day, _)| day.get(..7) == Some(month))
            .map(|(_, day)| day.dollars)
            .fold(0.0, |sum, dollars| sum + dollars)
    }

    /// Whether the next run with a model has something to write even when no code changed: a doc
    /// pending or failed, boundaries left as the script's draft, or the areas or overview behind.
    pub fn has_unwritten_work(&self) -> bool {
        self.entries.keys().any(|slug| self.ready_to_write(slug))
            || self.sources.iter().any(|s| s.lead_pending)
            || self.has_unwritten_tail()
    }

    /// The writing that follows the docs: sorting entries into areas, area pages and the overview.
    pub fn has_unwritten_tail(&self) -> bool {
        if self.entries.is_empty() {
            return false;
        }

        self.needs_taxonomy() || !self.areas_needing_write().is_empty() || self.overview_stale || self.overview.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(id: &str, entry: Option<&str>, fp: &str, written: Option<&str>) -> UnitRecord {
        UnitRecord {
            id: id.into(),
            source: "s".into(),
            path: "a.py".into(),
            name: id.into(),
            qualified: id.into(),
            kind: UnitKind::Function,
            start_line: 1,
            end_line: 2,
            lines: 2,
            fingerprint: fp.into(),
            written_fingerprint: written.map(Into::into),
            entry: entry.map(Into::into),
            state: UnitState::Grey,
            leftover: None,
            deprecated: false,
            file_level: false,
        }
    }

    #[test]
    fn unit_colours_follow_claim_fingerprint_and_doc() {
        let mut state = State::new();
        state.entries.insert(
            "a".into(),
            Entry { slug: "a".into(), doc: DocStatus::Written, ..Entry::default() },
        );
        state.entries.insert(
            "b".into(),
            Entry { slug: "b".into(), doc: DocStatus::Failed, ..Entry::default() },
        );
        state.units.insert("free".into(), unit("free", None, "1", None));
        state.units.insert("same".into(), unit("same", Some("a"), "1", Some("1")));
        state.units.insert("changed".into(), unit("changed", Some("a"), "2", Some("1")));
        state.units.insert("failed".into(), unit("failed", Some("b"), "1", Some("1")));

        state.refresh_unit_states();

        assert_eq!(state.units["free"].state, UnitState::Grey);
        assert_eq!(state.units["same"].state, UnitState::Green);
        assert_eq!(state.units["changed"].state, UnitState::Orange);
        assert_eq!(state.units["failed"].state, UnitState::Red);
        assert!(state.needs_write("a"));
        assert!(state.needs_write("b"));
    }

    #[test]
    fn docs_in_an_older_format_are_rewritten() {
        let mut state = State::new();
        state.entries.insert("a".into(), Entry { slug: "a".into(), doc: DocStatus::Written, format: DOC_FORMAT, ..Entry::default() });
        state.units.insert("same".into(), unit("same", Some("a"), "1", Some("1")));

        assert!(!state.needs_write("a"));

        state.entries.get_mut("a").unwrap().format = DOC_FORMAT - 1;
        assert!(state.needs_write("a"));
    }

    /// One written entry in one written area, with taxonomy and overview current: nothing to do.
    fn settled() -> State {
        let mut state = State::new();
        state.sources.push(SourceState { name: "s".into(), branch: "main".into(), last_commit: None, scope: None, lead_pending: false });
        state.entries.insert(
            "a".into(),
            Entry {
                slug: "a".into(),
                name: "A".into(),
                doc: DocStatus::Written,
                format: DOC_FORMAT,
                area: Some("Tasks".into()),
                what_it_does: Some("Does a.".into()),
                ..Entry::default()
            },
        );
        state.units.insert("u".into(), unit("u", Some("a"), "1", Some("1")));
        state.sync_areas();
        let hash = state.area_input_hash("tasks");
        let area = state.areas.get_mut("tasks").unwrap();
        area.doc = DocStatus::Written;
        area.written_from = Some(hash);
        state.taxonomy_from = Some(state.taxonomy_input_hash());
        state.overview = Some(Overview::default());
        state
    }

    #[test]
    fn a_settled_map_has_no_unwritten_work() {
        assert!(!settled().has_unwritten_work());
        assert!(!State::new().has_unwritten_work(), "an empty map has nothing to write yet");
    }

    #[test]
    fn each_kind_of_leftover_counts_as_unwritten_work() {
        type Change = fn(&mut State);
        let changes: [(&str, Change); 7] = [
            ("failed doc", |s| s.entries.get_mut("a").unwrap().doc = DocStatus::Failed),
            ("changed code", |s| s.units.get_mut("u").unwrap().fingerprint = "2".into()),
            ("draft boundaries", |s| s.sources[0].lead_pending = true),
            ("stale overview", |s| s.overview_stale = true),
            ("no overview", |s| s.overview = None),
            ("area page behind", |s| s.areas.get_mut("tasks").unwrap().written_from = None),
            ("entries changed since sorting", |s| s.taxonomy_from = Some("old".into())),
        ];

        for (what, change) in changes {
            let mut state = settled();
            change(&mut state);

            assert!(state.has_unwritten_work(), "{what}");
        }
    }

    #[test]
    fn spend_is_priced_per_call_and_summed_per_month() {
        let mut state = State::new();
        state.add_calls("2026-11-30", 1_000, 100, 0.5, 1);
        state.add_calls("2026-12-01", 1_000, 100, 1.25, 1);
        state.add_calls("2026-12-09", 2_000, 200, 0.25, 3);

        assert_eq!(state.month_spend("2026-12"), 1.5);
        assert_eq!(state.month_spend("2026-11"), 0.5);
        assert_eq!(state.tokens["2026-12-09"].calls, 3);
    }

    #[test]
    fn a_run_counts_its_own_spend() {
        let mut state = State::new();
        state.add_calls("2026-12-09", 1_000, 100, 0.5, 1);
        state.run = RunStatus::default();
        state.add_calls("2026-12-10", 2_000, 200, 1.0, 2);
        state.add_calls("2026-12-10", 500, 50, 0.25, 1);

        assert_eq!(state.run.spend, Spend { dollars: 1.25, calls: 3, input: 2_500, output: 250 });
        assert_eq!(state.month_spend("2026-12"), 1.75, "the days still hold everything");
    }

    #[test]
    fn a_run_saved_before_steps_and_spend_loads() {
        let run: RunStatus = serde_json::from_str(
            r#"{"running": false, "map_only": false, "phase": "done", "message": "", "active": [], "queue": [], "done": 3, "total": 3, "updated_ms": 5}"#,
        )
        .unwrap();

        assert_eq!((run.step, run.started_ms, run.finished_ms, run.spend.calls), (0, 0, None, 0));
    }

    #[test]
    fn days_recorded_before_spend_was_tracked_still_load() {
        let day: TokenDay = serde_json::from_str(r#"{"input": 10, "output": 5, "calls": 1}"#).unwrap();

        assert_eq!(day.dollars, 0.0);
        assert_eq!(day.calls, 1);
    }
}
