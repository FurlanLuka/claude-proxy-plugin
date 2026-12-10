//! The server: one check at a time, forever. A check fetches every source, saves anything an earlier
//! run left uncommitted, decides whether to run, runs a scan inside the month's budget, commits and
//! pushes the map, and records what happened for the page. A check never fails the process.

use std::panic::AssertUnwindSafe;
use std::path::Path;

use anyhow::{Context, Result};
use tracing::{error, info, warn};

use crate::agents::checker::Checker;
use crate::agents::llm::Llm;
use crate::config::{self, Config};
use crate::git;
use crate::map::model::State;
use crate::map::store;
use crate::pipeline::cost::{CostGate, SpendRefused};
use crate::pipeline::run::ScanOptions;
use crate::pipeline::scan;
use crate::serve::next::{self, Attempt, Facts, Head, Next};
use crate::serve::publish::{self, Published};
use crate::serve::status::{self, Paused, ServerStatus, SharedStatus};
use crate::util::{civil_date, now_ms, DAY_MS};

/// Clones every source that has no clone yet, then loads the config. Run [`config::check_serve`] first:
/// it refuses a config the server must not act on before anything is cloned.
pub fn prepare(cwd: &Path, explicit: Option<&Path>) -> Result<Config> {
    for target in config::clone_targets(cwd, explicit)? {
        if target.path.exists() {
            continue;
        }

        eprintln!("cloning {} into {}", target.name, target.path.display());
        git::clone(&target.url, &target.path, git::NETWORK_TIMEOUT)
            .with_context(|| format!("cloning source {}", target.name))?;
    }

    config::load(cwd, explicit)
}

pub struct Server<'a> {
    config: Config,
    budget: f64,
    llm: &'a dyn Llm,
    /// A decision model for the second look at new boundaries, when one is set up.
    checker: Option<&'a dyn Checker>,
    status: SharedStatus,
    last_attempt: Option<Attempt>,
    paused_in: Option<String>,
    /// The heads of the check in progress, so a check that panics is remembered against them.
    checking_heads: Vec<Head>,
}

/// What one check did, for the loop's log and for tests.
#[derive(Debug, Clone, PartialEq)]
pub enum Checked {
    FetchFailed,
    Skipped,
    Paused,
    Ran { written: usize, failed: usize },
    RunFailed,
}

impl<'a> Server<'a> {
    pub fn new(config: Config, budget: f64, llm: &'a dyn Llm) -> Self {
        let status = status::shared(ServerStatus {
            sources: config.sources.iter().map(|s| s.name.clone()).collect(),
            budget_dollars: budget,
            last_result: "first check running".into(),
            ..ServerStatus::default()
        });

        Self { config, budget, llm, checker: None, status, last_attempt: None, paused_in: None, checking_heads: Vec::new() }
    }

    pub fn with_checker(mut self, checker: Option<&'a dyn Checker>) -> Self {
        self.checker = checker;
        self
    }

    pub fn status(&self) -> SharedStatus {
        self.status.clone()
    }

    /// Checks every `check_every`, forever. A check that panics is logged and counted as a failed run;
    /// the next one starts on time.
    pub fn run_forever(&mut self) -> ! {
        let every = self.config.server.check_every;

        loop {
            let now = now_ms();

            match std::panic::catch_unwind(AssertUnwindSafe(|| self.check(now))) {
                Ok(checked) => info!(?checked, "check done"),
                Err(_) => {
                    error!("a check panicked; trying again at the next one");
                    let heads = std::mem::take(&mut self.checking_heads);
                    self.last_attempt = Some(Attempt { at_ms: now, heads, failed: true, progress: false });
                    self.update(|s| {
                        s.checking = false;
                        s.last_result = "the last check crashed".into();
                        s.last_error = Some("see crew-docs.log".into());
                    });
                }
            }

            self.update(|s| s.next_check_ms = Some(now_ms() + every.as_millis() as u64));
            std::thread::sleep(every);
        }
    }

    /// One check at `now_ms` (UTC milliseconds), which also decides the budget's month.
    pub fn check(&mut self, now_ms: u64) -> Checked {
        let month = month_of(now_ms);
        self.checking_heads.clear();

        if self.paused_in.as_deref().is_some_and(|paused| paused != month) {
            info!(month, "a new month: the budget pause is over");
            self.update(|s| s.paused = None);
        }

        self.update(|s| {
            s.checking = true;
            s.month = month.clone();
        });
        let checked = self.check_inner(now_ms, &month);
        let spend = store::load(&self.config.output).ok().flatten().map(|state| state.month_spend(&month)).unwrap_or(0.0);
        self.update(|s| {
            s.checking = false;
            s.last_check_ms = Some(now_ms);
            s.month_spend = spend;
        });

        checked
    }

    fn check_inner(&mut self, now_ms: u64, month: &str) -> Checked {
        let heads = match self.fetch() {
            Some(heads) => heads,
            None => return Checked::FetchFailed,
        };
        self.checking_heads = heads.clone();

        // A run killed before its commit leaves its work in the folder: save it before anything else. A
        // folder with no state yet has never been mapped and has nothing to save.
        if store::state_path(&self.config.output).exists() {
            self.publish("Save docs left by an interrupted run");
        }

        let state = match store::load(&self.config.output) {
            Ok(state) => state.unwrap_or_else(State::new),
            Err(e) => {
                let message = format!("{e:#}");
                error!(error = %message, "the map cannot be read");
                self.update(|s| {
                    s.last_result = "the map cannot be read".into();
                    s.last_error = Some(message);
                });
                return Checked::RunFailed;
            }
        };
        let covered = covered_heads(&state);
        let rescoped = rescoped_sources(&self.config, &state);
        let decision = next::next(&Facts {
            heads: &heads,
            covered: &covered,
            rescoped: &rescoped,
            unwritten_work: state.has_unwritten_work(),
            last_attempt: self.last_attempt.as_ref(),
            paused_in: self.paused_in.as_deref(),
            month,
            now_ms,
        });
        info!(?decision, "next step");

        let reason = match decision {
            Next::Skip => {
                // A recent failure keeps its message on the page until a run replaces it.
                if !self.last_attempt.as_ref().is_some_and(|a| a.failed) {
                    self.update(|s| {
                        s.last_result = "nothing new".into();
                        s.last_error = None;
                    });
                }
                return Checked::Skipped;
            }
            Next::Paused => return Checked::Paused,
            Next::Run(reason) => reason,
        };

        eprintln!("updating the docs: {reason:?}");
        let checked = self.run_scan(now_ms, month, heads);
        let message = match checked {
            Checked::Ran { .. } => commit_message(&self.config.output),
            _ => "Save docs from an unfinished run".to_string(),
        };
        self.publish(&message);

        checked
    }

    /// Every source's head after fetching. A source that cannot be fetched keeps the head its clone
    /// already has, so the others still update; `None` when a source has no head at all (a scan would
    /// fail on it) or none could be fetched.
    fn fetch(&mut self) -> Option<Vec<Head>> {
        let mut heads = Vec::new();
        let mut failures = Vec::new();
        let mut missing = 0;

        for source in &self.config.sources {
            let fetched = git::fetch_branch(&source.path, &source.branch, git::NETWORK_TIMEOUT)
                .with_context(|| format!("fetching {} ({})", source.name, source.branch));

            match fetched {
                Ok(commit) => heads.push(Head { source: source.name.clone(), commit }),
                Err(e) => {
                    warn!(source = %source.name, error = %format!("{e:#}"), "fetch failed; this source keeps its last head");
                    failures.push(format!("{e:#}"));

                    match git::resolve_commit(&source.path, &source.branch) {
                        Ok(commit) => heads.push(Head { source: source.name.clone(), commit }),
                        Err(_) => missing += 1,
                    }
                }
            }
        }

        let fetch_error = (!failures.is_empty()).then(|| failures.join("; "));
        let blocked = failures.len() == self.config.sources.len() || missing > 0;
        self.update(|s| {
            s.fetch_error = fetch_error;

            if blocked {
                s.last_result = "could not fetch the repos".into();
            } else if s.last_result == "could not fetch the repos" && failures.is_empty() {
                s.last_result = "fetching works again".into();
            }
        });

        (!blocked).then_some(heads)
    }

    fn run_scan(&mut self, now_ms: u64, month: &str, heads: Vec<Head>) -> Checked {
        let gate = CostGate::budget(self.budget, month);
        let progress = |line: &str| eprintln!("{line}");
        let result = scan::run(
            &self.config,
            &ScanOptions { llm: Some(self.llm), progress: &progress, gate: Some(&gate), part_chars: None, checker: self.checker },
        );

        match result {
            Ok(summary) => {
                info!(written = summary.written, failed = summary.failed, dollars = summary.dollars, "run finished");
                self.paused_in = None;
                self.last_attempt = Some(Attempt { at_ms: now_ms, heads, failed: false, progress: summary.written > 0 });
                self.update(|s| {
                    s.paused = None;
                    s.last_error = None;
                    s.last_result = format!(
                        "updated: {} docs written, {} failed, ${:.2} spent",
                        summary.written, summary.failed, summary.dollars
                    );
                });
                Checked::Ran { written: summary.written, failed: summary.failed }
            }
            Err(e) => match e.downcast_ref::<SpendRefused>() {
                Some(refused) => {
                    warn!(error = %refused, "paused: the next step does not fit in this month's budget");
                    let paused = Paused { needs: refused.estimate, left: refused.left, resumes: first_of_next_month(now_ms) };
                    self.paused_in = Some(month.to_string());
                    self.last_attempt = Some(Attempt { at_ms: now_ms, heads, failed: false, progress: false });
                    self.update(|s| {
                        s.last_result = "paused for the monthly budget".into();
                        s.last_error = None;
                        s.paused = Some(paused);
                    });
                    Checked::Paused
                }
                None => {
                    let message = format!("{e:#}");
                    error!(error = %message, "run failed; trying again later");
                    self.last_attempt = Some(Attempt { at_ms: now_ms, heads, failed: true, progress: false });
                    self.update(|s| {
                        s.last_result = "the last run failed".into();
                        s.last_error = Some(message);
                    });
                    Checked::RunFailed
                }
            },
        }
    }

    fn publish(&mut self, message: &str) {
        match publish::publish(&self.config.output, message, git::NETWORK_TIMEOUT) {
            Ok(Published { committed, unpushed, push_error }) => {
                info!(committed, unpushed, push_failed = push_error.is_some(), "published the map");
                self.update(|s| {
                    s.commit_error = None;
                    s.unpushed = unpushed;
                    s.push_error = push_error;
                });
            }
            Err(e) => {
                let message = format!("{e:#}");
                error!(error = %message, "committing the map failed");
                self.update(|s| s.commit_error = Some(message));
            }
        }
    }

    fn update(&self, change: impl FnOnce(&mut ServerStatus)) {
        let mut guard = self.status.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        change(&mut guard);
    }
}

fn covered_heads(state: &State) -> Vec<Head> {
    state
        .sources
        .iter()
        .filter_map(|s| s.last_commit.as_ref().map(|commit| Head { source: s.name.clone(), commit: commit.clone() }))
        .collect()
}

/// Sources the map covered with another `include` or `exclude` than the config now gives them. A
/// wider scope gets its new code mapped; a narrower one is refused by the scan, which says why.
fn rescoped_sources(config: &Config, state: &State) -> Vec<String> {
    config
        .sources
        .iter()
        .filter(|source| {
            state
                .sources
                .iter()
                .find(|s| s.name == source.name)
                .and_then(|s| s.scope.as_deref())
                .is_some_and(|recorded| recorded != config.scope_of(source))
        })
        .map(|source| source.name.clone())
        .collect()
}

/// "Update docs: api@1a2b3c4, ios@5d6e7f8", from the commits the map now covers.
fn commit_message(output: &Path) -> String {
    let covered = store::load(output).ok().flatten().map(|state| covered_heads(&state)).unwrap_or_default();
    let heads: Vec<String> = covered.iter().map(|h| format!("{}@{}", h.source, &h.commit[..h.commit.len().min(7)])).collect();

    match heads.is_empty() {
        true => "Update docs".into(),
        false => format!("Update docs: {}", heads.join(", ")),
    }
}

/// `YYYY-MM` of a UTC moment.
pub fn month_of(now_ms: u64) -> String {
    civil_date(now_ms / DAY_MS)[..7].to_string()
}

/// The first day of the month after `now_ms`'s: 28 days after the 1st always lands in the same month,
/// so 32 days after it is always the next one.
fn first_of_next_month(now_ms: u64) -> String {
    let day_of_month: u64 = civil_date(now_ms / DAY_MS)[8..].parse().unwrap_or(1);
    let first = now_ms / DAY_MS - (day_of_month - 1);

    format!("{}-01", &civil_date(first + 32)[..7])
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-10T12:00:00Z
    const DEC_10: u64 = 1_796_904_000_000;

    #[test]
    fn months_come_from_utc_days() {
        assert_eq!(month_of(DEC_10), "2026-12");
        assert_eq!(first_of_next_month(DEC_10), "2027-01-01");
        assert_eq!(first_of_next_month(DEC_10 - 40 * DAY_MS), "2026-11-01");
        assert_eq!(first_of_next_month(DEC_10 - 9 * DAY_MS - 12 * 3_600_000), "2027-01-01", "the 1st at midnight");
        assert_eq!(first_of_next_month(DEC_10 - 10 * DAY_MS), "2026-12-01", "from the last day of a 30-day month");
        assert_eq!(first_of_next_month(DEC_10 - 9 * DAY_MS - 12 * 3_600_000 - 1), "2026-12-01", "one moment before December");
    }
}
