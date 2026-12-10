//! What a candidate shares with entries that already exist, as the lead reads it: the routes, events
//! and names that link its code to theirs, directly or through the code it calls.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::graph::candidates::Candidate;
use crate::graph::entry_points::EntryPoint;
use crate::graph::links::{SignalKind, SignalMatch};
use crate::graph::reach::{Corpus, Graph};
use crate::map::decisions::{CandidateInfo, Evidence};
use crate::map::model::State;
use crate::parse::units::TOP_LEVEL;

pub fn matches_by_unit(matches: &[SignalMatch]) -> HashMap<usize, Vec<&SignalMatch>> {
    let mut by_unit: HashMap<usize, Vec<&SignalMatch>> = HashMap::new();

    for m in matches {
        by_unit.entry(m.a).or_default().push(m);
        by_unit.entry(m.b).or_default().push(m);
    }

    by_unit
}

const EVIDENCE_ENTRIES: usize = 6;
const REASONS_PER_ENTRY: usize = 3;
const SYMBOLS_PER_FILE: usize = 8;
const FILES_WITH_SYMBOLS: usize = 80;

/// One thing a candidate shares with an entry: the kind of link, whether it holds only through code
/// the candidate calls, and the shared value.
type SharedLink = (SignalKind, bool, String);

/// How far below a candidate a link still speaks for it: screen → data hook → API function.
const THROUGH_DEPTH: usize = 3;
/// Code with more callers than this serves everyone (a session lookup, the current organization) and
/// says nothing about which feature a caller belongs to.
const THROUGH_MAX_CALLERS: usize = 8;

/// The code a candidate calls outside itself, a few steps down, leaving out what everything calls.
fn called_below(corpus: &Corpus, graph: &Graph, candidate: &Candidate) -> BTreeSet<usize> {
    let own: BTreeSet<usize> = candidate.units.iter().copied().collect();
    let mut found: BTreeSet<usize> = BTreeSet::new();
    let mut frontier: Vec<usize> = candidate.units.clone();

    for _ in 0..THROUGH_DEPTH {
        let mut next = Vec::new();

        for &from in &frontier {
            for &to in &graph.exact_out[from] {
                let specific = graph.incoming[to].len() <= THROUGH_MAX_CALLERS;

                if specific && !own.contains(&to) && corpus.unit(to).source == candidate.source && found.insert(to) {
                    next.push(to);
                }
            }
        }

        frontier = next;
    }

    found
}

pub fn candidate_info(
    corpus: &Corpus,
    graph: &Graph,
    entry_points: &[EntryPoint],
    candidate: &Candidate,
    state: &State,
    by_unit: &HashMap<usize, Vec<&SignalMatch>>,
) -> CandidateInfo {
    let mut files = BTreeSet::new();
    let mut per_file: BTreeMap<String, Vec<String>> = BTreeMap::new();
    // entry → what it shares with this candidate (and whether only through code it calls), strongest
    // kind of link first
    let mut shared: BTreeMap<String, BTreeSet<SharedLink>> = BTreeMap::new();
    let mut lines = 0u32;

    for &u in &candidate.units {
        let unit = corpus.unit(u);
        files.insert(unit.path.clone());
        lines += unit.own_lines;

        if unit.name != TOP_LEVEL {
            let names = per_file.entry(unit.path.clone()).or_default();

            if names.len() < SYMBOLS_PER_FILE {
                names.push(unit.qualified.clone());
            }
        }

        for m in by_unit.get(&u).into_iter().flatten() {
            let other = if m.a == u { m.b } else { m.a };
            let Some(entry) = state.units.get(&corpus.unit(other).id).and_then(|r| r.entry.clone()) else { continue };
            shared.entry(entry).or_default().insert((m.kind, false, m.value.clone()));
        }
    }

    // A screen rarely makes its own requests: it calls an API function or a data hook that does. The
    // routes and events that code shares with an entry speak for the screen too.
    for u in called_below(corpus, graph, candidate) {
        for m in by_unit.get(&u).into_iter().flatten().filter(|m| matches!(m.kind, SignalKind::Route | SignalKind::WireName)) {
            let other = if m.a == u { m.b } else { m.a };
            let Some(entry) = state.units.get(&corpus.unit(other).id).and_then(|r| r.entry.clone()) else { continue };
            let links = shared.entry(entry).or_default();

            if !links.contains(&(m.kind, false, m.value.clone())) {
                links.insert((m.kind, true, m.value.clone()));
            }
        }
    }

    // The entries with the strongest and most links first, a few reasons each: ten routes to one entry
    // must not hide that another entry is linked too.
    let mut ranked: Vec<(&String, &BTreeSet<SharedLink>)> = shared.iter().collect();
    ranked.sort_by_key(|(entry, links)| (links.iter().next().map(|(kind, _, _)| *kind), std::cmp::Reverse(links.len()), *entry));
    let evidence: Vec<Evidence> = ranked
        .into_iter()
        .take(EVIDENCE_ENTRIES)
        .map(|(entry, links)| {
            let mut reasons: Vec<String> = links
                .iter()
                .take(REASONS_PER_ENTRY)
                .map(|(kind, through, value)| match through {
                    true => format!("{} (through code it calls)", kind.reason(value)),
                    false => kind.reason(value),
                })
                .collect();

            if links.len() > REASONS_PER_ENTRY {
                reasons.push(format!("and {} more", links.len() - REASONS_PER_ENTRY));
            }

            Evidence { entry: entry.clone(), reason: reasons.join("; ") }
        })
        .collect();

    let symbols = per_file
        .into_iter()
        .take(FILES_WITH_SYMBOLS)
        .map(|(file, names)| format!("{file}: {}", names.join(", ")))
        .collect();
    let eps: Vec<&EntryPoint> = candidate.entry_points.iter().map(|&e| &entry_points[e]).collect();

    CandidateInfo {
        id: candidate.id.clone(),
        source: candidate.source.clone(),
        kind: candidate.kind,
        unit_ids: candidate.units.iter().map(|&u| corpus.unit(u).id.clone()).collect(),
        lines,
        files: files.into_iter().collect(),
        entry_points: eps.iter().map(|e| e.label.clone()).collect(),
        routes: eps.iter().filter_map(|e| e.route.clone()).collect(),
        symbols,
        directory: candidate.directory.clone(),
        part_of: candidate.part_of.clone(),
        evidence,
    }
}
