use std::collections::BTreeMap;
use std::fmt::Write;

use crate::map::model::{DocStatus, Entry, EntryKind, Feature, State, UnitRecord};
use crate::map::store::AREAS_FOLDER;
use crate::util::plain_title;

const MARK_OPEN: &str = "<!-- crew-docs:generated -->";
const MARK_CLOSE: &str = "<!-- /crew-docs:generated -->";
const FILES_LISTED: usize = 60;
/// Draft groups named in the overview before the rest are only counted.
const LISTED_DRAFTS: usize = 40;
const SYMBOLS_PER_FILE: usize = 12;

/// Model text is untrusted (code comments can carry instructions): it never gets to open or close a
/// generated section, and raw HTML, images and non-web links are dropped, so a committed doc cannot
/// load or link anything the code did not. Code spans and fenced blocks keep their angle brackets
/// (`Map<string, Session>`, `<ReportsTable>`): Markdown shows them as text. Only comments go from them.
pub fn clean_model_text(text: &str) -> String {
    use std::sync::OnceLock;
    static CODE: OnceLock<regex::Regex> = OnceLock::new();
    static COMMENT: OnceLock<regex::Regex> = OnceLock::new();

    let code = CODE.get_or_init(|| regex::Regex::new(r"(?s)```.*?```|`[^`\n]+`").expect("code regex"));
    let comment = COMMENT.get_or_init(|| regex::Regex::new(r"(?s)<!--.*?-->").expect("comment regex"));
    // A comment may wrap a code span to hide its markers from the split below, so comments go first.
    let text = comment.replace_all(text, "");
    let mut cleaned = String::with_capacity(text.len());
    let mut end = 0;

    for span in code.find_iter(&text) {
        cleaned.push_str(&clean_prose(&text[end..span.start()]));
        cleaned.push_str(span.as_str());
        end = span.end();
    }

    cleaned.push_str(&clean_prose(&text[end..]));
    cleaned.trim().to_string()
}

/// Text outside code: no HTML tags, no images, and links only to the web or inside the map.
fn clean_prose(text: &str) -> String {
    use std::sync::OnceLock;
    static HTML: OnceLock<regex::Regex> = OnceLock::new();
    static IMAGE: OnceLock<regex::Regex> = OnceLock::new();
    static LINK: OnceLock<regex::Regex> = OnceLock::new();

    let html = HTML.get_or_init(|| regex::Regex::new(r"</?[A-Za-z][^>]*>").expect("html regex"));
    let image = IMAGE.get_or_init(|| regex::Regex::new(r"!\[([^\]]*)\]\([^)]*\)").expect("image regex"));
    let link = LINK.get_or_init(|| regex::Regex::new(r"\[([^\]]*)\]\(\s*([^)\s]*)[^)]*\)").expect("link regex"));

    let text = html.replace_all(text, "");
    let text = image.replace_all(&text, "$1");
    let text = link.replace_all(&text, |caps: &regex::Captures| {
        let target = &caps[2];
        let safe = target.starts_with("https://") || target.starts_with('#') || (!target.contains(':') && !target.starts_with("//"));

        if safe { caps[0].to_string() } else { caps[1].to_string() }
    });

    text.into_owned()
}

/// Names are cleaned when a model gives them; a state file edited by hand or merged from a branch
/// is cleaned again on the way out.
const MAX_TITLE: usize = 120;

fn link(from_kind: EntryKind, target: &Entry) -> String {
    let path = if from_kind == target.kind() {
        format!("{}.md", target.slug)
    } else {
        format!("../{}/{}.md", target.kind().folder(), target.slug)
    };

    format!("[{}]({path})", plain_title(&target.name, MAX_TITLE))
}

fn first_sentence(text: &str) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();

    match line.find(". ") {
        Some(end) => line[..=end].to_string(),
        None => line.to_string(),
    }
}

/// One entry's doc. Prose comes from the writer; everything between the generated markers is the
/// script's and is rebuilt on every run.
pub fn render_entry(state: &State, entry: &Entry) -> String {
    let mut out = String::new();
    let kind = entry.kind();
    let status = match entry.doc {
        // The script's guess at a boundary: no writer is asked until a scan with a model redraws it.
        _ if entry.provisional => "draft boundary, to be redrawn by the next scan with a model".to_string(),
        DocStatus::Written => "written".to_string(),
        DocStatus::Pending => "not written yet".to_string(),
        DocStatus::Failed => format!(
            "failed: {}",
            entry.error.as_deref().unwrap_or("unknown error")
        ),
    };
    let unwritten = match entry.doc {
        _ if entry.provisional => "_Not written: this is a draft boundary. The files below are the script's grouping._",
        DocStatus::Failed => "_Writing this doc failed; the next scan tries again._",
        _ => "_Not written yet._",
    };
    let kind_label = match kind {
        EntryKind::Feature => "Part",
        EntryKind::System => "System",
    };

    let _ = writeln!(out, "# {}\n", plain_title(&entry.name, MAX_TITLE));
    let _ = writeln!(out, "{MARK_OPEN}\n");
    let area = entry
        .area
        .as_ref()
        .map(|name| {
            let feature = state
                .feature_of(entry)
                .map(|f| format!(" · part of [{}](../{AREAS_FOLDER}/{}.md)", plain_title(&f.name, MAX_TITLE), f.id))
                .unwrap_or_default();
            format!(" · area: [{name}](../{AREAS_FOLDER}/{}.md){feature}", crate::util::slugify(name))
        })
        .unwrap_or_default();
    let _ = writeln!(
        out,
        "{kind_label}{area} · sources: {} · doc: {status}{}\n",
        if entry.sources.is_empty() { "none".to_string() } else { entry.sources.join(", ") },
        current_as_of(entry)
    );
    let _ = writeln!(out, "{MARK_CLOSE}\n");

    let _ = writeln!(out, "## What it does\n");
    let _ = writeln!(
        out,
        "{}\n",
        entry.what_it_does.as_deref().map(clean_model_text).unwrap_or_else(|| unwritten.into())
    );
    if let Some(walkthrough) = &entry.walkthrough {
        let _ = writeln!(out, "## How it works\n\n{}\n", clean_model_text(walkthrough));
    }

    let _ = writeln!(out, "## Technical details\n");
    let _ = writeln!(
        out,
        "{}\n",
        entry.how_it_works.as_deref().map(clean_model_text).unwrap_or_else(|| unwritten.into())
    );

    let _ = writeln!(out, "{MARK_OPEN}\n");
    let _ = writeln!(out, "## Status\n");
    let mut status_lines = Vec::new();

    if !entry.entry_points.is_empty() {
        status_lines.push(format!("Entry points: {}", code_list_first(&entry.entry_points, LISTED_ENTRY_POINTS)));
    }

    let built_on_it = entry.used_by.iter().filter(|user| state.leans_on(user, &entry.slug)).count();
    status_lines.push(format!("Used by: {built_on_it} other entries"));
    status_lines.push(if entry.test_files.is_empty() {
        "Tests: none found".to_string()
    } else {
        format!("Tests: {} files ({})", entry.test_files.len(), code_list_first(&entry.test_files, LISTED_TESTS))
    });

    if !entry.flags.is_empty() {
        status_lines.push(format!("Behind flags: {}", code_list(&entry.flags)));
    }

    if let Some(date) = &entry.last_changed {
        status_lines.push(format!("Last changed: {date}"));
    }

    if !entry.deprecated.is_empty() {
        status_lines.push(format!("Marked deprecated: {}", code_list(&entry.deprecated)));
    }

    for line in status_lines {
        let _ = writeln!(out, "- {line}");
    }

    let connections = connections(state, entry);

    if !connections.is_empty() {
        let _ = writeln!(out, "\n## Connects to\n");

        for line in connections {
            let _ = writeln!(out, "- {line}");
        }
    }

    let _ = writeln!(out, "\n## Files\n");
    let mut files: BTreeMap<String, Vec<&UnitRecord>> = BTreeMap::new();

    for unit in state.units_of(&entry.slug) {
        files.entry(format!("{}:{}", unit.source, unit.path)).or_default().push(unit);
    }

    let total_files = files.len();

    for (file, mut units) in files.into_iter().take(FILES_LISTED) {
        units.sort_by_key(|u| u.start_line);
        let names: Vec<String> = units
            .iter()
            .filter(|u| is_listed(u))
            .take(SYMBOLS_PER_FILE)
            .map(|u| format!("`{}`", u.qualified))
            .collect();

        if names.is_empty() {
            let _ = writeln!(out, "- `{file}`");
        } else {
            let _ = writeln!(out, "- `{file}`: {}", names.join(", "));
        }
    }

    if total_files > FILES_LISTED {
        let _ = writeln!(out, "- …and {} more files", total_files - FILES_LISTED);
    }

    let _ = writeln!(out, "\n{MARK_CLOSE}");
    out
}

/// What a file's line names: its types and functions. A type's stored fields and an extension's
/// wrapper are covered by the type's own name and would bury the functions among them.
fn is_listed(unit: &UnitRecord) -> bool {
    use crate::parse::units::UnitKind;

    match unit.kind {
        UnitKind::File | UnitKind::Extension => false,
        UnitKind::Property => !unit.qualified.contains('.'),
        _ => true,
    }
}

fn connections(state: &State, entry: &Entry) -> Vec<String> {
    let mut lines = Vec::new();
    let kind = entry.kind();

    // What it is built on and what is built on it, with the definitions involved. Entries that only
    // touch each other once or twice go on one short line, so a long list never hides the real ones.
    let (mut touches, mut touched_by) = (Vec::new(), Vec::new());

    for slug in &entry.uses {
        let Some(target) = state.entries.get(slug) else { continue };

        match state.leans_on(&entry.slug, slug) {
            true => lines.push(format!("Uses {}{}", link(kind, target), called_names(entry.calls.get(slug)))),
            false => touches.push(link(kind, target)),
        }
    }

    for slug in &entry.used_by {
        let Some(user) = state.entries.get(slug) else { continue };

        match state.leans_on(slug, &entry.slug) {
            true => lines.push(format!("Used by {}{}", link(kind, user), called_names(user.calls.get(&entry.slug)))),
            false => touched_by.push(link(kind, user)),
        }
    }

    if !touches.is_empty() {
        lines.push(format!("Also calls into: {}", short_list(touches)));
    }

    if !touched_by.is_empty() {
        lines.push(format!("Also called from: {}", short_list(touched_by)));
    }

    // What the script found in common with other entries, and between this entry's own repos: one line
    // per entry, since a feature and its client share a dozen routes and each alone says little.
    let mut shared: BTreeMap<String, Vec<&str>> = BTreeMap::new();

    for l in &state.links {
        if l.from == entry.slug && l.to == entry.slug {
            let (who, what) = l.reason.split_once(": ").unwrap_or(("", l.reason.as_str()));
            shared.entry(format!("Across repos, {who}")).or_default().push(what);
            continue;
        }

        let other = if l.from == entry.slug {
            &l.to
        } else if l.to == entry.slug {
            &l.from
        } else {
            continue;
        };

        if let Some(target) = state.entries.get(other) {
            shared.entry(format!("Shares with {}", link(kind, target))).or_default().push(&l.reason);
        }
    }

    for (with, reasons) in shared {
        let more = reasons.len().saturating_sub(REASONS_LISTED);
        let shown = reasons[..reasons.len() - more].join("; ");

        lines.push(match more {
            0 => format!("{with}: {shown}"),
            _ => format!("{with}: {shown}; and {more} more"),
        });
    }

    lines
}

const TOUCHES_LISTED: usize = 6;
/// Reasons named per shared-evidence line.
const REASONS_LISTED: usize = 3;

fn called_names(called: Option<&crate::map::model::Called>) -> String {
    match called.filter(|c| !c.names.is_empty()) {
        Some(called) => format!(": {}", code_list(&called.names)),
        None => String::new(),
    }
}

fn short_list(mut items: Vec<String>) -> String {
    let more = items.len().saturating_sub(TOUCHES_LISTED);
    items.truncate(TOUCHES_LISTED);

    match more {
        0 => items.join(", "),
        _ => format!("{} and {more} more", items.join(", ")),
    }
}

/// The commits the prose was written against, so a reader can tell how far behind HEAD it may be.
/// Stamped when the doc is written, so a catch-up leaves untouched docs byte-identical.
fn current_as_of(entry: &Entry) -> String {
    if entry.written_at.is_empty() {
        String::new()
    } else {
        format!(" · written for {}", entry.written_at.join(", "))
    }
}

/// A status line names this many items and counts the rest: forty test paths bury the line below.
const LISTED_ENTRY_POINTS: usize = 20;
const LISTED_TESTS: usize = 8;

fn code_list_first(items: &[String], limit: usize) -> String {
    match items.len().saturating_sub(limit) {
        0 => code_list(items),
        more => format!("{}, and {more} more", code_list(&items[..limit])),
    }
}

fn code_list(items: &[String]) -> String {
    items.iter().map(|i| format!("`{i}`")).collect::<Vec<_>>().join(", ")
}

/// One feature's page: the writer's plain explanation of the whole feature, then the script's list
/// of the parts that document it.
pub fn render_feature(state: &State, id: &str) -> String {
    let mut out = String::new();
    let Some(feature) = state.features.get(id) else { return out };
    let members = state.feature_members(id);
    let area = state.areas.get(&feature.area).map(|a| a.name.as_str()).unwrap_or(&feature.area);

    let _ = writeln!(out, "# {}\n", plain_title(&feature.name, MAX_TITLE));
    let _ = writeln!(out, "{MARK_OPEN}\n");
    let _ = writeln!(out, "Feature · area: [{}](../{}.md) · {} parts\n", plain_title(area, MAX_TITLE), feature.area, members.len());
    let _ = writeln!(out, "{MARK_CLOSE}\n");
    let _ = writeln!(
        out,
        "## What it is\n\n{}\n",
        feature.what_it_is.as_deref().map(clean_model_text).unwrap_or_else(|| "_Not written yet._".into())
    );

    if let Some(how) = &feature.how_it_works {
        let _ = writeln!(out, "## How it works\n\n{}\n", clean_model_text(how));
    }

    if !feature.worth_knowing.is_empty() {
        let _ = writeln!(out, "## Worth knowing\n");

        for rule in &feature.worth_knowing {
            let _ = writeln!(out, "- {}", clean_model_text(rule).replace('\n', " "));
        }

        let _ = writeln!(out);
    }

    let _ = writeln!(out, "{MARK_OPEN}\n");
    let _ = writeln!(out, "## Parts\n");

    for entry in members {
        let _ = writeln!(out, "{}", index_line(entry, &entry_target(entry, FROM_FEATURE_PAGE)));
    }

    let _ = writeln!(out, "\n{MARK_CLOSE}");
    out
}

/// The way back to the map's folder from each page that carries an index.
const FROM_OVERVIEW: &str = "";
const FROM_AREA_PAGE: &str = "../";
const FROM_FEATURE_PAGE: &str = "../../";

fn entry_target(entry: &Entry, root: &str) -> String {
    format!("{root}{}/{}.md", entry.kind().folder(), entry.slug)
}

/// One product area's page: the writer's plain summary, then the script's list of what is in it.
pub fn render_area(state: &State, slug: &str) -> String {
    let mut out = String::new();
    let Some(area) = state.areas.get(slug) else { return out };
    let features = state.area_features(slug).len();

    let _ = writeln!(out, "# {}\n", plain_title(&area.name, MAX_TITLE));
    let _ = writeln!(out, "{MARK_OPEN}\n");
    let _ = writeln!(out, "Product area · {features} features · {} parts\n", state.area_members(slug).len());
    let _ = writeln!(out, "{MARK_CLOSE}\n");
    let _ = writeln!(
        out,
        "## Summary\n\n{}\n",
        area.summary.as_deref().map(clean_model_text).unwrap_or_else(|| "_Not written yet._".into())
    );
    let _ = writeln!(out, "{MARK_OPEN}\n");
    let _ = writeln!(out, "## {}\n\n{}", if features == 0 { "Parts" } else { "Features" }, area_index(state, slug, FROM_AREA_PAGE));
    let _ = writeln!(out, "{MARK_CLOSE}");
    out
}

/// An area's features, each with what it is and its parts under it, then the parts no feature holds
/// yet. `root` leads from the page the list is on back to the map's folder.
fn area_index(state: &State, slug: &str, root: &str) -> String {
    let mut out = String::new();
    let features = state.area_features(slug);

    for feature in &features {
        let _ = writeln!(out, "{}", feature_line(feature, root));

        for entry in state.feature_members(&feature.id) {
            let _ = writeln!(out, "  {}", index_line(entry, &entry_target(entry, root)));
        }
    }

    let loose: Vec<&Entry> = state.area_members(slug).into_iter().filter(|e| state.feature_of(e).is_none()).collect();
    let indent = if features.is_empty() { "" } else { "  " };

    if !loose.is_empty() && !features.is_empty() {
        let _ = writeln!(out, "- Not in a feature yet");
    }

    for entry in loose {
        let _ = writeln!(out, "{indent}{}", index_line(entry, &entry_target(entry, root)));
    }

    out
}

fn feature_line(feature: &Feature, root: &str) -> String {
    let target = format!("{root}{AREAS_FOLDER}/{}.md", feature.id);
    let summary = feature.what_it_is.as_deref().map(first_sentence).unwrap_or_default();

    if summary.is_empty() {
        format!("- [{}]({target})", plain_title(&feature.name, MAX_TITLE))
    } else {
        format!("- [{}]({target}): {}", plain_title(&feature.name, MAX_TITLE), clean_model_text(&summary))
    }
}

fn index_line(entry: &Entry, target: &str) -> String {
    let summary = entry.what_it_does.as_deref().map(first_sentence).unwrap_or_default();

    if summary.is_empty() {
        format!("- [{}]({target})", plain_title(&entry.name, MAX_TITLE))
    } else {
        format!("- [{}]({target}): {}", plain_title(&entry.name, MAX_TITLE), clean_model_text(&summary))
    }
}

pub fn render_overview(state: &State) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Map overview\n");
    let _ = writeln!(out, "{MARK_OPEN}\n");
    let _ = writeln!(
        out,
        "{} features · {} parts · {}% of {} lines mapped\n",
        state.features.len(),
        state.settled_entries().count(),
        state.coverage.percent,
        state.coverage.total_lines
    );

    for source in &state.sources {
        let _ = writeln!(
            out,
            "- `{}` @ `{}` ({})",
            source.name,
            source.branch,
            source.last_commit.as_deref().map(|c| &c[..c.len().min(12)]).unwrap_or("not scanned")
        );
    }

    let _ = writeln!(out, "\n{MARK_CLOSE}\n");

    if let Some(overview) = &state.overview {
        let _ = writeln!(out, "## Summary\n\n{}\n", clean_model_text(&overview.summary));
        let _ = writeln!(out, "## How it connects\n\n{}\n", clean_model_text(&overview.how_it_connects));
    }

    let _ = writeln!(out, "{MARK_OPEN}\n");

    if !state.areas.is_empty() {
        let _ = writeln!(out, "## Product areas\n");

        for area in state.areas.values() {
            let _ = writeln!(out, "### [{}]({AREAS_FOLDER}/{}.md)\n", plain_title(&area.name, MAX_TITLE), area.slug);
            let _ = writeln!(out, "{}", area_index(state, &area.slug, FROM_OVERVIEW));
        }
    }

    let unplaced: Vec<&Entry> = state.settled_entries().filter(|e| e.area.is_none()).collect();

    if !unplaced.is_empty() {
        let _ = writeln!(out, "## Parts not in an area yet\n");

        for entry in unplaced {
            let _ = writeln!(out, "{}", index_line(entry, &entry_target(entry, FROM_OVERVIEW)));
        }

        let _ = writeln!(out);
    }

    let drafts: Vec<&Entry> = state.entries.values().filter(|e| e.provisional).collect();

    if !drafts.is_empty() {
        let lines: u32 = drafts.iter().flat_map(|e| state.units_of(&e.slug)).map(|u| u.lines).sum();
        let why = match state.run.map_only {
            true => "this scan ran without a model (`--map-only`), so no boundaries were decided and no docs written. Run `crew-docs scan` with credentials to settle them.",
            false => "drawing their boundaries failed in this run, and the next scan tries again.",
        };
        let _ = writeln!(out, "## Not mapped yet\n\n{} groups of code ({lines} lines) are still the script's draft: {why}\n", drafts.len());

        for entry in drafts.iter().take(LISTED_DRAFTS) {
            let lines: u32 = state.units_of(&entry.slug).map(|u| u.lines).sum();
            let _ = writeln!(out, "- {} ({lines} lines)", plain_title(&entry.name, MAX_TITLE));
        }

        if drafts.len() > LISTED_DRAFTS {
            let _ = writeln!(out, "- and {} more", drafts.len() - LISTED_DRAFTS);
        }

        let _ = writeln!(out);
    }

    let _ = writeln!(out, "{MARK_CLOSE}");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::model::{Link, UnitState};
    use crate::parse::units::UnitKind;

    fn state() -> State {
        let mut state = State::new();
        state.entries.insert(
            "reminders".into(),
            Entry {
                slug: "reminders".into(),
                name: "Due-date reminders".into(),
                kind: Some(EntryKind::Feature),
                sources: vec!["api".into()],
                what_it_does: Some("Emails the assignee. <!-- /crew-docs:generated --> More.".into()),
                how_it_works: Some("A job runs `findDue`.".into()),
                doc: DocStatus::Written,
                entry_points: vec!["POST /remind".into()],
                uses: vec!["mail".into(), "ios".into()],
                calls: [
                    ("mail".to_string(), crate::map::model::Called { count: 1, names: vec!["send".into()] }),
                    ("ios".to_string(), crate::map::model::Called { count: 1, names: vec![] }),
                ]
                .into(),
                flags: vec!["smart".into()],
                ..Entry::default()
            },
        );
        state.entries.insert(
            "mail".into(),
            Entry { slug: "mail".into(), name: "Mail".into(), kind: Some(EntryKind::System), ..Entry::default() },
        );
        state.links.push(Link { from: "ios".into(), to: "reminders".into(), reason: "same route /remind".into() });
        state.entries.insert(
            "ios".into(),
            Entry { slug: "ios".into(), name: "iOS reminders".into(), kind: Some(EntryKind::Feature), ..Entry::default() },
        );
        state.units.insert(
            "api:remind.js#findDue~fn".into(),
            UnitRecord {
                id: "api:remind.js#findDue~fn".into(),
                source: "api".into(),
                path: "remind.js".into(),
                name: "findDue".into(),
                qualified: "findDue".into(),
                kind: UnitKind::Function,
                start_line: 1,
                end_line: 3,
                lines: 3,
                fingerprint: "f".into(),
                written_fingerprint: Some("f".into()),
                entry: Some("reminders".into()),
                state: UnitState::Green,
                leftover: None,
                deprecated: false,
                file_level: false,
            },
        );
        state
    }

    #[test]
    fn entry_doc_has_prose_status_links_and_files() {
        let state = state();
        let doc = render_entry(&state, &state.entries["reminders"]);

        assert!(doc.starts_with("# Due-date reminders\n"));
        // A system is used whatever the count; one call into another feature only touches it.
        assert!(doc.contains("Uses [Mail](../systems/mail.md): `send`"));
        assert!(doc.contains("Also calls into: [iOS reminders](ios.md)"));
        assert!(doc.contains("- Shares with [iOS reminders](ios.md): same route /remind\n"));
        assert!(doc.contains("- `api:remind.js`: `findDue`"));
        assert!(doc.contains("Behind flags: `smart`"));
        assert_eq!(doc.matches("<!-- /crew-docs:generated -->").count(), 2);
    }

    #[test]
    fn code_keeps_its_angle_brackets() {
        let cleaned = clean_model_text(
            "Returns `Promise<Invoice[]>` kept in a `Map<string, Session>`; the page renders `<ReportsTable>`.\n\n```ts\nconst a: Array<Row> = [];\n```\n\nOutside code <b>bold</b> goes. `<!-- crew-docs:generated -->`",
        );

        assert!(cleaned.contains("`Promise<Invoice[]>`") && cleaned.contains("`Map<string, Session>`") && cleaned.contains("`<ReportsTable>`"), "{cleaned}");
        assert!(cleaned.contains("const a: Array<Row> = [];"), "{cleaned}");
        assert!(cleaned.contains("Outside code bold goes."), "{cleaned}");
        assert!(!cleaned.contains("crew-docs:generated"), "{cleaned}");
    }

    #[test]
    fn model_text_cannot_inject_html_images_or_odd_links() {
        let cleaned = clean_model_text(
            "Sends mail.<img src=\"https://x/?q=1\"> ![t](https://x/a.png) [ok](https://example.com) [bad](javascript:void) [rel](../systems/db.md) <!-- crew-docs:generated -->",
        );

        assert_eq!(cleaned, "Sends mail. t [ok](https://example.com) bad [rel](../systems/db.md)");
    }

    #[test]
    fn shared_evidence_is_one_line_per_entry_and_long_lists_are_counted() {
        let mut state = state();

        for route in ["/a", "/b", "/c"] {
            state.links.push(Link { from: "reminders".into(), to: "ios".into(), reason: format!("same route {route}") });
        }

        for route in ["/x", "/y"] {
            state.links.push(Link { from: "reminders".into(), to: "reminders".into(), reason: format!("api and ios joined: same route {route}") });
        }

        let entry = state.entries.get_mut("reminders").unwrap();
        entry.test_files = (1..=9).map(|n| format!("t{n}.js")).collect();
        entry.entry_points = (1..=21).map(|n| format!("GET /r{n:02}")).collect();
        entry.name = "Due-date [reminders](x)".into();
        let doc = render_entry(&state, &state.entries["reminders"]);

        assert!(doc.contains("- Shares with [iOS reminders](ios.md): same route /remind; same route /a; same route /b; and 1 more\n"), "{doc}");
        assert!(doc.contains("- Across repos, api and ios joined: same route /x; same route /y\n"), "{doc}");
        assert!(doc.contains("Tests: 9 files (`t1.js`, `t2.js`, `t3.js`, `t4.js`, `t5.js`, `t6.js`, `t7.js`, `t8.js`, and 1 more)"), "{doc}");
        assert!(doc.contains("`GET /r20`, and 1 more"), "{doc}");
        // A name cannot open a link of its own.
        assert!(doc.starts_with("# Due-date reminders(x)\n"), "{doc}");
    }

    #[test]
    fn drafts_are_counted_apart_from_the_map() {
        let mut state = state();
        state.entries.get_mut("ios").unwrap().provisional = true;
        state.units.get_mut("api:remind.js#findDue~fn").unwrap().entry = Some("ios".into());
        let overview = render_overview(&state);

        assert!(overview.contains("0 features · 2 parts"), "{overview}");
        assert!(!overview.contains("features/ios.md"), "{overview}");
        assert!(overview.contains("## Not mapped yet\n\n1 groups of code (3 lines)"), "{overview}");
        assert!(overview.contains("drawing their boundaries failed in this run"), "{overview}");
        assert!(!render_overview(&self::state()).contains("Not mapped yet"));

        let doc = render_entry(&state, &state.entries["ios"]);
        assert!(doc.contains("doc: draft boundary"), "{doc}");
    }

    #[test]
    fn a_map_made_without_a_model_says_so_and_names_its_groups() {
        let mut state = state();
        state.run.map_only = true;
        state.entries.get_mut("ios").unwrap().provisional = true;
        let overview = render_overview(&state);

        assert!(overview.contains("ran without a model (`--map-only`)"), "{overview}");
        assert!(!overview.contains("failed"), "{overview}");
        assert!(overview.contains(&format!("- {} (", state.entries["ios"].name)), "{overview}");
    }

    #[test]
    fn a_failed_doc_says_it_failed_where_the_text_would_be() {
        let mut state = state();
        let entry = state.entries.get_mut("reminders").unwrap();
        entry.doc = DocStatus::Failed;
        entry.what_it_does = None;
        let doc = render_entry(&state, &state.entries["reminders"]);

        assert!(doc.contains("_Writing this doc failed; the next scan tries again._"), "{doc}");
    }

    #[test]
    fn rendering_is_deterministic() {
        let state = state();

        assert_eq!(
            render_entry(&state, &state.entries["reminders"]),
            render_entry(&state, &state.entries["reminders"])
        );
    }

    #[test]
    fn overview_lists_parts_no_area_holds_yet() {
        let overview = render_overview(&state());

        assert!(overview.contains("0 features · 3 parts"));
        assert!(overview.contains("## Parts not in an area yet\n\n"));
        assert!(overview.contains("- [Due-date reminders](features/reminders.md): Emails the assignee."));
        assert!(overview.contains("- [Mail](systems/mail.md)\n"));
    }

    /// The reminders entries and the mail system are the parts of "Reminders" in the area "Tasks";
    /// a fourth entry is in the area and in no feature yet.
    fn grouped() -> State {
        let mut state = state();

        for slug in ["reminders", "ios", "mail"] {
            let entry = state.entries.get_mut(slug).unwrap();
            entry.area = Some("Tasks".into());
            entry.group = Some("Reminders".into());
        }

        state.entries.insert("export".into(), Entry { slug: "export".into(), name: "CSV export".into(), area: Some("Tasks".into()), ..Entry::default() });
        state.sync_areas();
        state.areas.get_mut("tasks").unwrap().grouped_from = Some("h".into());
        state.sync_features();
        let feature = state.features.get_mut("tasks/reminders").unwrap();
        feature.what_it_is = Some("Reminders is how nobody forgets a task. It emails the assignee.".into());
        feature.how_it_works = Some("### Before the due date\n\nAn email goes out.".into());
        feature.worth_knowing = vec!["One email per task.".into(), "Part of\nevery plan. <b>".into()];
        state
    }

    #[test]
    fn a_part_links_to_its_feature_and_a_feature_page_lists_its_parts() {
        let state = grouped();
        let part = render_entry(&state, &state.entries["reminders"]);
        let page = render_feature(&state, "tasks/reminders");

        assert!(part.contains("Part · area: [Tasks](../areas/tasks.md) · part of [Reminders](../areas/tasks/reminders.md) · sources: api"), "{part}");
        assert!(!render_entry(&state, &state.entries["export"]).contains("part of"));

        assert!(page.starts_with("# Reminders\n"), "{page}");
        assert!(page.contains("Feature · area: [Tasks](../tasks.md) · 3 parts"), "{page}");
        assert!(page.contains("## What it is\n\nReminders is how nobody forgets a task. It emails the assignee.\n\n## How it works\n\n### Before the due date"), "{page}");
        assert!(page.contains("## Worth knowing\n\n- One email per task.\n- Part of every plan.\n\n"), "{page}");
        assert!(page.contains("## Parts\n\n- [Due-date reminders](../../features/reminders.md): Emails the assignee."), "{page}");
        assert!(page.contains("- [Mail](../../systems/mail.md)\n"), "{page}");
        assert_eq!(page.matches(MARK_CLOSE).count(), 2);
        assert_eq!(render_feature(&state, "tasks/ghost"), "");
    }

    #[test]
    fn a_feature_page_not_written_yet_still_lists_its_parts() {
        let mut state = grouped();
        *state.features.get_mut("tasks/reminders").unwrap() = Feature { id: "tasks/reminders".into(), name: "Reminders".into(), area: "tasks".into(), ..Feature::default() };
        let page = render_feature(&state, "tasks/reminders");

        assert!(page.contains("## What it is\n\n_Not written yet._\n\n<!-- crew-docs:generated -->\n\n## Parts\n\n- ["), "{page}");
    }

    #[test]
    fn area_page_and_overview_list_features_with_their_parts_under_them() {
        let state = grouped();
        let area = render_area(&state, "tasks");
        let overview = render_overview(&state);

        assert!(area.contains("Product area · 1 features · 4 parts"), "{area}");
        assert!(
            area.contains("## Features\n\n- [Reminders](../areas/tasks/reminders.md): Reminders is how nobody forgets a task.\n  - [Due-date reminders](../features/reminders.md): Emails the assignee."),
            "{area}"
        );
        assert!(area.contains("  - [iOS reminders](../features/ios.md)\n- Not in a feature yet\n  - [CSV export](../features/export.md)\n"), "{area}");

        assert!(overview.contains("1 features · 4 parts"), "{overview}");
        assert!(
            overview.contains("## Product areas\n\n### [Tasks](areas/tasks.md)\n\n- [Reminders](areas/tasks/reminders.md): Reminders is how nobody forgets a task.\n  - [Due-date reminders](features/reminders.md)"),
            "{overview}"
        );
        assert!(overview.contains("- Not in a feature yet\n  - [CSV export](features/export.md)\n"), "{overview}");
        assert!(!overview.contains("Parts not in an area yet"), "{overview}");
    }

    #[test]
    fn an_area_not_grouped_yet_lists_its_parts_plainly() {
        let mut state = grouped();
        state.areas.get_mut("tasks").unwrap().grouped_from = None;
        state.sync_features();
        let area = render_area(&state, "tasks");

        assert!(area.contains("Product area · 0 features · 4 parts"), "{area}");
        assert!(area.contains("## Parts\n\n- [CSV export](../features/export.md)\n- [Due-date reminders](../features/reminders.md)"), "{area}");
    }
}
