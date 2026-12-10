//! Scoring docs and code lines against a query's terms. A doc scores each term by the best place it
//! appears (name above description above routes above functions above the walkthrough above files above
//! technical text), and every term must match unless nothing matches them all. A feature that matches
//! is never listed below one of its own parts.

use std::collections::HashMap;

use crate::search::index::{CodeKind, CodeLine, Doc, DocKind, Index, Passage};
use crate::search::query::{self, Correction, Term};

const NAME_WEIGHT: f64 = 12.0;
const NAME_WHOLE_WORD: f64 = 5.0;
const NAME_START: f64 = 2.0;
const PLACE_WEIGHT: f64 = 2.0;
/// A hit inside a longer word ("vite" in "invite") counts for less.
const PART_WORD: f64 = 0.6;
const HEADING_BONUS: f64 = 2.0;
const MENTION_BONUS: f64 = 0.3;
const MENTION_BONUS_CAP: f64 = 2.5;
const MENTIONS_COUNTED: usize = 12;
const PHRASE_IN_NAME: f64 = 20.0;
const PHRASE_IN_PASSAGE: f64 = 8.0;
const CONNECTION_BONUS_CAP: f64 = 3.0;
const CONNECTIONS_PER_POINT: f64 = 12.0;
/// In a some-words fallback every matched word outweighs any score.
const PER_MATCHED_WORD: f64 = 100.0;
/// A passage matching more of the words is better, more than linearly.
const DISTINCT_WORDS_BONUS: f64 = 4.0;
const PASSAGE_PHRASE_BONUS: f64 = 12.0;
const SNIPPET_LONGEST_WHOLE: usize = 240;
const SNIPPET_BEFORE: usize = 80;
const SNIPPET_CHARS: usize = 230;

/// Routes and functions rank above the walkthrough (4); files between it and technical text (3).
fn code_weight(kind: CodeKind) -> f64 {
    match kind {
        CodeKind::Route => 7.0,
        CodeKind::Function => 5.0,
        CodeKind::File => 3.5,
        CodeKind::Test => 2.0,
    }
}

/// The terms to search for `text`, with typos corrected unless `as_typed`.
pub fn prepare(index: &Index, text: &str, as_typed: bool) -> (Vec<Term>, Vec<Correction>) {
    let terms = query::parse(text);

    if as_typed {
        return (terms, Vec::new());
    }

    match query::correct(&terms, &index.vocabulary, |needle| index.mentions(needle)) {
        Some((fixed, corrections)) => (fixed, corrections),
        None => (terms, Vec::new()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Matched {
    All,
    /// Nothing had every word; these have some.
    Some,
    None,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DocHit {
    pub doc: usize,
    pub score: f64,
    pub passage: Option<PassageHit>,
    pub code: Option<CodeHit>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PassageHit {
    /// Index into the doc's passages.
    pub passage: usize,
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CodeHit {
    /// Index into [`Index::code`].
    pub line: usize,
    /// Other lines of the same kind in this doc that match too.
    pub more: usize,
}

/// Docs `keep` allows, best first: those matching every term, or when there are none, those matching
/// some.
pub fn search_docs(index: &Index, terms: &[Term], keep: impl Fn(&Doc) -> bool) -> (Vec<DocHit>, Matched) {
    if terms.is_empty() {
        return (Vec::new(), Matched::None);
    }

    let all = score_docs(index, terms, &keep, false);

    if !all.is_empty() {
        return (all, Matched::All);
    }

    let some = score_docs(index, terms, &keep, true);
    let matched = if some.is_empty() { Matched::None } else { Matched::Some };

    (some, matched)
}

fn score_docs(index: &Index, terms: &[Term], keep: &impl Fn(&Doc) -> bool, any: bool) -> Vec<DocHit> {
    let phrase = terms.iter().map(|t| t.raw.as_str()).collect::<Vec<_>>().join(" ");
    let mut hits = Vec::new();

    for (i, doc) in index.docs.iter().enumerate().filter(|(_, d)| keep(d)) {
        let scores: Vec<f64> = terms.iter().map(|t| term_score(index, doc, t)).collect();
        let matched = scores.iter().filter(|s| **s > 0.0).count();

        if matched == 0 || (!any && matched < terms.len()) {
            continue;
        }

        let mut score: f64 = scores.iter().sum();

        if terms.len() > 1 {
            if doc.name_low.contains(&phrase) {
                score += PHRASE_IN_NAME;
            } else if doc.passages.iter().any(|p| p.low.contains(&phrase)) {
                score += PHRASE_IN_PASSAGE;
            }
        }

        if any {
            score += matched as f64 * PER_MATCHED_WORD;
        }

        score += (doc.connections as f64 / CONNECTIONS_PER_POINT).min(CONNECTION_BONUS_CAP);
        hits.push(DocHit { doc: i, score, passage: best_passage(doc, terms), code: best_code(index, doc, terms) });
    }

    lift_features(index, &mut hits);
    hits.sort_by(|a, b| {
        let (a_doc, b_doc) = (&index.docs[a.doc], &index.docs[b.doc]);
        b.score.total_cmp(&a.score).then_with(|| tie_rank(a_doc.kind).cmp(&tie_rank(b_doc.kind))).then_with(|| a_doc.name.cmp(&b_doc.name))
    });
    hits
}

/// Raises each matching feature to the best score among its matching parts.
fn lift_features(index: &Index, hits: &mut [DocHit]) {
    let mut best_part: HashMap<&str, f64> = HashMap::new();

    for hit in hits.iter() {
        if let Some(feature) = index.docs[hit.doc].feature_id.as_deref() {
            let best = best_part.entry(feature).or_insert(hit.score);
            *best = best.max(hit.score);
        }
    }

    for hit in hits.iter_mut() {
        let doc = &index.docs[hit.doc];

        if doc.kind == DocKind::Feature {
            hit.score = lifted(hit.score, best_part.get(doc.id.as_str()).copied());
        }
    }
}

/// A feature's score once its best matching part is known: its own, or the part's when that is higher.
/// With [`tie_rank`] this lists the feature first: the page to read before the code-level one.
fn lifted(own: f64, best_part: Option<f64>) -> f64 {
    best_part.map_or(own, |part| own.max(part))
}

/// On equal scores a feature comes before anything else.
fn tie_rank(kind: DocKind) -> u8 {
    match kind {
        DocKind::Feature => 0,
        _ => 1,
    }
}

/// The best place one term appears in a doc, plus a little for how often it is mentioned.
fn term_score(index: &Index, doc: &Doc, term: &Term) -> f64 {
    let needle = term.needle.as_str();
    let mut score: f64 = 0.0;
    let mut mentions = 0;

    if let Some(at) = doc.name_low.find(needle) {
        score = NAME_WEIGHT + bonus(whole_word(&doc.name_low, at), NAME_WHOLE_WORD) + bonus(at == 0, NAME_START);
    }

    if doc.place_low.contains(needle) {
        score = score.max(PLACE_WEIGHT);
    }

    for passage in &doc.passages {
        // A whole word in the text, or in an identifier read as words (`startEscalation`), counts in full.
        let in_text = passage.low.find(needle).map(|at| whole_word(&passage.low, at));
        let in_words = passage.split.find(needle).map(|at| whole_word(&passage.split, at));
        let whole = match (in_text, in_words) {
            (None, None) => continue,
            (text, words) => text.unwrap_or(false) || words.unwrap_or(false),
        };
        let in_heading = passage.heading.as_ref().is_some_and(|h| h.to_lowercase().contains(needle));
        let weight = passage.weight * if whole { 1.0 } else { PART_WORD } + bonus(in_heading, HEADING_BONUS);

        score = score.max(weight);
        mentions += passage.low.matches(needle).take(MENTIONS_COUNTED).count();
    }

    for &line in &doc.code {
        let code = &index.code[line];

        if code.low.contains(needle) {
            score = score.max(code_weight(code.kind));
        }
    }

    if score == 0.0 {
        return 0.0;
    }

    score + (mentions.min(MENTIONS_COUNTED) as f64 * MENTION_BONUS).min(MENTION_BONUS_CAP)
}

fn bonus(applies: bool, amount: f64) -> f64 {
    if applies {
        amount
    } else {
        0.0
    }
}

/// Whether a hit at `at` starts a word.
fn whole_word(text: &str, at: usize) -> bool {
    text[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric())
}

/// The passage that matches the most distinct terms, in the heaviest section, with the phrase if any.
fn best_passage(doc: &Doc, terms: &[Term]) -> Option<PassageHit> {
    let phrase = terms.iter().map(|t| t.raw.as_str()).collect::<Vec<_>>().join(" ");
    let mut best: Option<(f64, usize, usize)> = None;

    for (i, passage) in doc.passages.iter().enumerate() {
        let firsts: Vec<usize> = terms.iter().filter_map(|t| first_hit(passage, &t.needle)).collect();

        if firsts.is_empty() {
            continue;
        }

        let distinct = firsts.len() as f64;
        let mut score = passage.weight * distinct + distinct * distinct * DISTINCT_WORDS_BONUS;

        if terms.len() > 1 && passage.low.contains(&phrase) {
            score += PASSAGE_PHRASE_BONUS;
        }

        let first = firsts.into_iter().min().unwrap_or(0);

        if best.is_none_or(|(s, _, _)| score > s) {
            best = Some((score, i, first));
        }
    }

    best.map(|(_, i, first)| PassageHit { passage: i, snippet: snippet(&doc.passages[i].text, first) })
}

/// Where a needle first appears in a passage's text, or 0 when it only matches an identifier's words.
fn first_hit(passage: &Passage, needle: &str) -> Option<usize> {
    match passage.low.find(needle) {
        // Lowercasing can change byte lengths outside ASCII; the start is then the safe place.
        Some(at) if passage.low.len() == passage.text.len() => Some(at),
        Some(_) => Some(0),
        None => passage.split.contains(needle).then_some(0),
    }
}

/// The doc's code line matching the most terms, the heavier kind first on a tie.
fn best_code(index: &Index, doc: &Doc, terms: &[Term]) -> Option<CodeHit> {
    let mut best: Option<(usize, CodeKind, usize, usize)> = None;
    let kinds = [CodeKind::Route, CodeKind::Function, CodeKind::File, CodeKind::Test];

    for kind in kinds {
        let mut lines: Vec<(usize, usize)> = doc
            .code
            .iter()
            .map(|&line| (line, &index.code[line]))
            .filter(|(_, code)| code.kind == kind)
            .map(|(line, code)| (line, terms.iter().filter(|t| code.low.contains(t.needle.as_str())).count()))
            .filter(|(_, n)| *n > 0)
            .collect();

        if lines.is_empty() {
            continue;
        }

        lines.sort_by(|a, b| b.1.cmp(&a.1).then(index.code[a.0].line.len().cmp(&index.code[b.0].line.len())));
        let (line, count) = lines[0];

        if best.is_none_or(|(n, _, _, _)| count > n) {
            best = Some((count, kind, line, lines.len() - 1));
        }
    }

    best.map(|(_, _, line, more)| CodeHit { line, more })
}

/// About `SNIPPET_CHARS` around `at`, cut at word boundaries.
pub fn snippet(text: &str, at: usize) -> String {
    if text.chars().count() <= SNIPPET_LONGEST_WHOLE {
        return text.to_string();
    }

    let mut from = at.saturating_sub(SNIPPET_BEFORE).min(text.len());

    while !text.is_char_boundary(from) {
        from -= 1;
    }

    // Start at a word, but never past the hit itself.
    if from > 0 {
        if let Some(space) = text[from..at.max(from)].find(' ') {
            from += space + 1;
        }
    }

    let mut to = (from + SNIPPET_CHARS).min(text.len());

    while !text.is_char_boundary(to) {
        to -= 1;
    }

    if to < text.len() {
        to = text[from..to].rfind(' ').map_or(to, |space| from + space);
    }

    let lead = if from > 0 { "… " } else { "" };
    let tail = if to < text.len() { " …" } else { "" };

    format!("{lead}{}{tail}", &text[from..to])
}

/// Which code lines a search tab lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeTab {
    Routes,
    Functions,
    Files,
}

impl CodeTab {
    fn holds(self, kind: CodeKind) -> bool {
        match self {
            Self::Routes => kind == CodeKind::Route,
            Self::Functions => kind == CodeKind::Function,
            Self::Files => matches!(kind, CodeKind::File | CodeKind::Test),
        }
    }
}

/// Code lines of a tab matching every term, in docs `keep` allows (or in no doc, when `keep_unowned`),
/// shortest first.
pub fn search_code(index: &Index, terms: &[Term], tab: CodeTab, keep: impl Fn(&Doc) -> bool, keep_unowned: bool) -> Vec<usize> {
    if terms.is_empty() {
        return Vec::new();
    }

    let allowed = |code: &CodeLine| match code.docs.is_empty() {
        true => keep_unowned,
        false => code.docs.iter().any(|&d| keep(&index.docs[d])),
    };
    let mut lines: Vec<usize> = index
        .code
        .iter()
        .enumerate()
        .filter(|(_, code)| tab.holds(code.kind) && terms.iter().all(|t| code.low.contains(t.needle.as_str())) && allowed(code))
        .map(|(i, _)| i)
        .collect();

    lines.sort_by(|&a, &b| {
        let (a, b) = (&index.code[a], &index.code[b]);
        a.line.len().cmp(&b.line.len()).then(b.docs.len().cmp(&a.docs.len())).then(a.line.cmp(&b.line))
    });
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::model::{feature_id, Area, DocStatus, Entry, EntryKind, Feature, State, UnitRecord};
    use std::collections::BTreeMap;

    struct Spec<'a> {
        slug: &'a str,
        name: &'a str,
        what: &'a str,
        walk: &'a str,
        how: &'a str,
        routes: &'a [&'a str],
        area: &'a str,
    }

    const BLANK: Spec = Spec { slug: "", name: "", what: "", walk: "", how: "", routes: &[], area: "Tasks" };

    fn entry(spec: &Spec) -> Entry {
        Entry {
            slug: spec.slug.into(),
            name: spec.name.into(),
            kind: Some(EntryKind::Feature),
            sources: vec!["api".into()],
            what_it_does: Some(spec.what.into()),
            walkthrough: Some(spec.walk.into()),
            how_it_works: Some(spec.how.into()),
            area: Some(spec.area.into()),
            group: Some("Everyday".into()),
            doc: DocStatus::Written,
            entry_points: spec.routes.iter().map(|r| r.to_string()).collect(),
            ..Entry::default()
        }
    }

    fn unit(slug: Option<&str>, path: &str, name: &str) -> UnitRecord {
        UnitRecord {
            id: format!("api:{path}#{name}"),
            source: "api".into(),
            path: path.into(),
            name: name.into(),
            qualified: name.into(),
            start_line: 1,
            end_line: 9,
            lines: 9,
            entry: slug.map(Into::into),
            ..UnitRecord::default()
        }
    }

    fn state(specs: &[Spec]) -> State {
        let mut state = State::new();

        for spec in specs {
            state.entries.insert(spec.slug.into(), entry(spec));
        }

        state.areas.insert("tasks".into(), Area { slug: "tasks".into(), name: "Tasks".into(), summary: Some("Everything about tasks.".into()), ..Area::default() });
        state
    }

    fn ids(index: &Index, query: &str) -> Vec<String> {
        let (terms, _) = prepare(index, query, true);
        search_docs(index, &terms, |d| d.kind == DocKind::Part).0.iter().map(|h| index.docs[h.doc].id.clone()).collect()
    }

    /// The area grouped, with the feature "Everyday" every spec entry is a part of.
    fn with_feature(mut state: State, what: &str, how: &str, rules: &[&str]) -> State {
        let id = feature_id("tasks", "Everyday");
        state.areas.get_mut("tasks").unwrap().grouped_from = Some("x".into());
        state.features.insert(
            id.clone(),
            Feature {
                id,
                name: "Everyday".into(),
                area: "tasks".into(),
                what_it_is: Some(what.into()),
                how_it_works: Some(how.into()),
                worth_knowing: rules.iter().map(|r| r.to_string()).collect(),
                doc: DocStatus::Written,
                ..Feature::default()
            },
        );
        state
    }

    fn listed(index: &Index, query: &str) -> Vec<(String, &'static str)> {
        let (terms, _) = prepare(index, query, true);
        search_docs(index, &terms, |d| d.kind.is_listed()).0.iter().map(|h| (index.docs[h.doc].id.clone(), index.docs[h.doc].kind.as_str())).collect()
    }

    #[test]
    fn a_feature_is_found_by_a_word_only_its_page_has() {
        let state = with_feature(
            state(&[Spec { slug: "booking", name: "Table booking", what: "Books a table.", ..BLANK }]),
            "Guests reserve a table.",
            "### Joining\n\nA full evening offers the waitlist.",
            &["A cancellation frees the table at once."],
        );
        let index = Index::build(&state);

        assert_eq!(listed(&index, "waitlist"), vec![("tasks/everyday".to_string(), "feature")]);
        assert_eq!(listed(&index, "cancellation"), vec![("tasks/everyday".to_string(), "feature")]);

        let (terms, _) = prepare(&index, "cancellation", true);
        let hit = &search_docs(&index, &terms, |d| d.kind.is_listed()).0[0];
        let passage = &index.docs[hit.doc].passages[hit.passage.as_ref().unwrap().passage];
        assert_eq!((passage.section.as_str(), passage.part), ("worth_knowing", Some(0)));
    }

    #[test]
    fn a_feature_comes_before_its_part_when_both_match() {
        // The part has the word in its name, the strongest place; the feature only in its walkthrough.
        // The part's name sorts first, so only the feature's rank on a tie can put the feature above it.
        let state = with_feature(
            state(&[
                Spec { slug: "booking", name: "A waitlist", what: "The waitlist for a full evening.", ..BLANK },
                Spec { slug: "tables", name: "Tables", what: "Lists the tables.", ..BLANK },
            ]),
            "Guests reserve a table.",
            "A full evening offers the waitlist.",
            &[],
        );
        let index = Index::build(&state);

        let order = listed(&index, "waitlist");

        assert_eq!(order, vec![("tasks/everyday".to_string(), "feature"), ("booking".to_string(), "part")]);
    }

    #[test]
    fn a_feature_takes_its_best_parts_score_and_wins_the_tie() {
        assert_eq!(lifted(4.0, Some(19.0)), 19.0);
        assert_eq!(lifted(25.0, Some(19.0)), 25.0, "a feature that already ranks higher keeps its score");
        assert_eq!(lifted(4.0, None), 4.0, "no part matched: nothing to rise to");
        assert!(tie_rank(DocKind::Feature) < tie_rank(DocKind::Part));
        assert!(tie_rank(DocKind::Feature) < tie_rank(DocKind::System));
    }

    #[test]
    fn a_feature_without_prose_or_settled_parts_is_not_a_doc() {
        let mut unwritten = with_feature(state(&[Spec { slug: "booking", name: "Table booking", ..BLANK }]), "", "", &[]);
        unwritten.features.get_mut("tasks/everyday").unwrap().what_it_is = None;
        let mut drafts = with_feature(state(&[Spec { slug: "booking", name: "Table booking", ..BLANK }]), "Guests reserve a table.", "", &[]);
        drafts.entries.get_mut("booking").unwrap().provisional = true;

        assert!(listed(&Index::build(&unwritten), "everyday").iter().all(|(_, kind)| *kind == "part"));
        assert!(listed(&Index::build(&drafts), "everyday").is_empty());
    }

    #[test]
    fn docs_know_their_feature_and_features_their_parts() {
        let state = with_feature(
            state(&[Spec { slug: "booking", name: "Table booking", ..BLANK }, Spec { slug: "loose", name: "Loose", area: "Elsewhere", ..BLANK }]),
            "Guests reserve a table.",
            "",
            &[],
        );
        let index = Index::build(&state);
        let feature = index.docs.iter().find(|d| d.kind == DocKind::Feature).unwrap();

        assert_eq!(index.doc("booking").unwrap().feature_id.as_deref(), Some("tasks/everyday"));
        assert_eq!(index.doc("booking").unwrap().group, "Everyday");
        assert_eq!(index.doc("loose").unwrap().feature_id, None, "an area never grouped has no features");
        assert_eq!(feature.parts.iter().map(|p| (p.id.as_str(), p.name.as_str(), p.kind)).collect::<Vec<_>>(), vec![("booking", "Table booking", DocKind::Part)]);
        assert_eq!((feature.area_id.as_str(), feature.repos.as_slice()), ("tasks", &["api".to_string()][..]));
    }

    #[test]
    fn where_a_word_appears_decides_the_order() {
        let mut state = state(&[
            // Names sort against the expected order, so a tie could not pass for a win.
            Spec { slug: "in-name", name: "Escalation desk", ..BLANK },
            Spec { slug: "in-what", name: "F", what: "Handles escalation of tickets.", ..BLANK },
            Spec { slug: "in-route", name: "E", routes: &["POST /escalation"], ..BLANK },
            Spec { slug: "in-function", name: "D", ..BLANK },
            Spec { slug: "in-walk", name: "C", walk: "### Steps\n\nThen `startEscalation` runs.", ..BLANK },
            Spec { slug: "in-file", name: "B", ..BLANK },
            Spec { slug: "in-technical", name: "A", how: "Calls the escalation queue.", ..BLANK },
        ]);
        state.units.insert("f".into(), unit(Some("in-function"), "src/c.ts", "startEscalation"));
        state.units.insert("g".into(), unit(Some("in-file"), "src/escalation.ts", "run"));

        let order = ids(&Index::build(&state), "escalation");

        assert_eq!(order, vec!["in-name", "in-what", "in-route", "in-function", "in-walk", "in-file", "in-technical"]);
    }

    #[test]
    fn a_whole_word_beats_part_of_a_word() {
        let state = state(&[
            Spec { slug: "part", name: "A", what: "Sends a reinvite.", ..BLANK },
            Spec { slug: "whole", name: "B", what: "Sends an invite.", ..BLANK },
        ]);

        assert_eq!(ids(&Index::build(&state), "invite"), vec!["whole", "part"]);
    }

    #[test]
    fn the_words_together_beat_the_words_apart() {
        let state = state(&[
            Spec { slug: "apart", name: "A", what: "A seat for each learner; claims are checked later.", ..BLANK },
            Spec { slug: "together", name: "B", what: "Seat claims for a learner.", ..BLANK },
        ]);

        assert_eq!(ids(&Index::build(&state), "seat claims")[0], "together");
    }

    #[test]
    fn every_word_must_match_unless_nothing_has_them_all() {
        let state = state(&[
            Spec { slug: "both", name: "A", what: "Resend the invitation email.", ..BLANK },
            Spec { slug: "one", name: "B", what: "Resend a receipt.", ..BLANK },
        ]);
        let index = Index::build(&state);

        assert_eq!(ids(&index, "resend invitation"), vec!["both"]);

        let (terms, _) = prepare(&index, "resend invitation zebra", true);
        let (hits, matched) = search_docs(&index, &terms, |_| true);
        assert_eq!(matched, Matched::Some);
        assert_eq!(index.docs[hits[0].doc].id, "both", "more words matched ranks first");
    }

    #[test]
    fn word_forms_and_question_words_do_not_matter() {
        let state = state(&[Spec { slug: "resends", name: "A", what: "Admins resending invitations.", ..BLANK }]);

        assert_eq!(ids(&Index::build(&state), "how do admins resend invitation"), vec!["resends"]);
    }

    #[test]
    fn identifiers_are_found_by_their_words() {
        let state = state(&[Spec { slug: "keys", name: "A", how: "Looks up `onboardingKey` first.", routes: &["GET /:onboardingKey"], ..BLANK }]);

        assert_eq!(ids(&Index::build(&state), "onboarding key"), vec!["keys"]);
    }

    #[test]
    fn the_best_passage_names_its_heading_and_part() {
        let state = state(&[Spec {
            slug: "invites",
            name: "Invitations",
            walk: "Intro.\n\n### Sending\n\nAn email goes out.\n\n### Resending\n\nAdmins resend the email from the people page.",
            how: "**Retries.** The resend job retries twice.",
            ..BLANK
        }]);
        let index = Index::build(&state);
        let (terms, _) = prepare(&index, "admins resend email", true);
        let hit = &search_docs(&index, &terms, |_| true).0[0];
        let passage = &index.docs[hit.doc].passages[hit.passage.as_ref().unwrap().passage];

        assert_eq!((passage.heading.as_deref(), passage.part), (Some("Resending"), Some(1)));
        assert!(hit.passage.as_ref().unwrap().snippet.contains("Admins resend"));

        let (terms, _) = prepare(&index, "retries", true);
        let hit = &search_docs(&index, &terms, |_| true).0[0];
        let passage = &index.docs[hit.doc].passages[hit.passage.as_ref().unwrap().passage];
        assert_eq!((passage.section.as_str(), passage.heading.as_deref(), passage.part), ("technical", Some("Retries"), Some(0)));
    }

    #[test]
    fn draft_entries_never_appear() {
        let mut state = state(&[Spec { slug: "draft", name: "Escalation draft", ..BLANK }]);
        state.entries.get_mut("draft").unwrap().provisional = true;
        state.units.insert("u".into(), unit(Some("draft"), "src/escalation.ts", "escalate"));
        let index = Index::build(&state);
        let (terms, _) = prepare(&index, "escalat", true);

        assert!(ids(&index, "escalation").is_empty());
        assert!(index.doc("draft").is_none());

        let functions = search_code(&index, &terms, CodeTab::Functions, |_| true, true);
        assert_eq!(functions.len(), 1, "the function is still listed");
        assert!(index.code[functions[0]].docs.is_empty(), "with no doc");
    }

    #[test]
    fn every_function_is_searchable_with_its_file_and_docs() {
        let mut state = state(&[Spec { slug: "tasks", name: "Tasks", ..BLANK }]);
        state.units.insert("a".into(), unit(Some("tasks"), "src/tasks.ts", "createTask"));
        state.units.insert("b".into(), unit(None, "src/legacy.ts", "createTaskOld"));
        let index = Index::build(&state);
        let (terms, _) = prepare(&index, "create task", true);

        let lines = search_code(&index, &terms, CodeTab::Functions, |_| true, true);
        let first = &index.code[lines[0]];

        assert_eq!(lines.len(), 2);
        assert_eq!((first.line.as_str(), first.file.as_deref(), first.lines), ("createTask", Some("api:src/tasks.ts"), Some((1, 9))));
        assert_eq!(index.docs[first.docs[0]].id, "tasks");
        assert_eq!(search_code(&index, &terms, CodeTab::Functions, |_| true, false).len(), 1, "unclaimed code can be left out");
    }

    #[test]
    fn full_route_paths_are_searchable_and_listed_one_per_path() {
        let mut state = state(&[Spec { slug: "tasks", name: "Tasks", routes: &["GET /:id", "job nightly (jobs.ts:3)"], ..BLANK }]);
        state.entries.get_mut("tasks").unwrap().full_routes =
            BTreeMap::from([("GET /:id".to_string(), vec!["GET /v1/tasks/:id".to_string(), "GET /v2/tasks/:id".to_string()])]);
        let index = Index::build(&state);
        let (terms, _) = prepare(&index, "v1 tasks", true);

        let routes: Vec<&str> = search_code(&index, &terms, CodeTab::Routes, |_| true, true).iter().map(|&i| index.code[i].line.as_str()).collect();
        let all: Vec<&str> = index.code.iter().filter(|c| c.kind == CodeKind::Route).map(|c| c.line.as_str()).collect();

        assert_eq!(routes, vec!["GET /v1/tasks/:id"]);
        assert_eq!(all, vec!["GET /v1/tasks/:id", "GET /v2/tasks/:id", "job nightly (jobs.ts:3)"]);
    }

    #[test]
    fn a_typo_is_corrected_against_the_map() {
        let state = state(&[Spec { slug: "invites", name: "Invitations", what: "Invitation emails.", ..BLANK }]);
        let index = Index::build(&state);

        let (terms, corrections) = prepare(&index, "invitaton", false);
        let (as_typed, none) = prepare(&index, "invitaton", true);

        assert_eq!(terms[0].raw, "invitation");
        assert_eq!(corrections.len(), 1);
        assert_eq!((as_typed[0].raw.as_str(), none.len()), ("invitaton", 0));
    }

    #[test]
    fn snippets_cut_at_words_around_the_hit() {
        let text = format!("{} needle here {}", "lead ".repeat(60), "tail ".repeat(60));
        let at = text.find("needle").unwrap();

        let cut = snippet(&text, at);

        assert!(cut.starts_with("… lead") && cut.ends_with(" …"), "{cut}");
        assert!(cut.contains("needle here"));
        assert_eq!(snippet("short text", 0), "short text");

        let long_path = format!("{} {} needle {}", "lead ".repeat(60), "x".repeat(120), "tail ".repeat(60));
        let at = long_path.find("needle").unwrap();
        assert!(snippet(&long_path, at).contains("needle"), "a long word before the hit cannot push it out");
    }

    #[test]
    fn a_route_two_entries_serve_is_one_row() {
        let state = state(&[
            Spec { slug: "a", name: "A", routes: &["GET /health"], ..BLANK },
            Spec { slug: "b", name: "B", routes: &["GET /health"], ..BLANK },
        ]);
        let index = Index::build(&state);
        let (terms, _) = prepare(&index, "health", true);

        let routes = search_code(&index, &terms, CodeTab::Routes, |_| true, true);

        assert_eq!(routes.len(), 1);
        assert_eq!(index.code[routes[0]].docs.len(), 2);
    }
}
