//! What one check of the server does next, decided from facts alone: the remote heads, what the map
//! covers, and how the last attempt went. No git, no files, no clock.

/// A run that changed nothing is not repeated sooner than this unless new code arrives: a doc the
/// model fails on every time must not be paid for every few minutes.
pub const RETRY_UNWRITTEN_MS: u64 = 24 * 60 * 60 * 1000;
/// A run that failed is tried again after this, even with the same heads.
pub const RETRY_FAILED_MS: u64 = 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub source: String,
    pub commit: String,
}

/// How the last run this process made went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    pub at_ms: u64,
    /// The heads it ran for.
    pub heads: Vec<Head>,
    pub failed: bool,
    /// It wrote at least one doc.
    pub progress: bool,
}

pub struct Facts<'a> {
    /// Each source's remote head right now.
    pub heads: &'a [Head],
    /// Each source's commit the map last covered, as the state records it.
    pub covered: &'a [Head],
    /// Sources whose `include` or `exclude` changed since the map covered them.
    pub rescoped: &'a [String],
    /// The map has docs, areas or an overview left to write.
    pub unwritten_work: bool,
    pub last_attempt: Option<&'a Attempt>,
    /// The month (`YYYY-MM`) a run was last refused for the budget, if it was.
    pub paused_in: Option<&'a str>,
    pub month: &'a str,
    pub now_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    Run(Reason),
    /// Nothing new, or new only in a way that waits for its retry time.
    Skip,
    /// The budget refused a run this month: no run, not even a parse, until the month turns.
    Paused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// These sources' heads differ from what the map covers (or the map has never covered them).
    NewCommits(Vec<String>),
    /// Same code, but these sources are now mapped with a different `include` or `exclude`.
    ScopeChanged(Vec<String>),
    /// A new month after a pause: finish what the budget held back.
    BudgetRenewed,
    /// No new code, but work left over that is due another try.
    UnwrittenWork,
}

pub fn next(facts: &Facts) -> Next {
    if facts.paused_in == Some(facts.month) {
        return Next::Paused;
    }

    let moved: Vec<String> = facts
        .heads
        .iter()
        .filter(|head| !facts.covered.contains(head))
        .map(|head| head.source.clone())
        .collect();
    let failed_on_these_heads = facts
        .last_attempt
        .is_some_and(|a| a.failed && a.heads == facts.heads && facts.now_ms < a.at_ms + RETRY_FAILED_MS);

    if failed_on_these_heads {
        return Next::Skip;
    }

    if !moved.is_empty() {
        return Next::Run(Reason::NewCommits(moved));
    }

    if !facts.rescoped.is_empty() {
        return Next::Run(Reason::ScopeChanged(facts.rescoped.to_vec()));
    }

    if !facts.unwritten_work {
        return Next::Skip;
    }

    if facts.paused_in.is_some() {
        return Next::Run(Reason::BudgetRenewed);
    }

    match facts.last_attempt {
        None => Next::Run(Reason::UnwrittenWork),
        Some(attempt) if attempt.progress || facts.now_ms >= attempt.at_ms + RETRY_UNWRITTEN_MS => {
            Next::Run(Reason::UnwrittenWork)
        }
        Some(_) => Next::Skip,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn head(source: &str, commit: &str) -> Head {
        Head { source: source.into(), commit: commit.into() }
    }

    fn attempt(heads: &[Head], failed: bool, progress: bool, ago_ms: u64) -> Attempt {
        Attempt { at_ms: NOW - ago_ms, heads: heads.to_vec(), failed, progress }
    }

    struct Case<'a> {
        heads: &'a [Head],
        covered: &'a [Head],
        unwritten_work: bool,
        last_attempt: Option<&'a Attempt>,
        paused_in: Option<&'a str>,
    }

    fn decide(case: Case) -> Next {
        next(&Facts {
            heads: case.heads,
            covered: case.covered,
            rescoped: &[],
            unwritten_work: case.unwritten_work,
            last_attempt: case.last_attempt,
            paused_in: case.paused_in,
            month: "2026-12",
            now_ms: NOW,
        })
    }

    #[test]
    fn a_moved_head_runs_for_that_source() {
        let heads = [head("api", "b"), head("ios", "x")];
        let covered = [head("api", "a"), head("ios", "x")];

        let next = decide(Case { heads: &heads, covered: &covered, unwritten_work: false, last_attempt: None, paused_in: None });

        assert_eq!(next, Next::Run(Reason::NewCommits(vec!["api".into()])));
    }

    #[test]
    fn a_changed_scope_runs_for_that_source_with_no_new_commit() {
        let heads = [head("api", "a"), head("ios", "x")];
        let rescoped = ["ios".to_string()];
        let facts = Facts { heads: &heads, covered: &heads, rescoped: &rescoped, unwritten_work: false, last_attempt: None, paused_in: None, month: "2026-12", now_ms: NOW };

        assert_eq!(next(&facts), Next::Run(Reason::ScopeChanged(vec!["ios".into()])));
    }

    #[test]
    fn a_changed_scope_waits_out_a_failure_and_a_budget_pause() {
        let heads = [head("api", "a")];
        let rescoped = ["api".to_string()];
        let failed = attempt(&heads, true, false, 5 * 60 * 1000);
        let after_failure = Facts { heads: &heads, covered: &heads, rescoped: &rescoped, unwritten_work: false, last_attempt: Some(&failed), paused_in: None, month: "2026-12", now_ms: NOW };
        let paused = Facts { last_attempt: None, paused_in: Some("2026-12"), ..after_failure };

        assert_eq!(next(&after_failure), Next::Skip);
        assert_eq!(next(&paused), Next::Paused);
    }

    #[test]
    fn no_map_yet_runs_for_every_source() {
        let heads = [head("api", "a"), head("ios", "x")];

        let next = decide(Case { heads: &heads, covered: &[], unwritten_work: false, last_attempt: None, paused_in: None });

        assert_eq!(next, Next::Run(Reason::NewCommits(vec!["api".into(), "ios".into()])));
    }

    #[test]
    fn same_heads_and_nothing_left_skips() {
        let heads = [head("api", "a")];

        assert_eq!(decide(Case { heads: &heads, covered: &heads, unwritten_work: false, last_attempt: None, paused_in: None }), Next::Skip);
    }

    #[test]
    fn unwritten_work_runs_once_after_a_restart() {
        let heads = [head("api", "a")];

        let next = decide(Case { heads: &heads, covered: &heads, unwritten_work: true, last_attempt: None, paused_in: None });

        assert_eq!(next, Next::Run(Reason::UnwrittenWork));
    }

    #[test]
    fn unwritten_work_runs_again_while_runs_make_progress() {
        let heads = [head("api", "a")];
        let last = attempt(&heads, false, true, 5 * 60 * 1000);

        let next = decide(Case { heads: &heads, covered: &heads, unwritten_work: true, last_attempt: Some(&last), paused_in: None });

        assert_eq!(next, Next::Run(Reason::UnwrittenWork));
    }

    #[test]
    fn only_failing_docs_wait_a_day_before_the_next_try() {
        let heads = [head("api", "a")];
        let recent = attempt(&heads, false, false, 5 * 60 * 1000);
        let a_day_ago = attempt(&heads, false, false, RETRY_UNWRITTEN_MS);

        assert_eq!(decide(Case { heads: &heads, covered: &heads, unwritten_work: true, last_attempt: Some(&recent), paused_in: None }), Next::Skip);
        assert_eq!(
            decide(Case { heads: &heads, covered: &heads, unwritten_work: true, last_attempt: Some(&a_day_ago), paused_in: None }),
            Next::Run(Reason::UnwrittenWork)
        );
    }

    #[test]
    fn a_failed_run_waits_before_trying_the_same_heads_again() {
        let heads = [head("api", "b")];
        let covered = [head("api", "a")];
        let recent = attempt(&heads, true, false, 5 * 60 * 1000);
        let an_hour_ago = attempt(&heads, true, false, RETRY_FAILED_MS);

        assert_eq!(decide(Case { heads: &heads, covered: &covered, unwritten_work: false, last_attempt: Some(&recent), paused_in: None }), Next::Skip);
        assert!(matches!(
            decide(Case { heads: &heads, covered: &covered, unwritten_work: false, last_attempt: Some(&an_hour_ago), paused_in: None }),
            Next::Run(_)
        ));
    }

    #[test]
    fn a_new_commit_after_a_failure_runs_at_once() {
        let failed_for = [head("api", "b")];
        let heads = [head("api", "c")];
        let covered = [head("api", "a")];
        let recent = attempt(&failed_for, true, false, 60 * 1000);

        let next = decide(Case { heads: &heads, covered: &covered, unwritten_work: false, last_attempt: Some(&recent), paused_in: None });

        assert_eq!(next, Next::Run(Reason::NewCommits(vec!["api".into()])));
    }

    #[test]
    fn paused_stays_paused_for_the_month_even_with_new_commits() {
        let heads = [head("api", "b")];
        let covered = [head("api", "a")];

        let next = decide(Case { heads: &heads, covered: &covered, unwritten_work: true, last_attempt: None, paused_in: Some("2026-12") });

        assert_eq!(next, Next::Paused);
    }

    #[test]
    fn a_new_month_finishes_what_the_budget_held_back() {
        let heads = [head("api", "a")];
        // The refused run made no progress a minute ago; the month turning is what counts.
        let last = attempt(&heads, false, false, 60 * 1000);

        let next = decide(Case { heads: &heads, covered: &heads, unwritten_work: true, last_attempt: Some(&last), paused_in: Some("2026-11") });

        assert_eq!(next, Next::Run(Reason::BudgetRenewed));
    }
}
