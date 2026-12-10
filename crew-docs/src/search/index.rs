//! What search looks through, built once from the map's state: each doc as a name, the places it sits
//! (area, feature, repos) and passages of prose that know their section and heading; and every route,
//! function, file and test as a line of code with the docs it belongs to. A feature page is a doc of
//! its own, above the parts (entries) it is made of.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::map::model::{Entry, EntryKind, Feature, State};
use crate::search::query::words;
use crate::util::slugify;

/// Where entries with no area are listed.
pub const OTHER_AREA: &str = "other";
const OTHER_NAME: &str = "Other";

/// How much a match in each part of a doc counts. With the name and code weights in rank.rs the order
/// is: name, description, routes, functions, walkthrough, files, technical text.
pub(crate) const WHAT_WEIGHT: f64 = 8.0;
pub(crate) const HOW_WEIGHT: f64 = 4.0;
pub(crate) const TECHNICAL_WEIGHT: f64 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocKind {
    /// A feature page: what a product person would name, written from its parts.
    Feature,
    /// An entry of kind feature: the code-level doc under a feature.
    Part,
    System,
    Area,
    Overview,
}

impl From<EntryKind> for DocKind {
    fn from(kind: EntryKind) -> Self {
        match kind {
            EntryKind::Feature => Self::Part,
            EntryKind::System => Self::System,
        }
    }
}

impl DocKind {
    /// A part or system: one entry of the map, with code of its own.
    pub fn is_entry(self) -> bool {
        matches!(self, Self::Part | Self::System)
    }

    /// What the search page lists as a doc: features and the entries under them.
    pub fn is_listed(self) -> bool {
        matches!(self, Self::Feature | Self::Part | Self::System)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Feature => "feature",
            Self::Part => "part",
            Self::System => "system",
            Self::Area => "area",
            Self::Overview => "overview",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// "What it does", or an area's or the overview's summary.
    What,
    /// The plain walkthrough, or how the overview's parts connect.
    HowItWorks,
    /// A feature page's rules, one passage per bullet.
    WorthKnowing,
    Technical,
}

impl Section {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::What => "what",
            Self::HowItWorks => "how_it_works",
            Self::WorthKnowing => "worth_knowing",
            Self::Technical => "technical",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Passage {
    pub section: Section,
    pub heading: Option<String>,
    /// Which part of its section: the walkthrough's headed part, or the technical paragraph. `None`
    /// for text before the first heading and for one-part sections.
    pub part: Option<usize>,
    /// The text without Markdown marks, one line.
    pub text: String,
    pub low: String,
    /// The same text with identifiers as their words, for matching only.
    pub split: String,
    pub weight: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CodeKind {
    Route,
    Function,
    File,
    Test,
}

impl CodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Route => "route",
            Self::Function => "function",
            Self::File => "file",
            Self::Test => "test",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CodeLine {
    pub kind: CodeKind,
    /// As shown: "GET /v1/tasks/:id", "TaskService.create", "api:src/tasks.ts".
    pub line: String,
    /// Lowercase, with identifiers also as their words.
    pub low: String,
    /// A function's file ("api:src/tasks.ts") and lines.
    pub file: Option<String>,
    pub lines: Option<(u32, u32)>,
    /// Indexes into [`Index::docs`].
    pub docs: Vec<usize>,
}

/// One part of a feature, as the feature's doc names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartLink {
    pub id: String,
    pub name: String,
    pub kind: DocKind,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Doc {
    /// An entry's slug, an area's slug, or a feature's `<area slug>/<feature slug>`.
    pub id: String,
    pub name: String,
    pub kind: DocKind,
    pub area_id: String,
    pub area_name: String,
    /// The name of the feature an entry is a part of, or "Other" while its area has not been grouped.
    /// Empty for other kinds.
    pub group: String,
    /// The id of the feature an entry is a part of, when its area has been grouped.
    pub feature_id: Option<String>,
    /// A feature's parts, in name order. Empty for other kinds.
    pub parts: Vec<PartLink>,
    pub repos: Vec<String>,
    /// It has prose to read: an entry with its description, an area with its summary, the overview with
    /// its summary. A doc waiting to be rewritten keeps its last prose and still counts.
    pub written: bool,
    /// How many entries it uses or is used by, a hint of how central it is.
    pub connections: usize,
    pub name_low: String,
    /// Area, feature, repos and kind, lowercase: matched weakly.
    pub place_low: String,
    pub passages: Vec<Passage>,
    /// Indexes into [`Index::code`] of the lines that belong to this doc.
    pub code: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AreaInfo {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Default)]
pub struct Index {
    pub docs: Vec<Doc>,
    pub code: Vec<CodeLine>,
    /// Words of four letters or more in the map, with how often they appear: what typos are corrected to.
    pub vocabulary: HashMap<String, u32>,
    /// Areas that hold at least one doc, largest first.
    pub areas: Vec<AreaInfo>,
}

impl Index {
    pub fn build(state: &State) -> Self {
        let mut index = Index::default();
        let entries: Vec<&Entry> = state.settled_entries().collect();
        let doc_of: HashMap<&str, usize> = entries.iter().enumerate().map(|(i, e)| (e.slug.as_str(), i)).collect();

        for entry in &entries {
            index.docs.push(entry_doc(state, entry));
        }

        index.add_code(state, &entries, &doc_of);
        index.add_feature_docs(state);
        index.add_area_docs(state);

        if let Some(overview) = &state.overview {
            let mut passages = Vec::new();
            push_passage(&mut passages, Section::What, None, None, &overview.summary, WHAT_WEIGHT);
            push_passage(&mut passages, Section::HowItWorks, None, None, &overview.how_it_connects, HOW_WEIGHT);
            index.docs.push(Doc {
                id: "overview".into(),
                name: "Map overview".into(),
                kind: DocKind::Overview,
                area_id: String::new(),
                area_name: String::new(),
                group: String::new(),
                feature_id: None,
                parts: Vec::new(),
                repos: state.sources.iter().map(|s| s.name.clone()).collect(),
                written: !overview.summary.is_empty(),
                connections: 0,
                name_low: "map overview".into(),
                place_low: String::new(),
                passages,
                code: Vec::new(),
            });
        }

        index.areas = areas_by_size(&index.docs);
        index.vocabulary = vocabulary(&index);
        index
    }

    /// Whether a needle appears anywhere at all: a word that does not is a candidate typo.
    pub fn mentions(&self, needle: &str) -> bool {
        self.docs.iter().any(|d| {
            d.name_low.contains(needle) || d.place_low.contains(needle) || d.passages.iter().any(|p| p.low.contains(needle) || p.split.contains(needle))
        }) || self.code.iter().any(|c| c.low.contains(needle))
    }

    pub fn doc(&self, id: &str) -> Option<&Doc> {
        self.docs.iter().find(|d| d.id == id && d.kind.is_entry())
    }

    /// The entries that are parts of one feature, in name order.
    pub fn parts_of<'a>(&'a self, feature_id: &'a str) -> impl Iterator<Item = &'a Doc> + 'a {
        self.docs.iter().filter(move |d| d.kind.is_entry() && d.feature_id.as_deref() == Some(feature_id))
    }

    /// Every feature page with prose and at least one settled part. Its parts are already docs, so
    /// this runs after the entries are in.
    fn add_feature_docs(&mut self, state: &State) {
        for feature in state.features.values() {
            let mut parts: Vec<PartLink> = self.parts_of(&feature.id).map(|d| PartLink { id: d.id.clone(), name: d.name.clone(), kind: d.kind }).collect();
            parts.sort_by(|a, b| a.name.cmp(&b.name));

            if parts.is_empty() || !has_prose(feature) {
                continue;
            }

            let repos: BTreeSet<String> = self.parts_of(&feature.id).flat_map(|d| d.repos.iter().cloned()).collect();
            let doc = feature_doc(state, feature, parts, repos.into_iter().collect());
            self.docs.push(doc);
        }
    }

    fn add_code(&mut self, state: &State, entries: &[&Entry], doc_of: &HashMap<&str, usize>) {
        let owner = |slug: Option<&String>| slug.and_then(|s| doc_of.get(s.as_str()).copied());
        let mut files: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
        // The same route served for two entries is one row naming both.
        let mut routes: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();

        for (i, entry) in entries.iter().enumerate() {
            for route in route_lines(entry) {
                routes.entry(route).or_default().insert(i);
            }

            for test in &entry.test_files {
                self.push_code(CodeLine { kind: CodeKind::Test, low: code_low(test), line: test.clone(), file: None, lines: None, docs: vec![i] });
            }
        }

        for (route, docs) in routes {
            self.push_code(CodeLine { kind: CodeKind::Route, low: code_low(&route), line: route, file: None, lines: None, docs: docs.into_iter().collect() });
        }

        for unit in state.units.values() {
            let doc = owner(unit.entry.as_ref());
            let file = format!("{}:{}", unit.source, unit.path);
            let docs: Vec<usize> = doc.into_iter().collect();
            files.entry(file.clone()).or_default().extend(doc);

            if unit.file_level || unit.name == crate::parse::units::TOP_LEVEL {
                continue;
            }

            self.push_code(CodeLine {
                kind: CodeKind::Function,
                low: code_low(&unit.qualified),
                line: unit.qualified.clone(),
                file: Some(file),
                lines: Some((unit.start_line, unit.end_line)),
                docs,
            });
        }

        for (file, docs) in files {
            let path = file.split_once(':').map_or(file.as_str(), |(_, p)| p);
            let low = format!("{} {}", path.to_lowercase(), words(path));
            self.push_code(CodeLine { kind: CodeKind::File, low, line: file, file: None, lines: None, docs: docs.into_iter().collect() });
        }
    }

    fn push_code(&mut self, line: CodeLine) {
        let at = self.code.len();

        for &doc in &line.docs {
            self.docs[doc].code.push(at);
        }

        self.code.push(line);
    }

    fn add_area_docs(&mut self, state: &State) {
        for area in state.areas.values() {
            let mut passages = Vec::new();
            push_passage(&mut passages, Section::What, None, None, area.summary.as_deref().unwrap_or(""), WHAT_WEIGHT);

            self.docs.push(Doc {
                id: area.slug.clone(),
                name: area.name.clone(),
                kind: DocKind::Area,
                area_id: area.slug.clone(),
                area_name: area.name.clone(),
                group: String::new(),
                feature_id: None,
                parts: Vec::new(),
                repos: Vec::new(),
                written: area.summary.is_some(),
                connections: 0,
                name_low: area.name.to_lowercase(),
                place_low: String::new(),
                passages,
                code: Vec::new(),
            });
        }
    }
}

fn entry_doc(state: &State, entry: &Entry) -> Doc {
    let kind = DocKind::from(entry.kind());
    let (area_id, area_name) = match &entry.area {
        Some(name) => (slugify(name), state.areas.get(&slugify(name)).map_or(name.clone(), |a| a.name.clone())),
        None => (OTHER_AREA.to_string(), OTHER_NAME.to_string()),
    };
    let feature = state.feature_of(entry);
    let group = feature.map_or_else(|| OTHER_NAME.to_string(), |f| f.name.clone());
    let mut passages = Vec::new();
    push_passage(&mut passages, Section::What, None, None, entry.what_it_does.as_deref().unwrap_or(""), WHAT_WEIGHT);

    for part in split_walkthrough(entry.walkthrough.as_deref().unwrap_or("")) {
        push_passage(&mut passages, Section::HowItWorks, part.heading, part.part, &part.text, HOW_WEIGHT);
    }

    for part in split_technical(entry.how_it_works.as_deref().unwrap_or("")) {
        push_passage(&mut passages, Section::Technical, part.heading, part.part, &part.text, TECHNICAL_WEIGHT);
    }

    Doc {
        id: entry.slug.clone(),
        name: entry.name.clone(),
        kind,
        place_low: format!("{area_name} {group} {} {}", entry.sources.join(" "), kind.as_str()).to_lowercase(),
        area_id,
        area_name,
        group,
        feature_id: feature.map(|f| f.id.clone()),
        parts: Vec::new(),
        repos: entry.sources.clone(),
        written: entry.what_it_does.as_deref().is_some_and(|w| !w.trim().is_empty()),
        connections: entry.uses.len() + entry.used_by.len(),
        name_low: entry.name.to_lowercase(),
        passages,
        code: Vec::new(),
    }
}

fn has_prose(feature: &Feature) -> bool {
    feature.what_it_is.as_deref().is_some_and(|w| !w.trim().is_empty())
}

fn feature_doc(state: &State, feature: &Feature, parts: Vec<PartLink>, repos: Vec<String>) -> Doc {
    let kind = DocKind::Feature;
    let area_name = state.areas.get(&feature.area).map_or(feature.area.clone(), |a| a.name.clone());
    let mut passages = Vec::new();
    push_passage(&mut passages, Section::What, None, None, feature.what_it_is.as_deref().unwrap_or(""), WHAT_WEIGHT);

    for part in split_walkthrough(feature.how_it_works.as_deref().unwrap_or("")) {
        push_passage(&mut passages, Section::HowItWorks, part.heading, part.part, &part.text, HOW_WEIGHT);
    }

    for (i, rule) in feature.worth_knowing.iter().enumerate() {
        push_passage(&mut passages, Section::WorthKnowing, None, Some(i), rule, HOW_WEIGHT);
    }

    Doc {
        id: feature.id.clone(),
        name: feature.name.clone(),
        kind,
        place_low: format!("{area_name} {} {}", repos.join(" "), kind.as_str()).to_lowercase(),
        area_id: feature.area.clone(),
        area_name,
        group: String::new(),
        feature_id: None,
        connections: 0,
        written: true,
        name_low: feature.name.to_lowercase(),
        parts,
        repos,
        passages,
        code: Vec::new(),
    }
}

/// One part of a split section, as Markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub heading: Option<String>,
    pub part: Option<usize>,
    pub text: String,
}

/// The walkthrough cut at its `###` and `####` headings. Text before the first heading has no part
/// number; headed parts count from 0.
pub fn split_walkthrough(markdown: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut current = Part { heading: None, part: None, text: String::new() };
    let mut headed = 0;

    let mut in_fence = false;

    for line in markdown.lines() {
        let trimmed = line.trim_start();

        if trimmed.starts_with("```") {
            in_fence = !in_fence;
        }

        let heading = (!in_fence).then(|| trimmed.strip_prefix("#### ").or_else(|| trimmed.strip_prefix("### "))).flatten();

        match heading {
            Some(title) => {
                if current.heading.is_some() || !current.text.trim().is_empty() {
                    parts.push(current);
                }

                current = Part { heading: Some(title.trim().to_string()), part: Some(headed), text: String::new() };
                headed += 1;
            }
            None => {
                current.text.push_str(line);
                current.text.push('\n');
            }
        }
    }

    if current.heading.is_some() || !current.text.trim().is_empty() {
        parts.push(current);
    }

    for part in &mut parts {
        part.text = part.text.trim().to_string();
    }

    parts
}

/// The technical details cut into paragraphs, numbered from 0. A paragraph opening with a short bold
/// phrase (`**Retries.**`) takes it as its heading.
pub fn split_technical(markdown: &str) -> Vec<Part> {
    let mut paragraphs: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_fence = false;

    for line in markdown.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
        }

        // A blank line ends a paragraph, but never inside a code block.
        if line.trim().is_empty() && !in_fence {
            if !current.trim().is_empty() {
                paragraphs.push(current.trim().to_string());
            }

            current.clear();
        } else {
            current.push_str(line);
            current.push('\n');
        }
    }

    if !current.trim().is_empty() {
        paragraphs.push(current.trim().to_string());
    }

    paragraphs.into_iter().enumerate().map(|(i, text)| Part { heading: bold_lead(&text), part: Some(i), text }).collect()
}

fn bold_lead(text: &str) -> Option<String> {
    let rest = text.strip_prefix("**")?;
    let end = rest.find("**")?;
    let lead = &rest[..end];

    (2..=60).contains(&lead.chars().count()).then(|| lead.trim_end_matches(['.', ':']).trim().to_string())
}

fn push_passage(passages: &mut Vec<Passage>, section: Section, heading: Option<String>, part: Option<usize>, markdown: &str, weight: f64) {
    let text = plain(markdown);

    if text.is_empty() && heading.is_none() {
        return;
    }

    let low = text.to_lowercase();
    let split = words(&text);
    passages.push(Passage { section, heading, part, text, low, split, weight });
}

/// Markdown marks dropped and whitespace folded: what a snippet shows.
fn plain(markdown: &str) -> String {
    markdown
        .chars()
        .filter(|c| !matches!(c, '`' | '*' | '#' | '>'))
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn code_low(line: &str) -> String {
    format!("{} {}", line.to_lowercase(), words(line))
}

/// An entry's routes as a client calls them where the full path is known, as written elsewhere, and its
/// other ways in (jobs, commands, screens) as they are.
fn route_lines(entry: &Entry) -> Vec<String> {
    let mut lines: BTreeSet<String> = BTreeSet::new();

    for label in &entry.entry_points {
        match entry.full_routes.get(label).filter(|full| !full.is_empty()) {
            Some(full) => lines.extend(full.iter().cloned()),
            None => {
                lines.insert(label.clone());
            }
        }
    }

    lines.into_iter().collect()
}

fn areas_by_size(docs: &[Doc]) -> Vec<AreaInfo> {
    let mut counts: BTreeMap<(String, String), usize> = BTreeMap::new();

    for doc in docs.iter().filter(|d| d.kind.is_entry()) {
        *counts.entry((doc.area_id.clone(), doc.area_name.clone())).or_default() += 1;
    }

    let mut areas: Vec<((String, String), usize)> = counts.into_iter().collect();
    areas.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0 .1.cmp(&b.0 .1)));
    areas.into_iter().map(|((id, name), _)| AreaInfo { id, name }).collect()
}

fn vocabulary(index: &Index) -> HashMap<String, u32> {
    let mut counts: HashMap<String, u32> = HashMap::new();
    let mut learn = |text: &str| {
        for word in text.split(|c: char| !c.is_ascii_lowercase()).filter(|w| w.len() >= 4) {
            *counts.entry(word.to_string()).or_default() += 1;
        }
    };

    for doc in &index.docs {
        learn(&doc.name_low);
        doc.passages.iter().for_each(|p| learn(&p.split));
    }

    index.code.iter().for_each(|c| learn(&c.low));
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_walkthrough_splits_at_its_headings() {
        let parts = split_walkthrough("Intro line.\n\n### Inviting\n\nSend it.\n\n#### Resending\n\nAgain.\n");

        assert_eq!(parts.len(), 3);
        assert_eq!((parts[0].heading.as_deref(), parts[0].part, parts[0].text.as_str()), (None, None, "Intro line."));
        assert_eq!((parts[1].heading.as_deref(), parts[1].part), (Some("Inviting"), Some(0)));
        assert_eq!((parts[2].heading.as_deref(), parts[2].part, parts[2].text.as_str()), (Some("Resending"), Some(1), "Again."));
    }

    #[test]
    fn technical_paragraphs_take_their_bold_lead_as_heading() {
        let parts = split_technical("**Generation routing.** `process` reads it.\n\nNo lead here.\n");

        assert_eq!(parts[0].heading.as_deref(), Some("Generation routing"));
        assert_eq!(parts[1].heading, None);
        assert_eq!(parts[1].part, Some(1));
    }

    #[test]
    fn code_blocks_are_never_cut() {
        let technical = split_technical("Before.\n\n```\nfoo()\n\nbar()\n```\n   \nAfter.");
        let walkthrough = split_walkthrough("### Real\n\n```\n### not a heading\n```\n");

        assert_eq!(technical.len(), 3);
        assert_eq!(technical[1].text, "```\nfoo()\n\nbar()\n```");
        assert_eq!(walkthrough.len(), 1);
    }

    #[test]
    fn an_area_never_grouped_shows_nothing_of_the_sorting_before_features() {
        let mut state = State::new();
        state.entries.insert(
            "queue".into(),
            Entry { slug: "queue".into(), name: "Queue".into(), area: Some("Bookings".into()), group: Some("Evenings".into()), what_it_does: Some("Keeps the queue.".into()), ..Entry::default() },
        );
        let area = r#"{"slug": "bookings", "name": "Bookings", "summary": "Tables and guests.", "groups": {"Evenings": "Walk-ins wait here."}, "written_from": null}"#;
        state.areas.insert("bookings".into(), serde_json::from_str(area).unwrap());

        let index = Index::build(&state);
        let part = index.doc("queue").unwrap();
        let page = index.docs.iter().find(|d| d.kind == DocKind::Area).unwrap();

        assert_eq!((part.group.as_str(), part.feature_id.as_deref()), (OTHER_NAME, None));
        assert!(!part.place_low.contains("evenings"), "{}", part.place_low);
        assert_eq!(page.passages.iter().map(|p| p.text.as_str()).collect::<Vec<_>>(), vec!["Tables and guests."]);
        assert!(!index.mentions("walk-ins"));
    }

    #[test]
    fn plain_text_drops_markdown_marks() {
        assert_eq!(plain("**Bold** `code`\n\n> quote ### x"), "Bold code quote x");
    }
}
