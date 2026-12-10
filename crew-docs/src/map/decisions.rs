use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::graph::candidates::CandidateKind;
use crate::map::model::{DocStatus, Entry, EntryKind, State};
use crate::util::{plain_title, slugify, MAX_SLUG};

/// What the lead (or the script, without a model) needs to know about one candidate group.
#[derive(Debug, Clone, Serialize)]
pub struct CandidateInfo {
    pub id: String,
    pub source: String,
    pub kind: CandidateKind,
    #[serde(skip)]
    pub unit_ids: Vec<String>,
    pub lines: u32,
    pub files: Vec<String>,
    pub entry_points: Vec<String>,
    pub routes: Vec<String>,
    pub symbols: Vec<String>,
    pub directory: Option<String>,
    /// For a part of one oversized group cut by folder: the id of its first part.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part_of: Option<String>,
    /// Existing entries this candidate shares routes, flags or model names with.
    pub evidence: Vec<Evidence>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Evidence {
    pub entry: String,
    pub reason: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct LeadDecision {
    pub entries: Vec<DecisionEntry>,
    #[serde(default)]
    pub file_moves: Vec<FileMove>,
    #[serde(default)]
    pub unassigned: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct DecisionEntry {
    pub slug: String,
    pub name: String,
    pub kind: EntryKind,
    pub existing: bool,
    pub candidates: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct FileMove {
    /// `source:path`
    pub file: String,
    pub slug: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedEntry {
    pub slug: String,
    pub name: String,
    pub kind: EntryKind,
    pub existing: bool,
    pub candidates: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub entries: Vec<PlannedEntry>,
    pub file_moves: Vec<(String, String)>,
}

/// Checks a decision against the candidates it was given and the entries that exist. Model output is
/// untrusted: anything that does not fit is rejected with the reasons, never repaired.
/// The most code of one source that an entry may be given by merging candidates. One writer reads one
/// entry; past this its doc would describe code it never saw.
pub const MAX_ENTRY_LINES: u32 = 4500;

pub fn validate(
    decision: &LeadDecision,
    candidates: &[CandidateInfo],
    state: &State,
) -> Result<Plan, Vec<String>> {
    let mut errors = Vec::new();
    let known: HashMap<&str, &CandidateInfo> =
        candidates.iter().map(|c| (c.id.as_str(), c)).collect();
    let mut assigned: BTreeMap<&str, usize> = BTreeMap::new();
    let mut taken: BTreeSet<String> = state.entries.keys().cloned().collect();
    let mut planned = Vec::new();
    let mut slug_map: HashMap<&str, String> = HashMap::new();
    let mut seen_slugs: BTreeSet<&str> = BTreeSet::new();

    for entry in &decision.entries {
        for id in &entry.candidates {
            if !known.contains_key(id.as_str()) {
                errors.push(format!("entry {} lists unknown candidate {id}", entry.slug));
            }

            *assigned.entry(id.as_str()).or_default() += 1;
        }

        let name = clean_name(&entry.name);

        if name.is_empty() {
            errors.push(format!("entry {} has an empty name", entry.slug));
        }

        if !seen_slugs.insert(entry.slug.as_str()) {
            errors.push(format!("slug {} is used by two entries; give each entry its own slug", entry.slug));
        }

        let slug = if entry.existing {
            if !state.entries.contains_key(&entry.slug) {
                errors.push(format!("entry {} is marked existing but no such entry exists", entry.slug));
            }

            entry.slug.clone()
        } else {
            let base = slugify(if entry.slug.trim().is_empty() { &name } else { &entry.slug });
            let unique = unique_slug(&base, &taken);
            taken.insert(unique.clone());
            unique
        };

        // Code joining an entry takes that entry's kind, whatever the decision called it.
        let kind = state.entries.get(&slug).filter(|_| entry.existing).map(|e| e.kind()).unwrap_or(entry.kind);
        // Counted per source: a writer gives every source its share of the code it reads, so a backend
        // feature and the client screens that use it fit in one entry where two backend features do not.
        let mut lines: BTreeMap<&str, (u32, usize)> = BTreeMap::new();

        for candidate in entry.candidates.iter().filter_map(|id| known.get(id.as_str())) {
            let of_source = lines.entry(candidate.source.as_str()).or_default();
            of_source.0 += candidate.lines;
            of_source.1 += 1;
        }

        if entry.existing {
            for unit in state.units_of(&slug) {
                if let Some(of_source) = lines.get_mut(unit.source.as_str()) {
                    of_source.0 += unit.lines;
                }
            }
        }

        for (source, (total, merged)) in lines {
            if merged > 1 && total > MAX_ENTRY_LINES {
                errors.push(format!(
                    "entry {} would hold {total} lines of {source} code, more than one doc can describe (limit {MAX_ENTRY_LINES} per source); split it into several entries named for what each part does",
                    entry.slug
                ));
            }
        }

        slug_map.insert(entry.slug.as_str(), slug.clone());
        planned.push(PlannedEntry {
            slug,
            name,
            kind,
            existing: entry.existing,
            candidates: entry.candidates.clone(),
        });
    }

    for id in &decision.unassigned {
        if !known.contains_key(id.as_str()) {
            errors.push(format!("unassigned lists unknown candidate {id}"));
        }

        *assigned.entry(id.as_str()).or_default() += 1;
    }

    for candidate in candidates {
        let count = assigned.get(candidate.id.as_str()).copied().unwrap_or(0);
        let optional = matches!(candidate.kind, CandidateKind::Leftover(_));

        if count > 1 {
            errors.push(format!("candidate {} is assigned more than once", candidate.id));
        } else if count == 0 && !optional {
            errors.push(format!("candidate {} is not assigned to any entry", candidate.id));
        }
    }

    let files: BTreeSet<String> = candidates
        .iter()
        .flat_map(|c| c.files.iter().map(move |f| format!("{}:{f}", c.source)))
        .collect();
    let mut moves = Vec::new();

    for file_move in &decision.file_moves {
        if !files.contains(&file_move.file) {
            errors.push(format!("file_moves names {} which is not in these candidates", file_move.file));
            continue;
        }

        let target = slug_map
            .get(file_move.slug.as_str())
            .cloned()
            .or_else(|| state.entries.contains_key(&file_move.slug).then(|| file_move.slug.clone()));

        match target {
            Some(slug) => moves.push((file_move.file.clone(), slug)),
            None => errors.push(format!("file_moves targets unknown entry {}", file_move.slug)),
        }
    }

    for entry in &planned {
        let receives_move = moves.iter().any(|(_, slug)| slug == &entry.slug);

        if !entry.existing && entry.candidates.is_empty() && !receives_move {
            errors.push(format!("new entry {} has no code", entry.slug));
        }
    }

    if errors.is_empty() {
        Ok(Plan { entries: planned, file_moves: moves })
    } else {
        Err(errors)
    }
}

fn clean_name(name: &str) -> String {
    plain_title(name, MAX_NAME)
}

/// The longest name an entry carries.
const MAX_NAME: usize = 80;

fn unique_slug(base: &str, taken: &BTreeSet<String>) -> String {
    if !taken.contains(base) {
        return base.to_string();
    }

    // Shorten the base so the suffixed slug still survives `slugify` and the store's safety check.
    (2..)
        .map(|n| {
            let suffix = format!("-{n}");
            let room = MAX_SLUG.saturating_sub(suffix.len());
            let stem: String = base.chars().take(room).collect();
            format!("{}{suffix}", stem.trim_end_matches('-'))
        })
        .find(|s| !taken.contains(s))
        .expect("an unused suffix exists")
}

/// Fits a decision made beside others into the map as it now is. A new entry whose slug an earlier
/// part of the same source just created is the same capability named twice: it joins that entry,
/// unless together they would be too large, in which case it stays an entry of its own.
pub fn settle(
    decision: &LeadDecision,
    candidates: &[CandidateInfo],
    state: &State,
    created: &BTreeSet<String>,
) -> Result<Plan, Vec<String>> {
    let mut joined = decision.clone();

    for entry in joined.entries.iter_mut().filter(|e| !e.existing) {
        let slug = slugify(&entry.slug);

        if created.contains(&slug) {
            entry.existing = true;
            entry.slug = slug;
        }
    }

    fit(&joined, candidates, state).or_else(|_| fit(decision, candidates, state))
}

/// An entry below this many lines is worth a second look, when it is also far smaller than its
/// neighbours: in a small repo every entry is small and none of them is odd.
const VERY_SMALL_LINES: u32 = 150;
const VERY_SMALL_SHARE: u32 = 8;

/// New feature entries that hold very little code next to the others in the same answer, each with a
/// request to fold it into the capability it supports. Not an error: a feature can be small.
pub fn very_small(decision: &LeadDecision, candidates: &[CandidateInfo]) -> Vec<String> {
    let lines_of: HashMap<&str, u32> = candidates.iter().map(|c| (c.id.as_str(), c.lines)).collect();
    let sized: Vec<(&DecisionEntry, u32)> = decision
        .entries
        .iter()
        .filter(|e| !e.existing && !e.candidates.is_empty())
        .map(|e| (e, e.candidates.iter().filter_map(|id| lines_of.get(id.as_str())).sum()))
        .collect();
    let mut sizes: Vec<u32> = sized.iter().map(|(_, lines)| *lines).collect();
    sizes.sort_unstable();
    let median = sizes.get(sizes.len() / 2).copied().unwrap_or(0);

    sized
        .into_iter()
        .filter(|(entry, lines)| entry.kind == EntryKind::Feature && *lines < VERY_SMALL_LINES && lines * VERY_SMALL_SHARE < median)
        .map(|(entry, lines)| {
            format!(
                "entry {} holds only {lines} lines, far less than the others: fold its candidates into the entry they support, new or existing, as a section of that doc. Keep it only if a product person would ask about it by itself",
                entry.slug
            )
        })
        .collect()
}

const TOO_LARGE: &str = " would hold ";
const NOT_ASSIGNED: &str = " is not assigned to any entry";
/// At most one group in this many may be left out by the lead and still be placed for it.
const MISSED_SHARE: usize = 5;

/// Validates a decision, and when size is the only thing wrong with it, makes room instead of failing:
/// code that would overfill an entry becomes an entry of its own next to it, and a new entry that is
/// still too large becomes one entry per group. Parts decided side by side can each fit and still
/// overfill an entry together, and a run must not stop on that.
pub fn fit(decision: &LeadDecision, candidates: &[CandidateInfo], state: &State) -> Result<Plan, Vec<String>> {
    let mut current = decision.clone();

    for _ in 0..3 {
        let errors = match validate(&current, candidates, state) {
            Ok(plan) => return Ok(plan),
            Err(errors) => errors,
        };
        let over: BTreeSet<String> = errors
            .iter()
            .filter_map(|e| e.strip_prefix("entry ")?.split_once(TOO_LARGE).map(|(slug, _)| slug.to_string()))
            .collect();

        let missed: BTreeSet<&str> = errors
            .iter()
            .filter_map(|e| e.strip_prefix("candidate ")?.strip_suffix(NOT_ASSIGNED))
            .collect();

        // A few forgotten groups are a slip; an answer that leaves out much of the code is not an answer.
        if over.len() + missed.len() != errors.len() || missed.len() * MISSED_SHARE > candidates.len() {
            return Err(errors);
        }

        current.entries = make_room(&current.entries, &over, state);
        place_missed(&mut current, &missed, candidates, state);
    }

    validate(&current, candidates, state)
}

/// A group the lead left out gets the script's placement, alone: one forgotten group is no reason to
/// throw away the rest of the answer.
fn place_missed(decision: &mut LeadDecision, missed: &BTreeSet<&str>, candidates: &[CandidateInfo], state: &State) {
    let left_out: Vec<CandidateInfo> = candidates.iter().filter(|c| missed.contains(c.id.as_str())).cloned().collect();
    let script = script_decision(&left_out, state);
    let mut used: BTreeSet<String> = state.entries.keys().cloned().collect();
    used.extend(decision.entries.iter().map(|e| slugify(&e.slug)));

    for mut entry in script.entries {
        if let Some(same) = decision.entries.iter_mut().find(|e| entry.existing && e.existing && slugify(&e.slug) == entry.slug) {
            same.candidates.append(&mut entry.candidates);
            continue;
        }

        if !entry.existing {
            entry.slug = unique_slug(&slugify(&entry.slug), &used);
            used.insert(entry.slug.clone());
        }

        decision.entries.push(entry);
    }

    decision.unassigned.extend(script.unassigned);
}

fn make_room(entries: &[DecisionEntry], over: &BTreeSet<String>, state: &State) -> Vec<DecisionEntry> {
    let mut used: BTreeSet<String> = state.entries.keys().cloned().collect();
    used.extend(entries.iter().map(|e| slugify(&e.slug)));
    let mut roomy = Vec::new();

    for entry in entries {
        if !over.contains(&entry.slug) {
            roomy.push(entry.clone());
            continue;
        }

        let base = slugify(&entry.slug);
        let name = state.entries.get(&base).map(|e| e.name.clone()).unwrap_or_else(|| entry.name.clone());
        // First a separate entry beside the full one; if that is still too much, one per group.
        let parts: Vec<Vec<String>> = match entry.existing {
            true => vec![entry.candidates.clone()],
            false => entry.candidates.iter().map(|c| vec![c.clone()]).collect(),
        };

        for candidates in parts {
            let number = (2..).find(|n| !used.contains(&format!("{base}-{n}"))).expect("a free number");
            let slug = format!("{base}-{number}");

            used.insert(slug.clone());
            roomy.push(DecisionEntry {
                slug,
                name: format!("{name} (part {number})"),
                kind: entry.kind,
                existing: false,
                candidates,
            });
        }
    }

    roomy
}

/// What one look over a source's new entries decided: which of them are one entry, and which need a
/// better name.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Reconciliation {
    #[serde(default)]
    pub merges: Vec<Merge>,
    #[serde(default)]
    pub renames: Vec<Rename>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Merge {
    pub into: String,
    pub others: Vec<String>,
    /// The name of the merged entry; empty keeps the name of `into`.
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Rename {
    pub slug: String,
    pub name: String,
}

/// Applies what one look over a source's new entries decided, piece by piece: a merge or rename that
/// does not hold is skipped and reported, and the rest still happens. Returns what was skipped.
pub fn reconcile(state: &mut State, decided: &Reconciliation, created: &BTreeSet<String>) -> Vec<String> {
    let mut skipped = Vec::new();
    let mut taken: BTreeSet<String> = BTreeSet::new();

    for merge in &decided.merges {
        let slugs: Vec<&String> = std::iter::once(&merge.into).chain(&merge.others).collect();

        if let Err(why) = mergeable(state, &slugs, created, &taken) {
            skipped.push(format!("merge into {}: {why}", merge.into));
            continue;
        }

        taken.extend(slugs.iter().map(|s| s.to_string()));

        for other in &merge.others {
            for unit in state.units.values_mut().filter(|u| u.entry.as_deref() == Some(other.as_str())) {
                unit.entry = Some(merge.into.clone());
                unit.written_fingerprint = None;
            }

            let gone = state.entries.remove(other).expect("checked");
            let kept = state.entries.get_mut(&merge.into).expect("checked");

            for source in gone.sources {
                if !kept.sources.contains(&source) {
                    kept.sources.push(source);
                }
            }

            for link in state.links.iter_mut() {
                if &link.from == other {
                    link.from = merge.into.clone();
                }

                if &link.to == other {
                    link.to = merge.into.clone();
                }
            }
        }

        rename(state, &merge.into, &merge.name);
    }

    for renamed in &decided.renames {
        match created.contains(&renamed.slug) && state.entries.contains_key(&renamed.slug) && is_product_name(&renamed.name) {
            true => rename(state, &renamed.slug, &renamed.name),
            false => skipped.push(format!("rename {}: not a new entry, or not a usable name", renamed.slug)),
        }
    }

    state.links.retain(|link| link.from != link.to);

    let renamed: Vec<&String> = decided.merges.iter().filter(|m| !m.name.trim().is_empty()).map(|m| &m.into).chain(decided.renames.iter().map(|r| &r.slug)).collect();

    for slug in renamed.into_iter().filter(|slug| created.contains(*slug)) {
        follow_name(state, slug);
    }

    skipped
}

/// Gives a renamed entry the slug its new name makes, so the file it is written to matches its title
/// ("checkout-2" renamed to "Refunds" becomes "refunds"). Only safe before the entry's first doc.
fn follow_name(state: &mut State, old: &str) {
    let Some(name) = state.entries.get(old).map(|e| e.name.clone()) else { return };
    let taken: BTreeSet<String> = state.entries.keys().filter(|slug| slug.as_str() != old).cloned().collect();
    let new = unique_slug(&slugify(&name), &taken);

    if new == old {
        return;
    }

    let mut entry = state.entries.remove(old).expect("checked");
    entry.slug = new.clone();
    state.entries.insert(new.clone(), entry);

    for unit in state.units.values_mut().filter(|u| u.entry.as_deref() == Some(old)) {
        unit.entry = Some(new.clone());
    }

    for link in state.links.iter_mut() {
        for end in [&mut link.from, &mut link.to] {
            if end == old {
                *end = new.clone();
            }
        }
    }
}

fn mergeable(state: &State, slugs: &[&String], created: &BTreeSet<String>, taken: &BTreeSet<String>) -> Result<(), String> {
    if slugs.len() < 2 || slugs.iter().collect::<BTreeSet<_>>().len() != slugs.len() {
        return Err("needs two or more different entries".into());
    }

    if let Some(slug) = slugs.iter().find(|s| !created.contains(**s) || !state.entries.contains_key(**s)) {
        return Err(format!("{slug} is not an entry created in this pass"));
    }

    if let Some(slug) = slugs.iter().find(|s| taken.contains(**s)) {
        return Err(format!("{slug} is already part of another merge"));
    }

    let kinds: BTreeSet<&str> = slugs.iter().map(|s| state.entries[*s].kind().folder()).collect();

    if kinds.len() > 1 {
        return Err("a feature and a system stay apart".into());
    }

    let mut lines: BTreeMap<&str, u32> = BTreeMap::new();

    for unit in state.units.values().filter(|u| u.entry.as_ref().is_some_and(|e| slugs.contains(&e))) {
        *lines.entry(unit.source.as_str()).or_default() += unit.lines;
    }

    match lines.into_iter().find(|(_, total)| *total > MAX_ENTRY_LINES) {
        Some((source, total)) => Err(format!("{total} lines of {source} code is more than one doc can describe")),
        None => Ok(()),
    }
}

fn rename(state: &mut State, slug: &str, name: &str) {
    if let Some(entry) = state.entries.get_mut(slug).filter(|_| is_product_name(name)) {
        entry.name = clean_name(name);
    }
}

/// A title a reader can use: not empty, not a path.
fn is_product_name(name: &str) -> bool {
    let name = name.trim();

    !clean_name(name).is_empty() && !name.contains('/') && !name.contains('\\')
}

/// Applies a validated plan: creates entries, claims each candidate's units, applies file moves, and
/// marks unassigned leftovers with why nobody owns them.
pub fn apply(state: &mut State, plan: &Plan, candidates: &[CandidateInfo], provisional: bool) {
    let by_id: HashMap<&str, &CandidateInfo> = candidates.iter().map(|c| (c.id.as_str(), c)).collect();
    let mut claimed_by: HashMap<&str, &str> = HashMap::new();

    for planned in &plan.entries {
        let sources: BTreeSet<String> = planned
            .candidates
            .iter()
            .filter_map(|id| by_id.get(id.as_str()).map(|c| c.source.clone()))
            .collect();
        let entry = state.entries.entry(planned.slug.clone()).or_insert_with(|| Entry {
            slug: planned.slug.clone(),
            name: planned.name.clone(),
            kind: Some(planned.kind),
            provisional,
            doc: DocStatus::Pending,
            ..Entry::default()
        });

        for source in sources {
            if !entry.sources.contains(&source) {
                entry.sources.push(source);
            }
        }

        if !provisional {
            entry.provisional = false;
        }


        for id in &planned.candidates {
            claimed_by.insert(id.as_str(), planned.slug.as_str());
        }
    }

    for candidate in candidates {
        let owner = claimed_by.get(candidate.id.as_str()).copied();
        let leftover = match candidate.kind {
            CandidateKind::Leftover(kind) if owner.is_none() => Some(kind),
            _ => None,
        };

        for unit_id in &candidate.unit_ids {
            if let Some(unit) = state.units.get_mut(unit_id) {
                // No doc was ever written for this unit in its new entry.
                if unit.entry.as_deref() != owner {
                    unit.written_fingerprint = None;
                }

                unit.entry = owner.map(str::to_string);
                unit.leftover = leftover;
            }
        }
    }

    for (file, slug) in &plan.file_moves {
        for candidate in candidates {
            for unit_id in &candidate.unit_ids {
                if crate::parse::units::file_key_of(unit_id) == file {
                    if let Some(unit) = state.units.get_mut(unit_id) {
                        if unit.entry.as_ref() != Some(slug) {
                            unit.written_fingerprint = None;
                        }

                        unit.entry = Some(slug.clone());
                        unit.leftover = None;
                    }
                }
            }
        }

        if let Some((source, _)) = file.split_once(':') {
            if let Some(entry) = state.entries.get_mut(slug) {
                if !entry.sources.iter().any(|s| s == source) {
                    entry.sources.push(source.to_string());
                }
            }
        }
    }
}

/// The boundaries the script would draw by itself (`--map-only`, or when the lead fails twice): every
/// feature and system candidate becomes an entry, attached to an existing entry when the evidence
/// points at exactly one; leftovers stay unowned.
pub fn script_decision(candidates: &[CandidateInfo], state: &State) -> LeadDecision {
    let mut entries = Vec::new();
    let mut used: BTreeSet<String> = state.entries.keys().cloned().collect();
    let mut unassigned = Vec::new();

    for candidate in candidates {
        let kind = match candidate.kind {
            CandidateKind::Feature => EntryKind::Feature,
            CandidateKind::System => EntryKind::System,
            CandidateKind::Leftover(_) => {
                unassigned.push(candidate.id.clone());
                continue;
            }
        };
        let targets: BTreeSet<&str> = candidate.evidence.iter().map(|e| e.entry.as_str()).collect();

        if targets.len() == 1 {
            let slug = targets.into_iter().next().expect("one target").to_string();
            // Code joining an entry takes that entry's kind: a client's shared helper that calls one
            // backend feature is part of that feature.
            let kind = state.entries.get(&slug).map(|e| e.kind()).unwrap_or(kind);

            if let Some(entry) = entries.iter_mut().find(|e: &&mut DecisionEntry| e.existing && e.slug == slug) {
                entry.candidates.push(candidate.id.clone());
                continue;
            }

            entries.push(DecisionEntry {
                slug: slug.clone(),
                name: slug,
                kind,
                existing: true,
                candidates: vec![candidate.id.clone()],
            });
            continue;
        }

        let name = script_name(candidate);
        let slug = unique_slug(&slugify(&name), &used);
        used.insert(slug.clone());
        entries.push(DecisionEntry {
            slug,
            name,
            kind,
            existing: false,
            candidates: vec![candidate.id.clone()],
        });
    }

    LeadDecision { entries, file_moves: Vec::new(), unassigned }
}

/// A readable placeholder name: the main route segment, else the first entry point, else the folder.
pub fn script_name(candidate: &CandidateInfo) -> String {
    let skip = ["api", "v1", "v2", "v3", "*"];
    let mut segments: Vec<String> = Vec::new();

    for route in &candidate.routes {
        let normalized = crate::graph::links::normalize_route(route);

        if let Some(segment) = normalized.split('/').find(|s| !s.is_empty() && !skip.contains(s)) {
            if !segments.iter().any(|s| s == segment) {
                segments.push(segment.to_string());
            }
        }
    }

    if !segments.is_empty() {
        return segments.into_iter().take(2).collect::<Vec<_>>().join(" & ");
    }

    if let Some(first) = candidate.entry_points.first() {
        return first.clone();
    }

    candidate
        .directory
        .clone()
        .unwrap_or_else(|| candidate.id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::candidates::LeftoverKind;
    use crate::map::model::UnitRecord;
    use crate::parse::units::UnitKind;

    fn candidate(id: &str, kind: CandidateKind, units: &[&str]) -> CandidateInfo {
        CandidateInfo {
            id: id.into(),
            source: "api".into(),
            kind,
            unit_ids: units.iter().map(|u| u.to_string()).collect(),
            lines: 10,
            files: units.iter().map(|u| u.split_once(':').unwrap().1.split('#').next().unwrap().to_string()).collect(),
            entry_points: vec![],
            routes: vec![],
            symbols: vec![],
            directory: None,
            part_of: None,
            evidence: vec![],
        }
    }

    fn state_with_units(ids: &[&str]) -> State {
        let mut state = State::new();

        for id in ids {
            state.units.insert(
                id.to_string(),
                UnitRecord {
                    id: id.to_string(),
                    source: "api".into(),
                    path: "x".into(),
                    name: id.to_string(),
                    qualified: id.to_string(),
                    kind: UnitKind::Function,
                    start_line: 1,
                    end_line: 1,
                    lines: 1,
                    fingerprint: "f".into(),
                    written_fingerprint: None,
                    entry: None,
                    state: Default::default(),
                    leftover: None,
                    deprecated: false,
                    file_level: false,
                },
            );
        }

        state
    }

    fn decision(json: &str) -> LeadDecision {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn valid_decision_merges_and_claims() {
        let candidates = vec![
            candidate("c0", CandidateKind::Feature, &["api:a.js#a~fn"]),
            candidate("c1", CandidateKind::Feature, &["api:b.js#b~fn"]),
            candidate("c2", CandidateKind::Leftover(LeftoverKind::Dead), &["api:c.js#c~fn"]),
        ];
        let mut state = state_with_units(&["api:a.js#a~fn", "api:b.js#b~fn", "api:c.js#c~fn"]);
        let d = decision(r#"{"entries":[{"slug":"tasks","name":"Tasks","kind":"feature","existing":false,"candidates":["c0","c1"]}],"unassigned":["c2"]}"#);

        let plan = validate(&d, &candidates, &state).unwrap();
        apply(&mut state, &plan, &candidates, false);

        assert_eq!(state.units["api:a.js#a~fn"].entry.as_deref(), Some("tasks"));
        assert_eq!(state.units["api:b.js#b~fn"].entry.as_deref(), Some("tasks"));
        assert_eq!(state.units["api:c.js#c~fn"].leftover, Some(LeftoverKind::Dead));
        assert_eq!(state.entries["tasks"].sources, vec!["api"]);
    }

    #[test]
    fn invalid_decisions_are_rejected_with_reasons() {
        let candidates = vec![
            candidate("c0", CandidateKind::Feature, &["api:a.js#a~fn"]),
            candidate("c1", CandidateKind::System, &["api:b.js#b~fn"]),
        ];
        let state = state_with_units(&[]);

        let dropped = validate(&decision(r#"{"entries":[{"slug":"a","name":"A","kind":"feature","existing":false,"candidates":["c0"]}]}"#), &candidates, &state);
        let twice = validate(&decision(r#"{"entries":[{"slug":"a","name":"A","kind":"feature","existing":false,"candidates":["c0","c1"]},{"slug":"b","name":"B","kind":"system","existing":false,"candidates":["c1"]}]}"#), &candidates, &state);
        let ghost = validate(&decision(r#"{"entries":[{"slug":"nope","name":"N","kind":"feature","existing":true,"candidates":["c0","c1","c9"]}]}"#), &candidates, &state);

        assert!(dropped.unwrap_err().iter().any(|e| e.contains("c1 is not assigned")));
        assert!(twice.unwrap_err().iter().any(|e| e.contains("c1 is assigned more than once")));
        let ghost = ghost.unwrap_err();
        assert!(ghost.iter().any(|e| e.contains("unknown candidate c9")));
        assert!(ghost.iter().any(|e| e.contains("no such entry")));
    }

    #[test]
    fn a_merge_too_large_for_one_doc_is_rejected() {
        let mut big = candidate("c0", CandidateKind::Feature, &["api:a.js#a~fn"]);
        let mut other = candidate("c1", CandidateKind::Feature, &["api:b.js#b~fn"]);
        big.lines = MAX_ENTRY_LINES - 100;
        other.lines = 200;
        let state = state_with_units(&[]);

        let merged = validate(&decision(r#"{"entries":[{"slug":"a","name":"A","kind":"feature","existing":false,"candidates":["c0","c1"]}]}"#), &[big.clone(), other.clone()], &state);
        let apart = validate(&decision(r#"{"entries":[{"slug":"a","name":"A","kind":"feature","existing":false,"candidates":["c0"]},{"slug":"b","name":"B","kind":"feature","existing":false,"candidates":["c1"]}]}"#), &[big.clone(), other], &state);
        // One group that is already too large cannot be cut by the lead: it stands, and the writer trims.
        big.lines = MAX_ENTRY_LINES * 2;
        let alone = validate(&decision(r#"{"entries":[{"slug":"a","name":"A","kind":"feature","existing":false,"candidates":["c0"]}]}"#), &[big], &state);

        assert!(merged.unwrap_err().iter().any(|e| e.contains("more than one doc can describe")));
        assert!(apart.is_ok());
        assert!(alone.is_ok());
    }

    #[test]
    fn the_size_limit_counts_each_source_on_its_own() {
        let mut backend = candidate("c0", CandidateKind::Feature, &["api:a.js#a~fn"]);
        let mut screens = candidate("c1", CandidateKind::Feature, &["web:b.js#b~fn"]);
        backend.lines = MAX_ENTRY_LINES - 100;
        screens.lines = MAX_ENTRY_LINES - 100;
        screens.source = "web".into();

        let both = validate(&decision(r#"{"entries":[{"slug":"a","name":"A","kind":"feature","existing":false,"candidates":["c0","c1"]}]}"#), &[backend, screens], &state_with_units(&[]));

        assert!(both.is_ok(), "a backend feature and its client screens are one entry: {both:?}");
    }

    #[test]
    fn an_entry_that_is_only_too_large_gets_room_instead_of_failing() {
        let mut one = candidate("c0", CandidateKind::Feature, &["api:a.js#a~fn"]);
        let mut two = candidate("c1", CandidateKind::Feature, &["api:b.js#b~fn"]);
        one.lines = MAX_ENTRY_LINES - 100;
        two.lines = MAX_ENTRY_LINES - 100;
        let merged = decision(r#"{"entries":[{"slug":"calls","name":"Calls","kind":"feature","existing":false,"candidates":["c0","c1"]}]}"#);
        let candidates = [one, two];
        let state = state_with_units(&["api:a.js#a~fn", "api:b.js#b~fn"]);

        assert!(validate(&merged, &candidates, &state).is_err());

        let plan = fit(&merged, &candidates, &state).unwrap();

        assert_eq!(plan.entries.len(), 2);
        assert!(plan.entries.iter().all(|e| e.candidates.len() == 1));
        // Anything else wrong with a decision still fails.
        let unknown = decision(r#"{"entries":[{"slug":"calls","name":"Calls","kind":"feature","existing":false,"candidates":["c0","c9"]}]}"#);

        assert!(fit(&unknown, &candidates, &state).is_err());
        // A group the lead forgot is placed alone, and the rest of the answer stands.
        let forgot = decision(r#"{"entries":[{"slug":"calls","name":"Calls","kind":"feature","existing":false,"candidates":["c0"]}]}"#);
        let mut many: Vec<CandidateInfo> = candidates.to_vec();
        many.extend((2..6).map(|n| candidate(&format!("c{n}"), CandidateKind::Feature, &["api:a.js#a~fn"])));
        let rest = decision(r#"{"entries":[{"slug":"calls","name":"Calls","kind":"feature","existing":false,"candidates":["c0"]},{"slug":"other","name":"Other","kind":"feature","existing":false,"candidates":["c2"]},{"slug":"o3","name":"O3","kind":"feature","existing":false,"candidates":["c3"]},{"slug":"o4","name":"O4","kind":"feature","existing":false,"candidates":["c4"]},{"slug":"o5","name":"O5","kind":"feature","existing":false,"candidates":["c5"]}]}"#);
        let placed = fit(&rest, &many, &state).unwrap();

        assert_eq!(placed.entries.len(), 6);
        // Leaving out half of the code is not a slip.
        assert!(fit(&forgot, &candidates, &state).is_err());
    }

    #[test]
    fn a_reconciliation_merges_and_renames_what_holds_and_skips_the_rest() {
        let groups = [
            candidate("c0", CandidateKind::Feature, &["api:a.js#a~fn"]),
            candidate("c1", CandidateKind::Feature, &["api:b.js#b~fn"]),
            candidate("c2", CandidateKind::System, &["api:c.js#c~fn"]),
        ];
        let mut state = state_with_units(&["api:a.js#a~fn", "api:b.js#b~fn", "api:c.js#c~fn"]);
        let plan = validate(&decision(r#"{"entries":[
            {"slug":"call-screen","name":"Call screen","kind":"feature","existing":false,"candidates":["c0"]},
            {"slug":"in-call-view","name":"src/calling","kind":"feature","existing":false,"candidates":["c1"]},
            {"slug":"audio","name":"Audio","kind":"system","existing":false,"candidates":["c2"]}]}"#), &groups, &state).unwrap();
        apply(&mut state, &plan, &groups, false);
        let created: BTreeSet<String> = state.entries.keys().cloned().collect();
        let decided: Reconciliation = serde_json::from_str(r#"{"merges":[
            {"into":"call-screen","others":["in-call-view"],"name":"In-call screen"},
            {"into":"call-screen","others":["audio"],"name":""},
            {"into":"audio","others":["nowhere"],"name":""}],
            "renames":[{"slug":"audio","name":"Call audio"},{"slug":"audio","name":"src/audio"}]}"#).unwrap();

        let skipped = reconcile(&mut state, &decided, &created);

        // A renamed entry's slug follows its name, and its code and links follow the slug.
        assert_eq!(state.entries.keys().collect::<Vec<_>>(), vec!["call-audio", "in-call-screen"]);
        assert_eq!(state.entries["in-call-screen"].name, "In-call screen");
        assert_eq!(state.entries["in-call-screen"].slug, "in-call-screen");
        assert_eq!(state.entries["call-audio"].name, "Call audio");
        assert_eq!(state.units["api:b.js#b~fn"].entry.as_deref(), Some("in-call-screen"));
        assert_eq!(state.units["api:c.js#c~fn"].entry.as_deref(), Some("call-audio"));
        assert_eq!(skipped.len(), 3, "{skipped:?}");
    }

    #[test]
    fn a_feature_far_smaller_than_its_neighbours_is_sent_back_once() {
        let mut big = candidate("c0", CandidateKind::Feature, &["api:a.js#a~fn"]);
        let mut other = candidate("c1", CandidateKind::Feature, &["api:b.js#b~fn"]);
        let mut crumb = candidate("c2", CandidateKind::Feature, &["api:c.js#c~fn"]);
        big.lines = 1200;
        other.lines = 900;
        crumb.lines = 12;
        let split = decision(r#"{"entries":[
            {"slug":"calls","name":"Calls","kind":"feature","existing":false,"candidates":["c0"]},
            {"slug":"plans","name":"Plans","kind":"feature","existing":false,"candidates":["c1"]},
            {"slug":"caption","name":"Caption","kind":"feature","existing":false,"candidates":["c2"]}]}"#);

        let small = very_small(&split, &[big.clone(), other.clone(), crumb.clone()]);

        assert_eq!(small.len(), 1);
        assert!(small[0].starts_with("entry caption "));
        // In a small repo every entry is small, and none is sent back.
        big.lines = 40;
        other.lines = 30;

        assert!(very_small(&split, &[big, other, crumb]).is_empty());
    }

    #[test]
    fn parts_decided_side_by_side_join_on_the_same_slug() {
        let first = [candidate("c0", CandidateKind::Feature, &["api:a.js#a~fn"])];
        let second = [candidate("c1", CandidateKind::Feature, &["api:b.js#b~fn"])];
        let mut state = state_with_units(&["api:a.js#a~fn", "api:b.js#b~fn"]);
        let mut created = BTreeSet::new();

        let one = settle(&decision(r#"{"entries":[{"slug":"reports","name":"Reports","kind":"feature","existing":false,"candidates":["c0"]}]}"#), &first, &state, &created).unwrap();
        created.extend(one.entries.iter().map(|e| e.slug.clone()));
        apply(&mut state, &one, &first, false);

        let two = settle(&decision(r#"{"entries":[{"slug":"reports","name":"Reports","kind":"feature","existing":false,"candidates":["c1"]}]}"#), &second, &state, &created).unwrap();
        apply(&mut state, &two, &second, false);

        assert_eq!(state.entries.keys().collect::<Vec<_>>(), vec!["reports"]);
        // An entry that was there before this pass is someone else's: the name is taken, not joined.
        let other = settle(&decision(r#"{"entries":[{"slug":"reports","name":"Reports","kind":"feature","existing":false,"candidates":["c1"]}]}"#), &second, &state, &BTreeSet::new()).unwrap();

        assert_ne!(other.entries[0].slug, "reports");
    }

    #[test]
    fn suffixed_long_slugs_stay_safe() {
        let base = slugify(&"very long feature name ".repeat(5));
        let taken: BTreeSet<String> = [base.clone()].into();
        let second = unique_slug(&base, &taken);

        assert_ne!(second, base);
        assert!(second.ends_with("-2"));
        assert_eq!(slugify(&second), second);
    }

    #[test]
    fn model_slugs_cannot_escape_or_collide() {
        let candidates = vec![
            candidate("c0", CandidateKind::Feature, &["api:a.js#a~fn"]),
            candidate("c1", CandidateKind::Feature, &["api:b.js#b~fn"]),
        ];
        let mut state = state_with_units(&[]);
        state.entries.insert("tasks".into(), Entry { slug: "tasks".into(), ..Entry::default() });
        let d = decision(r#"{"entries":[{"slug":"../../etc/passwd","name":"X","kind":"feature","existing":false,"candidates":["c0"]},{"slug":"tasks","name":"Tasks","kind":"feature","existing":false,"candidates":["c1"]}]}"#);

        let plan = validate(&d, &candidates, &state).unwrap();
        let slugs: Vec<&str> = plan.entries.iter().map(|e| e.slug.as_str()).collect();

        assert_eq!(slugs, vec!["etc-passwd", "tasks-2"]);
    }

    #[test]
    fn file_moves_split_a_candidate() {
        let candidates = vec![candidate("c0", CandidateKind::Feature, &["api:a.js#a~fn", "api:b.js#b~fn"])];
        let mut state = state_with_units(&["api:a.js#a~fn", "api:b.js#b~fn"]);
        let d = decision(r#"{"entries":[{"slug":"a","name":"A","kind":"feature","existing":false,"candidates":["c0"]},{"slug":"b","name":"B","kind":"feature","existing":false,"candidates":[]}],"file_moves":[{"file":"api:b.js","slug":"b"}]}"#);

        let plan = validate(&d, &candidates, &state).unwrap();
        apply(&mut state, &plan, &candidates, false);

        assert_eq!(state.units["api:a.js#a~fn"].entry.as_deref(), Some("a"));
        assert_eq!(state.units["api:b.js#b~fn"].entry.as_deref(), Some("b"));
    }

    #[test]
    fn script_decision_names_and_attaches_by_evidence() {
        let mut routes = candidate("c0", CandidateKind::Feature, &["api:a.js#a~fn"]);
        routes.routes = vec!["/api/tasks/:id".into(), "/api/tasks".into(), "/reminders".into()];
        let mut linked = candidate("c1", CandidateKind::Feature, &["api:b.js#b~fn"]);
        linked.evidence = vec![Evidence { entry: "sync".into(), reason: "same route /sync".into() }];
        let dead = candidate("c2", CandidateKind::Leftover(LeftoverKind::Dead), &["api:c.js#c~fn"]);

        let d = script_decision(&[routes, linked, dead], &State::new());

        assert_eq!(d.entries[0].name, "tasks & reminders");
        assert!(d.entries[1].existing);
        assert_eq!(d.entries[1].slug, "sync");
        assert_eq!(d.unassigned, vec!["c2"]);
    }
}
