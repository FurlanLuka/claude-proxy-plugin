//! The JSON the two pages read: `/search`, `/docs/:id`, `/features/:area/:feature`, `/areas`,
//! `/areas/:id` and `/meta` for search, `/sync` for the sync page. All answered from the map's state.json, reloaded when it changes; the
//! search index is built only when a search needs it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::time::Instant;

use serde::Serialize;
use serde_json::{json, Value};
use tracing::info;

use crate::map::model::{Called, Entry, State};
use crate::search::index::{split_technical, split_walkthrough, CodeKind, Doc, DocKind, Index, Part, PartLink, OTHER_AREA};
use crate::search::query::MAX_QUERY_CHARS;
use crate::search::rank::{self, CodeTab, Matched};
use crate::view::cache::MapCache;
use crate::util::slugify;
use crate::view::sync;

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 100;
const EXAMPLE_FEATURES: usize = 2;

#[derive(Debug, Clone, PartialEq)]
pub enum ApiError {
    NoMap,
    /// The map was written by another crew-docs version. Details go to the log, not to callers.
    OtherVersion,
    Unreadable,
    BadRequest(String),
    NotFound(String),
}

impl ApiError {
    pub fn status(&self) -> u16 {
        match self {
            Self::NoMap | Self::NotFound(_) => 404,
            Self::OtherVersion => 409,
            Self::BadRequest(_) => 400,
            Self::Unreadable => 500,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::NoMap => "no map yet: run crew-docs scan".into(),
            Self::OtherVersion => "the map was written by another crew-docs version: run crew-docs scan with this one".into(),
            Self::Unreadable => "the map cannot be read; crew-docs.log says why".into(),
            Self::BadRequest(m) | Self::NotFound(m) => m.clone(),
        }
    }

    pub fn body(&self) -> Vec<u8> {
        serde_json::to_vec(&json!({ "error": self.message() })).unwrap_or_default()
    }
}

/// Answers an API path, or `None` when `path` is not one.
pub fn respond(path: &str, query: &str, cache: &MapCache, output: &Path) -> Option<Result<Value, ApiError>> {
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    let route = match segments.as_slice() {
        ["search"] => Route::Search,
        ["docs", id] => Route::Doc(id),
        ["features", area, feature] => Route::Feature(area, feature),
        ["areas"] => Route::Areas,
        ["areas", id] => Route::Area(id),
        ["meta"] => Route::Meta,
        ["sync"] => Route::Sync,
        _ => return None,
    };

    let started = Instant::now();
    let answer = answer(route, query, cache, output);
    let status = answer.as_ref().map_or_else(ApiError::status, |_| 200);
    info!(path, query, status, ms = started.elapsed().as_millis() as u64, "api request");

    Some(answer)
}

enum Route<'a> {
    Search,
    Doc(&'a str),
    Feature(&'a str, &'a str),
    Areas,
    Area(&'a str),
    Meta,
    Sync,
}

fn answer(route: Route, query: &str, cache: &MapCache, output: &Path) -> Result<Value, ApiError> {
    let params = parse_query(query)?;

    let route = match route {
        Route::Sync => return sync_answer(cache, output),
        other => other,
    };
    let (state, index) = cache.get(output)?;

    match route {
        Route::Search => search(&index, &SearchParams::from(&params)?),
        Route::Doc(id) => doc(&state, &index, &decode(id)?),
        Route::Feature(area, name) => feature(&state, &index, &decode(area)?, &decode(name)?),
        Route::Areas => Ok(areas(&state, &index)),
        Route::Area(id) => area(&state, &index, &decode(id)?),
        Route::Meta => Ok(meta(&state, &index)),
        Route::Sync => sync_answer(cache, output),
    }
}

/// The sync report for the sync page to draw before its first poll; `None` when there is no map.
pub fn boot_sync(cache: &MapCache, output: &Path) -> Option<String> {
    sync_answer(cache, output).ok().map(|value| value.to_string())
}

/// What the search page shows before anything is typed: the map's meta and its areas.
pub fn boot_search(cache: &MapCache, output: &Path) -> Option<String> {
    let (state, index) = cache.get(output).ok()?;

    Some(json!({ "meta": meta(&state, &index), "areas": areas(&state, &index) }).to_string())
}

/// The sync page polls this during a run: it reads the state, never the search index.
fn sync_answer(cache: &MapCache, output: &Path) -> Result<Value, ApiError> {
    let state = cache.state(output)?;
    let report = sync::report(&state, crate::util::now_ms(), crate::pipeline::lock::is_held(output));

    serde_json::to_value(report).map_err(|_| ApiError::Unreadable)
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
    doc.kind.is_entry()
}

fn is_listed(doc: &Doc) -> bool {
    doc.kind.is_listed()
}

/// Where the API serves a listed doc in full.
fn doc_route(doc: &Doc) -> String {
    match doc.kind {
        DocKind::Feature => format!("/features/{}", doc.id),
        _ => format!("/docs/{}", doc.id),
    }
}

fn search(index: &Index, params: &SearchParams) -> Result<Value, ApiError> {
    let (terms, corrections) = rank::prepare(index, &params.q, params.as_typed);
    let in_area = |doc: &Doc| params.area.as_deref().is_none_or(|area| doc.area_id == area);
    let in_scope = |doc: &Doc| is_listed(doc) && in_area(doc);
    // Whether every word matched is decided inside the chosen area; the per-area counts look everywhere.
    let (docs, matched) = rank::search_docs(index, &terms, in_scope);
    let everywhere = match params.area {
        Some(_) => rank::search_docs(index, &terms, is_listed).0,
        None => docs.clone(),
    };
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
    let page = |total: usize| params.offset.min(total)..params.offset.saturating_add(params.limit).min(total);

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
        "query": params.q.chars().take(MAX_QUERY_CHARS).collect::<String>(),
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
        "feature_id": doc.feature_id,
        "parts": doc.parts.iter().map(part_link).collect::<Vec<_>>(),
        "route": doc_route(doc),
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

fn part_link(part: &PartLink) -> Value {
    json!({ "id": part.id, "name": part.name, "kind": part.kind.as_str() })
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

fn connection(other: &Entry, called: Option<&Called>) -> Connection {
    Connection {
        id: other.slug.clone(),
        name: other.name.clone(),
        kind: DocKind::from(other.kind()).as_str(),
        count: called.map_or(0, |c| c.count),
        names: called.map(|c| c.names.clone()).unwrap_or_default(),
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

    let uses: Vec<Connection> = entry.uses.iter().filter_map(|to| settled(to)).map(|other| connection(other, entry.calls.get(&other.slug))).collect();
    let used_by: Vec<Connection> = entry.used_by.iter().filter_map(|from| settled(from)).map(|other| connection(other, other.calls.get(id))).collect();
    let entry_points: Vec<Value> = entry
        .entry_points
        .iter()
        .map(|label| json!({ "label": label, "full_paths": entry.full_routes.get(label).cloned().unwrap_or_default() }))
        .collect();

    Ok(json!({
        "id": entry.slug,
        "name": entry.name,
        "kind": indexed.kind.as_str(),
        "area": { "id": indexed.area_id, "name": indexed.area_name },
        "group": indexed.group,
        "feature_id": indexed.feature_id,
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

// ---------- /features/:area/:feature ----------

/// An entry as a feature or an area lists it: its name, kind and one-line description.
fn part_row(state: &State, doc: &Doc) -> Value {
    let description = state.entries.get(&doc.id).and_then(|e| e.what_it_does.as_deref()).map(first_sentence).unwrap_or_default();

    json!({ "id": doc.id, "name": doc.name, "kind": doc.kind.as_str(), "description": description })
}

/// Systems after parts, each by name.
fn sorted_parts<'a>(docs: impl Iterator<Item = &'a Doc>) -> Vec<&'a Doc> {
    let mut docs: Vec<&Doc> = docs.collect();
    docs.sort_by(|a, b| (a.kind == DocKind::System).cmp(&(b.kind == DocKind::System)).then_with(|| a.name.cmp(&b.name)));
    docs
}

fn feature(state: &State, index: &Index, area: &str, name: &str) -> Result<Value, ApiError> {
    if [area, name].iter().any(|slug| slug.is_empty() || slugify(slug) != *slug) {
        return Err(ApiError::BadRequest(format!("a feature is /features/<area>/<feature>, both as written in a search result, got {area:?} and {name:?}")));
    }

    let id = format!("{area}/{name}");
    let not_found = || ApiError::NotFound(format!("no feature {id:?}"));
    let feature = state.features.get(&id).ok_or_else(not_found)?;
    let parts = sorted_parts(index.parts_of(&id));

    if parts.is_empty() {
        return Err(not_found());
    }

    let entries = || parts.iter().filter_map(|d| state.entries.get(&d.id));
    let repos: BTreeSet<&String> = entries().flat_map(|e| e.sources.iter()).collect();
    let lines: u64 = parts.iter().flat_map(|d| state.units_of(&d.id)).map(|u| u64::from(u.lines)).sum();

    Ok(json!({
        "id": feature.id,
        "name": feature.name,
        "kind": DocKind::Feature.as_str(),
        "area": { "id": feature.area, "name": state.areas.get(&feature.area).map_or(&feature.area, |a| &a.name) },
        "repos": repos,
        "lines": lines,
        "last_changed": entries().filter_map(|e| e.last_changed.as_ref()).max(),
        "doc": feature.doc,
        "what_it_is": feature.what_it_is,
        "how_it_works": feature.how_it_works,
        "how_it_works_parts": parts_json(split_walkthrough(feature.how_it_works.as_deref().unwrap_or(""))),
        "worth_knowing": feature.worth_knowing,
        "parts": parts.iter().map(|d| part_row(state, d)).collect::<Vec<_>>(),
    }))
}

// ---------- /areas ----------

fn entry_docs<'a>(index: &'a Index, area_id: &'a str) -> impl Iterator<Item = &'a Doc> + 'a {
    index.docs.iter().filter(move |d| is_entry(d) && d.area_id == area_id)
}

/// The ids of the features that have at least one served part, among `docs`.
fn feature_ids<'a>(docs: impl Iterator<Item = &'a Doc>) -> BTreeSet<&'a str> {
    docs.filter_map(|d| d.feature_id.as_deref()).collect()
}

fn areas(state: &State, index: &Index) -> Value {
    let list: Vec<Value> = index
        .areas
        .iter()
        .map(|a| {
            let docs: Vec<&Doc> = entry_docs(index, &a.id).collect();
            let systems = docs.iter().filter(|d| d.kind == DocKind::System).count();
            let summary = state.areas.get(&a.id).and_then(|area| area.summary.clone()).unwrap_or_default();

            json!({
                "id": a.id,
                "name": a.name,
                "summary": summary,
                "features": feature_ids(docs.iter().copied()).len(),
                "parts": docs.len() - systems,
                "systems": systems,
            })
        })
        .collect();

    Value::Array(list)
}

/// One area: its features with their parts, then the entries that are in no feature (all of them
/// while the area has not been grouped).
fn area(state: &State, index: &Index, id: &str) -> Result<Value, ApiError> {
    let info = index.areas.iter().find(|a| a.id == id).ok_or_else(|| ApiError::NotFound(format!("no area {id:?}")))?;
    let described = state.areas.get(id);
    let docs = sorted_parts(entry_docs(index, id));
    let mut features: Vec<_> = feature_ids(docs.iter().copied()).into_iter().filter_map(|id| state.features.get(id)).collect();
    features.sort_by(|a, b| a.name.cmp(&b.name));

    let features: Vec<Value> = features
        .iter()
        .map(|f| {
            let parts: Vec<Value> = docs.iter().filter(|d| d.feature_id.as_deref() == Some(f.id.as_str())).map(|d| part_row(state, d)).collect();

            json!({ "id": f.id, "name": f.name, "what_it_is": f.what_it_is.as_deref().unwrap_or_default(), "parts": parts })
        })
        .collect();
    let loose: Vec<Value> = docs.iter().filter(|d| d.feature_id.is_none()).map(|d| part_row(state, d)).collect();

    Ok(json!({
        "id": info.id,
        "name": info.name,
        "summary": described.and_then(|a| a.summary.clone()).unwrap_or_default(),
        "features": features,
        "parts": loose,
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
    let mut central: Vec<&&Doc> = entries.iter().filter(|d| d.kind == DocKind::Part).collect();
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
        "features": feature_ids(entries.iter().copied()).len(),
        "parts": entries.len() - systems,
        "systems": systems,
        "areas": index.areas.len(),
        "other_area": OTHER_AREA,
        "examples": examples,
    })
}

// ---------- query strings ----------

/// `a=1&b=two+words` → {a: "1", b: "two words"}. Bad percent-encoding or UTF-8 is refused, not guessed.
fn parse_query(query: &str) -> Result<HashMap<String, String>, ApiError> {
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
                let hex = text.get(i + 1..i + 3).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit())).ok_or_else(bad)?;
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
        assert!(parse_query("q=%+f").is_err());
    }

    #[test]
    fn first_sentences_stop_at_the_first_full_stop() {
        assert_eq!(first_sentence("Sends invites. Then more."), "Sends invites.");
        assert_eq!(first_sentence("Uses v1.2 of the API. Done."), "Uses v1.2 of the API.");
        assert_eq!(first_sentence("No stop"), "No stop");
    }
}
