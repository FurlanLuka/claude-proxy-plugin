use std::collections::HashMap;
use std::sync::OnceLock;

use regex::Regex;

use crate::graph::reach::Corpus;

/// What one local name in a file stands for: a whole module (`import * as tasks from './tasks'`,
/// `import tasks`) or one thing a module exports (`import { save as store } from './tasks'`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub local: String,
    /// The name inside the module; `None` when the local name is the module itself.
    pub imported: Option<String>,
    pub spec: String,
}

/// A module passing on another module's exports (`export * from './tasks'`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reexport {
    /// `None` for `export *`.
    pub names: Option<Vec<(String, String)>>,
    pub spec: String,
}

/// Languages whose files say where every outside name comes from. In these a name that is neither
/// defined in the file nor imported is a global or a library, never another file of the repo.
pub fn has_file_imports(language: Option<&str>) -> bool {
    matches!(language, Some("typescript" | "tsx" | "javascript" | "python"))
}

fn js_import_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?m)^\s*import\s+(?:type\s+)?([^'";]+?)\s+from\s+['"]([^'"]+)['"]"#).expect("js import regex")
    })
}

fn js_require_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?:const|let|var)\s+(\w+|\{[^}]*\})\s*=\s*(?:await\s+)?(?:\w+\(\s*\(\)\s*=>\s*)?(?:require|import)\(\s*['"]([^'"]+)['"]\s*\)"#,
        )
        .expect("js require regex")
    })
}

fn js_reexport_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?m)^\s*export\s+(?:type\s+)?(\*(?:\s+as\s+\w+)?|\{[^}]*\})\s+from\s+['"]([^'"]+)['"]"#)
            .expect("js re-export regex")
    })
}

fn py_from_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?m)^\s*from\s+([\w.]+)\s+import\s+(\([^)]*\)|[^\n#]+)").expect("python from regex")
    })
}

fn py_import_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^\s*import\s+([\w.]+)(?:\s+as\s+(\w+))?").expect("python import regex"))
}

/// `a, b as c, type d` → [(a, a), (b, c), (d, d)] as (name in the module, local name).
fn named_list(list: &str, alias: &str) -> Vec<(String, String)> {
    list.trim_matches(|c| c == '{' || c == '}' || c == '(' || c == ')')
        .split(',')
        .filter_map(|item| {
            let item = item.trim().trim_start_matches("type ").trim();
            let mut parts = item.split(alias);
            let name = parts.next()?.trim();
            let local = parts.next().map(str::trim).unwrap_or(name);
            let is_name = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$');

            (is_name(name) && is_name(local)).then(|| (name.to_string(), local.to_string()))
        })
        .collect()
}

fn js_clause(clause: &str, spec: &str, found: &mut Vec<Import>) {
    let clause = clause.trim();
    let (default, rest) = match clause.find(['{', '*']) {
        Some(at) => (clause[..at].trim().trim_end_matches(',').trim(), &clause[at..]),
        None => (clause, ""),
    };

    if !default.is_empty() && default.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$') {
        found.push(Import { local: default.to_string(), imported: None, spec: spec.to_string() });
    }

    if let Some(namespace) = rest.strip_prefix('*') {
        if let Some(local) = namespace.trim().strip_prefix("as ") {
            found.push(Import { local: local.trim().to_string(), imported: None, spec: spec.to_string() });
        }
    } else if rest.starts_with('{') {
        for (name, local) in named_list(rest, " as ") {
            found.push(Import { local, imported: Some(name), spec: spec.to_string() });
        }
    }
}

pub fn parse_imports(language: Option<&str>, text: &str) -> (Vec<Import>, Vec<Reexport>) {
    let mut imports = Vec::new();
    let mut reexports = Vec::new();

    match language {
        Some("typescript" | "tsx" | "javascript") => {
            for caps in js_import_re().captures_iter(text) {
                js_clause(&caps[1], &caps[2], &mut imports);
            }

            for caps in js_require_re().captures_iter(text) {
                let spec = &caps[2];

                if caps[1].starts_with('{') {
                    for (name, local) in named_list(&caps[1], ":") {
                        imports.push(Import { local, imported: Some(name), spec: spec.to_string() });
                    }
                } else {
                    imports.push(Import { local: caps[1].to_string(), imported: None, spec: spec.to_string() });
                }
            }

            for caps in js_reexport_re().captures_iter(text) {
                let names = caps[1].starts_with('{').then(|| named_list(&caps[1], " as "));
                reexports.push(Reexport { names, spec: caps[2].to_string() });
            }
        }
        Some("python") => {
            for caps in py_from_re().captures_iter(text) {
                let module = &caps[1];

                for (name, local) in named_list(&caps[2], " as ") {
                    imports.push(Import { local, imported: Some(name), spec: module.to_string() });
                }
            }

            for caps in py_import_re().captures_iter(text) {
                let module = &caps[1];
                let local = caps
                    .get(2)
                    .map(|m| m.as_str())
                    .unwrap_or_else(|| module.rsplit('.').next().unwrap_or(module));
                imports.push(Import { local: local.to_string(), imported: None, spec: module.to_string() });
            }
        }
        _ => {}
    }

    (imports, reexports)
}

const CODE_EXTENSIONS: &[&str] = &["ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts", "py"];

fn without_extension(path: &str) -> &str {
    match path.rsplit_once('.') {
        Some((stem, ext)) if CODE_EXTENSIONS.contains(&ext) && !stem.ends_with('/') => stem,
        _ => path,
    }
}

/// `a/b/../c/./d` → `a/c/d`. `None` when it climbs above the repo root.
fn normalize(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();

    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }

    Some(parts.join("/"))
}

/// The names a file re-exports (all of them when `None`, else exported → original) and the file they
/// come from.
type ResolvedReexport = (Option<Vec<(String, String)>>, usize);

/// Where each file's imports lead, per source.
pub struct ImportIndex {
    /// Per file: local name → (target file, name inside it).
    locals: Vec<HashMap<String, (usize, Option<String>)>>,
    /// Per file: what it passes on from other files.
    reexports: Vec<Vec<ResolvedReexport>>,
    /// Files that import anything at all. One that imports nothing reaches other files some other way
    /// (globals, script concatenation), so names in it are still matched by name.
    declares: Vec<bool>,
}

/// How far a name is followed through `export … from` chains.
const REEXPORT_DEPTH: usize = 4;

impl ImportIndex {
    pub fn new(corpus: &Corpus) -> Self {
        // Module path without extension → file, per source; `index`/`__init__` files answer for their folder.
        let mut by_module: HashMap<(&str, String), usize> = HashMap::new();
        let mut by_tail: HashMap<(&str, String), Vec<usize>> = HashMap::new();

        for (fi, file) in corpus.files.iter().enumerate() {
            let stem = without_extension(&file.path);
            let mut keys = vec![stem.to_string()];

            if let Some(folder) = stem.strip_suffix("/index").or_else(|| stem.strip_suffix("/__init__")) {
                keys.push(folder.to_string());
            }

            for key in keys {
                let segments: Vec<&str> = key.split('/').collect();

                for start in 1..segments.len() {
                    by_tail.entry((file.source.as_str(), segments[start..].join("/"))).or_default().push(fi);
                }

                by_module.insert((file.source.as_str(), key), fi);
            }
        }

        let resolve = |fi: usize, spec: &str| -> Option<usize> {
            let file = &corpus.files[fi];
            let source = file.source.as_str();
            let python = file.language == Some("python");
            let folder = file.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");

            if python {
                let dots = spec.chars().take_while(|&c| c == '.').count();
                let rest = spec[dots..].replace('.', "/");

                if dots > 0 {
                    let mut base: Vec<&str> = folder.split('/').filter(|s| !s.is_empty()).collect();
                    base.truncate(base.len().saturating_sub(dots - 1));
                    let path = [base.join("/"), rest].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join("/");

                    return by_module.get(&(source, path)).copied();
                }

                return by_module.get(&(source, rest.clone())).copied().or_else(|| unique(by_tail.get(&(source, rest))));
            }

            let spec = without_extension(spec);

            if spec.starts_with('.') {
                let path = normalize(&format!("{folder}/{spec}"))?;
                return by_module.get(&(source, path)).copied();
            }

            // Path aliases (`@/x`, `~/x`, `src/x`) and bare package names look alike; only a spec whose
            // path exists in this repo is ours.
            let rest = spec.trim_start_matches("@/").trim_start_matches("~/");

            if !rest.contains('/') && rest == spec {
                return None;
            }

            by_module.get(&(source, rest.to_string())).copied().or_else(|| unique(by_tail.get(&(source, rest.to_string()))))
        };

        let mut locals = Vec::with_capacity(corpus.files.len());
        let mut reexports = Vec::with_capacity(corpus.files.len());
        let mut declares = Vec::with_capacity(corpus.files.len());

        for (fi, file) in corpus.files.iter().enumerate() {
            let (imports, passed_on) = if has_file_imports(file.language) {
                parse_imports(file.language, &file.text)
            } else {
                (Vec::new(), Vec::new())
            };
            let mut map = HashMap::new();
            declares.push(!imports.is_empty());

            for import in imports {
                // Python's `from pkg import module` names a module, not something inside one.
                let as_module = import.imported.as_ref().and_then(|name| resolve(fi, &format!("{}.{name}", import.spec)));

                if let Some(target) = as_module.filter(|_| file.language == Some("python")) {
                    map.insert(import.local, (target, None));
                } else if let Some(target) = resolve(fi, &import.spec) {
                    map.insert(import.local, (target, import.imported));
                }
            }

            locals.push(map);
            reexports.push(
                passed_on.into_iter().filter_map(|r| resolve(fi, &r.spec).map(|target| (r.names, target))).collect(),
            );
        }

        Self { locals, reexports, declares }
    }

    /// The file and inner name a local name of `file` stands for, when it was imported from this repo.
    pub fn lookup(&self, file: usize, local: &str) -> Option<(usize, Option<&str>)> {
        self.locals[file].get(local).map(|(target, name)| (*target, name.as_deref()))
    }

    /// Whether every outside name used in `file` must come through an import.
    pub fn is_strict(&self, file: usize) -> bool {
        self.declares[file]
    }

    /// Files where `name`, exported by `file`, may actually be defined: the file itself, then whatever
    /// it re-exports from.
    pub fn defining_files(&self, file: usize, name: &str) -> Vec<(usize, String)> {
        let mut found = vec![(file, name.to_string())];
        let mut frontier = vec![(file, name.to_string())];

        for _ in 0..REEXPORT_DEPTH {
            let mut next = Vec::new();

            for (current, wanted) in &frontier {
                for (names, target) in &self.reexports[*current] {
                    let inner = match names {
                        None => Some(wanted.clone()),
                        Some(list) => list.iter().find(|(_, local)| local == wanted).map(|(name, _)| name.clone()),
                    };

                    if let Some(inner) = inner {
                        if !found.contains(&(*target, inner.clone())) {
                            found.push((*target, inner.clone()));
                            next.push((*target, inner));
                        }
                    }
                }
            }

            if next.is_empty() {
                break;
            }

            frontier = next;
        }

        found
    }
}

fn unique(files: Option<&Vec<usize>>) -> Option<usize> {
    match files.map(Vec::as_slice) {
        Some([only]) => Some(*only),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::reach::tests::corpus;

    fn file(c: &Corpus, path: &str) -> usize {
        c.files.iter().position(|f| f.path == path).unwrap_or_else(|| panic!("no file {path}"))
    }

    #[test]
    fn js_imports_of_every_shape_are_read() {
        let text = "import def, { a, b as c, type T } from './x.js';\nimport * as ns from '@/mod/y';\nimport {\n  multi,\n  line,\n} from '../z';\nconst { r: renamed } = require('./req');\nexport * from './all';\nexport { one as two } from './some';\n";
        let (imports, reexports) = parse_imports(Some("typescript"), text);
        let locals: Vec<(&str, Option<&str>, &str)> =
            imports.iter().map(|i| (i.local.as_str(), i.imported.as_deref(), i.spec.as_str())).collect();

        assert!(locals.contains(&("def", None, "./x.js")));
        assert!(locals.contains(&("c", Some("b"), "./x.js")));
        assert!(locals.contains(&("T", Some("T"), "./x.js")));
        assert!(locals.contains(&("ns", None, "@/mod/y")));
        assert!(locals.contains(&("line", Some("line"), "../z")));
        assert!(locals.contains(&("renamed", Some("r"), "./req")));
        assert_eq!(reexports.len(), 2);
        assert_eq!(reexports[1].names, Some(vec![("one".to_string(), "two".to_string())]));
    }

    #[test]
    fn specs_resolve_relative_aliased_and_through_index_files() {
        let c = corpus(&[
            ("s", "src/routes/v1/tasks.ts", "import * as service from '@/modules/tasks/tasks.service.js';\nimport { helper } from '../../lib';\nimport express from 'express';\nimport { z } from 'zod/v4';\n"),
            ("s", "src/modules/tasks/tasks.service.ts", "export function save() {}\n"),
            ("s", "src/lib/index.ts", "export * from './helper';\n"),
            ("s", "src/lib/helper.ts", "export function helper() {}\n"),
            ("other", "src/express.ts", "export default 1;\n"),
        ]);
        let index = ImportIndex::new(&c);
        let routes = file(&c, "src/routes/v1/tasks.ts");

        assert_eq!(index.lookup(routes, "service"), Some((file(&c, "src/modules/tasks/tasks.service.ts"), None)));
        assert_eq!(index.lookup(routes, "helper"), Some((file(&c, "src/lib/index.ts"), Some("helper"))));
        assert_eq!(index.lookup(routes, "express"), None);
        assert_eq!(index.lookup(routes, "z"), None);

        let defined = index.defining_files(file(&c, "src/lib/index.ts"), "helper");
        assert!(defined.contains(&(file(&c, "src/lib/helper.ts"), "helper".to_string())));
    }

    #[test]
    fn python_modules_and_names_resolve() {
        let c = corpus(&[
            ("s", "app/api/routes.py", "from app.tasks import store\nfrom ..tasks.store import save as keep\nimport app.tasks.store as st\n"),
            ("s", "app/tasks/store.py", "def save():\n    pass\n"),
            ("s", "app/tasks/__init__.py", ""),
        ]);
        let index = ImportIndex::new(&c);
        let routes = file(&c, "app/api/routes.py");
        let store = file(&c, "app/tasks/store.py");

        assert_eq!(index.lookup(routes, "store"), Some((store, None)));
        assert_eq!(index.lookup(routes, "keep"), Some((store, Some("save"))));
        assert_eq!(index.lookup(routes, "st"), Some((store, None)));
    }
}
