//! What the sync page shows, from the map's state: how the run is going, each repo and doc, what is
//! being written and what waits, code nothing owns, and what the run spent. Never the per-function
//! records, which are most of state.json.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Serialize;

use crate::graph::candidates::LeftoverKind;
use crate::map::model::{DocStatus, EntryKind, RunSource, Spend, State, STEP_BOUNDARIES, STEP_READ};

/// When it cannot be told whether a scan holds the map's lock, a run that has not saved for this long
/// is taken as stopped: the process ended without saying so.
pub const STOPPED_AFTER_MS: u64 = 10 * 60 * 1000;

#[derive(Debug, Serialize, PartialEq)]
pub struct Sync {
    pub now: u64,
    /// syncing, up_to_date, failed, paused (the monthly budget stopped it) or stopped.
    pub status: &'static str,
    pub run: Run,
    pub repos: Vec<Repo>,
    pub docs: Vec<Doc>,
    pub active: Vec<String>,
    pub queue: Vec<String>,
    pub unclaimed: Unclaimed,
    pub coverage: Coverage,
    pub spend: Spend,
    /// False for a map last synced before spend and times were kept: the page says "not recorded".
    pub recorded: bool,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Run {
    pub running: bool,
    pub failed: bool,
    pub paused: bool,
    pub stopped: bool,
    /// Boundaries only, no docs written (`scan --map-only`).
    pub map_only: bool,
    pub step: u8,
    pub phase: String,
    pub message: String,
    pub done: u32,
    pub total: u32,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub updated_at: u64,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Repo {
    pub name: String,
    pub branch: String,
    pub commit: Option<String>,
    pub total_lines: u64,
    pub claimed_lines: u64,
    /// mapped, mapping or waiting.
    pub status: &'static str,
    pub part: Option<usize>,
    pub parts: Option<usize>,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Doc {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub area: Option<String>,
    pub repos: Vec<String>,
    pub lines: u64,
    /// writing, failed, waiting or written.
    pub status: &'static str,
    pub error: Option<String>,
}

#[derive(Debug, Serialize, PartialEq, Default)]
pub struct Unclaimed {
    /// Symbols; the four kinds below add up to it.
    pub count: u64,
    pub dead: u64,
    pub missed_entry: u64,
    pub file_level: u64,
    /// Not sorted into a kind yet (a run still deciding).
    pub other: u64,
    /// Files whose language the map cannot read inside, holding the `file_level` symbols.
    pub files: u64,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Coverage {
    pub percent: f64,
    pub total_lines: u64,
    pub claimed_lines: u64,
}

/// `lock_held` says whether a scan holds the map's lock now, when that can be told: a run marked
/// running with no scan holding the lock has died, however recently it saved.
pub fn report(state: &State, now: u64, lock_held: Option<bool>) -> Sync {
    let run = &state.run;
    let stopped = run.running
        && match lock_held {
            Some(held) => !held,
            None => now.saturating_sub(run.updated_ms) > STOPPED_AFTER_MS,
        };
    let running = run.running && !stopped;
    let failed = run.failed || run.phase == "failed";
    let status = match (running, stopped, failed, run.paused) {
        (true, ..) => "syncing",
        (_, true, ..) => "stopped",
        (_, _, true, true) => "paused",
        (_, _, true, false) => "failed",
        _ => "up_to_date",
    };

    Sync {
        now,
        status,
        run: Run {
            running,
            failed,
            paused: run.paused,
            stopped,
            map_only: run.map_only,
            step: run.step,
            phase: run.phase.clone(),
            message: run.message.clone(),
            done: run.done,
            total: run.total,
            started_at: (run.started_ms > 0).then_some(run.started_ms),
            finished_at: run.finished_ms,
            updated_at: run.updated_ms,
        },
        repos: repos(state, running),
        docs: docs(state),
        active: run.active.clone(),
        queue: run.queue.clone(),
        unclaimed: unclaimed(state),
        coverage: Coverage { percent: state.coverage.percent, total_lines: state.coverage.total_lines, claimed_lines: state.coverage.claimed_lines },
        spend: run.spend.clone(),
        recorded: run.started_ms > 0,
    }
}

/// While boundaries are drawn, repos before the one being mapped are done and those after wait, in
/// the order sources are placed. A running sync lists every repo it covers, mapped yet or not.
fn repos(state: &State, running: bool) -> Vec<Repo> {
    let run = &state.run;
    let listed: Vec<RunSource> = match (running, run.sources.is_empty()) {
        (true, false) => run.sources.clone(),
        _ => state.sources.iter().map(|s| RunSource { name: s.name.clone(), branch: s.branch.clone() }).collect(),
    };
    let mapping = run.mapping.as_ref().filter(|_| running && run.step == STEP_BOUNDARIES);
    let at = mapping.and_then(|m| listed.iter().position(|s| s.name == m.source));
    let reading = running && run.step == STEP_READ;

    listed
        .iter()
        .enumerate()
        .map(|(i, source)| {
            let saved = state.sources.iter().find(|s| s.name == source.name);
            let coverage = state.coverage.per_source.get(&source.name);
            let status = match at {
                _ if reading => "waiting",
                Some(at) if i == at => "mapping",
                Some(at) if i > at => "waiting",
                _ => "mapped",
            };
            let now = mapping.filter(|_| status == "mapping");

            Repo {
                name: source.name.clone(),
                branch: source.branch.clone(),
                commit: saved.and_then(|s| s.last_commit.as_ref()).map(|c| c[..c.len().min(12)].to_string()),
                total_lines: coverage.map_or(0, |c| c.total_lines),
                claimed_lines: coverage.map_or(0, |c| c.claimed_lines),
                status,
                part: now.map(|m| m.part),
                parts: now.map(|m| m.parts),
            }
        })
        .collect()
}

/// Every settled entry with its status, in the order the page lists them: being written, failed,
/// waiting (in queue order), written.
fn docs(state: &State) -> Vec<Doc> {
    let active: HashSet<&str> = state.run.active.iter().map(String::as_str).collect();
    let queued: HashMap<&str, usize> = state.run.queue.iter().enumerate().map(|(i, s)| (s.as_str(), i)).collect();
    let mut lines: HashMap<&str, u64> = HashMap::new();

    for unit in state.units.values() {
        if let Some(entry) = &unit.entry {
            *lines.entry(entry.as_str()).or_default() += u64::from(unit.lines);
        }
    }

    let mut docs: Vec<(u8, usize, Doc)> = state
        .settled_entries()
        .map(|entry| {
            let (rank, status) = if active.contains(entry.slug.as_str()) {
                (0, "writing")
            } else if entry.doc == DocStatus::Failed {
                (1, "failed")
            } else if state.needs_write(&entry.slug) {
                (2, "waiting")
            } else {
                (3, "written")
            };
            let doc = Doc {
                id: entry.slug.clone(),
                name: entry.name.clone(),
                kind: match entry.kind() {
                    EntryKind::System => "system",
                    EntryKind::Feature => "feature",
                },
                area: entry.area.clone(),
                repos: entry.sources.clone(),
                lines: lines.get(entry.slug.as_str()).copied().unwrap_or(0),
                status,
                error: entry.error.clone().filter(|_| status == "failed"),
            };

            (rank, queued.get(entry.slug.as_str()).copied().unwrap_or(usize::MAX), doc)
        })
        .collect();

    docs.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then_with(|| a.2.name.cmp(&b.2.name)));
    docs.into_iter().map(|(_, _, doc)| doc).collect()
}

/// Code no entry owns, by why: counted from every unit, not from the shortened list coverage keeps.
fn unclaimed(state: &State) -> Unclaimed {
    let mut counts = Unclaimed::default();
    let mut files: BTreeMap<String, ()> = BTreeMap::new();

    for unit in state.units.values().filter(|u| u.entry.is_none() && u.lines > 0) {
        counts.count += 1;

        match unit.leftover {
            Some(LeftoverKind::Dead) => counts.dead += 1,
            Some(LeftoverKind::MissedEntry) => counts.missed_entry += 1,
            Some(LeftoverKind::FileLevel) => {
                counts.file_level += 1;
                files.insert(format!("{}:{}", unit.source, unit.path), ());
            }
            None => counts.other += 1,
        }
    }

    counts.files = files.len() as u64;
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::model::{Entry, Mapping, RunSource, SourceCoverage, SourceState, UnitRecord};

    const NOW: u64 = 1_800_000_000_000;

    fn state() -> State {
        let mut state = State::new();

        for name in ["api", "ios", "web"] {
            state.sources.push(SourceState { name: name.into(), branch: "main".into(), last_commit: Some("0123456789abcdef0123".into()), lead_pending: false, scope: None });
            state.coverage.per_source.insert(name.into(), SourceCoverage { total_lines: 100, claimed_lines: 90 });
        }

        let entry = |slug: &str, doc: DocStatus| Entry { slug: slug.into(), name: slug.to_uppercase(), doc, format: crate::map::model::DOC_FORMAT, ..Entry::default() };
        state.entries.insert("done".into(), entry("done", DocStatus::Written));
        state.entries.insert("broken".into(), Entry { error: Some("cut off twice".into()), ..entry("broken", DocStatus::Failed) });
        state.entries.insert("next".into(), entry("next", DocStatus::Pending));
        state.entries.insert("later".into(), entry("later", DocStatus::Pending));
        state.entries.insert("busy".into(), entry("busy", DocStatus::Pending));
        state.entries.insert("draft".into(), Entry { provisional: true, ..entry("draft", DocStatus::Pending) });
        state.run.updated_ms = NOW - 1_000;
        state
    }

    fn unit(id: &str, entry: Option<&str>, leftover: Option<LeftoverKind>, path: &str) -> UnitRecord {
        UnitRecord { id: id.into(), source: "api".into(), path: path.into(), lines: 10, entry: entry.map(Into::into), leftover, ..UnitRecord::default() }
    }

    #[test]
    fn the_status_says_what_the_run_is_doing() {
        let mut s = state();
        assert_eq!(report(&s, NOW, None).status, "up_to_date");

        s.run.running = true;
        assert_eq!(report(&s, NOW, None).status, "syncing");

        s.run.updated_ms = NOW - STOPPED_AFTER_MS - 1;
        let stopped = report(&s, NOW, None);
        assert_eq!((stopped.status, stopped.run.running, stopped.run.stopped), ("stopped", false, true));

        s.run = Default::default();
        s.run.failed = true;
        s.run.message = "the API key was rejected".into();
        let failed = report(&s, NOW, None);
        assert_eq!((failed.status, failed.run.message.as_str()), ("failed", "the API key was rejected"));
    }

    #[test]
    fn repos_before_the_one_mapped_are_done_and_those_after_wait() {
        let mut s = state();
        s.run.running = true;
        s.run.step = STEP_BOUNDARIES;
        s.run.mapping = Some(Mapping { source: "ios".into(), part: 2, parts: 5 });

        let repos = report(&s, NOW, None).repos;

        assert_eq!(repos.iter().map(|r| r.status).collect::<Vec<_>>(), vec!["mapped", "mapping", "waiting"]);
        assert_eq!((repos[1].part, repos[1].parts), (Some(2), Some(5)));
        assert_eq!(repos[0].part, None);
        assert_eq!(repos[0].commit.as_deref(), Some("0123456789ab"));

        s.run.step = crate::map::model::STEP_DOCS;
        assert!(report(&s, NOW, None).repos.iter().all(|r| r.status == "mapped"), "after boundaries every repo is mapped");

        s.run.step = STEP_READ;
        assert!(report(&s, NOW, None).repos.iter().all(|r| r.status == "waiting"), "while reading nothing is mapped yet");
    }

    #[test]
    fn docs_come_in_the_order_the_page_lists_them() {
        let mut s = state();
        s.run.active = vec!["busy".into()];
        s.run.queue = vec!["later".into(), "next".into()];

        let docs = report(&s, NOW, None).docs;
        let order: Vec<(&str, &str)> = docs.iter().map(|d| (d.id.as_str(), d.status)).collect();

        assert_eq!(order, vec![("busy", "writing"), ("broken", "failed"), ("later", "waiting"), ("next", "waiting"), ("done", "written")]);
        assert_eq!(docs[1].error.as_deref(), Some("cut off twice"));
        assert!(docs.iter().all(|d| d.id != "draft"), "draft entries are not listed");
    }

    #[test]
    fn lines_and_unclaimed_code_are_counted_from_every_unit() {
        let mut s = state();
        s.units.insert("a".into(), unit("a", Some("done"), None, "a.ts"));
        s.units.insert("b".into(), unit("b", Some("done"), None, "a.ts"));
        s.units.insert("c".into(), unit("c", None, Some(LeftoverKind::Dead), "c.ts"));
        s.units.insert("d".into(), unit("d", None, Some(LeftoverKind::MissedEntry), "d.ts"));
        s.units.insert("e".into(), unit("e", None, Some(LeftoverKind::FileLevel), "e.sql"));
        s.units.insert("f".into(), unit("f", None, Some(LeftoverKind::FileLevel), "e.sql"));
        s.units.insert("g".into(), unit("g", None, None, "g.ts"));

        let sync = report(&s, NOW, None);

        assert_eq!(sync.docs.iter().find(|d| d.id == "done").unwrap().lines, 20);
        assert_eq!(sync.unclaimed, Unclaimed { count: 5, dead: 1, missed_entry: 1, file_level: 2, other: 1, files: 1 });
        let u = &sync.unclaimed;
        assert_eq!(u.dead + u.missed_entry + u.file_level + u.other, u.count, "the kinds add up to the total");
    }

    #[test]
    fn a_map_from_before_times_were_kept_says_so() {
        let s = state();
        let sync = report(&s, NOW, None);

        assert!(!sync.recorded);
        assert_eq!(sync.run.started_at, None);
    }

    #[test]
    fn no_per_function_record_is_sent() {
        let mut s = state();
        s.units.insert("a".into(), unit("a", Some("done"), None, "secret_path_marker.ts"));

        let json = serde_json::to_string(&report(&s, NOW, None)).unwrap();

        assert!(!json.contains("secret_path_marker"), "{json}");
    }

    #[test]
    fn the_lock_says_whether_a_running_sync_is_alive() {
        let mut s = state();
        s.run.running = true;
        s.run.updated_ms = NOW - STOPPED_AFTER_MS - 60_000;

        assert_eq!(report(&s, NOW, Some(true)).status, "syncing", "a long model call or a prompt is not a stop");
        s.run.updated_ms = NOW - 1_000;
        assert_eq!(report(&s, NOW, Some(false)).status, "stopped", "nobody holds the lock: the scan has died");
    }

    #[test]
    fn without_the_lock_ten_quiet_minutes_mean_stopped() {
        let mut s = state();
        s.run.running = true;
        s.run.updated_ms = NOW - STOPPED_AFTER_MS;
        assert_eq!(report(&s, NOW, None).status, "syncing");

        s.run.updated_ms = NOW - STOPPED_AFTER_MS - 1;
        assert_eq!(report(&s, NOW, None).status, "stopped");
    }

    #[test]
    fn a_budget_stop_and_an_old_failed_run_are_told_apart() {
        let mut s = state();
        s.run.failed = true;
        s.run.paused = true;
        assert_eq!(report(&s, NOW, None).status, "paused");

        s.run = Default::default();
        s.run.phase = "failed".into();
        assert_eq!(report(&s, NOW, None).status, "failed", "a run saved before `failed` was kept");
    }

    #[test]
    fn a_first_sync_lists_every_repo_before_it_is_mapped() {
        let mut s = State::new();
        s.run.running = true;
        s.run.step = STEP_BOUNDARIES;
        s.run.updated_ms = NOW;
        s.run.sources = ["api", "ios"].iter().map(|n| RunSource { name: n.to_string(), branch: "main".into() }).collect();
        s.run.mapping = Some(Mapping { source: "api".into(), part: 1, parts: 3 });

        let repos = report(&s, NOW, Some(true)).repos;

        assert_eq!(repos.iter().map(|r| (r.name.as_str(), r.status)).collect::<Vec<_>>(), vec![("api", "mapping"), ("ios", "waiting")]);
        assert_eq!(repos[1].commit, None);
    }

    #[test]
    fn step_one_without_a_part_maps_nothing_yet() {
        let mut s = state();
        s.run.running = true;
        s.run.step = STEP_BOUNDARIES;

        assert!(report(&s, NOW, Some(true)).repos.iter().all(|r| r.status == "mapped" && r.part.is_none()));
    }

    #[test]
    fn the_field_names_the_page_reads_stay_put() {
        let mut s = state();
        s.run.started_ms = NOW - 60_000;
        s.run.finished_ms = Some(NOW - 1_000);
        let json = serde_json::to_value(report(&s, NOW, Some(false))).unwrap();

        for path in ["/now", "/status", "/recorded", "/run/updated_at", "/run/finished_at", "/run/started_at", "/run/step", "/run/map_only", "/run/paused",
            "/coverage/percent", "/coverage/total_lines", "/spend/dollars", "/spend/calls", "/spend/input", "/spend/output",
            "/unclaimed/count", "/unclaimed/dead", "/unclaimed/missed_entry", "/unclaimed/file_level", "/unclaimed/other",
            "/repos/0/status", "/repos/0/total_lines", "/repos/0/claimed_lines", "/docs/0/status", "/docs/0/lines", "/active", "/queue"] {
            assert!(json.pointer(path).is_some(), "{path} missing from {json}");
        }
    }
}
