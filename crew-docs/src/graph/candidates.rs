use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::graph::entry_points::EntryPoint;
use crate::graph::reach::{Corpus, Graph};

/// Below this overlap an entry point starts its own group.
pub const OVERLAP_MIN: f64 = 0.5;
/// The overlap needed when the handlers live in different folders. A folder is a hint about what
/// belongs together: two folders that only share a few lookups are two features.
pub const OVERLAP_ACROSS_FOLDERS: f64 = 0.8;
/// Unreached code that calls itself in a cluster this big is likely started by something we missed.
pub const MISSED_ENTRY_MIN: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum LeftoverKind {
    /// Nothing reaches it and it reaches nothing: likely dead.
    Dead,
    /// A connected cluster nothing reaches: an entry point the script did not recognise.
    MissedEntry,
    /// No grammar for the language, so no call graph.
    FileLevel,
}

impl LeftoverKind {
    pub fn describe(self) -> &'static str {
        match self {
            Self::Dead => "nothing reaches it (likely dead)",
            Self::MissedEntry => "unreached cluster (likely a missed entry point)",
            Self::FileLevel => "file-level only (no grammar)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateKind {
    Feature,
    System,
    Leftover(LeftoverKind),
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub id: String,
    pub source: String,
    pub kind: CandidateKind,
    pub units: Vec<usize>,
    /// Indices into the entry point list.
    pub entry_points: Vec<usize>,
    pub directory: Option<String>,
    /// Set on the parts of one call-graph group that was too large for a single doc and was cut by
    /// folder: the id of the first part.
    pub part_of: Option<String>,
}

pub struct GroupInput<'a> {
    pub corpus: &'a Corpus,
    pub graph: &'a Graph,
    pub entry_points: &'a [EntryPoint],
    /// Reach set per entry point (same order).
    pub reach: &'a [Vec<usize>],
    pub source: &'a str,
    /// Units that still need an owner. Claimed units are left alone.
    pub eligible: &'a HashSet<usize>,
    /// Offset for candidate ids, so ids stay unique across sources in one run.
    pub first_id: usize,
}

/// Turns entry points and their reach into feature, system and leftover candidates for one source.
///
/// Units reached from many entry points are shared code: they go to the system pool before grouping,
/// so a utility used everywhere cannot glue unrelated features together. Entry points then join the
/// group whose combined reach they overlap most, else start their own. Overlap is measured on the code
/// *below* the handlers (their own seeds left out) as shared / smaller set, because two routes of one
/// feature have distinct handlers but call the same service. A unit reached by exactly one group is
/// that feature's; reached by several, it is system code.
pub fn group(input: &GroupInput) -> Vec<Candidate> {
    let GroupInput { corpus, graph, entry_points, reach, source, eligible, first_id } = *input;
    let in_source = |u: usize| eligible.contains(&u) && corpus.unit(u).source == source;
    let eps: Vec<usize> = (0..entry_points.len())
        .filter(|&e| entry_points[e].source == source)
        .filter(|&e| reach[e].iter().any(|&u| in_source(u)))
        .collect();

    let mut fan_in: HashMap<usize, usize> = HashMap::new();

    for &e in &eps {
        for &u in reach[e].iter().filter(|&&u| in_source(u)) {
            *fan_in.entry(u).or_default() += 1;
        }
    }

    let threshold = 3usize.max((eps.len() as f64 * 0.2).ceil() as usize);
    let pool: HashSet<usize> = fan_in
        .iter()
        .filter(|(_, &n)| n >= threshold)
        .map(|(&u, _)| u)
        .collect();

    let reduced: Vec<BTreeSet<usize>> = eps
        .iter()
        .map(|&e| {
            reach[e]
                .iter()
                .copied()
                .filter(|&u| in_source(u) && !pool.contains(&u))
                .collect()
        })
        .collect();
    let below: Vec<BTreeSet<usize>> = eps
        .iter()
        .zip(&reduced)
        .map(|(&e, set)| {
            set.iter()
                .copied()
                .filter(|u| !entry_points[e].seeds.contains(u))
                .collect()
        })
        .collect();

    let mut order: Vec<usize> = (0..eps.len()).collect();
    order.sort_by(|&a, &b| {
        let (ea, eb) = (&entry_points[eps[a]], &entry_points[eps[b]]);
        ea.path.cmp(&eb.path).then(ea.label.cmp(&eb.label))
    });

    let folders_of = |e: usize| -> BTreeSet<String> {
        entry_points[e].seeds.iter().map(|&u| directory_of(&corpus.unit(u).path)).collect()
    };
    // (entry points, all units reached, units below the handlers)
    let mut groups: Vec<(Vec<usize>, BTreeSet<usize>, BTreeSet<usize>)> = Vec::new();
    let mut group_folders: Vec<BTreeSet<String>> = Vec::new();

    for i in order {
        let folders = folders_of(eps[i]);
        let best = groups
            .iter()
            .enumerate()
            .map(|(g, (_, _, group_below))| (g, overlap(corpus, &below[i], group_below)))
            .filter(|(g, score)| {
                let needed = if group_folders[*g].is_disjoint(&folders) { OVERLAP_ACROSS_FOLDERS } else { OVERLAP_MIN };

                *score >= needed
            })
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));

        match best {
            Some((g, _)) => {
                groups[g].0.push(eps[i]);
                groups[g].1.extend(reduced[i].iter().copied());
                groups[g].2.extend(below[i].iter().copied());
                group_folders[g].extend(folders);
            }
            None => {
                groups.push((vec![eps[i]], reduced[i].clone(), below[i].clone()));
                group_folders.push(folders);
            }
        }
    }

    let mut reached_by: HashMap<usize, BTreeSet<usize>> = HashMap::new();

    for (g, (_, union, _)) in groups.iter().enumerate() {
        for &u in union {
            reached_by.entry(u).or_default().insert(g);
        }
    }

    let mut feature_units: Vec<Vec<usize>> = vec![Vec::new(); groups.len()];
    let mut system_by_dir: BTreeMap<String, Vec<usize>> = BTreeMap::new();

    for &u in fan_in.keys() {
        match reached_by.get(&u) {
            Some(gs) if gs.len() == 1 && !pool.contains(&u) => {
                feature_units[*gs.iter().next().expect("one group")].push(u);
            }
            _ => system_by_dir.entry(directory_of(&corpus.unit(u).path)).or_default().push(u),
        }
    }

    let mut candidates = Vec::new();
    let mut next_id = first_id;
    let mut push = |kind, units: Vec<usize>, entry_points: Vec<usize>, directory: Option<String>| {
        let whole = matches!(kind, CandidateKind::Leftover(_));
        let parts = if whole { vec![units] } else { split_by_size(corpus, units, MAX_CANDIDATE_LINES) };
        let first = format!("c{next_id}");
        let cut = parts.len() > 1;

        for mut units in parts {
            units.sort_unstable();
            // A route or screen stays with the part that holds its handler.
            let own_eps: Vec<usize> = entry_points
                .iter()
                .copied()
                .filter(|&e| !cut || input.entry_points[e].seeds.iter().any(|seed| units.binary_search(seed).is_ok()))
                .collect();
            let folder = if cut { common_folder(corpus, &units) } else { directory.clone() };
            candidates.push(Candidate {
                id: format!("c{next_id}"),
                source: source.to_string(),
                kind,
                units,
                entry_points: own_eps,
                directory: folder,
                part_of: cut.then(|| first.clone()),
            });
            next_id += 1;
        }
    };

    for (g, units) in feature_units.into_iter().enumerate() {
        if !units.is_empty() {
            push(CandidateKind::Feature, units, groups[g].0.clone(), None);
        }
    }

    for (dir, units) in system_by_dir {
        push(CandidateKind::System, units, Vec::new(), Some(dir));
    }

    let unreached: Vec<usize> = (0..corpus.len())
        .filter(|&u| in_source(u) && !fan_in.contains_key(&u) && !corpus.unit(u).is_test)
        .collect();

    for (kind, units, dir) in leftovers(corpus, graph, &unreached) {
        push(CandidateKind::Leftover(kind), units, Vec::new(), dir);
    }

    candidates
}

/// The most code one candidate may hold: about what a writer can read in one prompt. A larger group
/// is cut along its folders, so every doc is written from code its writer actually saw.
pub const MAX_CANDIDATE_LINES: u32 = 3000;

fn lines_of(corpus: &Corpus, units: &[usize]) -> u32 {
    units.iter().map(|&u| corpus.unit(u).own_lines).sum()
}

fn common_folder(corpus: &Corpus, units: &[usize]) -> Option<String> {
    let mut folders = units.iter().map(|&u| directory_of(&corpus.unit(u).path));
    let first = folders.next()?;
    let mut common: Vec<&str> = first.split('/').collect();

    for folder in folders {
        let parts: Vec<&str> = folder.split('/').collect();
        let same = common.iter().zip(&parts).take_while(|(a, b)| a == b).count();
        common.truncate(same);
    }

    Some(if common.is_empty() { ".".to_string() } else { common.join("/") })
}

/// Cuts a group larger than `max` lines into parts along its folder tree: sub-folders first, then
/// files, packing small neighbours together so a part is as close to `max` as its folders allow. A
/// single file larger than `max` stays whole.
pub fn split_by_size(corpus: &Corpus, units: Vec<usize>, max: u32) -> Vec<Vec<usize>> {
    if lines_of(corpus, &units) <= max {
        return vec![units];
    }

    let depth = common_folder(corpus, &units).map(|f| if f == "." { 0 } else { f.split('/').count() }).unwrap_or(0);
    // Next path component below the common folder → units; a file directly in it is its own group.
    let mut children: BTreeMap<String, Vec<usize>> = BTreeMap::new();

    for &u in &units {
        let key = corpus.unit(u).path.split('/').take(depth + 1).collect::<Vec<_>>().join("/");
        children.entry(key).or_default().push(u);
    }

    if children.len() == 1 {
        // One file (or one path) holds everything: nothing left to cut along.
        return vec![units];
    }

    let mut parts: Vec<Vec<usize>> = Vec::new();
    let mut open: Vec<usize> = Vec::new();

    for (_, child) in children {
        if lines_of(corpus, &child) > max {
            if !open.is_empty() {
                parts.push(std::mem::take(&mut open));
            }

            parts.extend(split_by_size(corpus, child, max));
            continue;
        }

        if !open.is_empty() && lines_of(corpus, &open) + lines_of(corpus, &child) > max {
            parts.push(std::mem::take(&mut open));
        }

        open.extend(child);
    }

    if !open.is_empty() {
        parts.push(open);
    }

    parts
}

/// How much of the smaller side's code both sides reach, by lines: sharing a three-line lookup says
/// little, sharing the service that does the work says a lot. Empty on either side means nothing in
/// common.
fn overlap(corpus: &Corpus, a: &BTreeSet<usize>, b: &BTreeSet<usize>) -> f64 {
    let lines = |units: &mut dyn Iterator<Item = usize>| -> u32 { units.map(|u| corpus.unit(u).own_lines.max(1)).sum() };
    let smaller = lines(&mut a.iter().copied()).min(lines(&mut b.iter().copied()));

    if smaller == 0 {
        return 0.0;
    }

    f64::from(lines(&mut a.intersection(b).copied())) / f64::from(smaller)
}

pub fn directory_of(path: &str) -> String {
    path.rsplit_once('/')
        .map(|(dir, _)| dir.to_string())
        .unwrap_or_else(|| ".".into())
}

/// Splits unreached units into file-level files, missed-entry clusters and likely-dead code.
fn leftovers(
    corpus: &Corpus,
    graph: &Graph,
    unreached: &[usize],
) -> Vec<(LeftoverKind, Vec<usize>, Option<String>)> {
    let set: HashSet<usize> = unreached.iter().copied().collect();
    let mut file_level: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut dead: BTreeMap<String, Vec<usize>> = BTreeMap::new();

    for &u in unreached {
        if corpus.file_of(u).file_level {
            file_level.entry(directory_of(&corpus.unit(u).path)).or_default().push(u);
            seen.insert(u);
        }
    }

    for &start in unreached {
        if seen.contains(&start) {
            continue;
        }

        let mut component = vec![start];
        let mut stack = vec![start];
        seen.insert(start);

        while let Some(u) = stack.pop() {
            for &v in graph.out[u].iter().chain(graph.incoming[u].iter()) {
                if set.contains(&v) && seen.insert(v) && !corpus.file_of(v).file_level {
                    component.push(v);
                    stack.push(v);
                }
            }
        }

        if component.len() >= MISSED_ENTRY_MIN {
            let dir = directory_of(&corpus.unit(start).path);
            out.push((LeftoverKind::MissedEntry, component, Some(dir)));
        } else {
            for u in component {
                dead.entry(directory_of(&corpus.unit(u).path)).or_default().push(u);
            }
        }
    }

    for (dir, units) in dead {
        out.push((LeftoverKind::Dead, units, Some(dir)));
    }

    for (dir, units) in file_level {
        out.push((LeftoverKind::FileLevel, units, Some(dir)));
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::entry_points::detect;
    use crate::graph::reach::tests::{corpus, idx};
    use crate::graph::reach::{build_graph, reach, NameIndex};

    struct Grouped {
        corpus: Corpus,
        candidates: Vec<Candidate>,
    }

    fn grouped(files: &[(&str, &str, &str)]) -> Grouped {
        let c = corpus(files);
        let names = NameIndex::new(&c);
        let graph = build_graph(&c, &names);
        let eps = detect(&c, &graph, &names, &[]);
        let all_seeds: HashSet<usize> = eps.iter().flat_map(|e| e.seeds.iter().copied()).collect();
        let reaches: Vec<Vec<usize>> = eps
            .iter()
            .map(|e| {
                let others: HashSet<usize> =
                    all_seeds.iter().copied().filter(|s| !e.seeds.contains(s)).collect();
                reach(&c, &graph, &e.seeds, &others)
            })
            .collect();
        let eligible: HashSet<usize> = (0..c.len()).collect();
        let candidates = group(&GroupInput {
            corpus: &c,
            graph: &graph,
            entry_points: &eps,
            reach: &reaches,
            source: "api",
            eligible: &eligible,
            first_id: 0,
        });

        Grouped { corpus: c, candidates }
    }

    fn owner_kind(g: &Grouped, name: &str) -> (CandidateKind, String) {
        let u = idx(&g.corpus, name);
        let c = g.candidates.iter().find(|c| c.units.contains(&u)).expect("claimed");

        (c.kind, c.id.clone())
    }

    const TASK_APP: &[(&str, &str, &str)] = &[
        (
            "api",
            "routes.js",
            "app.post('/tasks', createTask)\napp.put('/tasks/:id', updateTask)\napp.post('/tasks/:id/remind', remindTask)\napp.get('/export', exportCsv)\n",
        ),
        (
            "api",
            "tasks.js",
            "function createTask() { saveTask(); log() }\nfunction updateTask() { saveTask(); validateTask(); log() }\nfunction saveTask() { db() }\nfunction validateTask() {}\n",
        ),
        ("api", "reminders.js", "function remindTask() { sendEmail(); log() }\n"),
        ("api", "export.js", "function exportCsv() { toCsv(); log() }\nfunction toCsv() {}\n"),
        ("api", "lib/email.js", "function sendEmail() { db() }\n"),
        ("api", "lib/db.js", "function db() {}\nfunction log() {}\n"),
        ("api", "old.js", "function legacy() {}\n"),
    ];

    #[test]
    fn task_app_splits_into_features_and_systems() {
        let g = grouped(TASK_APP);

        let (create_kind, create_group) = owner_kind(&g, "createTask");
        let (_, update_group) = owner_kind(&g, "updateTask");
        let (_, save_group) = owner_kind(&g, "saveTask");
        let (_, remind_group) = owner_kind(&g, "remindTask");
        let (log_kind, _) = owner_kind(&g, "log");
        let (legacy_kind, _) = owner_kind(&g, "legacy");

        assert_eq!(create_kind, CandidateKind::Feature);
        assert_eq!(create_group, update_group);
        assert_eq!(create_group, save_group);
        assert_ne!(create_group, remind_group);
        assert_eq!(log_kind, CandidateKind::System);
        assert_eq!(legacy_kind, CandidateKind::Leftover(LeftoverKind::Dead));
    }

    #[test]
    fn every_eligible_non_test_unit_lands_in_exactly_one_candidate() {
        let g = grouped(TASK_APP);
        let mut counts: HashMap<usize, usize> = HashMap::new();

        for c in &g.candidates {
            for &u in &c.units {
                *counts.entry(u).or_default() += 1;
            }
        }

        for u in 0..g.corpus.len() {
            assert_eq!(counts.get(&u).copied().unwrap_or(0), 1, "{}", g.corpus.unit(u).id);
        }
    }

    #[test]
    fn a_group_too_large_for_one_doc_is_cut_along_its_folders() {
        let big = |name: &str| format!("export function {name}() {{\n{}}}\n", "  work();\n".repeat(40));
        let c = corpus(&[
            ("s", "src/syntax/parse/a.ts", big("a").as_str()),
            ("s", "src/syntax/parse/b.ts", big("b").as_str()),
            ("s", "src/syntax/render/c.ts", big("c").as_str()),
            ("s", "src/syntax/render/d.ts", big("d").as_str()),
            ("s", "src/syntax/e.ts", big("e").as_str()),
        ]);
        let all: Vec<usize> = (0..c.len()).collect();
        let parts = split_by_size(&c, all.clone(), 100);
        let folders: Vec<Option<String>> = parts.iter().map(|p| common_folder(&c, p)).collect();

        assert_eq!(parts.iter().map(Vec::len).sum::<usize>(), all.len());
        assert!(parts.iter().all(|p| lines_of(&c, p) <= 100));
        assert_eq!(
            folders,
            vec![Some("src/syntax".to_string()), Some("src/syntax/parse".to_string()), Some("src/syntax/render".to_string())]
        );
        assert_eq!(split_by_size(&c, all.clone(), 10_000), vec![all]);
    }

    #[test]
    fn missed_entry_cluster_is_flagged() {
        let mut files = TASK_APP.to_vec();
        files.push((
            "api",
            "worker/consumer.js",
            "function a() { b() }\nfunction b() { c() }\nfunction c() { d() }\nfunction d() { e() }\nfunction e() {}\n",
        ));
        let g = grouped(&files);

        assert_eq!(
            owner_kind(&g, "c").0,
            CandidateKind::Leftover(LeftoverKind::MissedEntry)
        );
    }
}
