use std::collections::{BTreeMap, BTreeSet};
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
pub const AREA_FORMAT: u32 = 3;
/// The shape of a feature page. Raising it rewrites every feature page on the next scan.
pub const FEATURE_FORMAT: u32 = 1;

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
    /// Product features between the areas and the entries, keyed `<area slug>/<feature slug>`, so a
    /// feature never shares an id with an entry or with a same-named feature of another area.
    #[serde(default)]
    pub features: BTreeMap<String, Feature>,
}

/// A product feature ("Table booking"): what a product person would name inside an area. Its parts
/// are the entries whose `group` carries its name, and its page is written from their plain sections.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct Feature {
    pub id: String,
    pub name: String,
    /// The slug of the area it belongs to.
    pub area: String,
    pub what_it_is: Option<String>,
    pub how_it_works: Option<String>,
    /// The rules a user or customer would notice, one per bullet.
    pub worth_knowing: Vec<String>,
    /// Hash of the part text the page was written from; a different hash means rewrite it.
    pub written_from: Option<String>,
    pub doc: DocStatus,
}

/// The id of the feature called `name` in an area.
pub fn feature_id(area_slug: &str, name: &str) -> String {
    format!("{area_slug}/{}", slugify(name))
}

/// A product area ("B2B platform", "Subscriptions & billing"): the top level a product person starts
/// from. Its page is written from its entries' plain sections, never from code.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct Area {
    pub slug: String,
    pub name: String,
    pub summary: Option<String>,
    /// Hash of the entry text the summary was written from; a different hash means rewrite it.
    pub written_from: Option<String>,
    #[serde(default)]
    pub doc: DocStatus,
    /// Hash of the entries the area's features were grouped from; a different hash means group them
    /// again. `None` until a grouping succeeds, and until then the area has no features.
    #[serde(default)]
    pub grouped_from: Option<String>,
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
    /// The product line it belongs to ("B2B / Organizations"). Assigned from the written docs, not
    /// from code.
    #[serde(default)]
    pub area: Option<String>,
    /// The name of the feature it is a part of ("Guest management"), once its area has been grouped.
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
    /// The second look has been taken at its boundaries; it is taken once, before the first doc.
    #[serde(default)]
    pub looked: bool,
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
/// docs, sort into areas and features, write feature and area pages, write the overview. A run may
/// skip one with nothing to do.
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

    /// The feature an entry is a part of. `None` while its area has not been grouped.
    pub fn feature_of(&self, entry: &Entry) -> Option<&Feature> {
        let (area, group) = (entry.area.as_ref()?, entry.group.as_ref()?);

        self.features.get(&feature_id(&slugify(area), group))
    }

    /// The features of one area, in id order.
    pub fn area_features(&self, area_slug: &str) -> Vec<&Feature> {
        self.features.values().filter(|f| f.area == area_slug).collect()
    }

    /// The parts of one feature, in name order.
    pub fn feature_members(&self, id: &str) -> Vec<&Entry> {
        let mut members: Vec<&Entry> = self.entries.values().filter(|e| self.feature_of(e).is_some_and(|f| f.id == id)).collect();
        members.sort_by(|a, b| a.name.cmp(&b.name));
        members
    }

    /// Makes `features` match the feature names entries carry in areas that have been grouped: adds
    /// new ones, renames, and removes those no entry is a part of any more. An area never grouped has
    /// none, whatever its entries carry. Run after [`Self::sync_areas`]. Returns the removed ids so
    /// their pages can be deleted.
    pub fn sync_features(&mut self) -> Vec<String> {
        let mut wanted: BTreeMap<String, (String, String)> = BTreeMap::new();

        for entry in self.entries.values() {
            let (Some(area), Some(group)) = (&entry.area, &entry.group) else { continue };
            let area = slugify(area);

            if self.areas.get(&area).is_some_and(|a| a.grouped_from.is_some()) {
                wanted.entry(feature_id(&area, group)).or_insert_with(|| (area, group.clone()));
            }
        }

        let removed: Vec<String> = self.features.keys().filter(|id| !wanted.contains_key(*id)).cloned().collect();

        for id in &removed {
            self.features.remove(id);
        }

        for (id, (area, name)) in wanted {
            let feature = self.features.entry(id.clone()).or_insert_with(|| Feature { id, ..Feature::default() });
            feature.area = area;
            feature.name = name;
        }

        removed
    }

    /// Fingerprint of what an area's features are grouped from: which entries it holds, their names
    /// and kinds, and whether each has prose to group by.
    pub fn grouping_input_hash(&self, area_slug: &str) -> String {
        let mut text = String::new();

        for entry in self.area_members(area_slug) {
            let _ = writeln!(text, "{}\t{}\t{:?}\t{}", entry.slug, entry.name, entry.kind(), entry.what_it_does.is_some());
        }

        fnv1a_hex(text.as_bytes())
    }

    /// Areas whose entries changed since their features were grouped, or were never grouped. An area
    /// with no prose at all waits: there is nothing to group it by yet.
    pub fn areas_needing_grouping(&self) -> Vec<String> {
        self.areas
            .values()
            .filter(|a| a.grouped_from.as_deref() != Some(self.grouping_input_hash(&a.slug).as_str()))
            .filter(|a| self.area_members(&a.slug).iter().any(|e| e.what_it_does.is_some()))
            .map(|a| a.slug.clone())
            .collect()
    }

    /// Fingerprint of what a feature's page is written from: its name and its parts' plain sections.
    pub fn feature_input_hash(&self, id: &str) -> String {
        let mut text = format!("format {FEATURE_FORMAT}\n{}\n", self.features.get(id).map(|f| f.name.as_str()).unwrap_or(""));

        for entry in self.feature_members(id) {
            text.push_str(&entry.name);
            text.push('\n');
            text.push_str(entry.what_it_does.as_deref().unwrap_or(""));
            text.push('\n');
            text.push_str(entry.walkthrough.as_deref().unwrap_or(""));
            text.push('\n');
        }

        fnv1a_hex(text.as_bytes())
    }

    /// Features whose page is missing or was written from different part text. A feature none of
    /// whose parts has prose waits for them.
    pub fn features_needing_write(&self) -> Vec<String> {
        self.features
            .values()
            .filter(|f| f.doc != DocStatus::Written || f.written_from.as_deref() != Some(self.feature_input_hash(&f.id).as_str()))
            .filter(|f| self.feature_members(&f.id).iter().any(|e| e.what_it_does.is_some()))
            .map(|f| f.id.clone())
            .collect()
    }

    /// Fingerprint of what an area's page is written from: its name, its features with what each is,
    /// and its entries with their kind, the feature each is a part of and what each does.
    pub fn area_input_hash(&self, area_slug: &str) -> String {
        let name = self.areas.get(area_slug).map(|a| a.name.as_str()).unwrap_or("");
        let mut text = format!("format {AREA_FORMAT}\n{name}\n");

        for feature in self.area_features(area_slug) {
            text.push_str(&feature.name);
            text.push('\t');
            text.push_str(feature.what_it_is.as_deref().unwrap_or(""));
            text.push('\n');
        }

        for entry in self.area_members(area_slug) {
            let _ = writeln!(text, "{}\t{:?}\t{}", entry.name, entry.kind(), self.feature_of(entry).map(|f| f.name.as_str()).unwrap_or(""));
            text.push_str(entry.what_it_does.as_deref().unwrap_or(""));
            text.push('\n');
        }

        fnv1a_hex(text.as_bytes())
    }

    /// The entries the second look is taken at: settled, not looked at yet, and with no prose a
    /// reader may already rely on. An entry stays in it across runs until the look has run, so a run
    /// stopped between drawing boundaries and the look does not skip it.
    pub fn second_look_scope(&self) -> BTreeSet<String> {
        self.settled_entries().filter(|e| !e.looked && e.what_it_does.is_none()).map(|e| e.slug.clone()).collect()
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

    /// The writing that follows the docs: sorting entries into areas and features, feature and area
    /// pages, and the overview. A grouping or a page that failed counts, so the next run tries again.
    pub fn has_unwritten_tail(&self) -> bool {
        if self.entries.is_empty() {
            return false;
        }

        self.needs_taxonomy()
            || !self.areas_needing_grouping().is_empty()
            || !self.features_needing_write().is_empty()
            || !self.areas_needing_write().is_empty()
            || self.overview_stale
            || self.overview.is_none()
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

    /// One written entry, the one part of a written feature in a written area, with taxonomy and
    /// overview current: nothing to do.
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
                group: Some("Creating tasks".into()),
                what_it_does: Some("Does a.".into()),
                looked: true,
                ..Entry::default()
            },
        );
        state.units.insert("u".into(), unit("u", Some("a"), "1", Some("1")));
        state.sync_areas();
        state.areas.get_mut("tasks").unwrap().grouped_from = Some(state.grouping_input_hash("tasks"));
        state.sync_features();
        let hash = state.feature_input_hash("tasks/creating-tasks");
        let feature = state.features.get_mut("tasks/creating-tasks").unwrap();
        feature.what_it_is = Some("Creating tasks is how work gets on the list.".into());
        feature.doc = DocStatus::Written;
        feature.written_from = Some(hash);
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
        let changes: [(&str, Change); 11] = [
            ("failed doc", |s| s.entries.get_mut("a").unwrap().doc = DocStatus::Failed),
            ("changed code", |s| s.units.get_mut("u").unwrap().fingerprint = "2".into()),
            ("draft boundaries", |s| s.sources[0].lead_pending = true),
            ("stale overview", |s| s.overview_stale = true),
            ("no overview", |s| s.overview = None),
            ("area page behind", |s| s.areas.get_mut("tasks").unwrap().written_from = None),
            ("entries changed since sorting", |s| s.taxonomy_from = Some("old".into())),
            ("grouping failed and left no hash", |s| s.areas.get_mut("tasks").unwrap().grouped_from = None),
            ("grouping made from other entries", |s| s.areas.get_mut("tasks").unwrap().grouped_from = Some("old".into())),
            ("feature page failed", |s| s.features.get_mut("tasks/creating-tasks").unwrap().doc = DocStatus::Failed),
            ("feature page behind its parts", |s| s.entries.get_mut("a").unwrap().walkthrough = Some("New steps.".into())),
        ];

        for (what, change) in changes {
            let mut state = settled();
            change(&mut state);

            assert!(state.has_unwritten_work(), "{what}");
        }
    }

    fn part(slug: &str, area: &str, group: Option<&str>) -> Entry {
        Entry {
            slug: slug.into(),
            name: slug.to_uppercase(),
            area: Some(area.into()),
            group: group.map(Into::into),
            what_it_does: Some(format!("Does {slug}.")),
            ..Entry::default()
        }
    }

    /// Two areas, grouped: Bookings holds "Table booking" (two parts) and "Waitlist", Billing "Invoices".
    fn grouped() -> State {
        let mut state = State::new();

        for entry in [
            part("slots", "Bookings", Some("Table booking")),
            part("confirm", "Bookings", Some("Table booking")),
            part("queue", "Bookings", Some("Waitlist")),
            part("invoice", "Billing", Some("Invoices")),
        ] {
            state.entries.insert(entry.slug.clone(), entry);
        }

        state.sync_areas();

        for slug in ["bookings", "billing"] {
            state.areas.get_mut(slug).unwrap().grouped_from = Some(state.grouping_input_hash(slug));
        }

        state.sync_features();
        state
    }

    #[test]
    fn features_follow_the_names_parts_carry_and_keep_their_pages() {
        let mut state = grouped();
        let ids = |s: &State| s.features.keys().cloned().collect::<Vec<_>>();

        assert_eq!(ids(&state), vec!["billing/invoices", "bookings/table-booking", "bookings/waitlist"]);
        assert_eq!(state.features["bookings/table-booking"].area, "bookings");
        assert_eq!(state.feature_members("bookings/table-booking").iter().map(|e| e.slug.as_str()).collect::<Vec<_>>(), vec!["confirm", "slots"]);
        assert_eq!(state.feature_of(&state.entries["queue"]).unwrap().name, "Waitlist");

        state.features.get_mut("bookings/table-booking").unwrap().what_it_is = Some("Kept.".into());
        state.entries.get_mut("queue").unwrap().group = Some("Table booking".into());
        state.entries.get_mut("invoice").unwrap().area = Some("Bookings".into());
        state.sync_areas();

        // A feature that lost its last part goes, and so does one whose part moved to another area.
        assert_eq!(state.sync_features(), vec!["billing/invoices", "bookings/waitlist"]);
        assert_eq!(ids(&state), vec!["bookings/invoices", "bookings/table-booking"]);
        assert_eq!(state.features["bookings/table-booking"].what_it_is.as_deref(), Some("Kept."));
    }

    #[test]
    fn an_area_never_grouped_has_no_features_whatever_its_entries_carry() {
        let mut state = grouped();
        state.areas.get_mut("billing").unwrap().grouped_from = None;

        assert_eq!(state.sync_features(), vec!["billing/invoices"]);
        assert!(state.feature_of(&state.entries["invoice"]).is_none());
        assert_eq!(state.areas_needing_grouping(), vec!["billing"]);
    }

    #[test]
    fn a_grouping_is_stale_when_the_areas_parts_change_and_only_then() {
        type Change = fn(&mut State);
        let stale: [(&str, Change); 4] = [
            ("a part joined", |s| {
                s.entries.insert("walk-in".into(), part("walk-in", "Bookings", None));
            }),
            ("a part left", |s| {
                s.entries.remove("queue");
            }),
            ("a part was renamed", |s| s.entries.get_mut("queue").unwrap().name = "Queue for a table".into()),
            ("a part lost its prose", |s| s.entries.get_mut("queue").unwrap().what_it_does = None),
        ];

        for (what, change) in stale {
            let mut state = grouped();
            change(&mut state);

            assert_eq!(state.areas_needing_grouping(), vec!["bookings"], "{what}");
        }

        let mut state = grouped();
        state.entries.get_mut("queue").unwrap().what_it_does = Some("Other words.".into());
        state.entries.get_mut("queue").unwrap().group = Some("Table booking".into());

        assert!(state.areas_needing_grouping().is_empty(), "prose and feature names are not what a grouping is made from");

        for entry in state.entries.values_mut() {
            entry.what_it_does = None;
        }
        state.areas.get_mut("billing").unwrap().grouped_from = None;

        assert!(state.areas_needing_grouping().is_empty(), "nothing to group by yet");
    }

    #[test]
    fn a_feature_page_is_stale_when_its_own_parts_text_changes() {
        let mut state = grouped();

        for id in state.features.keys().cloned().collect::<Vec<_>>() {
            let hash = state.feature_input_hash(&id);
            let feature = state.features.get_mut(&id).unwrap();
            feature.doc = DocStatus::Written;
            feature.written_from = Some(hash);
        }

        assert!(state.features_needing_write().is_empty());

        let area = state.area_input_hash("bookings");
        let other_area = state.area_input_hash("billing");
        state.entries.get_mut("slots").unwrap().what_it_does = Some("Shows the free times.".into());

        assert_eq!(state.features_needing_write(), vec!["bookings/table-booking"]);
        assert_ne!(state.area_input_hash("bookings"), area);
        assert_eq!(state.area_input_hash("billing"), other_area);

        state.features.get_mut("bookings/waitlist").unwrap().what_it_is = Some("Waitlist is the queue.".into());
        assert_ne!(state.area_input_hash("bookings"), area, "an area page quotes what each feature is");
    }

    #[test]
    fn an_area_page_is_stale_when_the_area_is_renamed_or_a_part_changes_kind() {
        let mut state = grouped();
        let written_from = state.area_input_hash("bookings");

        for entry in state.entries.values_mut().filter(|e| e.area.as_deref() == Some("Bookings")) {
            entry.area = Some("BOOKINGS".into());
        }
        state.sync_areas();

        assert_eq!(state.areas["bookings"].name, "BOOKINGS");
        assert_ne!(state.area_input_hash("bookings"), written_from, "the page's prompt names the area");

        let written_from = state.area_input_hash("bookings");
        state.entries.get_mut("queue").unwrap().kind = Some(EntryKind::System);

        assert_ne!(state.area_input_hash("bookings"), written_from, "the page's prompt says which parts are systems");
    }

    #[test]
    fn the_second_look_is_owed_to_settled_entries_not_looked_at_and_not_written() {
        let mut state = State::new();
        let entry = |slug: &str| Entry { slug: slug.into(), ..Entry::default() };

        state.entries.insert("placed".into(), entry("placed"));
        state.entries.insert("looked".into(), Entry { looked: true, ..entry("looked") });
        state.entries.insert("draft".into(), Entry { provisional: true, ..entry("draft") });
        // From a map made before the look was recorded: its doc stands.
        state.entries.insert("written".into(), Entry { what_it_does: Some("Does it.".into()), ..entry("written") });

        assert_eq!(state.second_look_scope(), ["placed".to_string()].into());
    }

    #[test]
    fn a_map_saved_before_features_loads_with_none() {
        let area: Area = serde_json::from_str(r#"{"slug": "core", "name": "Core", "summary": null, "written_from": null}"#).unwrap();
        let entry: Entry = serde_json::from_str(
            r#"{"slug": "a", "name": "A", "kind": null, "sources": [], "what_it_does": null, "how_it_works": null, "doc": "pending", "error": null, "entry_points": [], "uses": [], "used_by": [], "flags": [], "test_files": [], "last_changed": null, "deprecated": []}"#,
        )
        .unwrap();

        assert_eq!(area.grouped_from, None);
        assert!(!entry.looked);

        let with_groups: Area = serde_json::from_str(r#"{"slug": "core", "name": "Core", "summary": "Kept.", "groups": {"Everyday": "A paragraph."}, "written_from": null}"#).unwrap();

        assert_eq!(with_groups.summary.as_deref(), Some("Kept."), "the paragraphs area pages carried per group are dropped on load");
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
