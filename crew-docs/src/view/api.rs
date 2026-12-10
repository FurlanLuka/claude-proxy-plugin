//! The JSON API the search UI reads: `/search`, `/docs/:id`, `/areas`, `/areas/:id` and `/meta`, all
//! answered from the map's state.json through a search index that is rebuilt only when the file changes.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use serde_json::{json, Value};
use tracing::info;

use crate::map::model::{EntryKind, State};
use crate::map::store::{self, OtherVersion};
use crate::search::index::{split_technical, split_walkthrough, CodeKind, Doc, DocKind, Index, Part, OTHER_AREA};
use crate::search::rank::{self, CodeTab, Matched};

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 100;
/// A writing scan saves state.json every few seconds; checking it more often only rebuilds the index
/// for one doc's change at a time.
const RECHECK_EVERY: Duration = Duration::from_secs(1);
const EXAMPLE_FEATURES: usize = 2;

#[derive(Debug, Clone, PartialEq)]
pub enum ApiError {
    NoMap,
    OtherVersion(String),
    Unreadable(String),
    BadRequest(String),
    NotFound(String),
}

impl ApiError {
    pub fn status(&self) -> u16 {
        match self {
            Self::NoMap | Self::NotFound(_) => 404,
            Self::OtherVersion(_) => 409,
            Self::BadRequest(_) => 400,
            Self::Unreadable(_) => 500,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::NoMap => "no map yet: run crew-docs scan".into(),
            Self::OtherVersion(m) | Self::Unreadable(m) | Self::BadRequest(m) | Self::NotFound(m) => m.clone(),
        }
    }

    pub fn body(&self) -> Vec<u8> {
        serde_json::to_vec(&json!({ "error": self.message() })).unwrap_or_default()
    }
}

/// What tells two versions of state.json apart. An atomic save is a new file, so its inode changes even
/// when the time and size happen to match.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    modified: Option<SystemTime>,
    len: u64,
    inode: u64,
}

fn key_of(meta: &std::fs::Metadata) -> Key {
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(meta);
    #[cfg(not(unix))]
    let inode = 0;

    Key { modified: meta.modified().ok(), len: meta.len(), inode }
}

#[derive(Default)]
struct Cached {
    key: Option<Key>,
    loaded: Option<(Arc<State>, Arc<Index>)>,
    checked: Option<Instant>,
}

/// The map and its search index, kept until state.json changes.
#[derive(Default)]
pub struct IndexCache {
    cached: Mutex<Cached>,
}

impl IndexCache {
    pub fn get(&self, output: &Path) -> Result<(Arc<State>, Arc<Index>), ApiError> {
        let mut cached = self.cached.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        if let (Some(loaded), Some(checked)) = (&cached.loaded, cached.checked) {
            if checked.elapsed() < RECHECK_EVERY {
                return Ok(loaded.clone());
            }
        }

        let meta = std::fs::metadata(store::state_path(output)).map_err(|_| ApiError::NoMap)?;
        let key = key_of(&meta);
        cached.checked = Some(Instant::now());

        if let (Some(loaded), true) = (&cached.loaded, cached.key.as_ref() == Some(&key)) {
            return Ok(loaded.clone());
        }

        let started = Instant::now();
        let state = match store::load(output) {
            Ok(Some(state)) => state,
            Ok(None) => return Err(ApiError::NoMap),
            Err(e) if e.downcast_ref::<OtherVersion>().is_some() => return Err(ApiError::OtherVersion(format!("{e:#}"))),
            Err(e) => return Err(ApiError::Unreadable(format!("{e:#}"))),
        };
        let index = Index::build(&state);
        info!(docs = index.docs.len(), code = index.code.len(), ms = started.elapsed().as_millis() as u64, "search index built");

        let loaded = (Arc::new(state), Arc::new(index));
        cached.key = Some(key);
        cached.loaded = Some(loaded.clone());

        Ok(loaded)
    }
}

/// Answers an API path, or `None` when `path` is not one.
pub fn respond(path: &str, query: &str, cache: &IndexCache, output: &Path) -> Option<Result<Value, ApiError>> {
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    let route = match segments.as_slice() {
        ["search"] => Route::Search,
        ["docs", id] => Route::Doc(id),
        ["areas"] => Route::Areas,
        ["areas", id] => Route::Area(id),
        ["meta"] => Route::Meta,
        _ => return None,
    };

    Some(answer(route, query, cache, output))
}

enum Route<'a> {
    Search,
    Doc(&'a str),
    Areas,
    Area(&'a str),
    Meta,
}

fn answer(route: Route, query: &str, cache: &IndexCache, output: &Path) -> Result<Value, ApiError> {
    let params = parse_query(query)?;
    let (state, index) = cache.get(output)?;

    match route {
        Route::Search => search(&index, &SearchParams::from(&params)?),
        Route::Doc(id) => doc(&state, &index, &decode(id)?),
        Route::Areas => Ok(areas(&state, &index)),
        Route::Area(id) => area(&state, &index, &decode(id)?),
        Route::Meta => Ok(meta(&state, &index)),
    }
}

// ---------- /search ----------

struct SearchParams {
    q: String,
    area: Option<String>,
    kind: Kind,
    limit: usize,
    offset: usize,
    as_typed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Docs,
    Code(CodeTab),
}

impl SearchParams {
    fn from(params: &HashMap<String, String>) -> Result<Self, ApiError> {
        let number = |name: &str, default: usize| -> Result<usize, ApiError> {
            match params.get(name).filter(|v| !v.is_empty()) {
                Some(v) => v.parse().map_err(|_| ApiError::BadRequest(format!("{name} must be a number, got {v:?}"))),
                None => Ok(default),
            }
        };
        let kind = match params.get("kind").map(String::as_str).unwrap_or("docs") {
            "docs" | "" => Kind::Docs,
            "routes" => Kind::Code(CodeTab::Routes),
            "functions" => Kind::Code(CodeTab::Functions),
            "files" => Kind::Code(CodeTab::Files),
            other => return Err(ApiError::BadRequest(format!("kind must be docs, routes, functions or files, got {other:?}"))),
        };

        Ok(Self {
            q: params.get("q").cloned().unwrap_or_default(),
            area: params.get("area").filter(|a| !a.is_empty()).cloned(),
            kind,
            limit: number("limit", DEFAULT_LIMIT)?.clamp(1, MAX_LIMIT),
            offset: number("offset", 0)?,
            as_typed: params.get("as_typed").is_some_and(|v| v == "1" || v == "true"),
        })
    }
}

fn is_entry(doc: &Doc) -> bool {
    matches!(doc.kind, DocKind::Feature | DocKind::System)
}

fn search(index: &Index, params: &SearchParams) -> Result<Value, ApiError> {
    let (terms, corrections) = rank::prepare(index, &params.q, params.as_typed);
    let in_area = |doc: &Doc| params.area.as_deref().is_none_or(|area| doc.area_id == area);
    let (everywhere, matched) = rank::search_docs(index, &terms, is_entry);
    let docs: Vec<&rank::DocHit> = everywhere.iter().filter(|h| in_area(&index.docs[h.doc])).collect();
    let in_scope = |doc: &Doc| is_entry(doc) && in_area(doc);
    let unowned = params.area.is_none();
    let code = |tab| rank::search_code(index, &terms, tab, in_scope, unowned);
    let (routes, functions, files) = (code(CodeTab::Routes), code(CodeTab::Functions), code(CodeTab::Files));

    let mut by_area: BTreeMap<&str, usize> = BTreeMap::new();

    for hit in &everywhere {
        *by_area.entry(index.docs[hit.doc].area_id.as_str()).or_default() += 1;
    }

    let areas: Vec<Value> = index
        .areas
        .iter()
        .map(|a| json!({ "id": a.id, "name": a.name, "docs": by_area.get(a.id.as_str()).copied().unwrap_or(0) }))
        .collect();
    let page = |total: usize| params.offset.min(total)..(params.offset + params.limit).min(total);

    let (kind, total, results): (&str, usize, Vec<Value>) = match params.kind {
        Kind::Docs => ("docs", docs.len(), docs[page(docs.len())].iter().map(|h| doc_result(index, h)).collect()),
        Kind::Code(tab) => {
            let (name, lines) = match tab {
                CodeTab::Routes => ("routes", &routes),
                CodeTab::Functions => ("functions", &functions),
                CodeTab::Files => ("files", &files),
            };
            (name, lines.len(), lines[page(lines.len())].iter().map(|&i| code_result(index, i)).collect())
        }
    };

    Ok(json!({
        "query": params.q,
        "terms": terms.iter().map(|t| &t.needle).collect::<Vec<_>>(),
        "corrected": corrections.iter().map(|c| json!({ "from": c.from, "to": c.to })).collect::<Vec<_>>(),
        "as_typed": params.as_typed,
        "match": match matched { Matched::All => "all", Matched::Some => "some", Matched::None => "none" },
        "kind": kind,
        "total": total,
        "offset": params.offset,
        "limit": params.limit,
        "counts": { "docs": docs.len(), "routes": routes.len(), "functions": functions.len(), "files": files.len() },
        "areas": areas,
        "results": results,
    }))
}

fn doc_result(index: &Index, hit: &rank::DocHit) -> Value {
    let doc = &index.docs[hit.doc];
    let passage = hit.passage.as_ref().map(|p| {
        let passage = &doc.passages[p.passage];
        json!({ "section": passage.section.as_str(), "heading": passage.heading, "part": passage.part, "snippet": p.snippet })
    });
    let code = hit.code.as_ref().map(|c| {
        let line = &index.code[c.line];
        json!({ "kind": line.kind.as_str(), "line": line.line, "more": c.more })
    });

    json!({
        "id": doc.id,
        "name": doc.name,
        "kind": doc.kind.as_str(),
        "area": { "id": doc.area_id, "name": doc.area_name },
        "group": doc.group,
        "repos": doc.repos,
        "score": (hit.score * 100.0).round() / 100.0,
        "match": { "passage": passage, "code": code },
    })
}

fn code_result(index: &Index, line: usize) -> Value {
    let code = &index.code[line];
    let docs: Vec<Value> = code.docs.iter().map(|&d| &index.docs[d]).filter(|d| is_entry(d)).map(doc_link).collect();

    json!({
        "line": code.line,
        "kind": code.kind.as_str(),
        "file": code.file,
        "lines": code.lines.map(|(start, end)| json!({ "start": start, "end": end })),
        "docs": docs,
    })
}

fn doc_link(doc: &Doc) -> Value {
    json!({ "id": doc.id, "name": doc.name, "kind": doc.kind.as_str() })
}

// ---------- /docs/:id ----------

#[derive(Serialize)]
struct Connection {
    id: String,
    name: String,
    kind: &'static str,
    count: u32,
    names: Vec<String>,
}

fn kind_str(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::Feature => "feature",
        EntryKind::System => "system",
    }
}

fn parts_json(parts: Vec<Part>) -> Vec<Value> {
    parts.into_iter().map(|p| json!({ "heading": p.heading, "part": p.part, "text": p.text })).collect()
}

fn doc(state: &State, index: &Index, id: &str) -> Result<Value, ApiError> {
    let not_found = || ApiError::NotFound(format!("no doc {id:?}"));
    let entry = state.entries.get(id).filter(|e| !e.provisional).ok_or_else(not_found)?;
    let indexed = index.doc(id).ok_or_else(not_found)?;
    let settled = |slug: &str| state.entries.get(slug).filter(|e| !e.provisional);

    let mut lines = 0u64;
    let mut files: BTreeSet<String> = BTreeSet::new();

    for unit in state.units_of(id) {
        lines += u64::from(unit.lines);
        files.insert(format!("{}:{}", unit.source, unit.path));
    }

    let uses: Vec<Connection> = entry
        .uses
        .iter()
        .filter_map(|to| settled(to))
        .map(|other| {
            let called = entry.calls.get(&other.slug);
            Connection {
                id: other.slug.clone(),
                name: other.name.clone(),
                kind: kind_str(other.kind()),
                count: called.map_or(0, |c| c.count),
                names: called.map(|c| c.names.clone()).unwrap_or_default(),
            }
        })
        .collect();
    let used_by: Vec<Connection> = entry
        .used_by
        .iter()
        .filter_map(|from| settled(from))
        .map(|other| {
            let called = other.calls.get(id);
            Connection {
                id: other.slug.clone(),
                name: other.name.clone(),
                kind: kind_str(other.kind()),
                count: called.map_or(0, |c| c.count),
                names: called.map(|c| c.names.clone()).unwrap_or_default(),
            }
        })
        .collect();
    let entry_points: Vec<Value> = entry
        .entry_points
        .iter()
        .map(|label| json!({ "label": label, "full_paths": entry.full_routes.get(label).cloned().unwrap_or_default() }))
        .collect();

    Ok(json!({
        "id": entry.slug,
        "name": entry.name,
        "kind": kind_str(entry.kind()),
        "area": { "id": indexed.area_id, "name": indexed.area_name },
        "group": indexed.group,
        "repos": entry.sources,
        "lines": lines,
        "last_changed": entry.last_changed,
        "doc": entry.doc,
        "what_it_does": entry.what_it_does,
        "walkthrough": entry.walkthrough,
        "walkthrough_parts": parts_json(split_walkthrough(entry.walkthrough.as_deref().unwrap_or(""))),
        "how_it_works": entry.how_it_works,
        "technical_parts": parts_json(split_technical(entry.how_it_works.as_deref().unwrap_or(""))),
        "entry_points": entry_points,
        "files": files,
        "tests": entry.test_files,
        "uses": uses,
        "used_by": used_by,
    }))
}

// ---------- /areas ----------

fn entry_docs<'a>(index: &'a Index, area_id: &'a str) -> impl Iterator<Item = &'a Doc> + 'a {
    index.docs.iter().filter(move |d| is_entry(d) && d.area_id == area_id)
}

fn areas(state: &State, index: &Index) -> Value {
    let list: Vec<Value> = index
        .areas
        .iter()
        .map(|a| {
            let docs: Vec<&Doc> = entry_docs(index, &a.id).collect();
            let systems = docs.iter().filter(|d| d.kind == DocKind::System).count();
            let summary = state.areas.get(&a.id).and_then(|area| area.summary.clone()).unwrap_or_default();

            json!({ "id": a.id, "name": a.name, "summary": summary, "features": docs.len() - systems, "systems": systems })
        })
        .collect();

    Value::Array(list)
}

fn area(state: &State, index: &Index, id: &str) -> Result<Value, ApiError> {
    let info = index.areas.iter().find(|a| a.id == id).ok_or_else(|| ApiError::NotFound(format!("no area {id:?}")))?;
    let described = state.areas.get(id);
    let mut docs: Vec<&Doc> = entry_docs(index, id).collect();
    docs.sort_by(|a, b| (a.kind == DocKind::System).cmp(&(b.kind == DocKind::System)).then_with(|| a.name.cmp(&b.name)));

    // Groups the area page describes come first, in its order, then any others entries name.
    let mut names: Vec<String> = described.map(|a| a.groups.keys().cloned().collect()).unwrap_or_default();

    for doc in &docs {
        if !names.contains(&doc.group) {
            names.push(doc.group.clone());
        }
    }

    let groups: Vec<Value> = names
        .iter()
        .filter_map(|name| {
            let members: Vec<Value> = docs
                .iter()
                .filter(|d| &d.group == name)
                .map(|d| {
                    let description = state.entries.get(&d.id).and_then(|e| e.what_it_does.as_deref()).map(first_sentence).unwrap_or_default();
                    json!({ "id": d.id, "name": d.name, "kind": d.kind.as_str(), "description": description })
                })
                .collect();
            let description = described.and_then(|a| a.groups.get(name)).cloned().unwrap_or_default();

            (!members.is_empty()).then(|| json!({ "name": name, "description": description, "entries": members }))
        })
        .collect();

    Ok(json!({
        "id": info.id,
        "name": info.name,
        "summary": described.and_then(|a| a.summary.clone()).unwrap_or_default(),
        "groups": groups,
    }))
}

fn first_sentence(text: &str) -> String {
    let line = text.trim().lines().next().unwrap_or("");
    let end = line.char_indices().find(|(i, c)| matches!(c, '.' | '!' | '?') && line[i + 1..].starts_with(' ')).map(|(i, _)| i + 1);

    end.map_or(line, |end| &line[..end]).to_string()
}

// ---------- /meta ----------

fn meta(state: &State, index: &Index) -> Value {
    let entries: Vec<&Doc> = index.docs.iter().filter(|d| is_entry(d)).collect();
    let systems = entries.iter().filter(|d| d.kind == DocKind::System).count();
    let mut central: Vec<&&Doc> = entries.iter().filter(|d| d.kind == DocKind::Feature).collect();
    central.sort_by(|a, b| b.connections.cmp(&a.connections).then_with(|| a.name.cmp(&b.name)));

    let mut examples: Vec<String> = central
        .iter()
        .take(EXAMPLE_FEATURES)
        .map(|d| d.name.split(':').next().unwrap_or(&d.name).trim().to_string())
        .collect();
    let first_of = |kind: CodeKind| central.iter().flat_map(|d| d.code.iter()).map(|&i| &index.code[i]).find(|c| c.kind == kind).map(|c| c.line.clone());
    examples.extend(first_of(CodeKind::Route));
    examples.extend(first_of(CodeKind::Function));

    json!({
        "repos": state.sources.iter().map(|s| &s.name).collect::<Vec<_>>(),
        "features": entries.len() - systems,
        "systems": systems,
        "areas": index.areas.len(),
        "other_area": OTHER_AREA,
        "examples": examples,
    })
}

// ---------- query strings ----------

/// `a=1&b=two+words` → {a: "1", b: "two words"}. Bad percent-encoding or UTF-8 is refused, not guessed.
pub fn parse_query(query: &str) -> Result<HashMap<String, String>, ApiError> {
    let mut params = HashMap::new();

    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        params.insert(decode(name)?, decode(value)?);
    }

    Ok(params)
}

fn decode(text: &str) -> Result<String, ApiError> {
    let bad = || ApiError::BadRequest(format!("bad percent-encoding in {text:?}"));
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = text.get(i + 1..i + 3).ok_or_else(bad)?;
                out.push(u8::from_str_radix(hex, 16).map_err(|_| bad())?);
                i += 2;
            }
            byte => out.push(byte),
        }

        i += 1;
    }

    String::from_utf8(out).map_err(|_| ApiError::BadRequest(format!("{text:?} is not UTF-8 once decoded")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_strings_are_decoded() {
        let params = parse_query("q=how+do%20admins%3F&area=b2b&empty").unwrap();

        assert_eq!(params["q"], "how do admins?");
        assert_eq!(params["area"], "b2b");
        assert_eq!(params["empty"], "");
        assert!(parse_query("q=%zz").is_err());
        assert!(parse_query("q=%ff").is_err());
        assert!(parse_query("q=%4").is_err());
    }

    #[test]
    fn first_sentences_stop_at_the_first_full_stop() {
        assert_eq!(first_sentence("Sends invites. Then more."), "Sends invites.");
        assert_eq!(first_sentence("Uses v1.2 of the API. Done."), "Uses v1.2 of the API.");
        assert_eq!(first_sentence("No stop"), "No stop");
    }
}
