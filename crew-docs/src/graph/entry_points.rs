use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::OnceLock;

use globset::Glob;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::config::EntryPointHint;
use crate::graph::reach::{Corpus, Graph, NameIndex};
use crate::parse::units::{CallRef, UnitKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum EntryPointKind {
    Main,
    Route,
    Job,
    Screen,
    Cli,
    Configured,
    /// Nothing else was found in the source: code that nothing calls but that calls things.
    Root,
}

impl EntryPointKind {
    /// Found on a line that registers a handler written elsewhere, not on the handler itself.
    pub fn registers(self) -> bool {
        matches!(self, Self::Route | Self::Job | Self::Cli)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryPoint {
    pub kind: EntryPointKind,
    pub label: String,
    pub source: String,
    pub path: String,
    pub route: Option<String>,
    /// The route with the prefixes of every router it is mounted under: what a client calls.
    pub mounted: Vec<String>,
    /// Global unit indices the walk starts from.
    pub seeds: Vec<usize>,
}

fn route_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?x)
            \b(get|post|put|patch|delete|head|options|all|route|api_route|ws|websocket|sse
              |Get|Post|Put|Patch|Delete|GET|POST|PUT|PATCH|DELETE
              |HandleFunc|Handle
              |GetMapping|PostMapping|PutMapping|DeleteMapping|PatchMapping|RequestMapping)
            \s*\(\s*(?:value\s*=\s*|path\s*=\s*)?["'`](?:[A-Z]{3,7}\s+)?(/[^"'`]*)["'`]"#,
        )
        .expect("route regex")
    })
}

fn main_guard_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"^\s*if\s+__name__\s*==\s*["']__main__["']"#).expect("main guard regex"))
}

fn job_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            // A call, a decorator or a scheduler type: `goal.schedule.start` is a field, not a job.
            r"\b(cron\.\w+|schedule\.every|schedule|scheduleJob|scheduled_job|setInterval|add_job|periodic_task|crontab)\s*\(|@(Cron|Scheduled)\b|\b(BGTaskScheduler|WorkManager)\b",
        )
        .expect("job regex")
    })
}

/// Whether `at` sits inside a quoted string on this line: an import path such as
/// `'./schedule/schedule.controller'` mentions a job word without starting a job.
fn in_string(line: &str, at: usize) -> bool {
    ['\'', '"', '`'].iter().any(|&quote| line[..at].matches(quote).count() % 2 == 1)
}

/// A job word is a job where it is called: not inside a string, and not where a function of that
/// name is declared.
fn starts_a_job(line: &str, at: usize) -> bool {
    let before = line[..at].trim_end();
    let declares = ["function", "def", "func", "fn", "async"].iter().any(|keyword| before.ends_with(keyword));
    // `schedule(task) {` at the start of a line is a method of that name being written.
    let method = before.is_empty() && line.trim_end().ends_with('{') && !line.contains(';');

    !in_string(line, at) && !declares && !method
}

fn cli_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(\.command\(\s*["']([\w:-]+)|add_parser\(\s*["']([\w-]+)|@(?:\w+\.)?command\(|derive\([^)]*Subcommand|cobra\.Command\s*\{)"#,
        )
        .expect("cli regex")
    })
}

fn ident_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[A-Za-z_][A-Za-z0-9_]*").expect("ident regex"))
}

const SCREEN_SUFFIXES: &[&str] = &["View", "Screen", "Page", "ViewController", "Activity", "Fragment"];

/// Finds where execution starts in every source: `main`, route registrations, scheduled jobs, screens,
/// CLI commands, and configured extras. A source with none of these falls back to its roots.
pub fn detect(
    corpus: &Corpus,
    graph: &Graph,
    names: &NameIndex,
    hints: &[EntryPointHint],
) -> Vec<EntryPoint> {
    let mut found = Vec::new();

    for (fi, file) in corpus.files.iter().enumerate() {
        if file.is_test {
            continue;
        }

        detect_in_file(corpus, names, fi, &mut found);
        detect_screens(corpus, graph, fi, &mut found);
    }

    found.extend(configured(corpus, hints));

    let sources: BTreeSet<&str> = corpus.files.iter().map(|f| f.source.as_str()).collect();

    for source in sources {
        if !found.iter().any(|e| e.source == source) {
            found.extend(roots(corpus, graph, source));
        }
    }

    dedupe(found)
}

fn detect_in_file(corpus: &Corpus, names: &NameIndex, fi: usize, found: &mut Vec<EntryPoint>) {
    let file = &corpus.files[fi];

    for (ui, unit) in file.units.iter().enumerate() {
        let is_main = unit.name == "main"
            && matches!(unit.kind, UnitKind::Function | UnitKind::Method);

        if is_main {
            found.push(EntryPoint {
                kind: EntryPointKind::Main,
                label: format!("main ({})", file.path),
                source: file.source.clone(),
                path: file.path.clone(),
                route: None,
                mounted: Vec::new(),
                seeds: vec![corpus.index_of(fi, ui)],
            });
        }
    }

    let lines: Vec<&str> = file.text.lines().collect();

    for (line_no, &line) in lines.iter().enumerate() {
        let in_test = file.line_owner.get(line_no).is_some_and(|&owner| file.units[owner].is_test);

        if in_test {
            continue;
        }

        if main_guard_re().is_match(line) {
            found.push(EntryPoint {
                kind: EntryPointKind::Main,
                label: format!("main ({})", file.path),
                source: file.source.clone(),
                path: file.path.clone(),
                route: None,
                mounted: Vec::new(),
                seeds: vec![corpus.index_of(fi, 0)],
            });
        }

        let statement = statement_at(&lines, line_no);
        let route = route_re()
            .captures(&statement)
            .filter(|c| c.get(0).is_some_and(|m| m.start() < line.len()))
            .filter(|c| {
                // `http.HandleFunc` and `@GetMapping` only ever register.
                let verb = c.get(1).map(|m| m.as_str()).unwrap_or("");

                verb.starts_with("Handle")
                    || verb.ends_with("Mapping")
                    || !is_client_call(&statement[..c.get(0).map(|m| m.start()).unwrap_or(0)])
            });

        if let Some(caps) = route {
            let verb = caps.get(1).map(|m| m.as_str()).unwrap_or("route");
            let path = caps.get(2).map(|m| m.as_str()).unwrap_or("/");
            let rest = &statement[caps.get(0).map(|m| m.end()).unwrap_or(0)..];
            found.push(EntryPoint {
                kind: EntryPointKind::Route,
                label: format!("{} {path}", http_verb(verb)),
                source: file.source.clone(),
                path: file.path.clone(),
                route: Some(path.to_string()),
                mounted: Vec::new(),
                seeds: seeds_for_line(corpus, names, fi, line_no, rest),
            });
            continue;
        }

        if let Some(caps) = job_re().captures(line).filter(|c| starts_a_job(line, c.get(0).expect("match").start())) {
            found.push(EntryPoint {
                kind: EntryPointKind::Job,
                label: format!("job {} ({}:{})", caps.iter().skip(1).flatten().next().map_or("", |m| m.as_str()), file.path, line_no + 1),
                source: file.source.clone(),
                path: file.path.clone(),
                route: None,
                mounted: Vec::new(),
                seeds: seeds_for_line(corpus, names, fi, line_no, line),
            });
            continue;
        }

        if let Some(caps) = cli_re().captures(line) {
            let command = caps
                .get(2)
                .or_else(|| caps.get(3))
                .map(|m| m.as_str().to_string())
                .unwrap_or_else(|| format!("{}:{}", file.path, line_no + 1));
            found.push(EntryPoint {
                kind: EntryPointKind::Cli,
                label: format!("command {command}"),
                source: file.source.clone(),
                path: file.path.clone(),
                route: None,
                mounted: Vec::new(),
                seeds: seeds_for_line(corpus, names, fi, line_no, line),
            });
        }
    }
}

/// Names HTTP clients go by. `client.get("/tasks")` fetches a route; `router.get("/tasks", list)`
/// serves one, and only the second is a way into this code.
const HTTP_CLIENTS: &[&str] = &[
    "axios", "http", "https", "client", "httpclient", "apiclient", "api", "fetch", "request", "requests", "session",
    "ky", "got", "superagent", "af", "alamofire", "urlsession", "network", "networker", "networking", "rest", "$",
    "service", "self", "this",
];

/// Whether the text before a `get("/path"` is a call on an HTTP client rather than on a router. A
/// decorator (`@api.get("/tasks")`) always registers.
fn is_client_call(before: &str) -> bool {
    let receiver: String = before
        .trim_end_matches('.')
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let chain_start = before.len() - before.chars().rev().take_while(|c| c.is_alphanumeric() || "_$.".contains(*c)).count();
    let decorated = before[..chain_start].trim_end().ends_with('@');

    // A bare `get("/tasks")` with no receiver is a helper around a client far more often than a route.
    !decorated && (!before.ends_with('.') || HTTP_CLIENTS.contains(&receiver.to_ascii_lowercase().as_str()))
}

/// The most lines one route registration may span.
const STATEMENT_LINES: usize = 12;

/// The call starting on `line_no`, joined onto one line: registrations are often formatted one argument
/// per line (`router.get(\n  '/',\n  handler\n)`). Stops once the brackets opened there close.
fn statement_at(lines: &[&str], line_no: usize) -> String {
    let first = lines[line_no];

    if !first.contains('(') {
        return first.to_string();
    }

    let mut depth = 0i32;
    let mut joined = String::new();

    for line in lines.iter().skip(line_no).take(STATEMENT_LINES) {
        if !joined.is_empty() {
            joined.push(' ');
        }
        joined.push_str(line.trim());

        for ch in line.chars() {
            match ch {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                _ => {}
            }
        }

        if depth <= 0 {
            break;
        }
    }

    joined
}

fn http_verb(word: &str) -> String {
    let upper = word.to_ascii_uppercase();

    match upper.as_str() {
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS" => upper,
        _ if upper.ends_with("MAPPING") && upper != "REQUESTMAPPING" => {
            upper.trim_end_matches("MAPPING").to_string()
        }
        _ => "ROUTE".into(),
    }
}

/// Which code a registration line starts: the definition right below it (decorators, attributes), the
/// definition the line sits in, or — for top-level registrations — the handlers it names.
fn seeds_for_line(
    corpus: &Corpus,
    names: &NameIndex,
    fi: usize,
    line_no: usize,
    rest: &str,
) -> Vec<usize> {
    let file = &corpus.files[fi];
    let owner = file.line_owner.get(line_no).copied().unwrap_or(0);
    let owner_is_container = owner == 0
        || matches!(
            file.units[owner].kind,
            UnitKind::Class | UnitKind::Interface | UnitKind::Module | UnitKind::Extension
        );

    for offset in (1..=3).filter(|_| owner_is_container) {
        let below = line_no + offset;

        if let Some(&next) = file.line_owner.get(below) {
            let unit = &file.units[next];

            if next != 0 && next != owner && unit.start_line as usize == below + 1 {
                return vec![corpus.index_of(fi, next)];
            }
        }
    }

    // A setup function that registers routes (`func Register(mux) { mux.HandleFunc("/x", h.list) }`)
    // starts nothing itself: the handlers it names do. With none named, the handler is written inline
    // and the function is the route's code.
    let from = corpus.index_of(fi, owner);
    let seeds = named_handlers(corpus, names, from, rest, owner != 0);

    if seeds.is_empty() {
        vec![from]
    } else {
        seeds
    }
}

/// The definitions a registration line names after its path. `handlers.remind` names `remind` in
/// whatever `handlers` was imported from; a bare name stands for itself.
fn named_handlers(corpus: &Corpus, names: &NameIndex, from: usize, rest: &str, only_callable: bool) -> Vec<usize> {
    let mut seeds: Vec<usize> = Vec::new();
    let mut previous: Option<(usize, &str)> = None;

    for m in ident_re().find_iter(rest) {
        let qualifier = previous.filter(|(end, _)| &rest[*end..m.start()] == ".").map(|(_, word)| word.to_string());
        let found = match qualifier {
            Some(qualifier) => names.resolve_call(
                corpus,
                from,
                &CallRef { name: m.as_str().to_string(), qualifier: Some(qualifier), strict: false },
            ),
            None => names.resolve(corpus, from, m.as_str(), |u| u.kind != UnitKind::File),
        };
        seeds.extend(found);
        previous = Some((m.end(), m.as_str()));
    }

    seeds.retain(|&seed| {
        seed != from && (!only_callable || matches!(corpus.unit(seed).kind, UnitKind::Function | UnitKind::Method))
    });
    seeds.sort_unstable();
    seeds.dedup();
    seeds
}

/// Screens are top-level: a `*View` that another view embeds is part of that view's feature.
fn detect_screens(corpus: &Corpus, graph: &Graph, fi: usize, found: &mut Vec<EntryPoint>) {
    let file = &corpus.files[fi];
    let is_page_file = is_page_path(&file.path);

    if is_page_file {
        let seeds: Vec<usize> = (0..file.units.len()).map(|ui| corpus.index_of(fi, ui)).collect();
        found.push(EntryPoint {
            kind: EntryPointKind::Screen,
            label: format!("page {}", file.path),
            source: file.source.clone(),
            path: file.path.clone(),
            route: None,
            mounted: Vec::new(),
            seeds,
        });
        return;
    }

    for (ui, unit) in file.units.iter().enumerate() {
        let named_like_screen = SCREEN_SUFFIXES.iter().any(|s| unit.name.ends_with(s) && unit.name.len() > s.len());
        let is_screen_type = matches!(unit.kind, UnitKind::Class | UnitKind::Function)
            && (named_like_screen || conforms_to_view(file.line_text((unit.start_line as usize).saturating_sub(1))));
        let index = corpus.index_of(fi, ui);
        let embedded = graph.incoming[index]
            .iter()
            .any(|&from| !corpus.unit(from).is_test && corpus.unit(from).path != file.path);

        if is_screen_type && !embedded {
            found.push(EntryPoint {
                kind: EntryPointKind::Screen,
                label: format!("screen {}", unit.name),
                source: file.source.clone(),
                path: file.path.clone(),
                route: None,
                mounted: Vec::new(),
                seeds: with_members(corpus, index),
            });
        }
    }
}

/// A SwiftUI view (`struct Settings: View`): every screen and component is one, so only those no
/// other file embeds count as screens.
fn conforms_to_view(line: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b(struct|class)\s+\w+\s*:[^{]*\bView\b").expect("view regex"))
        .is_match(line)
}

/// A type as an entry point starts all of its members: nothing in the call graph leads from a type
/// to its methods.
fn with_members(corpus: &Corpus, index: usize) -> Vec<usize> {
    let unit = corpus.unit(index);

    if !matches!(unit.kind, UnitKind::Class | UnitKind::Interface | UnitKind::Module | UnitKind::Extension) {
        return vec![index];
    }

    let (fi, _) = corpus.units[index];
    let prefix = format!("{}.", unit.qualified);
    let mut seeds = vec![index];
    seeds.extend(
        (0..corpus.files[fi].units.len())
            .map(|ui| corpus.index_of(fi, ui))
            .filter(|&i| corpus.unit(i).qualified.starts_with(&prefix)),
    );
    seeds
}

fn is_page_path(path: &str) -> bool {
    let p = format!("/{path}");

    (p.contains("/pages/") && !p.contains("/pages/api/") && !p.contains("/pages/_"))
        || (p.contains("/app/") && {
            let file = p.rsplit('/').next().unwrap_or("");
            file.starts_with("page.")
        })
}

fn configured(corpus: &Corpus, hints: &[EntryPointHint]) -> Vec<EntryPoint> {
    let mut found = Vec::new();

    for hint in hints {
        let Ok(glob) = Glob::new(&hint.file).map(|g| g.compile_matcher()) else {
            continue;
        };

        for (fi, file) in corpus.files.iter().enumerate() {
            let source_ok = hint.source.as_deref().map(|s| s == file.source).unwrap_or(true);

            if !source_ok || !glob.is_match(&file.path) {
                continue;
            }

            let seeds: Vec<usize> = file
                .units
                .iter()
                .enumerate()
                .filter(|(ui, unit)| match &hint.symbol {
                    Some(symbol) => &unit.name == symbol || &unit.qualified == symbol,
                    None => *ui == 0,
                })
                .map(|(ui, _)| corpus.index_of(fi, ui))
                .collect();

            if seeds.is_empty() {
                continue;
            }

            found.push(EntryPoint {
                kind: EntryPointKind::Configured,
                label: match &hint.symbol {
                    Some(symbol) => format!("{symbol} ({})", file.path),
                    None => file.path.clone(),
                },
                source: file.source.clone(),
                path: file.path.clone(),
                route: None,
                mounted: Vec::new(),
                seeds,
            });
        }
    }

    found
}

fn roots(corpus: &Corpus, graph: &Graph, source: &str) -> Vec<EntryPoint> {
    (0..corpus.len())
        .filter(|&i| {
            let unit = corpus.unit(i);

            unit.source == source
                && !unit.is_test
                && matches!(unit.kind, UnitKind::Function | UnitKind::Method | UnitKind::Class)
                && graph.incoming[i].iter().all(|&from| corpus.unit(from).is_test)
        })
        .map(|i| (i, with_members(corpus, i)))
        .filter(|(_, seeds)| seeds.iter().any(|&s| !graph.out[s].is_empty()))
        .map(|(i, seeds)| {
            let unit = corpus.unit(i);

            EntryPoint {
                kind: EntryPointKind::Root,
                label: format!("{} ({})", unit.qualified, unit.path),
                source: unit.source.clone(),
                path: unit.path.clone(),
                route: None,
                mounted: Vec::new(),
                seeds,
            }
        })
        .collect()
}

/// Code nothing in the scanned files calls, but that calls other code: handlers registered by a
/// framework, tools listed in a registry, code whose caller was left out of the scan. Without these
/// as starting points whole modules would look dead.
///
/// A file's top level that only registers routes, jobs or commands is not such code: `found` already
/// starts from each registration, and the file goes to the entry most of its handlers belong to.
pub fn unreached_roots(corpus: &Corpus, graph: &Graph, reached: &HashSet<usize>, found: &[EntryPoint]) -> Vec<EntryPoint> {
    let wiring = wiring_files(corpus, graph, found);
    // One starting point per folder: forty uncalled tool handlers in one folder are one way in (the
    // registry that lists them), not forty.
    let mut by_folder: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();

    for i in 0..corpus.len() {
        let unit = corpus.unit(i);
        let is_root = !unit.is_test
            && !reached.contains(&i)
            && matches!(unit.kind, UnitKind::Function | UnitKind::Class | UnitKind::File)
            && graph.incoming[i].iter().all(|&from| corpus.unit(from).is_test);

        if !is_root || wiring.contains(&i) {
            continue;
        }

        let seeds = with_members(corpus, i);

        if seeds.iter().any(|&s| !graph.out[s].is_empty()) {
            let folder = unit.path.rsplit_once('/').map(|(folder, _)| folder).unwrap_or("").to_string();
            by_folder.entry((unit.source.clone(), folder)).or_default().extend(seeds);
        }
    }

    by_folder
        .into_iter()
        .map(|((source, folder), mut seeds)| {
            seeds.sort_unstable();
            seeds.dedup();
            let path = corpus.unit(seeds[0]).path.clone();
            let shown = if folder.is_empty() { "the repo root".to_string() } else { folder };

            EntryPoint {
                kind: EntryPointKind::Root,
                label: format!("code in {shown} that nothing scanned calls"),
                source,
                path,
                route: None,
                mounted: Vec::new(),
                seeds,
            }
        })
        .collect()
}

/// The top levels of files that only wire handlers up: files with a route, job or command
/// registration, and files whose top level mounts such a file (`router.use('/v1', tasksRouter)`). A
/// top level that writes a handler inline is the handler's code, and is not wiring.
pub fn wiring_files(corpus: &Corpus, graph: &Graph, found: &[EntryPoint]) -> HashSet<usize> {
    let registers: HashSet<(&str, &str)> = found
        .iter()
        .filter(|e| e.kind.registers())
        .map(|e| (e.source.as_str(), e.path.as_str()))
        .collect();
    let tops: Vec<usize> = (0..corpus.len())
        .filter(|&i| corpus.unit(i).kind == UnitKind::File && !writes_a_function(corpus, i))
        .collect();
    let mut wiring: HashSet<usize> = tops
        .iter()
        .copied()
        .filter(|&i| registers.contains(&(corpus.unit(i).source.as_str(), corpus.unit(i).path.as_str())))
        .collect();

    loop {
        let mounting: Vec<usize> = tops
            .iter()
            .copied()
            .filter(|i| !wiring.contains(i) && !graph.out[*i].is_empty() && graph.out[*i].iter().all(|to| wiring.contains(to)))
            .collect();

        if mounting.is_empty() {
            return wiring;
        }

        wiring.extend(mounting);
    }
}

fn inline_function_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"=>|\bfunction\s*\*?\s*\w*\s*\(|\blambda\b|\bfunc\s*\(").expect("inline function regex"))
}

/// Whether a file's top level holds a function written in place (`app.get('/x', (req, res) => …)`).
fn writes_a_function(corpus: &Corpus, top: usize) -> bool {
    let file = corpus.file_of(top);

    file.text
        .lines()
        .zip(&file.line_owner)
        .any(|(line, &owner)| owner == 0 && !declares_a_type(line) && inline_function_re().is_match(line))
}

/// `type Handler = (req: Request) => void` describes a function; it does not write one.
fn declares_a_type(line: &str) -> bool {
    let line = line.trim_start().trim_start_matches("export ").trim_start_matches("declare ");

    line.starts_with("type ") || line.starts_with("interface ")
}

/// A registration whose handler is not in the scanned code (left out by `include`, or in a package)
/// starts nothing here: its route is outside the map. Without this, every such route would start at
/// the file that registers it and the registrations would be grouped into an entry of their own.
pub fn drop_unscanned_handlers(corpus: &Corpus, graph: &Graph, found: &mut [EntryPoint]) {
    let wiring = wiring_files(corpus, graph, found);

    for ep in found.iter_mut().filter(|ep| ep.kind.registers()) {
        if ep.seeds.iter().all(|seed| wiring.contains(seed)) {
            ep.seeds.clear();
        }
    }
}

fn dedupe(found: Vec<EntryPoint>) -> Vec<EntryPoint> {
    let mut seen = BTreeSet::new();

    found
        .into_iter()
        .filter(|e| seen.insert((e.source.clone(), e.label.clone(), e.seeds.clone())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::reach::build_graph;
    use crate::graph::reach::tests::{corpus, idx};

    fn detect_all(c: &Corpus, hints: &[EntryPointHint]) -> Vec<EntryPoint> {
        let names = NameIndex::new(c);
        let graph = build_graph(c, &names);

        detect(c, &graph, &names, hints)
    }

    #[test]
    fn express_routes_seed_their_named_handlers() {
        let c = corpus(&[
            ("api", "routes.js", "const h = require('./h')\nrouter.post('/tasks/:id/remind', h.remindTask)\napp.get(\"/tasks\", h.listTasks)\n"),
            ("api", "h.js", "function remindTask() {}\nfunction listTasks() {}\n"),
        ]);

        let eps = detect_all(&c, &[]);
        let labels: Vec<&str> = eps.iter().map(|e| e.label.as_str()).collect();

        assert_eq!(labels, vec!["POST /tasks/:id/remind", "GET /tasks"]);
        assert_eq!(eps[0].seeds, vec![idx(&c, "remindTask")]);
        assert_eq!(eps[0].route.as_deref(), Some("/tasks/:id/remind"));
    }

    #[test]
    fn client_calls_are_not_routes() {
        let c = corpus(&[
            ("web", "api.ts", "export function load() { return axios.get('/tasks') }\nexport function save() { return post('/tasks', body) }\n"),
            ("api", "main.go", "func main() {\n\thttp.HandleFunc(\"/tasks\", list)\n}\nfunc list() {}\n"),
            ("api", "app.py", "@api.get(\"/tasks\")\ndef tasks():\n    pass\n"),
        ]);
        let labels: Vec<String> = detect_all(&c, &[]).into_iter().filter(|e| e.kind == EntryPointKind::Route).map(|e| e.source).collect();

        assert_eq!(labels, vec!["api", "api"]);
    }

    #[test]
    fn a_setup_function_starts_the_handlers_it_names() {
        let c = corpus(&[
            (
                "api",
                "internal/orders/routes.go",
                "package orders\n\nfunc Register(mux *http.ServeMux) {\n\th := &handlers{}\n\tmux.HandleFunc(\"POST /api/orders/{id}/cancel\", h.cancelOrder)\n}\n\nfunc (h *handlers) cancelOrder(w http.ResponseWriter, r *http.Request) {}\n",
            ),
            (
                "api",
                "internal/inline/routes.go",
                "package inline\n\nfunc Setup(mux *http.ServeMux) {\n\tmux.HandleFunc(\"/api/ping\", func(w http.ResponseWriter, r *http.Request) {})\n}\n",
            ),
        ]);
        let eps: Vec<EntryPoint> = detect_all(&c, &[]).into_iter().filter(|e| e.kind == EntryPointKind::Route).collect();
        let by_route = |route: &str| eps.iter().find(|e| e.route.as_deref() == Some(route)).unwrap();

        // Go 1.22 writes the method inside the pattern; the path is what follows it.
        assert_eq!(by_route("/api/orders/{id}/cancel").seeds, vec![idx(&c, "cancelOrder")]);
        // With the handler written inline, the function holding it is the route's code.
        assert_eq!(by_route("/api/ping").seeds, vec![idx(&c, "Setup")]);
    }

    #[test]
    fn routes_split_over_lines_are_found() {
        let c = corpus(&[
            ("api", "handlers.ts", "export function getCommitment() { return 1 }\n"),
            (
                "api",
                "routes.ts",
                "import { getCommitment } from './handlers'\nrouter.get(\n    '/commitment',\n    { deprecated: true },\n    getCommitment\n);\n",
            ),
        ]);

        let eps = detect_all(&c, &[]);

        assert_eq!(eps.len(), 1);
        assert_eq!(eps[0].label, "GET /commitment");
        assert_eq!(eps[0].seeds, vec![idx(&c, "getCommitment")]);
    }

    #[test]
    fn decorators_seed_the_function_below() {
        let c = corpus(&[(
            "api",
            "app.py",
            "@app.route(\"/health\")\ndef health():\n    return 'ok'\n\n@scheduler.scheduled_job('cron')\ndef nightly():\n    pass\n",
        )]);

        let eps = detect_all(&c, &[]);

        assert_eq!(eps[0].label, "ROUTE /health");
        assert_eq!(eps[0].seeds, vec![idx(&c, "health")]);
    }

    #[test]
    fn route_files_and_the_files_that_mount_them_are_wiring_not_unreached_code() {
        let c = corpus(&[
            ("api", "handlers.ts", "export function listTasks() {\n  return load()\n}\nfunction load() {}\n"),
            ("api", "routes/tasks.ts", "import { listTasks } from '../handlers'\nexport const tasks = Router()\ntasks.get('/tasks', listTasks)\n"),
            ("api", "routes/index.ts", "import { tasks } from './tasks'\nrouter.use('/v1', tasks)\n"),
        ]);
        let names = NameIndex::new(&c);
        let graph = build_graph(&c, &names);
        let found = detect(&c, &graph, &names, &[]);
        let wiring = wiring_files(&c, &graph, &found);

        assert!(wiring.iter().any(|&i| c.unit(i).path == "routes/tasks.ts"));
        assert!(wiring.iter().any(|&i| c.unit(i).path == "routes/index.ts"));

        // A file of constants registers nothing and mounts nothing; a type that describes a handler
        // does not make a route file the handler's code.
        let c = corpus(&[
            ("api", "handlers.ts", "export function listTasks() {}\n"),
            ("api", "limits.ts", "export const MAX = 3\n"),
            ("api", "typed.ts", "import { listTasks } from './handlers'\nexport type Handler = (req: Request) => void\nrouter.get('/tasks', listTasks)\n"),
        ]);
        let graph = build_graph(&c, &NameIndex::new(&c));
        let found = detect(&c, &graph, &NameIndex::new(&c), &[]);
        let wiring: Vec<&str> = wiring_files(&c, &graph, &found).into_iter().map(|i| c.unit(i).path.as_str()).collect();

        assert_eq!(wiring, vec!["typed.ts"]);
        assert!(unreached_roots(&c, &graph, &HashSet::new(), &found).iter().all(|e| !e.path.starts_with("routes/tasks")));
    }

    #[test]
    fn a_route_whose_handler_was_not_scanned_starts_nothing() {
        let c = corpus(&[
            ("api", "handlers.ts", "export function listTasks() {}\n"),
            (
                "api",
                "routes.ts",
                "import { listTasks } from './handlers'\nimport { listUsers } from '@/users/handlers'\nrouter.get('/tasks', listTasks)\nrouter.get('/users', listUsers)\n",
            ),
            ("api", "inline.ts", "app.get('/ping', (req, res) => {\n  res.send('pong')\n})\n"),
        ]);
        let names = NameIndex::new(&c);
        let graph = build_graph(&c, &names);
        let mut found = detect(&c, &graph, &names, &[]);
        drop_unscanned_handlers(&c, &graph, &mut found);
        let seeds = |label: &str| found.iter().find(|e| e.label == label).map(|e| e.seeds.clone()).unwrap();

        assert_eq!(seeds("GET /tasks"), vec![idx(&c, "listTasks")]);
        assert!(seeds("GET /users").is_empty());
        assert_eq!(seeds("GET /ping").len(), 1, "a handler written in place is the route's code");
    }

    #[test]
    fn a_job_word_inside_an_import_path_is_not_a_job() {
        let c = corpus(&[(
            "api",
            "routes.ts",
            "import { getSchedule } from '@/modules/schedule/schedule.controller.js';\nexport const x = getSchedule;\n",
        )]);

        assert!(detect_all(&c, &[]).iter().all(|e| e.kind != EntryPointKind::Job));

        let declared = corpus(&[("api", "jobs.ts", "export function schedule(task) {\n  queue.push(task)\n}\n")]);

        assert!(detect_all(&declared, &[]).iter().all(|e| e.kind != EntryPointKind::Job));

        let method = corpus(&[("api", "queue.ts", "class Queue {\n  schedule(task) {\n    this.items.push(task)\n  }\n}\n")]);

        assert!(detect_all(&method, &[]).iter().all(|e| e.kind != EntryPointKind::Job));

        let field = corpus(&[("web", "goal.ts", "export function start(goal) {\n  return goal.schedule.start\n}\n")]);

        assert!(detect_all(&field, &[]).iter().all(|e| e.kind != EntryPointKind::Job));
    }

    #[test]
    fn jobs_main_and_cli_are_found() {
        let c = corpus(&[
            ("cli", "main.go", "package main\nfunc main() {\n  run()\n}\nfunc run() {}\n"),
            ("cli", "jobs.ts", "export function start() {\n  cron.schedule('* * * * *', sendDue)\n}\nfunction sendDue() {}\n"),
            ("cli", "cmd.ts", "program.command('sync').action(doSync)\nfunction doSync() {}\n"),
        ]);

        let kinds: Vec<(EntryPointKind, String)> = detect_all(&c, &[])
            .into_iter()
            .map(|e| (e.kind, e.label))
            .collect();

        assert!(kinds.contains(&(EntryPointKind::Main, "main (main.go)".into())));
        assert!(kinds.contains(&(EntryPointKind::Job, "job cron.schedule (jobs.ts:2)".into())), "{kinds:?}");

        let python = corpus(&[("api", "jobs.py", "def send_due():\n    pass\n\nschedule.every(10).minutes.do(send_due)\n")]);

        assert!(detect_all(&python, &[]).iter().any(|e| e.kind == EntryPointKind::Job));
        assert!(kinds.contains(&(EntryPointKind::Cli, "command sync".into())));
    }

    #[test]
    fn only_top_level_screens_count() {
        let c = corpus(&[
            ("ios", "TasksView.swift", "struct TasksView {\n  func body() { RowView() }\n}\n"),
            ("ios", "RowView.swift", "struct RowView {\n  func body() {}\n}\n"),
        ]);

        let labels: Vec<String> = detect_all(&c, &[]).into_iter().map(|e| e.label).collect();

        assert_eq!(labels, vec!["screen TasksView"]);
    }

    #[test]
    fn configured_hints_and_root_fallback() {
        let c = corpus(&[("lib", "src/a.py", "def entry():\n    helper()\n\ndef helper():\n    pass\n")]);

        let roots: Vec<String> = detect_all(&c, &[]).into_iter().map(|e| e.label).collect();
        let hinted = detect_all(
            &c,
            &[EntryPointHint { source: None, file: "src/*.py".into(), symbol: Some("helper".into()) }],
        );

        assert_eq!(roots, vec!["entry (src/a.py)"]);
        assert_eq!(hinted.len(), 1);
        assert_eq!(hinted[0].kind, EntryPointKind::Configured);
    }
}
