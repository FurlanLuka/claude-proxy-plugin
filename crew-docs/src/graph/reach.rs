use std::collections::{HashMap, HashSet, VecDeque};

use crate::graph::imports::ImportIndex;
use crate::parse::units::{CallRef, ParsedFile, ParsedUnit, UnitKind};

/// A name resolving to more definitions than this outside the caller's own file is too ambiguous to
/// follow (`get`, `run`, `new`): following it would make everything reach everything.
pub const MAX_FANOUT: usize = 3;

/// Every parsed file of every source, with units addressable by one global index.
pub struct Corpus {
    pub files: Vec<ParsedFile>,
    /// Global unit index → (file index, unit index in file).
    pub units: Vec<(usize, usize)>,
    pub by_id: HashMap<String, usize>,
}

impl Corpus {
    pub fn new(files: Vec<ParsedFile>) -> Self {
        let mut units = Vec::new();
        let mut by_id = HashMap::new();

        for (fi, file) in files.iter().enumerate() {
            for (ui, unit) in file.units.iter().enumerate() {
                by_id.insert(unit.id.clone(), units.len());
                units.push((fi, ui));
            }
        }

        Self { files, units, by_id }
    }

    pub fn unit(&self, index: usize) -> &ParsedUnit {
        let (fi, ui) = self.units[index];
        &self.files[fi].units[ui]
    }

    pub fn file_of(&self, index: usize) -> &ParsedFile {
        &self.files[self.units[index].0]
    }

    pub fn len(&self) -> usize {
        self.units.len()
    }

    pub fn is_empty(&self) -> bool {
        self.units.is_empty()
    }

    /// Global index of unit `ui` in file `fi`.
    pub fn index_of(&self, fi: usize, ui: usize) -> usize {
        self.by_id[&self.files[fi].units[ui].id]
    }
}

pub struct Graph {
    /// Strong, followed edges: caller → callees.
    pub out: Vec<Vec<usize>>,
    pub incoming: Vec<Vec<usize>>,
    /// The subset of `out` whose name resolved to exactly one definition. Reach follows every edge;
    /// facts shown to readers ("uses", "used by", tests) rest only on these.
    pub exact_out: Vec<Vec<usize>>,
}

/// Definitions by name, per source, for resolving references.
pub struct NameIndex {
    by_source: HashMap<String, HashMap<String, Vec<usize>>>,
    /// Every identifier-like word in each file, for telling apart same-named definitions by the
    /// module a caller names (`scan::run`, `from app.sync import`, `"./tasks/store"`).
    file_words: Vec<HashSet<String>>,
    /// Definitions by name in each file, for landing on what an import names.
    by_file: Vec<HashMap<String, Vec<usize>>>,
    imports: ImportIndex,
}

impl NameIndex {
    pub fn new(corpus: &Corpus) -> Self {
        let mut by_source: HashMap<String, HashMap<String, Vec<usize>>> = HashMap::new();

        for i in 0..corpus.len() {
            let unit = corpus.unit(i);

            if matches!(unit.kind, UnitKind::File | UnitKind::Extension) {
                continue;
            }

            by_source
                .entry(unit.source.clone())
                .or_default()
                .entry(unit.name.clone())
                .or_default()
                .push(i);
        }

        let file_words = corpus
            .files
            .iter()
            .map(|f| {
                f.text
                    .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .filter(|w| !w.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .collect();

        let mut by_file: Vec<HashMap<String, Vec<usize>>> = vec![HashMap::new(); corpus.files.len()];

        for i in 0..corpus.len() {
            let unit = corpus.unit(i);

            if !matches!(unit.kind, UnitKind::File | UnitKind::Extension) {
                by_file[corpus.units[i].0].entry(unit.name.clone()).or_default().push(i);
            }
        }

        Self { by_source, file_words, by_file, imports: ImportIndex::new(corpus) }
    }

    /// What `local` (optionally `local.member`) means in the caller's file when `local` was imported
    /// from this repo. `None`: not an import, the caller decides. `Some(empty)`: imported, but the
    /// name is not a definition we parsed, so guessing by name would be wrong.
    fn imported(&self, corpus: &Corpus, from: usize, local: &str, member: Option<&str>) -> Option<Vec<usize>> {
        let (target, inner) = self.imports.lookup(corpus.units[from].0, local)?;
        let in_files = |name: &str| -> Vec<usize> {
            self.imports
                .defining_files(target, name)
                .into_iter()
                .flat_map(|(file, name)| self.by_file[file].get(&name).cloned().unwrap_or_default())
                .collect()
        };
        let found = match (member, inner) {
            // `import { save } …; save()`
            (None, Some(name)) => in_files(name),
            // `import tasks …; tasks()`: a default export, defined under its own or the local name.
            (None, None) => in_files(local),
            // `import * as tasks …; tasks.save()`
            (Some(member), None) => in_files(member),
            // `import { store } …; store.save()`: a member of the imported object or class, else
            // anything by that name in its file.
            (Some(member), Some(name)) => {
                let members = in_files_member(self, corpus, target, name, member);

                if members.is_empty() {
                    self.by_file[target].get(member).cloned().unwrap_or_default()
                } else {
                    members
                }
            }
        };

        // A name the file exports without it being a definition of its own (`export const schema =
        // z.object(…)`, a re-exported constant) lives in that file's top level.
        let found = if found.is_empty() { vec![corpus.index_of(target, 0)] } else { found };

        Some(found.into_iter().filter(|&d| d != from).collect())
    }

    /// Same file first; otherwise the same source when unambiguous. Never across sources: repos do not
    /// call each other by name.
    pub fn resolve(
        &self,
        corpus: &Corpus,
        from: usize,
        name: &str,
        accept: impl Fn(&ParsedUnit) -> bool,
    ) -> Vec<usize> {
        let caller = corpus.unit(from);

        if let Some(found) = self.imported(corpus, from, name, None) {
            return found.into_iter().filter(|&d| accept(corpus.unit(d))).collect();
        }

        let Some(defs) = self
            .by_source
            .get(&caller.source)
            .and_then(|names| names.get(name))
        else {
            return Vec::new();
        };
        let usable: Vec<usize> = defs
            .iter()
            .copied()
            .filter(|&d| d != from && accept(corpus.unit(d)))
            .filter(|&d| caller.is_test || !corpus.unit(d).is_test)
            .collect();
        let same_file: Vec<usize> = usable
            .iter()
            .copied()
            .filter(|&d| corpus.unit(d).path == caller.path)
            .collect();

        if !same_file.is_empty() {
            return same_file;
        }

        // Here every outside name is imported: one that is not is a global or a library.
        if self.imports.is_strict(corpus.units[from].0) {
            return Vec::new();
        }

        if usable.len() <= MAX_FANOUT {
            return usable;
        }

        let words = &self.file_words[corpus.units[from].0];
        let named: Vec<usize> = usable
            .into_iter()
            .filter(|&d| module_name(&corpus.unit(d).path).is_some_and(|m| words.contains(m)))
            .collect();

        if named.len() <= MAX_FANOUT {
            named
        } else {
            Vec::new()
        }
    }
}

fn is_go_file(path: &str) -> bool {
    path.ends_with(".go")
}

/// A Go file's package as callers write it: the folder it is in (`orders.Place` lives in `orders/`).
fn go_package(path: &str) -> Option<&str> {
    is_go_file(path).then(|| path.rsplit('/').nth(1)).flatten()
}

impl NameIndex {
    /// Resolves a call using what it was called on: `scan::run` means the `run` in a module or type
    /// called `scan`, not the caller's own `run`. A path that names nothing here is external
    /// (`std::fs::read`); a receiver that names nothing (`task.save()`) falls back to the name alone.
    pub fn resolve_call(&self, corpus: &Corpus, from: usize, call: &CallRef) -> Vec<usize> {
        let Some(qualifier) = &call.qualifier else {
            return self.resolve(corpus, from, &call.name, |_| true);
        };

        if let Some(found) = self.imported(corpus, from, qualifier, Some(&call.name)) {
            return found;
        }

        let caller = corpus.unit(from);
        let defs = self
            .by_source
            .get(&caller.source)
            .and_then(|names| names.get(&call.name))
            .map(Vec::as_slice)
            .unwrap_or_default();
        let matching: Vec<usize> = defs
            .iter()
            .copied()
            .filter(|&d| d != from)
            .filter(|&d| caller.is_test || !corpus.unit(d).is_test)
            .filter(|&d| {
                let def = corpus.unit(d);
                module_name(&def.path).is_some_and(|m| m.eq_ignore_ascii_case(qualifier))
                    || def.qualified.split('.').rev().nth(1) == Some(qualifier.as_str())
                    || (is_go_file(&caller.path) && go_package(&def.path) == Some(qualifier.as_str()))
            })
            .collect();

        match (matching.len(), call.strict) {
            (1..=MAX_FANOUT, _) => matching,
            // `task.save()` on a value: only a method can be meant, in the caller's file or beyond.
            (0, false) if self.imports.is_strict(corpus.units[from].0) => self.resolve_method(corpus, from, &call.name),
            (0, false) => self.resolve(corpus, from, &call.name, |_| true),
            _ => Vec::new(),
        }
    }
}

impl NameIndex {
    /// A name used as a value, not called: a type, a constant, or anything the file imported under
    /// that name (a handler passed along, a component rendered in JSX).
    pub fn resolve_ident(&self, corpus: &Corpus, from: usize, name: &str) -> Vec<usize> {
        match self.imported(corpus, from, name, None) {
            Some(found) => found,
            None => self.resolve(corpus, from, name, |d| d.kind.is_type_like()),
        }
    }

    /// Whether a name that resolved to the single definition `to` is sure enough to state as a fact.
    /// Where files do not import each other by name (Swift, Java, Go), a member found by its bare
    /// name (`.hidden`, `store.clear()`) may be a library's: it counts only when the caller's file
    /// names the type it belongs to, and only one type carries that name.
    fn is_fact(&self, corpus: &Corpus, from: usize, to: usize) -> bool {
        let (file, target) = (corpus.units[from].0, corpus.unit(to));

        if file == corpus.units[to].0 || self.imports.is_strict(file) {
            return true;
        }

        let Some((owner, _)) = target.qualified.split_once('.') else { return true };
        // `Constants`, `Style`, `State`: a type name many files give their own private type says
        // nothing about which one is meant.
        let owners = self
            .by_source
            .get(&target.source)
            .and_then(|names| names.get(owner))
            .map(|defs| defs.iter().filter(|&&d| corpus.unit(d).kind.is_type_like()).count())
            .unwrap_or(0);

        owners <= 1 && self.file_words[file].contains(owner)
    }

    /// The file a local name of `file` was imported from, when it is one of ours.
    pub fn import_file(&self, file: usize, local: &str) -> Option<usize> {
        self.imports.lookup(file, local).map(|(target, _)| target)
    }

    /// A method called on a value of unknown type: the caller's own file first, else the few methods
    /// of that name in the source.
    fn resolve_method(&self, corpus: &Corpus, from: usize, name: &str) -> Vec<usize> {
        let caller = corpus.unit(from);
        let same_file: Vec<usize> = self.by_file[corpus.units[from].0]
            .get(name)
            .map(|defs| defs.iter().copied().filter(|&d| d != from).collect())
            .unwrap_or_default();

        if !same_file.is_empty() {
            return same_file;
        }

        let methods: Vec<usize> = self
            .by_source
            .get(&caller.source)
            .and_then(|names| names.get(name))
            .map(|defs| {
                defs.iter()
                    .copied()
                    .filter(|&d| corpus.unit(d).kind == UnitKind::Method)
                    .filter(|&d| caller.is_test || !corpus.unit(d).is_test)
                    .collect()
            })
            .unwrap_or_default();

        if methods.len() <= MAX_FANOUT {
            methods
        } else {
            Vec::new()
        }
    }
}

/// Definitions named `member` that belong to `name` (an object, class or namespace) exported by `target`.
fn in_files_member(index: &NameIndex, corpus: &Corpus, target: usize, name: &str, member: &str) -> Vec<usize> {
    index
        .imports
        .defining_files(target, name)
        .into_iter()
        .flat_map(|(file, owner)| {
            index.by_file[file]
                .get(member)
                .into_iter()
                .flatten()
                .copied()
                .filter(|&d| corpus.unit(d).qualified.split('.').rev().nth(1) == Some(owner.as_str()))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The name other files use for a file's module: its stem, or its folder for `mod.rs`, `index.*`,
/// `__init__.py` and similar.
fn module_name(path: &str) -> Option<&str> {
    let mut parts = path.rsplit('/');
    let file = parts.next()?;
    let stem = file.split('.').next()?;

    if matches!(stem, "mod" | "index" | "__init__" | "lib" | "main") {
        parts.next()
    } else {
        Some(stem)
    }
}

#[allow(clippy::needless_range_loop)] // `from` is a unit index used throughout, not just for `out`
/// For each function, the functions written inside it: a callback handed to a library
/// (`useQuery({ queryFn: () => load(id) })`), a closure, a local helper. They run as part of the
/// function that holds them, whoever ends up calling them.
fn nested_functions(corpus: &Corpus) -> Vec<Vec<usize>> {
    let mut inner = vec![Vec::new(); corpus.len()];
    let callable = |kind: UnitKind| matches!(kind, UnitKind::Function | UnitKind::Method);
    let mut by_place: HashMap<(usize, &str), Vec<usize>> = HashMap::new();

    for u in 0..corpus.len() {
        if callable(corpus.unit(u).kind) {
            by_place.entry((corpus.units[u].0, corpus.unit(u).qualified.as_str())).or_default().push(u);
        }
    }

    for child in 0..corpus.len() {
        let unit = corpus.unit(child);
        let Some((outer, _)) = unit.qualified.rsplit_once('.') else { continue };

        if !callable(unit.kind) {
            continue;
        }

        let holder = by_place.get(&(corpus.units[child].0, outer)).into_iter().flatten().copied().find(|&parent| {
            let holder = corpus.unit(parent);
            parent != child && holder.start_line <= unit.start_line && unit.end_line <= holder.end_line
        });

        if let Some(parent) = holder {
            inner[parent].push(child);
        }
    }

    inner
}

pub fn build_graph(corpus: &Corpus, names: &NameIndex) -> Graph {
    let mut out = vec![Vec::new(); corpus.len()];
    let mut incoming = vec![Vec::new(); corpus.len()];
    let mut exact_out = vec![Vec::new(); corpus.len()];

    let inner = nested_functions(corpus);

    for from in 0..corpus.len() {
        let unit = corpus.unit(from);
        let mut targets: HashSet<usize> = inner[from].iter().copied().collect();
        let mut exact: HashSet<usize> = targets.clone();

        for call in &unit.call_refs {
            let found = names.resolve_call(corpus, from, call);

            if let [only] = found.as_slice() {
                if names.is_fact(corpus, from, *only) {
                    exact.insert(*only);
                }
            }

            targets.extend(found);
        }

        for ident in &unit.idents {
            if ident == &unit.name {
                continue;
            }

            let found = names.resolve_ident(corpus, from, ident);

            if let [only] = found.as_slice() {
                if names.is_fact(corpus, from, *only) {
                    exact.insert(*only);
                }
            }

            targets.extend(found);
        }

        let mut sorted: Vec<usize> = targets.into_iter().collect();
        sorted.sort_unstable();

        for &to in &sorted {
            incoming[to].push(from);
        }

        out[from] = sorted;
        let mut exact: Vec<usize> = exact.into_iter().collect();
        exact.sort_unstable();
        exact_out[from] = exact;
    }

    Graph { out, incoming, exact_out }
}

/// Units reachable from `seeds`, not entering test code or another entry point's seeds: the code that
/// registers routes must not swallow every route's feature.
pub fn reach(
    corpus: &Corpus,
    graph: &Graph,
    seeds: &[usize],
    other_seeds: &HashSet<usize>,
) -> Vec<usize> {
    let mut seen: HashSet<usize> = seeds.iter().copied().collect();
    let mut queue: VecDeque<usize> = seeds.iter().copied().collect();

    while let Some(current) = queue.pop_front() {
        // Importing a file does not run what its top level mentions: a file of constants that every
        // feature reads would otherwise tie all of them together. Only a top level that is itself the
        // way in (a script, a registry) is followed.
        if corpus.unit(current).kind == UnitKind::File && !seeds.contains(&current) {
            continue;
        }

        for &next in &graph.out[current] {
            if seen.contains(&next) || other_seeds.contains(&next) || corpus.unit(next).is_test {
                continue;
            }

            seen.insert(next);
            queue.push_back(next);
        }
    }

    let mut reached: Vec<usize> = seen.into_iter().collect();
    reached.sort_unstable();
    reached
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::parse::units::UnitParser;

    pub fn corpus(files: &[(&str, &str, &str)]) -> Corpus {
        let mut parser = UnitParser::new();

        Corpus::new(
            files
                .iter()
                .map(|(source, path, text)| parser.parse(source, path, text))
                .collect(),
        )
    }

    pub fn idx(corpus: &Corpus, qualified: &str) -> usize {
        (0..corpus.len())
            .find(|&i| corpus.unit(i).qualified == qualified)
            .unwrap_or_else(|| panic!("no unit {qualified}"))
    }

    #[test]
    fn resolves_same_file_first_and_drops_ambiguous_names() {
        let c = corpus(&[
            ("s", "a.py", "def run():\n    helper()\n    get()\n\ndef helper():\n    pass\n"),
            ("s", "b.py", "def helper():\n    pass\n"),
            ("s", "c.py", "def get():\n    pass\n"),
            ("s", "d.py", "def get():\n    pass\n"),
            ("s", "e.py", "def get():\n    pass\n"),
            ("s", "f.py", "def get():\n    pass\n"),
        ]);
        let graph = build_graph(&c, &NameIndex::new(&c));
        let run = idx(&c, "run");
        let targets: Vec<&str> = graph.out[run].iter().map(|&t| c.unit(t).path.as_str()).collect();

        assert_eq!(targets, vec!["a.py"]);
    }

    #[test]
    fn never_resolves_across_sources() {
        let c = corpus(&[
            ("ios", "a.py", "def load():\n    fetch_tasks()\n"),
            ("backend", "b.py", "def fetch_tasks():\n    pass\n"),
        ]);
        let graph = build_graph(&c, &NameIndex::new(&c));

        assert!(graph.out[idx(&c, "load")].is_empty());
    }

    #[test]
    fn a_function_reaches_the_callbacks_written_inside_it() {
        let c = corpus(&[(
            "web",
            "api.ts",
            "export const getReports = async (id: string) => axios.get(`/reports/${id}`);\n\nexport const useGetReports = (id: string) => {\n    return useQuery({\n        queryKey: ['reports', id],\n        queryFn: () => getReports(id),\n    });\n};\n",
        )]);
        let graph = build_graph(&c, &NameIndex::new(&c));
        let reached = reach(&c, &graph, &[idx(&c, "useGetReports")], &HashSet::new());

        assert!(reached.contains(&idx(&c, "getReports")), "the hook's query function calls it");
    }

    #[test]
    fn a_go_call_names_the_package_folder() {
        let c = corpus(&[
            ("api", "cmd/main.go", "package main\n\nfunc main() {\n\torders.Register()\n}\n"),
            ("api", "internal/orders/routes.go", "package orders\n\nfunc Register() {}\n"),
            ("api", "internal/kitchen/routes.go", "package kitchen\n\nfunc Register() {}\n"),
        ]);
        let graph = build_graph(&c, &NameIndex::new(&c));
        let orders = (0..c.len()).find(|&u| c.unit(u).path == "internal/orders/routes.go" && c.unit(u).name == "Register").unwrap();

        assert_eq!(graph.out[idx(&c, "main")], vec![orders]);
    }

    #[test]
    fn type_identifiers_link_only_to_type_like_definitions() {
        let c = corpus(&[(
            "s",
            "a.ts",
            "class Reminder {}\nfunction save(r: Reminder) { const total = 1; return total }\nfunction total() {}\n",
        )]);
        let graph = build_graph(&c, &NameIndex::new(&c));
        let targets: Vec<&str> = graph.out[idx(&c, "save")]
            .iter()
            .map(|&t| c.unit(t).name.as_str())
            .collect();

        assert_eq!(targets, vec!["Reminder"]);
    }

    #[test]
    fn a_member_found_by_its_bare_name_is_a_fact_only_when_the_file_names_its_type() {
        let c = corpus(&[
            ("ios", "Glow.swift", "struct GlowTarget {\n    func dimmed() -> Int { return 1 }\n}\n"),
            ("ios", "Goals.swift", "func showGoals(view: Shape) {\n    view.dimmed()\n}\n"),
            ("ios", "Call.swift", "func showCall(target: GlowTarget) {\n    target.dimmed()\n}\n"),
        ]);
        let graph = build_graph(&c, &NameIndex::new(&c));
        let dimmed = idx(&c, "GlowTarget.dimmed");

        assert!(graph.out[idx(&c, "showGoals")].contains(&dimmed), "reach still follows the name");
        assert!(!graph.exact_out[idx(&c, "showGoals")].contains(&dimmed));
        assert!(graph.exact_out[idx(&c, "showCall")].contains(&dimmed));
    }

    #[test]
    fn a_type_name_many_files_use_proves_nothing_and_an_extension_is_not_a_second_type() {
        let c = corpus(&[
            ("ios", "Card.swift", "struct Card {\n    enum Constants {\n        static func lineWidth() -> Int { return 1 }\n    }\n}\n"),
            ("ios", "Row.swift", "struct Row {\n    enum Constants {\n        static func inset() -> Int { return 2 }\n    }\n    func draw(shape: Shape) {\n        shape.lineWidth()\n    }\n}\n"),
            ("ios", "Coordinator.swift", "struct Coordinator {\n    func start() {}\n}\n"),
            ("ios", "Coordinator+Stop.swift", "extension Coordinator {\n    func stop() {}\n}\n"),
            ("ios", "App.swift", "func launch(coordinator: Coordinator) {\n    coordinator.stop()\n}\n"),
        ]);
        let graph = build_graph(&c, &NameIndex::new(&c));

        // Row.swift says "Constants" for its own type; that does not make Card's `lineWidth` its callee.
        assert!(!graph.exact_out[idx(&c, "Row.draw")].contains(&idx(&c, "Card.Constants.lineWidth")));
        // An extension adds to the one `Coordinator`: naming the type still reaches its members.
        assert!(graph.exact_out[idx(&c, "launch")].contains(&idx(&c, "Coordinator.stop")));
    }

    #[test]
    fn reach_stops_at_other_entry_points() {
        let c = corpus(&[(
            "s",
            "a.py",
            "def main():\n    route_a()\n    shared()\n\ndef route_a():\n    deep()\n\ndef deep():\n    pass\n\ndef shared():\n    pass\n",
        )]);
        let graph = build_graph(&c, &NameIndex::new(&c));
        let others: HashSet<usize> = [idx(&c, "route_a")].into_iter().collect();
        let reached = reach(&c, &graph, &[idx(&c, "main")], &others);
        let names: Vec<&str> = reached.iter().map(|&i| c.unit(i).name.as_str()).collect();

        assert_eq!(names, vec!["main", "shared"]);
    }
}
