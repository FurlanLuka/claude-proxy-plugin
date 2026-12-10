use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::graph::entry_points::{EntryPoint, EntryPointKind};
use crate::graph::links::SignalMatch;
use crate::graph::reach::{Corpus, Graph};
use crate::map::model::{Link, State};

pub struct AssembleInput<'a> {
    pub corpus: &'a Corpus,
    pub graph: &'a Graph,
    pub entry_points: &'a [EntryPoint],
    pub matches: &'a [SignalMatch],
    /// source → path → date of the last commit touching it.
    pub dates: &'a HashMap<String, HashMap<String, String>>,
}

/// Recomputes everything the script owns in an entry's doc: entry points, what it uses and what uses
/// it, flags, tests, last change, deprecated parts, and cross-repo links with their reasons.
pub fn assemble(state: &mut State, input: &AssembleInput) {
    let AssembleInput { corpus, graph, entry_points, matches, dates } = *input;
    let owner_of = |u: usize| -> Option<String> {
        state.units.get(&corpus.unit(u).id).and_then(|r| r.entry.clone())
    };
    let owners: Vec<Option<String>> = (0..corpus.len()).map(owner_of).collect();

    let mut eps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut uses: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut used_by: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    // entry → entry it calls → called definition → how often
    let mut called: BTreeMap<String, BTreeMap<String, BTreeMap<String, u32>>> = BTreeMap::new();
    let mut flags: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut tests: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut last: BTreeMap<String, String> = BTreeMap::new();
    let mut deprecated: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    // A root is code nothing scanned calls, grouped by folder: where the script started reading, not a
    // way into the product a reader could use.
    for ep in entry_points.iter().filter(|ep| ep.kind != EntryPointKind::Root) {
        for &seed in &ep.seeds {
            if let Some(slug) = &owners[seed] {
                eps.entry(slug.clone()).or_default().insert(ep.label.clone());
            }
        }
    }

    for u in 0..corpus.len() {
        let unit = corpus.unit(u);

        for &v in &graph.exact_out[u] {
            let Some(target) = &owners[v] else { continue };

            if unit.is_test {
                tests.entry(target.clone()).or_default().insert(unit.path.clone());
            } else if let Some(source) = &owners[u] {
                if source != target {
                    uses.entry(source.clone()).or_default().insert(target.clone());
                    used_by.entry(target.clone()).or_default().insert(source.clone());
                    *called
                        .entry(source.clone())
                        .or_default()
                        .entry(target.clone())
                        .or_default()
                        .entry(corpus.unit(v).qualified.clone())
                        .or_default() += 1;
                }
            }
        }

        let Some(slug) = &owners[u] else { continue };

        flags.entry(slug.clone()).or_default().extend(unit.flags.iter().cloned());

        if unit.deprecated {
            deprecated.entry(slug.clone()).or_default().insert(unit.qualified.clone());
        }

        if let Some(date) = dates.get(&unit.source).and_then(|d| d.get(&unit.path)) {
            let current = last.entry(slug.clone()).or_default();

            if date > current {
                *current = date.clone();
            }
        }
    }

    let mut links = BTreeSet::new();

    for m in matches {
        if let (Some(a), Some(b)) = (&owners[m.a], &owners[m.b]) {
            let reason = m.kind.reason(&m.value);

            if a != b {
                let (from, to) = if a < b { (a, b) } else { (b, a) };
                links.insert(Link { from: from.clone(), to: to.clone(), reason });
            } else {
                // Two repos' code in one entry: record why they belong together.
                let mut sources = [corpus.unit(m.a).source.as_str(), corpus.unit(m.b).source.as_str()];
                sources.sort_unstable();
                links.insert(Link {
                    from: a.clone(),
                    to: a.clone(),
                    reason: format!("{} and {} joined: {reason}", sources[0], sources[1]),
                });
            }
        }
    }

    let to_vec = |map: &mut BTreeMap<String, BTreeSet<String>>, slug: &str| -> Vec<String> {
        map.remove(slug).map(|s| s.into_iter().collect()).unwrap_or_default()
    };

    for (slug, entry) in state.entries.iter_mut() {
        entry.entry_points = to_vec(&mut eps, slug);
        entry.uses = to_vec(&mut uses, slug);
        entry.used_by = to_vec(&mut used_by, slug);
        entry.calls = called.remove(slug).unwrap_or_default().into_iter().map(|(to, names)| (to, most_called(names))).collect();
        entry.flags = to_vec(&mut flags, slug);
        entry.test_files = to_vec(&mut tests, slug);
        entry.deprecated = to_vec(&mut deprecated, slug);
        entry.last_changed = last.remove(slug);
    }

    state.links = links.into_iter().collect();
}

const NAMES_PER_USE: usize = 4;

fn most_called(names: BTreeMap<String, u32>) -> crate::map::model::Called {
    let count = names.values().sum();
    let mut ranked: Vec<(String, u32)> = names.into_iter().filter(|(name, _)| name != crate::parse::units::TOP_LEVEL).collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));

    crate::map::model::Called { count, names: ranked.into_iter().take(NAMES_PER_USE).map(|(name, _)| name).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::entry_points::detect;
    use crate::graph::links::cross_source_matches;
    use crate::graph::reach::tests::corpus;
    use crate::graph::reach::{build_graph, NameIndex};
    use crate::map::catchup::sync_units;
    use crate::map::model::Entry;

    #[test]
    fn derives_uses_tests_flags_and_links() {
        let c = corpus(&[
            ("api", "routes.js", "router.post('/tasks/:id/remind', remind)\n"),
            ("api", "remind.js", "function remind() { if (flagOn('smart')) send() }\n"),
            ("api", "mail.js", "function send() {}\n"),
            ("api", "remind.test.js", "function t() { remind() }\n"),
            ("ios", "Api.swift", "func remindTask() { post(\"/tasks/\\(id)/remind\") }\n"),
        ]);
        let names = NameIndex::new(&c);
        let graph = build_graph(&c, &names);
        let eps = detect(&c, &graph, &names, &[]);
        let matches = cross_source_matches(&c, &eps, &HashMap::new());
        let mut state = State::new();
        sync_units(&mut state, &c);
        for slug in ["reminders", "mail", "ios-reminders"] {
            state.entries.insert(slug.into(), Entry { slug: slug.into(), ..Entry::default() });
        }
        for (id, slug) in [
            ("api:routes.js#<top>", "reminders"),
            ("api:remind.js#remind~fn", "reminders"),
            ("api:mail.js#send~fn", "mail"),
            ("ios:Api.swift#remindTask~fn", "ios-reminders"),
        ] {
            state.units.get_mut(id).unwrap().entry = Some(slug.into());
        }
        let dates = HashMap::from([(
            "api".to_string(),
            HashMap::from([("remind.js".to_string(), "2026-11-20".to_string()), ("routes.js".to_string(), "2026-10-01".to_string())]),
        )]);

        assemble(&mut state, &AssembleInput { corpus: &c, graph: &graph, entry_points: &eps, matches: &matches, dates: &dates });

        let reminders = &state.entries["reminders"];
        assert_eq!(reminders.uses, vec!["mail"]);
        assert_eq!(reminders.entry_points, vec!["POST /tasks/:id/remind"]);
        assert_eq!(reminders.flags, vec!["smart"]);
        assert_eq!(reminders.test_files, vec!["remind.test.js"]);
        assert_eq!(reminders.last_changed.as_deref(), Some("2026-11-20"));
        assert_eq!(state.entries["mail"].used_by, vec!["reminders"]);
        assert_eq!(
            state.links,
            vec![Link { from: "ios-reminders".into(), to: "reminders".into(), reason: "same route /tasks/*/remind".into() }]
        );
    }
}
