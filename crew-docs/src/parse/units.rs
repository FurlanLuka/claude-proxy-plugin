use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use streaming_iterator::StreamingIterator;
use tree_sitter::{Node, Parser, Query, QueryCursor};

use crate::parse::languages::{self, LanguageSpec};
use crate::util::fnv1a_hex;

pub const TOP_LEVEL: &str = "(top level)";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord, Default)]
#[serde(rename_all = "lowercase")]
pub enum UnitKind {
    File,
    Function,
    Method,
    Class,
    Interface,
    Module,
    /// Members added to a type declared elsewhere (a Swift `extension`). Named after that type, so its
    /// members read `Type.member`; nothing refers to the extension itself.
    Extension,
    Constant,
    Type,
    Property,
    Macro,
    #[default]
    Other,
}

impl UnitKind {
    fn from_capture(capture: &str) -> Self {
        match capture.trim_start_matches("definition.") {
            "function" => Self::Function,
            "method" => Self::Method,
            "class" => Self::Class,
            "interface" => Self::Interface,
            "module" => Self::Module,
            "extension" => Self::Extension,
            "constant" => Self::Constant,
            "type" => Self::Type,
            "property" => Self::Property,
            "macro" => Self::Macro,
            _ => Self::Other,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Function => "fn",
            Self::Method => "method",
            Self::Class => "class",
            Self::Interface => "interface",
            Self::Module => "module",
            Self::Extension => "extension",
            Self::Constant => "const",
            Self::Type => "type",
            Self::Property => "prop",
            Self::Macro => "macro",
            Self::Other => "other",
        }
    }

    /// Kinds that plain identifiers (not calls) may refer to: data shapes and constants.
    pub fn is_type_like(self) -> bool {
        matches!(
            self,
            Self::Class | Self::Interface | Self::Type | Self::Constant | Self::Module
        )
    }
}

#[derive(Debug, Clone)]
pub struct ParsedUnit {
    pub id: String,
    pub source: String,
    pub path: String,
    pub name: String,
    pub qualified: String,
    pub kind: UnitKind,
    pub start_line: u32,
    pub end_line: u32,
    /// Non-blank lines this unit owns (nested definitions own their own lines).
    pub own_lines: u32,
    pub fingerprint: String,
    pub calls: Vec<String>,
    /// Every call with what it was called on, for telling same-named definitions apart.
    pub call_refs: Vec<CallRef>,
    pub idents: Vec<String>,
    pub routes: Vec<String>,
    pub flags: Vec<String>,
    /// String literals shaped like a name two programs would agree on: an event, a message type, a
    /// topic, an operation (`lesson.turn.completed`, `push_reminder_due`).
    pub wire_names: Vec<String>,
    pub deprecated: bool,
    pub is_test: bool,
}

#[derive(Debug, Clone)]
pub struct ParsedFile {
    pub source: String,
    pub path: String,
    pub language: Option<&'static str>,
    pub text: String,
    /// Index into `units` for each line (0-based line → unit). `units[0]` is the file's top level.
    pub line_owner: Vec<usize>,
    pub units: Vec<ParsedUnit>,
    pub is_test: bool,
    /// No grammar: the whole file is one unit and has no call graph.
    pub file_level: bool,
}

impl ParsedFile {
    pub fn line_text(&self, line: usize) -> &str {
        self.text.lines().nth(line).unwrap_or("")
    }
}

struct CompiledLanguage {
    spec: LanguageSpec,
    query: Query,
}

/// Holds one compiled tags query per language; compiling them is the slow part.
#[derive(Default)]
pub struct UnitParser {
    compiled: HashMap<&'static str, Option<CompiledLanguage>>,
}

struct Definition {
    kind: UnitKind,
    name: String,
    start_byte: usize,
    end_byte: usize,
    start_line: usize,
    end_line: usize,
    parent: Option<usize>,
}

impl UnitParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn parse(&mut self, source: &str, path: &str, text: &str) -> ParsedFile {
        let is_test = is_test_path(path);
        let Some(spec) = languages::for_path(path) else {
            return whole_file(source, path, text, is_test);
        };
        let lang_name = spec.name;
        let entry = self.compiled.entry(lang_name).or_insert_with(|| {
            Query::new(&spec.language, &spec.tags_query)
                .ok()
                .map(|query| CompiledLanguage { spec, query })
        });
        let Some(compiled) = entry.as_ref() else {
            return whole_file(source, path, text, is_test);
        };

        parse_with(compiled, source, path, text, is_test)
    }
}

fn whole_file(source: &str, path: &str, text: &str, is_test: bool) -> ParsedFile {
    let line_count = text.lines().count().max(1);
    let normalized = collapse_whitespace(text);

    ParsedFile {
        source: source.into(),
        path: path.into(),
        language: None,
        text: text.into(),
        line_owner: vec![0; line_count],
        units: vec![ParsedUnit {
            id: unit_id(source, path, &[], TOP_LEVEL, UnitKind::File, 0),
            source: source.into(),
            path: path.into(),
            name: TOP_LEVEL.into(),
            qualified: TOP_LEVEL.into(),
            kind: UnitKind::File,
            start_line: 1,
            end_line: line_count as u32,
            own_lines: count_non_blank(text) as u32,
            fingerprint: fnv1a_hex(normalized.as_bytes()),
            calls: Vec::new(),
            call_refs: Vec::new(),
            idents: Vec::new(),
            routes: Vec::new(),
            flags: Vec::new(),
            wire_names: Vec::new(),
            deprecated: false,
            is_test,
        }],
        is_test,
        file_level: true,
    }
}

fn parse_with(
    compiled: &CompiledLanguage,
    source: &str,
    path: &str,
    text: &str,
    is_test: bool,
) -> ParsedFile {
    let mut parser = Parser::new();

    if parser.set_language(&compiled.spec.language).is_err() {
        return whole_file(source, path, text, is_test);
    }

    let Some(tree) = parser.parse(text, None) else {
        return whole_file(source, path, text, is_test);
    };
    let root = tree.root_node();
    let bytes = text.as_bytes();
    let (mut defs, call_refs) = collect_tags(&compiled.query, root, bytes);
    link_parents(&mut defs);

    // A `let` inside a function is that function's code, not a definition anyone else can use.
    let local: Vec<bool> = defs
        .iter()
        .map(|def| {
            matches!(def.kind, UnitKind::Property | UnitKind::Constant)
                && def.parent.is_some_and(|p| matches!(defs[p].kind, UnitKind::Function | UnitKind::Method))
        })
        .collect();

    if local.contains(&true) {
        let mut is_local = local.into_iter();
        defs.retain(|_| !is_local.next().unwrap_or(false));
        link_parents(&mut defs);
    }

    let lines: Vec<&str> = text.lines().collect();
    let line_count = lines.len().max(1);
    let line_owner = assign_lines(&defs, line_count);

    let mut comments = Vec::new();
    let mut leaves = Vec::new();
    let mut strings = Vec::new();
    walk(root, &mut |node| {
        let kind = node.kind();

        if kind.contains("comment") {
            comments.push((node.start_byte(), node.end_byte()));
        } else if is_string_node(node) {
            strings.push(node);
        } else if node.child_count() == 0 && is_identifier_kind(kind) {
            leaves.push(node);
        }
    });

    let unit_count = defs.len() + 1;
    let mut calls: Vec<BTreeSet<String>> = vec![BTreeSet::new(); unit_count];
    let mut refs: Vec<BTreeSet<CallRef>> = vec![BTreeSet::new(); unit_count];
    let mut idents: Vec<BTreeSet<String>> = vec![BTreeSet::new(); unit_count];
    let mut routes: Vec<BTreeSet<String>> = vec![BTreeSet::new(); unit_count];
    let mut flags: Vec<BTreeSet<String>> = vec![BTreeSet::new(); unit_count];
    let mut wire_names: Vec<BTreeSet<String>> = vec![BTreeSet::new(); unit_count];
    let owner_of = |line: usize| line_owner.get(line).copied().unwrap_or(0);

    for (call, line) in call_refs {
        calls[owner_of(line)].insert(call.name.clone());
        refs[owner_of(line)].insert(call);
    }

    for leaf in leaves {
        let Ok(name) = leaf.utf8_text(bytes) else { continue };

        if name.len() < 2 {
            continue;
        }

        let owner = owner_of(leaf.start_position().row);

        if !compiled.spec.has_call_refs {
            calls[owner].insert(name.to_string());
            refs[owner].insert(CallRef { name: name.to_string(), qualifier: None, strict: false });
        }

        idents[owner].insert(name.to_string());
    }

    for node in strings {
        let Ok(raw) = node.utf8_text(bytes) else { continue };
        let value = strip_quotes(raw);
        let owner = owner_of(node.start_position().row);

        if is_route_shaped(value) {
            routes[owner].insert(value.to_string());
        }

        if is_flag_argument(node, bytes) && is_flag_shaped(value) {
            flags[owner].insert(value.to_string());
        }

        if is_wire_name(value) {
            wire_names[owner].insert(value.to_string());
        }
    }

    let mut units = Vec::with_capacity(unit_count);
    let mut ordinals: HashMap<(Vec<String>, String, UnitKind), u32> = HashMap::new();

    for index in 0..unit_count {
        let (name, kind, chain, start_line, end_line, ordinal) = if index == 0 {
            (TOP_LEVEL.to_string(), UnitKind::File, Vec::new(), 0, line_count - 1, 0)
        } else {
            let def = &defs[index - 1];
            let chain = container_chain(&defs, def.parent);
            let key = (chain.clone(), def.name.clone(), def.kind);
            let ordinal = *ordinals.entry(key.clone()).and_modify(|o| *o += 1).or_insert(0);

            (def.name.clone(), def.kind, chain, def.start_line, def.end_line, ordinal)
        };

        let own_text = own_text(index, &defs, &comments, text);
        let own_lines = line_owner
            .iter()
            .enumerate()
            .filter(|(line, owner)| **owner == index && !lines.get(*line).unwrap_or(&"").trim().is_empty())
            .count() as u32;
        let qualified = if chain.is_empty() {
            name.clone()
        } else {
            format!("{}.{}", chain.join("."), name)
        };
        let deprecated = index > 0 && is_marked_deprecated(&lines, start_line);
        let unit_is_test = is_test
            || chain.iter().any(|c| c == "tests" || c == "test")
            || (kind == UnitKind::Module && matches!(name.as_str(), "tests" | "test" | "test_support"));

        units.push(ParsedUnit {
            id: unit_id(source, path, &chain, &name, kind, ordinal),
            source: source.into(),
            path: path.into(),
            name,
            qualified,
            kind,
            start_line: start_line as u32 + 1,
            end_line: end_line as u32 + 1,
            own_lines,
            fingerprint: fnv1a_hex(collapse_whitespace(&own_text).as_bytes()),
            calls: calls[index].iter().cloned().collect(),
            call_refs: refs[index].iter().cloned().collect(),
            idents: idents[index].iter().cloned().collect(),
            routes: routes[index].iter().cloned().collect(),
            flags: flags[index].iter().cloned().collect(),
            wire_names: wire_names[index].iter().cloned().collect(),
            deprecated,
            is_test: unit_is_test,
        });
    }

    ParsedFile {
        source: source.into(),
        path: path.into(),
        language: Some(compiled.spec.name),
        text: text.into(),
        line_owner,
        units,
        is_test,
        file_level: false,
    }
}

/// A call site: the name called and, when it is called on something (`scan::run`, `store.save`,
/// `APIClient.shared.request`), the last name of that something. `strict` is set for paths (`a::b`),
/// which always name a module or type, unlike `a.b`, where `a` may be a variable.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CallRef {
    pub name: String,
    pub qualifier: Option<String>,
    pub strict: bool,
}

const RECEIVER_FIELDS: &[&str] = &["path", "object", "operand", "value", "scope", "target", "receiver"];

fn call_ref(name: &str, name_node: Node, bytes: &[u8]) -> CallRef {
    let mut parent = name_node.parent();

    if parent.is_some_and(|p| p.kind() == "navigation_suffix") {
        parent = parent.and_then(|p| p.parent());
    }

    let receiver = parent.and_then(|p| {
        RECEIVER_FIELDS
            .iter()
            .filter_map(|f| p.child_by_field_name(f))
            .find(|c| c.id() != name_node.id() && c.end_byte() <= name_node.start_byte())
            .map(|c| (p.kind(), c))
    });
    let Some((parent_kind, node)) = receiver else {
        return CallRef { name: name.to_string(), qualifier: None, strict: false };
    };
    let text = node.utf8_text(bytes).unwrap_or("");
    let simple = !text.contains('(') && !text.contains('[');
    let last = text
        .rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
        .find(|w| !w.is_empty())
        .filter(|_| simple)
        .filter(|w| !matches!(*w, "self" | "this" | "Self" | "super" | "crate"));

    CallRef {
        name: name.to_string(),
        qualifier: last.map(str::to_string),
        strict: last.is_some() && parent_kind.starts_with("scoped"),
    }
}

fn collect_tags(query: &Query, root: Node, bytes: &[u8]) -> (Vec<Definition>, Vec<(CallRef, usize)>) {
    let names = query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, root, bytes);
    let mut defs: Vec<Definition> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut refs = Vec::new();

    while let Some(m) = matches.next() {
        let mut name_node = None;
        let mut tagged = None;

        for capture in m.captures {
            let capture_name = names[capture.index as usize];

            if capture_name == "name" {
                name_node = Some(capture.node);
            } else if capture_name.starts_with("definition.") || capture_name.starts_with("reference.") {
                tagged = Some((capture_name, capture.node));
            }
        }

        let (Some(name_node), Some((capture_name, node))) = (name_node, tagged) else {
            continue;
        };
        let Ok(name) = name_node.utf8_text(bytes) else { continue };

        if capture_name.starts_with("reference.") {
            refs.push((call_ref(name, name_node, bytes), node.start_position().row));
            continue;
        }

        if !seen.insert((node.start_byte(), node.end_byte())) {
            continue;
        }

        let kind = UnitKind::from_capture(capture_name);
        // `extension [Turn]` and `extension Turn?` extend `Turn`: the name is the type, not its spelling.
        let name = match kind {
            UnitKind::Extension => name.chars().filter(|c| c.is_alphanumeric() || matches!(c, '_' | '.')).collect(),
            _ => name.to_string(),
        };

        defs.push(Definition {
            kind,
            name,
            start_byte: node.start_byte(),
            end_byte: node.end_byte(),
            start_line: node.start_position().row,
            end_line: node.end_position().row,
            parent: None,
        });
    }

    defs.sort_by(|a, b| a.start_byte.cmp(&b.start_byte).then(b.end_byte.cmp(&a.end_byte)));

    (defs, refs)
}

/// Parent = the closest earlier definition whose byte range contains this one.
fn link_parents(defs: &mut [Definition]) {
    let mut stack: Vec<usize> = Vec::new();

    for i in 0..defs.len() {
        while let Some(&top) = stack.last() {
            if defs[top].end_byte >= defs[i].end_byte && defs[top].start_byte <= defs[i].start_byte {
                break;
            }

            stack.pop();
        }

        defs[i].parent = stack.last().copied();
        stack.push(i);
    }
}

/// Each line goes to the innermost definition spanning it; unit indices are offset by one because
/// index 0 is the file's top level.
fn assign_lines(defs: &[Definition], line_count: usize) -> Vec<usize> {
    let mut owner = vec![0usize; line_count];

    for (i, def) in defs.iter().enumerate() {
        let end = def.end_line.min(line_count - 1);

        if def.start_line <= end {
            owner[def.start_line..=end].fill(i + 1);
        }
    }

    owner
}

fn container_chain(defs: &[Definition], mut parent: Option<usize>) -> Vec<String> {
    let mut chain = Vec::new();

    while let Some(p) = parent {
        chain.push(defs[p].name.clone());
        parent = defs[p].parent;
    }

    chain.reverse();
    chain
}

/// The unit's text with nested definitions and comments cut out, so a change inside a method does not
/// mark its class as changed, and a comment edit marks nothing.
fn own_text(index: usize, defs: &[Definition], comments: &[(usize, usize)], text: &str) -> String {
    let (start, end) = if index == 0 {
        (0, text.len())
    } else {
        (defs[index - 1].start_byte, defs[index - 1].end_byte)
    };
    let this = if index == 0 { None } else { Some(index - 1) };
    let mut holes: Vec<(usize, usize)> = defs
        .iter()
        .filter(|d| d.parent == this)
        .map(|d| (d.start_byte, d.end_byte))
        .filter(|(s, e)| *s >= start && *e <= end && !(*s == start && *e == end))
        .collect();
    holes.extend(comments.iter().copied().filter(|(s, e)| *s >= start && *e <= end));
    holes.sort();

    let mut out = String::new();
    let mut cursor = start;

    for (s, e) in holes {
        if s > cursor {
            out.push_str(&text[cursor..s]);
        }

        cursor = cursor.max(e);
    }

    if cursor < end {
        out.push_str(&text[cursor..end]);
    }

    out
}

fn walk<'a>(node: Node<'a>, visit: &mut impl FnMut(Node<'a>)) {
    let mut cursor = node.walk();
    let mut stack = vec![node];

    while let Some(current) = stack.pop() {
        visit(current);

        for child in current.children(&mut cursor) {
            stack.push(child);
        }
    }
}

fn is_identifier_kind(kind: &str) -> bool {
    kind.contains("identifier") || kind == "constant" || kind == "type_name"
}

fn is_string_node(node: Node) -> bool {
    let kind = node.kind();
    let stringy = matches!(
        kind,
        "string"
            | "string_literal"
            | "interpreted_string_literal"
            | "raw_string_literal"
            | "template_string"
            | "line_string_literal"
    );

    stringy
        && node
            .parent()
            .map(|p| !p.kind().contains("string"))
            .unwrap_or(true)
}

fn strip_quotes(raw: &str) -> &str {
    raw.trim_start_matches(['r', 'b', 'f', 'u', '@'])
        .trim_matches(|c| c == '"' || c == '\'' || c == '`')
}

pub fn is_route_shaped(value: &str) -> bool {
    value.len() >= 2
        && value.len() <= 200
        && value.starts_with('/')
        && !value.starts_with("//")
        && value.chars().any(|c| c.is_ascii_alphabetic())
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric() || "/-_:{}.()$<>\\*".contains(c)
        })
}

/// File endings that make a dotted string a file name, not a name on the wire.
const FILE_ENDINGS: &[&str] = &[
    "json", "js", "ts", "tsx", "jsx", "py", "rs", "go", "swift", "java", "kt", "md", "txt", "png", "jpg", "jpeg",
    "svg", "gif", "css", "scss", "html", "yml", "yaml", "xml", "csv", "pdf", "mp3", "mp4", "wav", "lock", "env",
    "com", "org", "net", "io", "dev", "app",
];

/// A string two programs could agree on as a name: two or more words joined by `.`, `:`, `_` or `-`
/// (`lesson.turn.completed`, `push_reminder_due`), not a file name, a host or a version.
pub fn is_wire_name(value: &str) -> bool {
    let words: Vec<&str> = value.split(['.', ':', '_', '-']).collect();

    (8..=64).contains(&value.len())
        && words.len() >= 2
        && value.chars().all(|c| c.is_ascii_alphanumeric() || "._:-".contains(c))
        && words.iter().all(|w| !w.is_empty())
        && words.iter().filter(|w| w.len() >= 3 && w.chars().all(|c| c.is_ascii_alphabetic())).count() >= 2
        // Date and time patterns (`YYYY-MM-DDTHH:mm:ss`) are formats, not names.
        && !value.to_ascii_lowercase().contains("yyyy")
        && !value.to_ascii_lowercase().contains("hh:mm")
        && !words.last().is_some_and(|last| value.contains('.') && FILE_ENDINGS.contains(&last.to_ascii_lowercase().as_str()))
}

fn is_flag_shaped(value: &str) -> bool {
    (3..=80).contains(&value.len())
        && value.chars().any(|c| c.is_ascii_alphabetic())
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c))
}

/// A string passed to a call whose callee mentions flags, features, toggles or experiments.
fn is_flag_argument(node: Node, bytes: &[u8]) -> bool {
    let mut current = node.parent();

    for _ in 0..4 {
        let Some(n) = current else { return false };
        let kind = n.kind();

        if kind.contains("call") || kind.contains("invocation") {
            let callee = n
                .child(0)
                .and_then(|c| c.utf8_text(bytes).ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            // Only the start of the callee matters, and it may hold any text (non-ASCII test data included).
            let callee = &callee[..callee.floor_char_boundary(120)];

            return ["flag", "feature", "toggle", "experiment", "variation", "isenabled", "gate"]
                .iter()
                .any(|word| callee.contains(word));
        }

        current = n.parent();
    }

    false
}

/// The definition's first line, or the comment/attribute block directly above it, says deprecated.
fn is_marked_deprecated(lines: &[&str], start_line: usize) -> bool {
    let mentions = |line: &str| line.to_ascii_lowercase().contains("deprecated");
    let annotated = |line: &str| {
        let lower = line.to_ascii_lowercase();
        ["@deprecated", "#[deprecated", "[[deprecated", "@available(*, deprecated"].iter().any(|m| lower.contains(m))
    };

    // On the definition line itself only an annotation counts: `fn remove_deprecated()` is live code.
    if lines.get(start_line).is_some_and(|l| annotated(l)) {
        return true;
    }

    let mut line = start_line;

    for _ in 0..6 {
        let Some(previous) = line.checked_sub(1) else { break };
        let text = lines.get(previous).map(|l| l.trim()).unwrap_or("");
        let is_annotation = ["//", "/*", "*", "#", "@", "\"\"\""]
            .iter()
            .any(|marker| text.starts_with(marker));

        if !is_annotation {
            break;
        }

        if mentions(text) {
            return true;
        }

        line = previous;
    }

    false
}

pub fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let file = lower.rsplit('/').next().unwrap_or(&lower);
    let original_stem = path.rsplit('/').next().unwrap_or(path).split('.').next().unwrap_or("");
    let jvm_or_swift = [".java", ".kt", ".swift"].iter().any(|ext| file.ends_with(ext));
    let in_test_dir = ["test/", "tests/", "__tests__/", "spec/", "specs/", "uitests/"]
        .iter()
        .any(|dir| lower.starts_with(dir) || lower.contains(&format!("/{dir}")));

    // Previews and stories show a screen with made-up data for the people building it. Like tests,
    // they describe the code next to them and are not something the product does.
    let in_preview_dir = ["previews/", "preview content/", "__stories__/"]
        .iter()
        .any(|dir| lower.starts_with(dir) || lower.contains(&format!("/{dir}")));
    let is_preview = in_preview_dir
        || file.contains(".stories.")
        || (file.ends_with(".swift") && (original_stem.ends_with("Preview") || original_stem.ends_with("Previews")));

    in_test_dir
        || is_preview
        || file.contains(".test.")
        || file.contains(".spec.")
        || file.ends_with("_test.go")
        || file.ends_with("_test.py")
        || file.starts_with("test_")
        || matches!(file.split('.').next(), Some("testing" | "test_support" | "test_helpers" | "testutil" | "testutils"))
        || (jvm_or_swift && (original_stem.ends_with("Test") || original_stem.ends_with("Tests")))
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn count_non_blank(text: &str) -> usize {
    text.lines().filter(|l| !l.trim().is_empty()).count()
}

pub fn unit_id(
    source: &str,
    path: &str,
    chain: &[String],
    name: &str,
    kind: UnitKind,
    ordinal: u32,
) -> String {
    if kind == UnitKind::File {
        return format!("{source}:{path}#<top>");
    }

    let prefix = if chain.is_empty() {
        String::new()
    } else {
        format!("{}.", chain.join("."))
    };
    let suffix = if ordinal > 0 {
        format!("@{ordinal}")
    } else {
        String::new()
    };

    format!("{source}:{path}#{prefix}{name}~{}{suffix}", kind.label())
}

/// `source:path` part of a unit id.
pub fn file_key_of(unit_id: &str) -> &str {
    unit_id.split_once('#').map(|(f, _)| f).unwrap_or(unit_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(path: &str, text: &str) -> ParsedFile {
        UnitParser::new().parse("s", path, text)
    }

    fn unit<'a>(file: &'a ParsedFile, qualified: &str) -> &'a ParsedUnit {
        file.units
            .iter()
            .find(|u| u.qualified == qualified)
            .unwrap_or_else(|| panic!("no unit {qualified} in {:?}", file.units.iter().map(|u| &u.qualified).collect::<Vec<_>>()))
    }

    #[test]
    fn python_units_calls_and_ownership() {
        let file = parse(
            "app/reminders.py",
            "import x\n\nclass Scheduler:\n    def run(self):\n        find_due()\n        send_email('a')\n\ndef find_due():\n    return []\n",
        );

        let run = unit(&file, "Scheduler.run");
        assert_eq!(run.kind, UnitKind::Function);
        assert_eq!(run.calls, vec!["find_due", "send_email"]);
        assert_eq!(run.id, "s:app/reminders.py#Scheduler.run~fn");
        assert_eq!(unit(&file, "Scheduler").own_lines, 1);
        assert_eq!(unit(&file, TOP_LEVEL).own_lines, 1);
        assert_eq!(unit(&file, "find_due").start_line, 8);
    }

    #[test]
    fn fingerprint_ignores_comments_and_whitespace_but_not_code() {
        let base = parse("a.ts", "function f() {\n  return 1;\n}\n");
        let commented = parse("a.ts", "// note\nfunction f() {\n  // why\n  return   1;\n}\n");
        let changed = parse("a.ts", "function f() {\n  return 2;\n}\n");

        assert_eq!(unit(&base, "f").fingerprint, unit(&commented, "f").fingerprint);
        assert_ne!(unit(&base, "f").fingerprint, unit(&changed, "f").fingerprint);
    }

    #[test]
    fn change_inside_method_does_not_touch_class() {
        let a = parse("a.py", "class A:\n    def m(self):\n        return 1\n");
        let b = parse("a.py", "class A:\n    def m(self):\n        return 2\n");

        assert_eq!(unit(&a, "A").fingerprint, unit(&b, "A").fingerprint);
        assert_ne!(unit(&a, "A.m").fingerprint, unit(&b, "A.m").fingerprint);
    }

    #[test]
    fn same_named_siblings_get_distinct_ids() {
        let file = parse(
            "a.rs",
            "struct A;\nimpl A { fn new() -> A { A } }\nstruct B;\nimpl B { fn new() -> B { B } }\n",
        );
        let ids: BTreeSet<&str> = file.units.iter().map(|u| u.id.as_str()).collect();

        assert_eq!(ids.len(), file.units.len());
        assert!(ids.contains("s:a.rs#new~method@1"));
    }

    #[test]
    fn routes_and_flags_are_collected() {
        let file = parse(
            "routes.js",
            "router.post('/tasks/:id/remind', remind)\nfunction remind() { if (isFeatureEnabled('smart-reminders')) { log('hello world') } }\n",
        );

        assert_eq!(unit(&file, TOP_LEVEL).routes, vec!["/tasks/:id/remind"]);
        assert_eq!(unit(&file, TOP_LEVEL).calls, vec!["post"]);
        assert_eq!(unit(&file, "remind").flags, vec!["smart-reminders"]);
    }

    #[test]
    fn wire_names_are_names_not_files_or_versions() {
        for name in ["lesson.turn.completed", "push_reminder_due", "billing:invoice-paid", "order-status-changed"] {
            assert!(is_wire_name(name), "{name}");
        }

        for other in ["config.json", "api.example.com", "1.2.3-beta", "hello", "a.b.c.d", "two words.here", "utf-8", "YYYY-MM-DDTHH:mm:ss"] {
            assert!(!is_wire_name(other), "{other}");
        }
    }

    #[test]
    fn long_non_ascii_callees_do_not_panic() {
        // Puts the first byte of 山 at index 119, so cutting at 120 lands inside it.
        let padding = "x".repeat(108);
        let file = parse("cases.test.ts", &format!("it.each([['{padding}山水', 'a-b']])('works', () => {{}})\n"));

        assert!(unit(&file, TOP_LEVEL).flags.is_empty());
    }

    #[test]
    fn a_swift_extension_is_named_for_the_type_it_extends() {
        let file = parse(
            "App/Coordinator+Options.swift",
            "extension Coordinator {\n    func selectOption() {\n        send()\n    }\n\n    func addOption() {}\n}\n",
        );
        let names: Vec<&str> = file.units.iter().map(|u| u.qualified.as_str()).collect();

        assert!(names.contains(&"Coordinator.selectOption") && names.contains(&"Coordinator.addOption"), "{names:?}");
        assert!(!names.contains(&"selectOption"), "{names:?}");

        let sugar = parse("App/Turns+Update.swift", "extension [Turn] {\n    mutating func apply() {}\n}\n");

        assert!(sugar.units.iter().any(|u| u.qualified == "Turn.apply"), "{:?}", sugar.units.iter().map(|u| &u.qualified).collect::<Vec<_>>());
    }

    #[test]
    fn swift_uses_identifiers_as_calls() {
        let file = parse(
            "App/RemindersView.swift",
            "struct RemindersView {\n  func load() { ReminderAPI.fetch(\"/tasks/\\(id)/remind\") }\n}\n",
        );
        let load = unit(&file, "RemindersView.load");

        assert!(load.calls.contains(&"fetch".to_string()));
        assert_eq!(load.routes, vec!["/tasks/\\(id)/remind"]);
    }

    #[test]
    fn unsupported_file_is_one_unit() {
        let file = parse("App.kt", "fun main() {\n}\n\n");

        assert!(file.file_level);
        assert_eq!(file.units.len(), 1);
        assert_eq!(file.units[0].own_lines, 2);
    }

    #[test]
    fn test_paths_and_rust_test_modules() {
        assert!(is_test_path("src/foo.test.ts"));
        assert!(is_test_path("tests/a.rs"));
        assert!(is_test_path("pkg/a_test.go"));
        assert!(!is_test_path("src/contest.rs"));
        assert!(is_test_path("App/Calling/Previews/CallPreviewData.swift"));
        assert!(is_test_path("App/Calling/LessonCardStatesPreview.swift"));
        assert!(is_test_path("src/components/Button.stories.tsx"));
        assert!(!is_test_path("src/lessonPreview/service.ts"));
        assert!(!is_test_path("App/Stories/StoryView.swift"));
        assert!(!is_test_path("src/main/java/app/Latest.java"));
        assert!(!is_test_path("app/Contest.kt"));
        assert!(is_test_path("src/test/FooTest.java") && is_test_path("App/FooTests.swift") && is_test_path("Foo/BarTest.kt"));
        assert!(is_test_path("src/testing.rs"));

        let file = parse("src/a.rs", "fn a() {}\n#[cfg(test)]\nmod tests {\n  fn t() { a() }\n}\n");
        assert!(unit(&file, "tests.t").is_test);
        assert!(!unit(&file, "a").is_test);
    }

    #[test]
    fn deprecated_marker_is_seen() {
        let file = parse("a.ts", "/** @deprecated use g */\nfunction f() {}\nfunction g() {}\n");

        assert!(unit(&file, "f").deprecated);
        assert!(!unit(&file, "g").deprecated);
    }
}
