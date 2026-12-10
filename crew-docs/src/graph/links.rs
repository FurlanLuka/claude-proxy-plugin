use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::graph::entry_points::EntryPoint;
use crate::graph::reach::Corpus;
use crate::graph::routes;
use crate::parse::units::{ParsedUnit, UnitKind};

/// Type names too generic to say two repos share a concept.
const GENERIC_TYPES: &[&str] = &[
    "Error", "Result", "Config", "Props", "State", "View", "App", "Main", "Test", "Context",
    "Request", "Response", "Data", "Model", "Item", "Base", "Utils", "Helper", "Service", "Client",
    "Manager", "Options", "Settings", "Event", "Handler", "Delegate", "Coordinator", "Router",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SignalKind {
    Route,
    Flag,
    TypeName,
    /// An event, message type, topic or operation name both sides spell the same way.
    WireName,
}

impl SignalKind {
    pub fn reason(self, value: &str) -> String {
        match self {
            Self::Route => format!("same route {value}"),
            Self::Flag => format!("same flag {value}"),
            Self::TypeName => format!("same model name {value}"),
            Self::WireName => format!("same event or message name {value}"),
        }
    }
}

/// Route params in any style (`:id`, `{id}`, `\(id)`, `${id}`, `<id>`) become `*`, so a backend route
/// and the client call that hits it compare equal.
pub fn normalize_route(route: &str) -> String {
    let path = route.split(['?', '#']).next().unwrap_or(route);
    let segments: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|segment| {
            let is_param = segment.starts_with(':')
                || segment.starts_with('{')
                || segment.starts_with('<')
                || segment.starts_with('$')
                || segment.contains("\\(")
                || segment.contains("${");

            if is_param {
                "*".to_string()
            } else {
                segment.to_ascii_lowercase()
            }
        })
        .collect();

    format!("/{}", segments.join("/"))
}

pub fn signals_of(unit: &ParsedUnit) -> Vec<(SignalKind, String)> {
    let mut signals: Vec<(SignalKind, String)> = Vec::new();

    for route in &unit.routes {
        let normalized = normalize_route(route);

        if normalized.len() > 1 {
            signals.push((SignalKind::Route, normalized));
        }
    }

    for flag in &unit.flags {
        signals.push((SignalKind::Flag, flag.clone()));
    }

    let is_model = matches!(unit.kind, UnitKind::Class | UnitKind::Interface | UnitKind::Type);

    if is_model && unit.name.len() >= 4 && !GENERIC_TYPES.contains(&unit.name.as_str()) {
        signals.push((SignalKind::TypeName, unit.name.clone()));
    }

    for name in unit.wire_names.iter().filter(|name| !unit.flags.contains(name)) {
        signals.push((SignalKind::WireName, name.clone()));
    }

    signals.sort();
    signals.dedup();
    signals
}

/// A pair of units in different sources that share a signal.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SignalMatch {
    pub a: usize,
    pub b: usize,
    pub kind: SignalKind,
    pub value: String,
}

/// The most served routes one client path may match before the match says nothing.
const MAX_ROUTE_MATCHES: usize = 3;
/// A wire name used in more places than this in one source is a common word there (a log tag, a
/// translation key), not one feature's event.
const MAX_WIRE_NAME_USES: usize = 3;

/// Units in different sources that share a signal.
///
/// Flags and model names match on equality. A route matches only between code that *serves* it (a
/// route entry point, with its full mounted path) and code in another source that *calls* it: a path
/// string in the code, or an endpoint name that a table maps to a path (`aliased`). The served side is
/// the handler, so a client call lands on the handler's entry.
pub fn cross_source_matches(
    corpus: &Corpus,
    entry_points: &[EntryPoint],
    aliased: &HashMap<usize, BTreeSet<String>>,
) -> Vec<SignalMatch> {
    let mut by_signal: BTreeMap<(SignalKind, String), Vec<usize>> = BTreeMap::new();
    // (normalized full route, serving unit)
    let mut served: Vec<(String, usize)> = Vec::new();

    for ep in entry_points {
        let Some(route) = &ep.route else { continue };
        let full: Vec<&String> = if ep.mounted.is_empty() { vec![route] } else { ep.mounted.iter().collect() };

        for route in full {
            let normalized = normalize_route(route);

            if normalized.len() > 1 {
                served.extend(ep.seeds.iter().map(|&seed| (normalized.clone(), seed)));
            }
        }
    }

    served.sort();
    served.dedup();

    let mut matches = BTreeSet::new();
    let index = routes::by_last_word(&served);

    for i in 0..corpus.len() {
        let unit = corpus.unit(i);

        if unit.is_test {
            continue;
        }

        let mut called: BTreeSet<String> = unit.routes.iter().map(|r| normalize_route(r)).collect();
        called.extend(aliased.get(&i).into_iter().flatten().map(|r| normalize_route(r)));

        for path in called.iter().filter(|p| p.len() > 1) {
            let Some(candidates) = routes::last_word(path).and_then(|word| index.get(word)) else { continue };
            let hits: Vec<&(String, usize)> = candidates
                .iter()
                .filter(|(route, server)| corpus.unit(*server).source != unit.source && routes::same_endpoint(route, path))
                .collect();
            // The longest served route wins: `/tasks/*/remind` under `/v1` beats an unmounted `/*/remind`.
            let segments = |route: &str| route.split('/').filter(|s| !s.is_empty()).count();
            let longest = hits.iter().map(|(route, _)| segments(route).min(segments(path))).max().unwrap_or(0);
            let hits: Vec<&(String, usize)> =
                hits.into_iter().filter(|(route, _)| segments(route).min(segments(path)) == longest).collect();
            let distinct: BTreeSet<&String> = hits.iter().map(|(route, _)| route).collect();

            if distinct.len() > MAX_ROUTE_MATCHES {
                continue;
            }

            for (route, server) in hits {
                matches.insert(SignalMatch { a: i.min(*server), b: i.max(*server), kind: SignalKind::Route, value: route.clone() });
            }
        }

        for signal in signals_of(unit).into_iter().filter(|(kind, _)| *kind != SignalKind::Route) {
            by_signal.entry(signal).or_default().push(i);
        }
    }

    for units in by_signal.values_mut() {
        units.sort_unstable();
        units.dedup();
    }

    for ((kind, value), units) in by_signal {
        if kind == SignalKind::WireName {
            let mut per_source: BTreeMap<&str, usize> = BTreeMap::new();

            for &u in &units {
                *per_source.entry(corpus.unit(u).source.as_str()).or_default() += 1;
            }

            if per_source.values().any(|&n| n > MAX_WIRE_NAME_USES) {
                continue;
            }
        }

        for (n, &a) in units.iter().enumerate() {
            for &b in &units[n + 1..] {
                if corpus.unit(a).source != corpus.unit(b).source {
                    matches.insert(SignalMatch { a: a.min(b), b: a.max(b), kind, value: value.clone() });
                }
            }
        }
    }

    matches.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::entry_points::detect;
    use crate::graph::reach::tests::{corpus, idx};
    use crate::graph::reach::{build_graph, NameIndex};

    #[test]
    fn route_styles_normalize_to_one_shape() {
        assert_eq!(normalize_route("/tasks/:id/remind"), "/tasks/*/remind");
        assert_eq!(normalize_route("/tasks/{id}/remind"), "/tasks/*/remind");
        assert_eq!(normalize_route("/tasks/\\(task.id)/remind"), "/tasks/*/remind");
        assert_eq!(normalize_route("/Tasks/${id}/remind/?x=1"), "/tasks/*/remind");
    }

    #[test]
    fn backend_route_matches_ios_call_and_shared_model() {
        let c = corpus(&[
            ("backend", "routes.js", "router.post('/tasks/:id/remind', remind)\nfunction remind() {}\nclass Reminder {}\nclass Config {}\n"),
            ("ios", "Api.swift", "struct Reminder {}\nstruct Config {}\nfunc send() { post(\"/tasks/\\(id)/remind\") }\nfunc open() { go(\"/tasks/\\(id)/remind\") }\n"),
            ("backend", "other.js", "class Reminder {}\nfunction link() { return '/tasks/:id/remind' }\n"),
        ]);
        let names = NameIndex::new(&c);
        let graph = build_graph(&c, &names);
        let eps = detect(&c, &graph, &names, &[]);
        let all = cross_source_matches(&c, &eps, &HashMap::new());
        let found: Vec<(SignalKind, String)> = all.iter().map(|m| (m.kind, m.value.clone())).collect();

        assert!(found.contains(&(SignalKind::Route, "/tasks/*/remind".into())));
        assert!(found.contains(&(SignalKind::TypeName, "Reminder".into())));
        assert!(!found.iter().any(|(_, v)| v == "Config"));
        assert_eq!(found.iter().filter(|(k, _)| *k == SignalKind::TypeName).count(), 2);

        // Every route match has the handler on one side: two files that merely mention a path do not match.
        let remind = idx(&c, "remind");
        assert!(all.iter().filter(|m| m.kind == SignalKind::Route).all(|m| m.a == remind || m.b == remind));
        assert_eq!(all.iter().filter(|m| m.kind == SignalKind::Route).count(), 2);
    }

    #[test]
    fn a_shared_event_name_links_both_sides_unless_it_is_everywhere() {
        let c = corpus(&[
            ("api", "socket.js", "function onTurn() { emit('lesson.turn.completed') }\nfunction a() { log('app.debug.trace') }\n"),
            ("ios", "Socket.swift", "func listen() { on(\"lesson.turn.completed\") }\nfunc b() { log(\"app.debug.trace\") }\nfunc c() { log(\"app.debug.trace\") }\nfunc d() { log(\"app.debug.trace\") }\nfunc e() { log(\"app.debug.trace\") }\n"),
        ]);
        let all = cross_source_matches(&c, &[], &HashMap::new());

        assert_eq!(all.len(), 1);
        assert_eq!((all[0].kind, all[0].value.as_str()), (SignalKind::WireName, "lesson.turn.completed"));
        assert_eq!((all[0].a, all[0].b), (idx(&c, "onTurn"), idx(&c, "listen")));
    }

    #[test]
    fn client_call_without_the_version_prefix_matches_the_mounted_route() {
        let c = corpus(&[
            ("api", "src/app.ts", "import { router } from './tasks';\napp.use('/v1/tasks', router);\n"),
            ("api", "src/tasks.ts", "import { remind } from './remind';\nexport const router = Router();\nrouter.post('/:id/remind', remind);\n"),
            ("api", "src/remind.ts", "export function remind() {}\n"),
            ("ios", "Endpoint.swift", "enum E {\n  var path: String {\n    switch self {\n    case .taskRemind(let id): \"tasks/\\(id)/remind\"\n    case .taskList: \"tasks/list\"\n    case .profileLoad: \"profile/load\"\n    }\n  }\n}\n"),
            ("ios", "Repo.swift", "func remindNow() {\n  client.send(endpoint: .taskRemind(id: 1))\n}\n"),
        ]);
        let names = NameIndex::new(&c);
        let graph = build_graph(&c, &names);
        let mut eps = detect(&c, &graph, &names, &[]);
        routes::apply_mounts(&c, &names, &mut eps);
        let all = cross_source_matches(&c, &eps, &routes::aliased_routes(&c));

        assert_eq!(all.len(), 1);
        assert_eq!((all[0].a.min(all[0].b), all[0].a.max(all[0].b)), (idx(&c, "remind"), idx(&c, "remindNow")));
        assert_eq!(all[0].value, "/v1/tasks/*/remind");
    }
}
