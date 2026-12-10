use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::OnceLock;

use regex::Regex;

use crate::graph::entry_points::EntryPoint;
use crate::graph::reach::{Corpus, NameIndex};

/// The most prefixes kept for one file; a router mounted in more places than this is generic plumbing.
const MAX_PREFIXES: usize = 6;
/// How deep routers may nest (`app` → `/v1` → `/partners` → `/organizations`).
const MOUNT_DEPTH: usize = 8;
/// A file with fewer named paths than this is not a table of endpoints.
const MIN_TABLE_ROWS: usize = 3;
/// Of those, how many must be paths beyond doubt before one-word rows count as paths too.
const MIN_CLEAR_ROWS: usize = 2;
/// Shorter names (`.get`, `.all`) are too common to stand for one endpoint.
const MIN_ALIAS_LEN: usize = 5;
/// What objects holding endpoint paths are called (`ENDPOINTS` in capitals counts too).
const TABLE_WORDS: &[&str] = &["endpoint", "route", "path", "url", "api"];
/// What code making a request mentions.
const REQUEST_WORDS: &[&str] = &["request", "fetch", "network", "http"];

fn mount_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?x)
            \.(?:use|route|mount|register|group)\(\s*["'`](/[^"'`]*)["'`]\s*,([^;]*)
            | (?:include_router|register_blueprint)\(\s*([\w.]+)[^)]*?(?:url_)?prefix\s*=\s*["'](/[^"']*)["']"#,
        )
        .expect("mount regex")
    })
}

fn word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[A-Za-z_][A-Za-z0-9_]*").expect("word regex"))
}

/// Joins `/v1` and `/tasks/` into `/v1/tasks`.
fn join(prefix: &str, path: &str) -> String {
    let joined = format!("{}/{}", prefix.trim_end_matches('/'), path.trim_start_matches('/'));

    if joined.len() > 1 {
        joined.trim_end_matches('/').to_string()
    } else {
        joined
    }
}

/// Where each file's routers are mounted: `app.use('/v1', v1Router)` in one file and
/// `router.use('/tasks', tasksRouter)` in the next make every route of the tasks file start with
/// `/v1/tasks`. A route registered as `/:id` says little; its full path is what clients call.
pub fn mount_prefixes(corpus: &Corpus, names: &NameIndex) -> HashMap<usize, Vec<String>> {
    // (mounting file, mounted file, path)
    let mut mounts: BTreeSet<(usize, usize, String)> = BTreeSet::new();

    for (fi, file) in corpus.files.iter().enumerate() {
        if file.is_test || file.file_level {
            continue;
        }

        // Statements span lines; routers are named in the arguments after the path.
        let flat = file.text.replace('\n', " ");

        for caps in mount_re().captures_iter(&flat) {
            let (path, targets) = match (caps.get(1), caps.get(2), caps.get(3), caps.get(4)) {
                (Some(path), Some(rest), _, _) => {
                    let end = rest.as_str().find(')').unwrap_or(rest.as_str().len());
                    (path.as_str(), &rest.as_str()[..end])
                }
                (_, _, Some(target), Some(path)) => (path.as_str(), target.as_str()),
                _ => continue,
            };

            for word in word_re().find_iter(targets) {
                if let Some(target) = names.import_file(fi, word.as_str()).filter(|&t| t != fi) {
                    mounts.insert((fi, target, path.to_string()));
                }
            }
        }
    }

    let mut prefixes: HashMap<usize, BTreeSet<String>> = HashMap::new();

    for _ in 0..MOUNT_DEPTH {
        let mut changed = false;

        for (from, to, path) in &mounts {
            let bases: Vec<String> = match prefixes.get(from) {
                Some(found) => found.iter().cloned().collect(),
                None => vec![String::new()],
            };
            let known = prefixes.entry(*to).or_default();

            for base in bases {
                if known.len() < MAX_PREFIXES && known.insert(join(&base, path)) {
                    changed = true;
                }
            }
        }

        if !changed {
            break;
        }
    }

    // A file mounted under `/tasks` and, through its parent, under `/v1/tasks` keeps only the longest
    // forms: the short one is the same mount seen before its parent was.
    prefixes
        .into_iter()
        .map(|(file, found)| {
            let all: Vec<String> = found.into_iter().collect();
            let longest: Vec<String> =
                all.iter().filter(|p| !all.iter().any(|q| q != *p && q.ends_with(p.as_str()))).cloned().collect();

            (file, longest)
        })
        .collect()
}

/// Gives every route entry point its full paths.
pub fn apply_mounts(corpus: &Corpus, names: &NameIndex, entry_points: &mut [EntryPoint]) {
    let prefixes = mount_prefixes(corpus, names);
    let file_of: HashMap<(&str, &str), usize> =
        corpus.files.iter().enumerate().map(|(fi, f)| ((f.source.as_str(), f.path.as_str()), fi)).collect();

    for ep in entry_points.iter_mut() {
        let Some(route) = &ep.route else { continue };
        let found = file_of.get(&(ep.source.as_str(), ep.path.as_str())).and_then(|fi| prefixes.get(fi));

        ep.mounted = match found {
            Some(list) if !list.is_empty() => list.iter().map(|prefix| join(prefix, route)).collect(),
            _ => vec![route.clone()],
        };
    }
}

fn table_row_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?x)
            # Swift: case .taskRemind(let id): "tasks/\(id)/remind"
            ^\s*case\s+\.(\w+)(?:\([^)]*\))?(?:\s*,\s*\.\w+(?:\([^)]*\))?)*\s*:\s*(?:return\s+)?"([^"]+)"\s*$
            # JS/TS/Python: taskRemind: '/tasks/:id/remind',  or  taskRemind: (id) => `/tasks/${id}/remind`,
            | ^\s*["']?(\w+)["']?\s*[:=]\s*(?:\([^)]*\)\s*=>\s*)?["'`]([^"'`]+)["'`]\s*,?\s*$"#,
        )
        .expect("endpoint table regex")
    })
}

/// One lower-case path segment with no slash, like `tasks` or `gift-cards`.
fn is_single_segment(value: &str) -> bool {
    value.len() >= 3
        && value.starts_with(|c: char| c.is_ascii_lowercase())
        && value.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// A path as clients write it: at least two segments, or one with a leading slash.
fn is_endpoint_path(value: &str) -> bool {
    let plain = value.replace("\\(", "{").replace("${", "{");
    let segments = plain.split('/').filter(|s| !s.is_empty()).count();

    value.len() <= 200
        && !value.contains(' ')
        && !value.contains("://")
        && !value.ends_with(['.', ':'])
        && plain.chars().all(|c| c.is_ascii_alphanumeric() || "/-_:{}.()?*".contains(c))
        && plain.chars().any(|c| c.is_ascii_alphabetic())
        && (segments >= 2 || (segments == 1 && value.starts_with('/')))
        && !value.rsplit('/').next().is_some_and(|last| last.contains('.') && !last.contains('{'))
}

/// Paths that client code reaches through a name: an endpoint enum (`case .taskRemind: "tasks/…"`) or a
/// constants object (`taskRemind: '/tasks/…'`), then `.taskRemind` wherever a request is made. Returns
/// the paths each unit calls this way.
pub fn aliased_routes(corpus: &Corpus) -> HashMap<usize, BTreeSet<String>> {
    // source → (name, written as an enum case) → paths
    let mut tables: HashMap<&str, HashMap<(String, bool), BTreeSet<String>>> = HashMap::new();
    let mut table_files: BTreeSet<usize> = BTreeSet::new();
    // (source, case name) → written with associated values (`case .task(let id)`), without, or both
    let mut shapes: HashMap<(&str, String), (bool, bool)> = HashMap::new();

    for (fi, file) in corpus.files.iter().enumerate() {
        if file.is_test || file.file_level {
            continue;
        }

        // (name, path, whether the path is unmistakably one)
        let rows: Vec<((String, bool), String, bool)> = file
            .text
            .lines()
            .filter_map(|line| table_row_re().captures(line).map(|caps| (line, caps)))
            .filter_map(|(line, caps)| {
                if let Some(case) = caps.get(1) {
                    let shape = shapes.entry((file.source.as_str(), case.as_str().to_string())).or_default();

                    match line[case.end()..].starts_with('(') {
                        true => shape.0 = true,
                        false => shape.1 = true,
                    }
                }

                let name = caps.get(1).or_else(|| caps.get(3))?.as_str();
                let path = caps.get(2).or_else(|| caps.get(4))?.as_str();
                let key = (name.to_string(), caps.get(1).is_some());
                let clear = is_endpoint_path(path);

                (name.len() >= MIN_ALIAS_LEN && (clear || is_single_segment(path))).then(|| (key, path.to_string(), clear))
            })
            .collect();

        // `case .taskList: "tasks"` is a path only next to rows that clearly are: one word alone could
        // be any string a switch returns.
        if rows.len() < MIN_TABLE_ROWS || rows.iter().filter(|(_, _, clear)| *clear).count() < MIN_CLEAR_ROWS {
            continue;
        }

        table_files.insert(fi);
        let names = tables.entry(file.source.as_str()).or_default();

        for (name, path, _) in rows {
            names.entry(name).or_default().insert(path);
        }
    }

    let mut found: HashMap<usize, BTreeSet<String>> = HashMap::new();

    if tables.is_empty() {
        return found;
    }

    static USE: OnceLock<Regex> = OnceLock::new();
    let use_re = USE.get_or_init(|| Regex::new(r"([A-Za-z_$][A-Za-z0-9_$]*|[)\]])?\.([A-Za-z_][A-Za-z0-9_]*)").expect("member regex"));

    for (fi, file) in corpus.files.iter().enumerate() {
        let Some(names) = tables.get(file.source.as_str()) else { continue };

        if file.is_test || table_files.contains(&fi) {
            continue;
        }

        let lines: Vec<&str> = file.text.lines().collect();

        for (line_no, line) in lines.iter().enumerate() {
            // `case .taskList:` in a switch matches on some enum; it calls nothing.
            let is_pattern = line.trim_start().starts_with("case ");
            // A bare `.taskList` is only an endpoint where a request is being made: the call it is an
            // argument of names one, on this line or just above when arguments are one per line.
            let near_request = (line_no.saturating_sub(2)..=line_no).any(|n| {
                let lower = lines[n].to_ascii_lowercase();
                TABLE_WORDS.iter().chain(REQUEST_WORDS).any(|w| lower.contains(w))
            });

            for caps in use_re.captures_iter(line) {
                // An enum case is used bare (`endpoint: .taskRemind`); `lesson.taskRemind` is a property of
                // something else. A constant is read off its table (`ENDPOINTS.taskRemind`, `apiRoutes.x`).
                let receiver = caps.get(1).map(|m| m.as_str());
                let as_case = receiver.is_none();
                let on_table = receiver.is_some_and(|r| {
                    let lower = r.to_ascii_lowercase();
                    r.len() > 2 && (r.chars().all(|c| !c.is_lowercase()) || TABLE_WORDS.iter().any(|w| lower.contains(w)))
                });

                if (as_case && (is_pattern || !near_request)) || (!as_case && !on_table) {
                    continue;
                }

                if as_case {
                    let name = caps.get(2).expect("member name");
                    // `category: .lesson` hands the case to something that is not a request: a labelled
                    // argument must be labelled as an endpoint.
                    let labelled_otherwise = label_re().captures(&line[..name.start() - 1]).is_some_and(|label| {
                        let lower = label[1].to_ascii_lowercase();
                        !TABLE_WORDS.iter().chain(REQUEST_WORDS).any(|w| lower.contains(w))
                    });
                    // `case .lesson(let id)` in the table is used as `.lesson(id)`; a bare `.lesson` is
                    // some other enum's case of the same name.
                    let with_values = line[name.end()..].starts_with('(');
                    let fits = shapes
                        .get(&(file.source.as_str(), name.as_str().to_string()))
                        .is_none_or(|(with, without)| if with_values { *with } else { *without });

                    if labelled_otherwise || !fits {
                        continue;
                    }
                }

                // A name standing for two different paths says nothing.
                let Some(paths) = names.get(&(caps[2].to_string(), as_case)).filter(|paths| paths.len() == 1) else { continue };
                let owner = file.line_owner.get(line_no).copied().unwrap_or(0);

                found.entry(corpus.index_of(fi, owner)).or_default().extend(paths.iter().cloned());
            }
        }
    }

    found
}

/// The label an argument is passed under, when the text ends just before its value: `category: `.
fn label_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"([A-Za-z_][A-Za-z0-9_]*)\s*:\s*$").expect("label regex"))
}

fn base_const_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"\b([A-Za-z_][A-Za-z0-9_]{3,})\s*(?::\s*[\w.]+\s*)?=\s*f?["'`]([^"'`\n]+)["'`]"#).expect("base constant regex")
    })
}

fn templated_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // "${BASE}/tasks/${id}", f"{BASE}/tasks/{id}", "\(base)/tasks/\(id)"
        Regex::new(r#"["'`](?:\$\{|\{|\\\()([A-Za-z_][A-Za-z0-9_.]*)[})](/[^"'`\s]*)["'`]"#).expect("templated path regex")
    })
}

/// The path in a base-URL constant: `${HOST}/v1/tasks` and `https://api.example.com/v1/tasks` both
/// give `/v1/tasks`; a bare host gives nothing.
fn path_of_base(value: &str) -> Option<String> {
    let mut rest = value;

    if let Some(end) = ["${", "\\(", "{"].iter().find_map(|open| {
        rest.starts_with(open).then(|| rest.find(['}', ')']).map(|i| i + 1)).flatten()
    }) {
        rest = &rest[end..];
    } else if let Some(after) = rest.split_once("://").map(|(_, after)| after) {
        rest = after.find('/').map(|i| &after[i..]).unwrap_or("");
    } else {
        return None;
    }

    (rest.starts_with('/') && is_endpoint_path(rest)).then(|| rest.trim_end_matches('/').to_string())
}

/// Paths built on a base: `${TASKS_URL}/${id}/remind` where `TASKS_URL` is `${API}/v1/tasks` calls
/// `/v1/tasks/:id/remind`. An unknown base (a host from the environment) adds nothing to the path.
pub fn templated_routes(corpus: &Corpus) -> HashMap<usize, BTreeSet<String>> {
    // source → constant name → path it ends with
    let mut bases: HashMap<&str, HashMap<String, BTreeSet<String>>> = HashMap::new();

    for file in corpus.files.iter().filter(|f| !f.is_test && !f.file_level) {
        for caps in base_const_re().captures_iter(&file.text) {
            if let Some(path) = path_of_base(&caps[2]) {
                bases.entry(file.source.as_str()).or_default().entry(caps[1].to_string()).or_default().insert(path);
            }
        }
    }

    let mut found: HashMap<usize, BTreeSet<String>> = HashMap::new();

    for (fi, file) in corpus.files.iter().enumerate() {
        if file.is_test || file.file_level {
            continue;
        }

        for (line_no, line) in file.text.lines().enumerate() {
            for caps in templated_re().captures_iter(line) {
                let name = caps[1].rsplit('.').next().unwrap_or(&caps[1]);
                let base = bases
                    .get(file.source.as_str())
                    .and_then(|names| names.get(name))
                    .filter(|paths| paths.len() == 1)
                    .and_then(|paths| paths.iter().next().cloned())
                    .unwrap_or_default();
                let path = join(&base, &caps[2]);

                if is_endpoint_path(&path) {
                    let owner = file.line_owner.get(line_no).copied().unwrap_or(0);
                    found.entry(corpus.index_of(fi, owner)).or_default().insert(path);
                }
            }
        }
    }

    found
}

/// Every path a unit calls that is not written out as one plain string: through an endpoint name, or
/// built on a base URL.
pub fn called_routes(corpus: &Corpus) -> HashMap<usize, BTreeSet<String>> {
    let mut found = aliased_routes(corpus);

    for (unit, paths) in templated_routes(corpus) {
        found.entry(unit).or_default().extend(paths);
    }

    found
}

/// Whether a client path and a served route are the same endpoint: equal, or one is the tail of the
/// other on whole segments (clients often leave out `/v1`, routers are often seen without their
/// mount). A tail must be two segments or more, one of them a fixed word.
pub fn same_endpoint(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }

    let (sa, sb): (Vec<&str>, Vec<&str>) =
        (a.split('/').filter(|s| !s.is_empty()).collect(), b.split('/').filter(|s| !s.is_empty()).collect());
    let (short, long) = if sa.len() <= sb.len() { (&sa, &sb) } else { (&sb, &sa) };

    short.len() >= 2
        && short.iter().filter(|s| **s != "*").count() >= 1
        && long[long.len() - short.len()..].iter().zip(short.iter()).all(|(x, y)| x == y)
        && short.iter().any(|s| *s != "*" && s.len() >= 3)
}

/// Index of served routes by their last fixed segment, for finding tail matches without comparing
/// every pair.
pub fn by_last_word<T: Clone>(routes: &[(String, T)]) -> BTreeMap<String, Vec<(String, T)>> {
    let mut index: BTreeMap<String, Vec<(String, T)>> = BTreeMap::new();

    for (route, value) in routes {
        if let Some(word) = last_word(route) {
            index.entry(word.to_string()).or_default().push((route.clone(), value.clone()));
        }
    }

    index
}

pub fn last_word(route: &str) -> Option<&str> {
    route.rsplit('/').find(|s| !s.is_empty() && *s != "*")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::reach::tests::corpus;

    #[test]
    fn nested_routers_give_routes_their_full_path() {
        let c = corpus(&[
            ("api", "src/app.ts", "import { v1 } from './routes/v1';\napp.use('/v1', auth, v1);\n"),
            ("api", "src/routes/v1.ts", "import { router as tasks } from './tasks';\nexport const v1 = Router();\nv1.use(\n  '/tasks',\n  tasks\n);\n"),
            ("api", "src/routes/tasks.ts", "import { remind } from '../remind';\nexport const router = Router();\nrouter.post('/:id/remind', remind);\n"),
            ("api", "src/remind.ts", "export function remind() {}\n"),
        ]);
        let names = NameIndex::new(&c);
        let prefixes = mount_prefixes(&c, &names);
        let tasks = c.files.iter().position(|f| f.path == "src/routes/tasks.ts").unwrap();

        assert_eq!(prefixes[&tasks], vec!["/v1/tasks".to_string()]);
    }

    #[test]
    fn endpoint_tables_name_the_paths_their_users_call() {
        let c = corpus(&[
            (
                "ios",
                "Net/Endpoint.swift",
                "enum Endpoint {\n  var path: String {\n    switch self {\n    case .taskRemind(let id): \"tasks/\\(id)/remind\"\n    case .taskList: \"tasks/list\"\n    case .profileLoad: \"profile/load\"\n    case .ping: \"ping\"\n    }\n  }\n}\n",
            ),
            ("ios", "Tasks/Repo.swift", "struct Repo {\n  func remind() {\n    client.send(endpoint: .taskRemind(id: 1))\n  }\n  func other() {\n    print(model.taskList)\n    switch tab {\n    case .profileLoad: break\n    }\n    select(.taskList)\n  }\n}\n"),
        ]);
        let found = aliased_routes(&c);
        let remind = (0..c.len()).find(|&u| c.unit(u).name == "remind").unwrap();

        assert_eq!(found[&remind].iter().collect::<Vec<_>>(), vec!["tasks/\\(id)/remind"]);
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn a_case_of_the_same_name_elsewhere_is_not_an_endpoint() {
        let table = "enum Endpoint {\n  var path: String {\n    switch self {\n    case .lesson(let id): \"lesson/\\(id)\"\n    case .lessonLines(let id): \"lesson-lines/\\(id)\"\n    case .lessonProgress: \"lesson/progress\"\n    }\n  }\n}\n";
        let user = "struct Service {\n  func explain() {\n    client.request(endpoint: .lessonLines(id))\n    logWarning(\"Request failed\", category: .lesson)\n  }\n  func load() {\n    client.request(.lesson)\n  }\n  func open(id: String) {\n    client.request(.lesson(id))\n  }\n}\n";
        let c = corpus(&[("ios", "Net/Endpoint.swift", table), ("ios", "Service.swift", user)]);
        let found = aliased_routes(&c);
        let of = |name: &str| {
            let unit = (0..c.len()).find(|&u| c.unit(u).name == name).unwrap();
            found.get(&unit).map(|paths| paths.iter().cloned().collect::<Vec<_>>()).unwrap_or_default()
        };

        assert_eq!(of("explain"), vec!["lesson-lines/\\(id)"], "a log category is not a request");
        assert!(of("load").is_empty(), "the endpoint takes an id; a bare case is another enum's");
        assert_eq!(of("open"), vec!["lesson/\\(id)"]);
    }

    #[test]
    fn one_word_paths_count_only_inside_a_clear_table() {
        let table = "enum Endpoint {\n  var path: String {\n    switch self {\n    case .invoiceList: \"invoices\"\n    case .invoiceSend(let id): \"invoices/\\(id)/send\"\n    case .paymentRefund(let id): \"payments/\\(id)/refund\"\n    }\n  }\n}\n";
        let labels = "enum Tab {\n  var title: String {\n    switch self {\n    case .homeTab: \"home\"\n    case .searchTab: \"search\"\n    case .profileTab: \"profile\"\n    }\n  }\n}\n";
        let user = "struct Repo {\n  func load() {\n    client.send(endpoint: .invoiceList)\n  }\n  func open() {\n    client.request(.homeTab)\n  }\n}\n";
        let c = corpus(&[("ios", "Net/Endpoint.swift", table), ("ios", "UI/Tab.swift", labels), ("ios", "Repo.swift", user)]);
        let found = aliased_routes(&c);
        let load = (0..c.len()).find(|&u| c.unit(u).name == "load").unwrap();

        assert_eq!(found[&load].iter().collect::<Vec<_>>(), vec!["invoices"]);
        assert_eq!(found.len(), 1, "three one-word strings are labels, not a table of endpoints");
    }

    #[test]
    fn paths_built_on_a_base_url_are_completed() {
        let c = corpus(&[
            ("web", "src/api/index.ts", "export const API_URL = import.meta.env.API ?? '';\nexport const TASKS_URL = `${API_URL}/v1/tasks`;\n"),
            ("web", "src/api/tasks.ts", "import { TASKS_URL } from '.';\nexport function remind(id: string) {\n  return axios.post(`${TASKS_URL}/${id}/remind`);\n}\nexport function health() {\n  return axios.get(`${HOST}/status/ping`);\n}\n"),
        ]);
        let found = templated_routes(&c);
        let remind = (0..c.len()).find(|&u| c.unit(u).name == "remind").unwrap();
        let health = (0..c.len()).find(|&u| c.unit(u).name == "health").unwrap();

        assert_eq!(found[&remind].iter().collect::<Vec<_>>(), vec!["/v1/tasks/${id}/remind"]);
        assert_eq!(found[&health].iter().collect::<Vec<_>>(), vec!["/status/ping"]);
    }

    #[test]
    fn endpoints_match_on_whole_segment_tails() {
        assert!(same_endpoint("/tasks/*/remind", "/v1/tasks/*/remind"));
        assert!(same_endpoint("/v1/shop/gift-cards/redeem", "/gift-cards/redeem"));
        assert!(!same_endpoint("/remind", "/v1/tasks/*/remind"));
        assert!(!same_endpoint("/*/*", "/v1/tasks/*/*"));
        assert!(!same_endpoint("/users/*/remind", "/v1/tasks/*/remind"));
        assert!(same_endpoint("/goals", "/goals"));
    }
}
