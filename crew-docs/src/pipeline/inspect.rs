use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;

use anyhow::Result;

use crate::config::Config;
use crate::graph::entry_points::EntryPointKind;
use crate::map::model::State;
use crate::pipeline::run::Snapshot;
use crate::pipeline::scan;

/// How many entry points, routes or neighbours one section lists.
const LISTED: usize = 12;

/// What the script alone sees in the sources: no map is read or written and no model is called. For
/// checking why code was or was not connected before spending anything.
pub fn run(config: &Config, unit: Option<&str>) -> Result<String> {
    let snapshot = scan::read_sources(config, &mut State::new(), &|_| {})?;

    Ok(match unit {
        Some(pattern) => explain(&snapshot, pattern),
        None => summary(&snapshot),
    })
}

fn summary(snapshot: &Snapshot) -> String {
    let Snapshot { corpus, graph, entry_points, reach, matches, .. } = snapshot;
    let mut out = String::new();
    let sources: Vec<&str> = snapshot.heads.iter().map(|h| h.source.as_str()).collect();
    let reached: HashSet<usize> = reach.iter().flatten().copied().collect();

    for source in sources {
        let units: Vec<usize> = (0..corpus.len()).filter(|&u| corpus.unit(u).source == source && !corpus.unit(u).is_test).collect();
        let lines: u64 = units.iter().map(|&u| u64::from(corpus.unit(u).own_lines)).sum();
        let reached_lines: u64 =
            units.iter().filter(|u| reached.contains(u)).map(|&u| u64::from(corpus.unit(u).own_lines)).sum();
        let edges: usize = units.iter().map(|&u| graph.out[u].len()).sum();
        let exact: usize = units.iter().map(|&u| graph.exact_out[u].len()).sum();
        let mut kinds: BTreeMap<EntryPointKind, usize> = BTreeMap::new();

        for ep in entry_points.iter().filter(|e| e.source == source) {
            *kinds.entry(ep.kind).or_default() += 1;
        }

        let _ = writeln!(out, "{source}: {} units, {lines} lines", units.len());
        let _ = writeln!(
            out,
            "  reached from an entry point: {reached_lines} lines ({:.1}%)",
            100.0 * reached_lines as f64 / lines.max(1) as f64
        );
        let _ = writeln!(out, "  edges: {edges} followed, {exact} exact");
        let _ = writeln!(out, "  entry points: {kinds:?}");

        let mut unreached: BTreeMap<String, u64> = BTreeMap::new();

        for &u in units.iter().filter(|u| !reached.contains(u)) {
            let unit = corpus.unit(u);
            let folder: Vec<&str> = unit.path.split('/').take(4).collect();
            *unreached.entry(folder.join("/")).or_default() += u64::from(unit.own_lines);
        }

        let mut unreached: Vec<(u64, String)> = unreached.into_iter().map(|(folder, lines)| (lines, folder)).collect();
        unreached.sort_by(|a, b| b.cmp(a));

        for (lines, folder) in unreached.iter().take(LISTED) {
            let _ = writeln!(out, "    not reached: {lines} lines in {folder}");
        }

        for ep in entry_points.iter().filter(|e| e.source == source && e.route.is_some()).take(LISTED) {
            let _ = writeln!(out, "    {} → {} ({})", ep.label, ep.mounted.join(" | "), ep.path);
        }
    }

    let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();

    for m in matches {
        *by_kind.entry(format!("{:?}", m.kind)).or_default() += 1;
    }

    let _ = writeln!(out, "links between sources: {by_kind:?}");

    // By pair of sources and kind, with a few examples of each.
    let mut by_pair: BTreeMap<(String, String, String), Vec<String>> = BTreeMap::new();

    for m in matches {
        let (a, b) = (corpus.unit(m.a), corpus.unit(m.b));
        let (first, second) = if a.source <= b.source { (a, b) } else { (b, a) };
        by_pair
            .entry((first.source.clone(), second.source.clone(), format!("{:?}", m.kind)))
            .or_default()
            .push(format!("{} ↔ {} ({})", first.id, second.id, m.value));
    }

    for ((a, b, kind), examples) in by_pair {
        let _ = writeln!(out, "  {a} ↔ {b}, {kind}: {}", examples.len());

        for example in examples.iter().step_by((examples.len() / LISTED).max(1)).take(LISTED) {
            let _ = writeln!(out, "    {example}");
        }
    }

    out
}

fn explain(snapshot: &Snapshot, pattern: &str) -> String {
    let Snapshot { corpus, graph, entry_points, reach, .. } = snapshot;
    let mut out = String::new();
    let found: Vec<usize> = (0..corpus.len()).filter(|&u| corpus.unit(u).id.contains(pattern)).take(LISTED).collect();

    if found.is_empty() {
        return format!("no unit id contains {pattern}\n");
    }

    for u in found {
        let unit = corpus.unit(u);
        let _ = writeln!(out, "{} ({} lines)", unit.id, unit.own_lines);
        let reaching: Vec<&str> = entry_points
            .iter()
            .zip(reach)
            .filter(|(_, units)| units.binary_search(&u).is_ok())
            .map(|(ep, _)| ep.label.as_str())
            .take(LISTED)
            .collect();
        let _ = writeln!(out, "  reached from: {reaching:?}");
        let _ = writeln!(out, "  routes: {:?}", unit.routes);

        for (label, list) in [("called by", &graph.incoming[u]), ("calls", &graph.out[u])] {
            let ids: Vec<&str> = list.iter().take(LISTED).map(|&v| corpus.unit(v).id.as_str()).collect();
            let _ = writeln!(out, "  {label} ({}): {ids:#?}", list.len());
        }
    }

    out
}
