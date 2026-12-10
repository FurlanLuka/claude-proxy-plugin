//! The server: one check at a time, forever. A check fetches every source, saves anything an earlier
//! run left uncommitted, decides whether to run, runs a scan inside the month's budget, commits and
//! pushes the map, and records what happened for the page. A check never fails the process.

use std::path::Path;

use anyhow::{Context, Result};
use tracing::{error, info, warn};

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
use crate::util::{civil_date, now_ms};

/// Clones every source that has a url and no clone yet, then loads the config and checks it can be
/// served. Returns the config and the monthly budget.
pub fn prepare(cwd: &Path, explicit: Option<&Path>) -> Result<(Config, f64)> {
    for target in config::clone_targets(cwd, explicit)? {
        if target.path.exists() {
            continue;
        }

        eprintln!("cloning {} into {}", target.name, target.path.display());
        git::clone(&target.url, &target.path, git::NETWORK_TIMEOUT)
            .with_context(|| format!("cloning source {}", target.name))?;
    }

    let config = config::load(cwd, explicit)?;
    let budget = config::check_serve(&config)?;

    Ok((config, budget))
}

pub struct Server<'a> {
    config: Config,
    budget: f64,
    llm: &'a dyn Llm,
    status: SharedStatus,
    last_attempt: Option<Attempt>,
    paused_in: Option<String>,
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
            last_result: "starting".into(),
            ..ServerStatus::default()
        });

        Self { config, budget, llm, status, last_attempt: None, paused_in: None }
    }

    pub fn status(&self) -> SharedStatus {
        self.status.clone()
    }

    /// Checks every `check_every`, forever.
    pub fn run_forever(&mut self) -> ! {
        let every = self.config.server.check_every;

        loop {
            let checked = self.check(now_ms());
            info!(?checked, "check done");
            self.update(|s| s.next_check_ms = Some(now_ms() + every.as_millis() as u64));
            std::thread::sleep(every);
        }
    }

    /// One check at `now_ms` (UTC milliseconds), which also decides the budget's month.
    pub fn check(&mut self, now_ms: u64) -> Checked {
        let month = month_of(now_ms);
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
            Ok(heads) => heads,
            Err(e) => {
                let message = format!("{e:#}");
                warn!(error = %message, "fetch failed; trying again at the next check");
                self.update(|s| {
                    s.last_result = "could not fetch the repos".into();
                    s.last_error = Some(message);
                });
                return Checked::FetchFailed;
            }
        };

        // A run killed before its commit leaves its work in the folder: save it before anything else.
        self.publish("Save docs left by an interrupted run");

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
        let decision = next::next(&Facts {
            heads: &heads,
            covered: &covered,
            unwritten_work: state.has_unwritten_work(),
            last_attempt: self.last_attempt.as_ref(),
            paused_in: self.paused_in.as_deref(),
            month,
            now_ms,
        });
        info!(?decision, "next step");

        let reason = match decision {
            Next::Skip => {
                self.update(|s| {
                    s.last_result = "nothing new".into();
                    s.last_error = None;
                });
                return Checked::Skipped;
            }
            Next::Paused => return Checked::Paused,
            Next::Run(reason) => reason,
        };

        eprintln!("updating the docs: {reason:?}");
        let checked = self.run_scan(now_ms, month, heads);
        let message = commit_message(&self.config.output);
        self.publish(&message);

        checked
    }

    fn fetch(&self) -> Result<Vec<Head>> {
        let mut heads = Vec::new();

        for source in &self.config.sources {
            let commit = git::fetch_branch(&source.path, &source.branch, git::NETWORK_TIMEOUT)
                .with_context(|| format!("fetching {} ({})", source.name, source.branch))?;
            heads.push(Head { source: source.name.clone(), commit });
        }

        Ok(heads)
    }

    fn run_scan(&mut self, now_ms: u64, month: &str, heads: Vec<Head>) -> Checked {
        let gate = CostGate::budget(self.budget, month);
        let progress = |line: &str| eprintln!("{line}");
        let result = scan::run(
            &self.config,
            &ScanOptions { llm: Some(self.llm), progress: &progress, gate: Some(&gate), part_chars: None },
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
                    warn!(error = %refused, "paused for the month's budget");
                    let paused = Paused { needs: refused.estimate, left: refused.left, resumes: first_of_next_month(now_ms) };
                    self.paused_in = Some(month.to_string());
                    self.last_attempt = Some(Attempt { at_ms: now_ms, heads, failed: false, progress: false });
                    self.update(|s| {
                        s.last_result = "paused: the month's budget is used up".into();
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
        let result = publish::publish(&self.config.output, message, git::NETWORK_TIMEOUT);

        match result {
            Ok(Published { unpushed, push_error, .. }) => self.update(|s| {
                s.unpushed = unpushed;
                s.push_error = push_error;
            }),
            Err(e) => {
                let message = format!("{e:#}");
                error!(error = %message, "committing the map failed");
                self.update(|s| s.push_error = Some(format!("committing the map failed: {message}")));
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
    civil_date(now_ms / 86_400_000)[..7].to_string()
}

fn first_of_next_month(now_ms: u64) -> String {
    let month = month_of(now_ms);
    let year: u32 = month[..4].parse().unwrap_or(1970);
    let number: u32 = month[5..].parse().unwrap_or(1);

    match number {
        12 => format!("{}-01-01", year + 1),
        n => format!("{year}-{:02}-01", n + 1),
    }
}

/// Days in milliseconds, for tests that move the clock.
pub const DAY_MS: u64 = 86_400_000;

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
    }
}
