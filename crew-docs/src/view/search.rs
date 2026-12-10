//! Search over the written docs, for agents. The map is a few hundred files at most, so each search
//! reads them from disk and scores plain word matches: no index to build or keep in step with the files.

use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::map::store::OVERVIEW_FILE;
use crate::util::slugify;

/// Folders of docs an agent may read, with the kind each holds.
const FOLDERS: [(&str, &str); 3] = [("areas", "area"), ("features", "feature"), ("systems", "system")];
const TITLE_WEIGHT: u32 = 5;
const SUMMARY_WEIGHT: u32 = 2;
/// Mentions in the body beyond this many add nothing: a long doc is not a better match for it.
const BODY_MENTIONS_CAP: u32 = 5;
const SUMMARY_CHARS: usize = 300;
const SNIPPET_CHARS: usize = 200;
pub const DEFAULT_LIMIT: usize = 8;
pub const MAX_LIMIT: usize = 20;
/// Words of a query that count; a pasted paragraph is cut here so one search cannot tie up the server.
const MAX_QUERY_WORDS: usize = 32;

#[derive(Debug, Clone, PartialEq)]
pub struct Doc {
    /// Relative to the map, e.g. `features/task-reminders.md`.
    pub path: String,
    pub kind: &'static str,
    pub title: String,
    /// The plain first section: "What it does" for an entry, "Summary" for an area or the overview.
    pub summary: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub path: String,
    pub kind: &'static str,
    pub title: String,
    pub summary: String,
    pub snippet: String,
    pub score: f64,
}

/// Every doc in the map, overview first.
pub fn load_docs(output: &Path) -> Vec<Doc> {
    let mut docs = Vec::new();

    if let Ok(text) = std::fs::read_to_string(output.join(OVERVIEW_FILE)) {
        docs.push(parse_doc(OVERVIEW_FILE.into(), "overview", text));
    }

    for (folder, kind) in FOLDERS {
        let Ok(read) = std::fs::read_dir(output.join(folder)) else { continue };
        let mut paths: Vec<_> = read.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
        paths.sort();

        for path in paths {
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };

            if let Ok(text) = std::fs::read_to_string(&path) {
                docs.push(parse_doc(format!("{folder}/{name}"), kind, text));
            }
        }
    }

    docs
}

fn parse_doc(path: String, kind: &'static str, text: String) -> Doc {
    let title = text.lines().find_map(|l| l.strip_prefix("# ")).unwrap_or(&path).trim().to_string();
    let summary = first_section(&text, &["## What it does", "## Summary"]);

    Doc { path, kind, title, summary: shorten(&summary, SUMMARY_CHARS), text }
}

/// The best `limit` docs for `query`, best first. Docs matching more of the query's words rank above
/// docs that repeat one of them.
pub fn search(docs: &[Doc], query: &str, limit: usize) -> Vec<Hit> {
    let words = query_words(query);

    if words.is_empty() {
        return Vec::new();
    }

    let mut hits: Vec<Hit> = docs
        .iter()
        .filter_map(|doc| {
            let title = doc.title.to_lowercase();
            let summary = doc.summary.to_lowercase();
            let text = doc.text.to_lowercase();
            let mut raw = 0;
            let mut matched = 0;

            for word in &words {
                let in_title = title.contains(word.as_str());
                let in_summary = summary.contains(word.as_str());
                let mentions = (text.matches(word.as_str()).count() as u32).min(BODY_MENTIONS_CAP);

                if in_title || in_summary || mentions > 0 {
                    matched += 1;
                }

                raw += u32::from(in_title) * TITLE_WEIGHT + u32::from(in_summary) * SUMMARY_WEIGHT + mentions;
            }

            (raw > 0).then(|| Hit {
                path: doc.path.clone(),
                kind: doc.kind,
                title: doc.title.clone(),
                summary: doc.summary.clone(),
                snippet: snippet(&doc.text, &words),
                score: f64::from(raw) * f64::from(matched) / words.len() as f64,
            })
        })
        .collect();

    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.path.cmp(&b.path)));
    hits.truncate(limit.clamp(1, MAX_LIMIT));
    hits
}

/// Reads one doc by its path in the map. Only the overview and docs in the map's own folders, by a
/// clean slug: an agent's path is never joined onto the folder as given.
pub fn read_doc(output: &Path, path: &str) -> Result<String> {
    let allowed = path == OVERVIEW_FILE
        || path.split_once('/').is_some_and(|(folder, file)| {
            FOLDERS.iter().any(|(f, _)| *f == folder)
                && file.strip_suffix(".md").is_some_and(|slug| !slug.is_empty() && slugify(slug) == slug)
        });

    if !allowed {
        bail!("no doc at {path:?}: use overview.md or a path from search_docs, like features/<name>.md");
    }

    std::fs::read_to_string(output.join(path)).with_context(|| format!("no doc at {path}"))
}

fn query_words(query: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();

    for word in query.to_lowercase().split(|c: char| !c.is_alphanumeric() && c != '_') {
        if word.chars().count() >= 2 && !words.iter().any(|w| w == word) {
            words.push(word.to_string());
        }

        if words.len() == MAX_QUERY_WORDS {
            break;
        }
    }

    words
}

/// The text under the first of `headings` the doc has, up to its next heading.
fn first_section(text: &str, headings: &[&str]) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let Some(start) = lines.iter().position(|l| headings.contains(&l.trim())) else { return String::new() };

    lines[start + 1..]
        .iter()
        .take_while(|l| !l.starts_with("## "))
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// About `SNIPPET_CHARS` of text around the first mention of a query word below the title.
fn snippet(text: &str, words: &[String]) -> String {
    let body: String = without_header(text).lines().skip(1).collect::<Vec<_>>().join(" ");
    let flat = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = flat.to_lowercase();
    // Lowercasing can change byte lengths; fall back to the start when the offsets would not line up.
    let found = (lower.len() == flat.len())
        .then(|| words.iter().filter_map(|w| lower.find(w.as_str())).min())
        .flatten()
        .unwrap_or(0);
    let mut start = found.saturating_sub(SNIPPET_CHARS / 3);

    while !flat.is_char_boundary(start) {
        start -= 1;
    }

    let tail = &flat[start..];
    let cut = shorten(tail, SNIPPET_CHARS);

    match start {
        0 => cut,
        _ => format!("…{cut}"),
    }
}

const GENERATED_OPEN: &str = "<!-- crew-docs:generated -->";
const GENERATED_CLOSE: &str = "<!-- /crew-docs:generated -->";

/// The doc without its first generated block, the header (kind, area, sources, commit) every doc
/// shares. Later generated blocks (files, connections) stay: a search may match there.
fn without_header(text: &str) -> String {
    let header = text.find(GENERATED_OPEN).and_then(|open| {
        let close = text[open..].find(GENERATED_CLOSE)?;
        Some((open, open + close + GENERATED_CLOSE.len()))
    });
    let rest = match header {
        Some((start, end)) => format!("{}{}", &text[..start], &text[end..]),
        None => text.to_string(),
    };

    rest.lines().filter(|l| !matches!(l.trim(), GENERATED_OPEN | GENERATED_CLOSE)).collect::<Vec<_>>().join("\n")
}

fn shorten(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(path: &str, title: &str, what: &str, rest: &str) -> Doc {
        let kind = if path.starts_with("systems/") { "system" } else { "feature" };
        parse_doc(path.into(), kind, format!("# {title}\n\n## What it does\n\n{what}\n\n## How it works\n\n{rest}\n"))
    }

    fn sample() -> Vec<Doc> {
        vec![
            doc("features/reminders.md", "Due-date reminders", "Emails a reminder when a task is due.", "A job finds due tasks every hour."),
            doc("features/export.md", "CSV export", "Downloads tasks as a spreadsheet.", "Each task becomes a row; reminders are not included."),
            doc("systems/mail.md", "Mail delivery", "Sends every email the product writes.", "Used by reminders and invites."),
        ]
    }

    #[test]
    fn a_title_match_outranks_body_mentions() {
        let hits = search(&sample(), "reminders", 10);

        assert_eq!(hits[0].path, "features/reminders.md");
        assert_eq!(hits.len(), 3);
    }

    #[test]
    fn docs_matching_more_words_rank_higher() {
        let hits = search(&sample(), "email delivery", 10);

        assert_eq!(hits[0].path, "systems/mail.md");
    }

    #[test]
    fn a_long_query_counts_only_its_first_words() {
        let words = query_words(&(0..100).map(|i| format!("w{i}")).collect::<Vec<_>>().join(" "));

        assert_eq!(words.len(), MAX_QUERY_WORDS);
        assert_eq!(words[0], "w0");
    }

    #[test]
    fn unknown_words_find_nothing() {
        assert!(search(&sample(), "kubernetes", 10).is_empty());
        assert!(search(&sample(), "  ", 10).is_empty());
    }

    #[test]
    fn the_summary_is_the_plain_first_section() {
        assert_eq!(sample()[0].summary, "Emails a reminder when a task is due.");
        assert_eq!(sample()[0].title, "Due-date reminders");
    }

    #[test]
    fn the_snippet_surrounds_the_match() {
        let long = "word ".repeat(200);
        let docs = vec![doc("features/a.md", "A", "Something.", &format!("{long} the spreadsheet export lives here {long}"))];

        let hit = &search(&docs, "spreadsheet", 1)[0];

        assert!(hit.snippet.contains("spreadsheet export"), "{}", hit.snippet);
        assert!(hit.snippet.starts_with('…'));
        assert!(hit.snippet.chars().count() <= SNIPPET_CHARS + 2);
    }

    #[test]
    fn the_snippet_skips_the_generated_header() {
        let text = "# Invites\n\n<!-- crew-docs:generated -->\n\nFeature · area: Organization admin\n\n<!-- /crew-docs:generated -->\n\n## What it does\n\nAn organization invites a learner by email.\n";
        let docs = vec![parse_doc("features/invites.md".into(), "feature", text.into())];

        let hit = &search(&docs, "organization", 1)[0];

        assert!(hit.snippet.starts_with("## What it does An organization invites"), "{}", hit.snippet);
    }

    #[test]
    fn the_snippet_finds_matches_in_later_generated_blocks() {
        let filler = "word ".repeat(100);
        let text = format!("# Invites\n\n{GENERATED_OPEN}\nFeature\n{GENERATED_CLOSE}\n\n## What it does\n\n{filler}\n\n{GENERATED_OPEN}\n## Files\n\n- invites.ts#sendInvite\n{GENERATED_CLOSE}\n");
        let unclosed = format!("# Broken\n\n{GENERATED_OPEN}\n\n## What it does\n\nsendInvite here\n");
        let docs = vec![parse_doc("features/invites.md".into(), "feature", text), parse_doc("features/broken.md".into(), "feature", unclosed)];

        let hits = search(&docs, "sendinvite", 2);

        assert!(hits.iter().all(|h| h.snippet.to_lowercase().contains("sendinvite")), "{hits:?}");
        assert!(hits.iter().all(|h| !h.snippet.contains("<!--")), "{hits:?}");
    }

    #[test]
    fn the_limit_is_kept_within_bounds() {
        let many: Vec<Doc> = (0..30).map(|i| doc(&format!("features/f{i}.md"), "Task thing", "Task.", "task")).collect();

        assert_eq!(search(&many, "task", 0).len(), 1);
        assert_eq!(search(&many, "task", 100).len(), MAX_LIMIT);
    }

    #[test]
    fn only_map_docs_can_be_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("features")).unwrap();
        std::fs::write(dir.path().join("features/tasks.md"), "# Tasks\n").unwrap();
        std::fs::write(dir.path().join("overview.md"), "# Map overview\n").unwrap();
        std::fs::write(dir.path().join("state.json"), "{}").unwrap();

        assert_eq!(read_doc(dir.path(), "features/tasks.md").unwrap(), "# Tasks\n");
        assert!(read_doc(dir.path(), "overview.md").is_ok());

        for bad in ["state.json", "../state.json", "features/../state.json", "/etc/passwd", "features/Tasks.md", "secrets/x.md", "features/.md", "features/missing.md"] {
            assert!(read_doc(dir.path(), bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn load_docs_reads_the_overview_and_every_folder() {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in [("overview.md", "# Map overview\n\n## Summary\n\nA task app.\n"), ("areas/tasks.md", "# Tasks\n"), ("systems/db.md", "# Database\n"), ("features/x.txt", "no")] {
            let full = dir.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        }

        let docs = load_docs(dir.path());
        let paths: Vec<(&str, &str)> = docs.iter().map(|d| (d.path.as_str(), d.kind)).collect();

        assert_eq!(paths, vec![("overview.md", "overview"), ("areas/tasks.md", "area"), ("systems/db.md", "system")]);
        assert_eq!(docs[0].summary, "A task app.");
    }
}
