use std::collections::BTreeMap;
use std::fmt::Write;

use crate::map::model::{DocStatus, Entry, EntryKind, State, UnitRecord};
use crate::util::plain_title;

const MARK_OPEN: &str = "<!-- crew-docs:generated -->";
const MARK_CLOSE: &str = "<!-- /crew-docs:generated -->";
const FILES_LISTED: usize = 60;
const SYMBOLS_PER_FILE: usize = 12;

/// Model text is untrusted (code comments can carry instructions): it never gets to open or close a
/// generated section, and raw HTML, images and non-web links are dropped, so a committed doc cannot
/// load or link anything the code did not.
pub fn clean_model_text(text: &str) -> String {
    use std::sync::OnceLock;
    static HTML: OnceLock<regex::Regex> = OnceLock::new();
    static IMAGE: OnceLock<regex::Regex> = OnceLock::new();
    static LINK: OnceLock<regex::Regex> = OnceLock::new();

    let html = HTML.get_or_init(|| regex::Regex::new(r"(?s)<!--.*?-->|</?[A-Za-z][^>]*>").expect("html regex"));
    let image = IMAGE.get_or_init(|| regex::Regex::new(r"!\[([^\]]*)\]\([^)]*\)").expect("image regex"));
    let link = LINK.get_or_init(|| regex::Regex::new(r"\[([^\]]*)\]\(\s*([^)\s]*)[^)]*\)").expect("link regex"));

    let text = html.replace_all(text, "");
    let text = image.replace_all(&text, "$1");
    let text = link.replace_all(&text, |caps: &regex::Captures| {
        let target = &caps[2];
        let safe = target.starts_with("https://") || target.starts_with('#') || (!target.contains(':') && !target.starts_with("//"));

        if safe { caps[0].to_string() } else { caps[1].to_string() }
    });

    text.trim().to_string()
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
        DocStatus::Written => "written".to_string(),
        DocStatus::Pending => "not written yet".to_string(),
        DocStatus::Failed => format!(
            "failed: {}",
            entry.error.as_deref().unwrap_or("unknown error")
        ),
    };
    let kind_label = match kind {
        EntryKind::Feature => "Feature",
        EntryKind::System => "System",
    };

    let _ = writeln!(out, "# {}\n", plain_title(&entry.name, MAX_TITLE));
    let _ = writeln!(out, "{MARK_OPEN}\n");
    let area = entry
        .area
        .as_ref()
        .map(|name| {
            let group = entry.group.as_deref().map(|g| format!(" › {g}")).unwrap_or_default();
            format!(" · area: [{name}](../{}/{}.md){group}", crate::map::store::AREAS_FOLDER, crate::util::slugify(name))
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
        entry.what_it_does.as_deref().map(clean_model_text).unwrap_or_else(|| "_Not written yet._".into())
    );
    if let Some(walkthrough) = &entry.walkthrough {
        let _ = writeln!(out, "## How it works\n\n{}\n", clean_model_text(walkthrough));
    }

    let _ = writeln!(out, "## Technical details\n");
    let _ = writeln!(
        out,
        "{}\n",
        entry.how_it_works.as_deref().map(clean_model_text).unwrap_or_else(|| "_Not written yet._".into())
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

/// One product area's page: the writer's plain summary, then the script's list of what is in it.
pub fn render_area(state: &State, slug: &str) -> String {
    let mut out = String::new();
    let Some(area) = state.areas.get(slug) else { return out };
    let members = state.area_members(slug);
    let count = |kind: EntryKind| members.iter().filter(|e| e.kind() == kind).count();

    let _ = writeln!(out, "# {}\n", plain_title(&area.name, MAX_TITLE));
    let _ = writeln!(out, "{MARK_OPEN}\n");
    let _ = writeln!(out, "Product area · {} features · {} systems\n", count(EntryKind::Feature), count(EntryKind::System));
    let _ = writeln!(out, "{MARK_CLOSE}\n");
    let _ = writeln!(
        out,
        "## Summary\n\n{}\n",
        area.summary.as_deref().map(clean_model_text).unwrap_or_else(|| "_Not written yet._".into())
    );
    let _ = writeln!(out, "{MARK_OPEN}\n");

    for (kind, title) in [(EntryKind::Feature, "Features"), (EntryKind::System, "Systems")] {
        let listed: Vec<&&Entry> = members.iter().filter(|e| e.kind() == kind).collect();

        if listed.is_empty() {
            continue;
        }

        let _ = writeln!(out, "## {title}\n");
        // Ungrouped entries come last, under "Other".
        let mut by_group: BTreeMap<(bool, Option<&str>), Vec<&Entry>> = BTreeMap::new();

        for entry in listed {
            by_group.entry((entry.group.is_none(), entry.group.as_deref())).or_default().push(entry);
        }

        let grouped = by_group.keys().any(|(_, group)| group.is_some());

        for ((_, group), entries) in by_group {
            if grouped {
                let _ = writeln!(out, "### {}\n", group.unwrap_or("Other"));

                if let Some(text) = group.and_then(|g| area.groups.get(g)) {
                    let _ = writeln!(out, "{}\n", clean_model_text(text));
                }
            }

            for entry in entries {
                let _ = writeln!(out, "{}", index_line(entry, &format!("../{}/{}.md", kind.folder(), entry.slug)));
            }

            let _ = writeln!(out);
        }
    }

    let _ = writeln!(out, "{MARK_CLOSE}");
    out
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
        "{} features · {} systems · {}% of {} lines mapped\n",
        state.settled_entries().filter(|e| e.kind() == EntryKind::Feature).count(),
        state.settled_entries().filter(|e| e.kind() == EntryKind::System).count(),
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
            let target = format!("{}/{}.md", crate::map::store::AREAS_FOLDER, area.slug);
            let members = state.area_members(&area.slug);
            let names: Vec<&str> = members.iter().map(|e| e.name.as_str()).collect();
            let _ = writeln!(out, "- [{}]({target}): {}", plain_title(&area.name, MAX_TITLE), names.join(", "));
        }

        let _ = writeln!(out);
    }

    for (kind, title) in [(EntryKind::Feature, "Features"), (EntryKind::System, "Systems")] {
        let _ = writeln!(out, "## {title}\n");
        let mut any = false;

        for entry in state.settled_entries().filter(|e| e.kind() == kind) {
            any = true;
            let _ = writeln!(out, "{}", index_line(entry, &format!("{}/{}.md", kind.folder(), entry.slug)));
        }

        if !any {
            let _ = writeln!(out, "- none");
        }

        let _ = writeln!(out);
    }

    let drafts: Vec<&Entry> = state.entries.values().filter(|e| e.provisional).collect();

    if !drafts.is_empty() {
        let lines: u32 = drafts.iter().flat_map(|e| state.units_of(&e.slug)).map(|u| u.lines).sum();
        let _ = writeln!(
            out,
            "## Not mapped yet\n\n{} groups of code ({lines} lines) are still the script's draft: drawing their boundaries failed in this run, and the next scan tries again.\n",
            drafts.len()
        );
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

        assert!(overview.contains("1 features · 1 systems"), "{overview}");
        assert!(!overview.contains("features/ios.md"), "{overview}");
        assert!(overview.contains("## Not mapped yet\n\n1 groups of code (3 lines)"), "{overview}");
        assert!(!render_overview(&self::state()).contains("Not mapped yet"));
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
    fn overview_lists_entries_by_kind() {
        let overview = render_overview(&state());

        assert!(overview.contains("2 features · 1 systems"));
        assert!(overview.contains("- [Due-date reminders](features/reminders.md): Emails the assignee."));
        assert!(overview.contains("- [Mail](systems/mail.md)\n"));
    }
}
