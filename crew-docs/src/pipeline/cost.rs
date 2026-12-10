//! Rough dollar estimates for the model calls a scan is about to make, and the gate that decides
//! whether to spend them. Estimates lean high: a surprise should be a smaller bill, not a bigger one.

use std::sync::Mutex;

use anyhow::{bail, Result};

use crate::agents::llm::Usage;
use crate::agents::{lead, writer};
use crate::config::Models;
use crate::map::model::State;
use crate::util::today;

/// Characters per token for code and JSON; on the low side, so token counts come out high.
const CHARS_PER_TOKEN: f64 = 3.5;
/// Characters per line of code, for sizing code we only know by line count.
const CHARS_PER_LINE: f64 = 40.0;
/// Lead output per candidate, thinking included.
const LEAD_OUTPUT_PER_CANDIDATE: f64 = 150.0;
/// Prompt text a writer call carries besides the code: instructions, used systems, neighbours.
const WRITER_OVERHEAD_TOKENS: f64 = 2_500.0;
const WRITER_OUTPUT_TOKENS: f64 = 1_800.0;
const OVERVIEW_INPUT_TOKENS: f64 = 8_000.0;
const OVERVIEW_OUTPUT_TOKENS: f64 = 2_000.0;
/// Area sorting reads every entry's name and plain sections and answers one line per entry.
const TAXONOMY_BASE_TOKENS: f64 = 4_000.0;
const TAXONOMY_INPUT_PER_ENTRY: f64 = 400.0;
const TAXONOMY_OUTPUT_PER_ENTRY: f64 = 80.0;
const AREA_INPUT_TOKENS: f64 = 6_000.0;
const AREA_OUTPUT_TOKENS: f64 = 1_500.0;
/// Grouping one area into features reads a line per entry and answers a name per feature with its
/// entries: about six cents an area on the lead model.
const GROUPING_INPUT_TOKENS: f64 = 6_000.0;
const GROUPING_OUTPUT_TOKENS: f64 = 1_800.0;
/// A rejected grouping is asked for once more, and the estimate assumes every one is.
const GROUPING_CALLS_PER_AREA: f64 = 2.0;
/// A feature page reads its parts' plain sections: about a cent on the writer model.
const FEATURE_INPUT_TOKENS: f64 = 2_500.0;
const FEATURE_OUTPUT_TOKENS: f64 = 600.0;
/// The join step after a source's boundary parts: one call reading every entry the parts created.
const RECONCILE_INPUT_TOKENS: f64 = 20_000.0;
const RECONCILE_OUTPUT_TOKENS: f64 = 4_000.0;
/// One question to the small model per entry whose code vanished: the old and the new code.
const RENAME_INPUT_TOKENS: f64 = 6_000.0;
const RENAME_OUTPUT_TOKENS: f64 = 500.0;
/// A retry resends the prompt with the errors; about one call in ten needs one.
const RETRY_FACTOR: f64 = 1.1;
/// A later estimate this far over what was approved still counts as approved.
const APPROVAL_SLACK: f64 = 1.25;

/// Prompts past this many tokens put a small-model call on its long-prompt price.
const LONG_PROMPT_TOKENS: f64 = 100_000.0;

/// List prices in dollars per million tokens, input then output, for a call with `input_tokens` of
/// prompt. Unknown models are priced like the dearest one.
pub fn price(model: &str, input_tokens: f64) -> (f64, f64) {
    let model = model.to_ascii_lowercase();

    if model.contains("haiku") {
        match input_tokens > LONG_PROMPT_TOKENS {
            true => (0.50, 2.50),
            false => (0.10, 0.50),
        }
    } else if model.contains("sonnet") {
        (2.0, 10.0)
    } else {
        (4.0, 20.0)
    }
}

fn dollars(model: &str, input_tokens: f64, output_tokens: f64) -> f64 {
    let (input, output) = price(model, input_tokens);
    (input_tokens * input + output_tokens * output) / 1_000_000.0
}

/// Lead calls for `candidates` groups whose prompts add up to `prompt_chars`, and the join step after.
pub fn lead_cost(models: &Models, prompt_chars: usize, candidates: usize) -> f64 {
    let chunks = prompt_chars.div_ceil(lead::CHUNK_CHARS).max(1) as f64;
    let input = prompt_chars as f64 / CHARS_PER_TOKEN + chunks * lead::SYSTEM.len() as f64;
    let output = candidates as f64 * LEAD_OUTPUT_PER_CANDIDATE;
    // The join step runs when the groups need more than one part. Parts are cut from the groups' own
    // size, not this prompt's, so anything past half a part counts as possibly two.
    let reconcile = match prompt_chars * 2 > lead::CHUNK_CHARS {
        true => dollars(&models.lead, RECONCILE_INPUT_TOKENS, RECONCILE_OUTPUT_TOKENS),
        false => 0.0,
    };

    (dollars(&models.lead, input, output) + reconcile) * RETRY_FACTOR
}

/// Asking the small model about `cases` entries whose code vanished.
pub fn rename_cost(models: &Models, cases: usize) -> f64 {
    cases as f64 * dollars(&models.small, RENAME_INPUT_TOKENS, RENAME_OUTPUT_TOKENS)
}

/// One writer call per entry, each sized by its lines of code (capped like the real prompt).
pub fn writer_cost(models: &Models, lines_per_entry: impl IntoIterator<Item = u64>) -> f64 {
    let cap = writer::CODE_BUDGET as f64;
    let total: f64 = lines_per_entry
        .into_iter()
        .map(|lines| {
            let code_chars = (lines as f64 * CHARS_PER_LINE).min(cap);
            dollars(&models.writer, code_chars / CHARS_PER_TOKEN + WRITER_OVERHEAD_TOKENS, WRITER_OUTPUT_TOKENS)
        })
        .sum();

    total * RETRY_FACTOR
}

pub fn overview_cost(models: &Models) -> f64 {
    dollars(&models.overview, OVERVIEW_INPUT_TOKENS, OVERVIEW_OUTPUT_TOKENS)
}

/// What a call with this usage cost.
pub fn call_cost(model: &str, input_tokens: u64, output_tokens: u64) -> f64 {
    dollars(model, input_tokens as f64, output_tokens as f64)
}

/// Records one call's tokens and price under today, where the budget counts them.
pub fn record_usage(state: &mut State, model: &str, usage: &Usage) {
    state.add_calls(&today(), usage.input, usage.output, call_cost(model, usage.input, usage.output), 1);
}

/// What still has to be written after the docs. `sort_entries` when the `entries` need sorting into
/// areas again; `group_areas` areas to group into features; `feature_pages` and `areas` pages to
/// write; the overview always.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tail {
    pub sort_entries: bool,
    pub entries: usize,
    pub group_areas: usize,
    pub feature_pages: usize,
    pub areas: usize,
}

pub fn tail_cost(models: &Models, tail: &Tail) -> f64 {
    let entries = tail.entries as f64;
    let taxonomy = match tail.sort_entries {
        true => dollars(&models.lead, TAXONOMY_BASE_TOKENS + entries * TAXONOMY_INPUT_PER_ENTRY, entries * TAXONOMY_OUTPUT_PER_ENTRY),
        false => 0.0,
    };
    let grouping = tail.group_areas as f64 * GROUPING_CALLS_PER_AREA * dollars(&models.lead, GROUPING_INPUT_TOKENS, GROUPING_OUTPUT_TOKENS);
    let pages = tail.feature_pages as f64 * dollars(&models.writer, FEATURE_INPUT_TOKENS, FEATURE_OUTPUT_TOKENS)
        + tail.areas as f64 * dollars(&models.writer, AREA_INPUT_TOKENS, AREA_OUTPUT_TOKENS);

    (taxonomy + pages) * RETRY_FACTOR + grouping + overview_cost(models)
}

/// A run would spend more than the month has left. Serve tells this apart from a failure: the map is
/// fine, the run waits for next month or a higher limit.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{what}: about ${estimate:.2} in model calls, ${left:.2} left of this month's ${limit:.2} budget")]
pub struct SpendRefused {
    pub what: String,
    pub estimate: f64,
    pub left: f64,
    pub limit: f64,
}

enum Mode<'a> {
    /// A person at a terminal approves the run's total as it grows.
    Ask { ask: &'a (dyn Fn(&str) -> bool + Sync), free_below: f64, run: Mutex<Approved> },
    /// Nobody to ask: every step must fit in what the month has left, counting what this run already
    /// spent. No slack and no free amount, so several small steps cannot add up past the limit.
    /// `month` is the month the run started in; a run still going when the clock reaches a later
    /// month is held to that month's spend, where its calls are then recorded.
    Budget { limit: f64, month: String },
}

/// What one run has been allowed so far in ask mode.
#[derive(Default)]
struct Approved {
    /// The run total the person last said yes to.
    agreed: f64,
    /// Estimates of the steps let through, each for work no other step priced.
    planned: f64,
    /// What the map had cost when the run's first check came.
    spent_before: Option<f64>,
}

/// How a step's estimate relates to what the run already priced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Work no earlier step priced: its estimate adds to the run's total.
    New,
    /// Work an earlier step may already have priced (the docs of boundaries just approved): what the
    /// run has spent plus this estimate is the total.
    Remaining,
}

/// Decides before each paid step whether to spend its estimate.
pub struct CostGate<'a> {
    mode: Mode<'a>,
}

impl<'a> CostGate<'a> {
    pub fn new(free_below: f64, ask: &'a (dyn Fn(&str) -> bool + Sync)) -> Self {
        Self { mode: Mode::Ask { ask, free_below, run: Mutex::new(Approved::default()) } }
    }

    /// `limit` dollars a month, starting in `month` (`YYYY-MM`, UTC), against the spend recorded in
    /// the state.
    pub fn budget(limit: f64, month: &str) -> Self {
        Self { mode: Mode::Budget { limit, month: month.into() } }
    }

    /// `Ok` to go ahead with spending about `estimate` on `what`; an error when the answer is no. In
    /// budget mode the error is a [`SpendRefused`].
    ///
    /// In ask mode a yes covers a run total, not a step: a later step passes without a question only
    /// while the total stays within [`APPROVAL_SLACK`] of what was agreed, so approving one source
    /// never approves the next.
    pub fn check(&self, what: &str, step: Step, estimate: f64, state: &State) -> Result<()> {
        match &self.mode {
            Mode::Ask { ask, free_below, run } => {
                let mut run = run.lock().expect("cost gate lock");
                let spent_before = *run.spent_before.get_or_insert_with(|| total_spend(state));
                let total = match step {
                    Step::New => run.planned + estimate,
                    Step::Remaining => (total_spend(state) - spent_before).max(0.0) + estimate,
                };

                if total >= *free_below && total > run.agreed * APPROVAL_SLACK {
                    let so_far = match total - estimate {
                        earlier if earlier >= 0.01 => format!(" (about ${total:.2} for this run in all)"),
                        _ => String::new(),
                    };
                    let question = format!("{what}: about ${estimate:.2} in model calls{so_far}");

                    if !ask(&question) {
                        bail!("stopped before spending anything more ({question})");
                    }

                    run.agreed = total;
                }

                run.planned = run.planned.max(total);
                Ok(())
            }
            Mode::Budget { limit, month } => {
                let left = (limit - state.month_spend(later_month(month, &today()))).max(0.0);

                if estimate <= left {
                    return Ok(());
                }

                Err(SpendRefused { what: what.into(), estimate, left, limit: *limit }.into())
            }
        }
    }
}

/// The run's month, or the month of `day` once the clock has moved past it.
fn later_month<'m>(month: &'m str, day: &'m str) -> &'m str {
    match day.get(..7) {
        Some(now) if now > month => now,
        _ => month,
    }
}

fn total_spend(state: &State) -> f64 {
    state.tokens.values().map(|day| day.dollars).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn prices_follow_the_model_family() {
        assert_eq!(price("claude-haiku-5-5", 1_000.0), (0.10, 0.50));
        assert_eq!(price("claude-haiku-5-5", 150_000.0), (0.50, 2.50));
        assert_eq!(price("claude-sonnet-5-5", 150_000.0), (2.0, 10.0));
        assert_eq!(price("claude-opus-5-5", 1_000.0), (4.0, 20.0));
        assert_eq!(price("some-new-model", 1_000.0), (4.0, 20.0));
        assert!(call_cost("claude-opus-5-5", 1_000, 1_000) > call_cost("claude-haiku-5-5", 1_000, 1_000));
    }

    #[test]
    fn writer_cost_caps_huge_entries() {
        let models = Models::default();
        let capped = writer_cost(&models, [10_000_000]);
        let at_cap = writer_cost(&models, [(writer::CODE_BUDGET as f64 / CHARS_PER_LINE) as u64]);

        assert!((capped - at_cap).abs() < 1e-9);
        assert!(writer_cost(&models, [100, 100]) > writer_cost(&models, [100]));
    }

    #[test]
    fn a_large_repo_lands_in_a_plausible_range() {
        // A large backend's shape: ~2,100 groups, ~500k lines, a few hundred entries.
        let models = Models::default();
        let lead = lead_cost(&models, 1_000_000, 2_100);
        let writers = writer_cost(&models, std::iter::repeat_n(1_200, 400));

        assert!((3.0..15.0).contains(&lead), "lead {lead}");
        assert!((10.0..60.0).contains(&writers), "writers {writers}");
    }

    fn counting_yes(asked: &AtomicUsize) -> impl Fn(&str) -> bool + Sync + '_ {
        move |_: &str| {
            asked.fetch_add(1, Ordering::SeqCst);
            true
        }
    }

    #[test]
    fn gate_asks_once_for_boundaries_and_the_docs_they_priced() {
        let asked = AtomicUsize::new(0);
        let yes = counting_yes(&asked);
        let gate = CostGate::new(1.0, &yes);
        let mut state = State::new();

        gate.check("cheap", Step::New, 0.5, &state).unwrap();
        assert_eq!(asked.load(Ordering::SeqCst), 0);

        gate.check("backfill", Step::New, 20.0, &state).unwrap();
        state.add_calls("2026-12-10", 0, 0, 2.0, 1);
        gate.check("writing docs", Step::Remaining, 22.0, &state).unwrap();
        assert_eq!(asked.load(Ordering::SeqCst), 1);

        gate.check("writing docs", Step::Remaining, 40.0, &state).unwrap();
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_yes_to_one_source_does_not_approve_the_next() {
        let asked = AtomicUsize::new(0);
        let yes = counting_yes(&asked);
        let gate = CostGate::new(1.0, &yes);
        let state = State::new();

        for source in ["one", "two", "three", "four"] {
            gate.check(source, Step::New, 5.0, &state).unwrap();
        }

        assert_eq!(asked.load(Ordering::SeqCst), 4);

        // The docs of all four were priced with their boundaries.
        gate.check("writing docs", Step::Remaining, 18.0, &state).unwrap();
        assert_eq!(asked.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn small_steps_are_free_only_while_the_run_stays_small() {
        let asked = AtomicUsize::new(0);
        let yes = counting_yes(&asked);
        let gate = CostGate::new(1.0, &yes);
        let state = State::new();

        gate.check("one", Step::New, 0.6, &state).unwrap();
        assert_eq!(asked.load(Ordering::SeqCst), 0);

        gate.check("two", Step::New, 0.6, &state).unwrap();
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_question_names_the_run_total_once_there_is_one() {
        let questions = Mutex::new(Vec::new());
        let yes = |question: &str| {
            questions.lock().unwrap().push(question.to_string());
            true
        };
        let gate = CostGate::new(1.0, &yes);

        gate.check("one", Step::New, 5.0, &State::new()).unwrap();
        gate.check("two", Step::New, 5.0, &State::new()).unwrap();
        let questions = questions.lock().unwrap();

        assert_eq!(questions[0], "one: about $5.00 in model calls");
        assert_eq!(questions[1], "two: about $5.00 in model calls (about $10.00 for this run in all)");
    }

    #[test]
    fn gate_refusal_is_an_error_that_names_the_amount() {
        let no = |_: &str| false;
        let gate = CostGate::new(1.0, &no);

        let error = gate.check("backend", Step::New, 31.4, &State::new()).unwrap_err().to_string();

        assert!(error.contains("$31.40"), "{error}");
    }

    fn spent(month_day: &str, dollars: f64) -> State {
        let mut state = State::new();
        state.add_calls(month_day, 1_000, 1_000, dollars, 1);
        state
    }

    #[test]
    fn budget_lets_through_what_fits_in_the_month() {
        let gate = CostGate::budget(10.0, "2026-12");
        let state = spent("2026-12-03", 6.0);

        gate.check("writing docs", Step::New, 4.0, &state).unwrap();
        assert!(gate.check("writing docs", Step::New, 4.01, &state).is_err());
    }

    #[test]
    fn a_run_that_crosses_into_a_new_month_is_held_to_the_new_month() {
        assert_eq!(later_month("2026-11", "2026-12-01"), "2026-12");
        assert_eq!(later_month("2026-12", "2027-01-01"), "2027-01");
        assert_eq!(later_month("2026-12", "2026-12-31"), "2026-12");
        assert_eq!(later_month("2027-01", "2026-12-31"), "2027-01", "a month given ahead of the clock stands");
    }

    #[test]
    fn budget_counts_only_its_own_month() {
        let gate = CostGate::budget(10.0, "2027-01");
        let state = spent("2026-12-31", 50.0);

        gate.check("writing docs", Step::New, 9.0, &state).unwrap();
    }

    #[test]
    fn budget_refusal_says_what_is_needed_and_what_is_left() {
        let gate = CostGate::budget(20.0, "2026-12");
        let error = gate.check("backend", Step::New, 45.0, &spent("2026-12-01", 5.0)).unwrap_err();
        let refused = error.downcast_ref::<SpendRefused>().expect("a budget refusal");

        assert_eq!(refused.estimate, 45.0);
        assert_eq!(refused.left, 15.0);
    }

    #[test]
    fn budget_has_no_slack_and_no_free_amount() {
        // Ask mode would wave a second similar estimate through and never stop one under $1.
        let gate = CostGate::budget(1.0, "2026-12");
        let mut state = State::new();

        gate.check("source one", Step::New, 0.9, &state).unwrap();
        state.add_calls("2026-12-10", 0, 0, 0.9, 1);

        assert!(gate.check("source two", Step::New, 0.9, &state).is_err());
        assert!(gate.check("tiny", Step::New, 0.2, &state).is_err());
    }

    #[test]
    fn budget_stops_several_sources_at_the_limit() {
        let gate = CostGate::budget(25.0, "2026-12");
        let mut state = State::new();
        let mut approved = 0;

        for _ in 0..4 {
            if gate.check("a source", Step::New, 10.0, &state).is_ok() {
                approved += 1;
                state.add_calls("2026-12-10", 0, 0, 10.0, 1);
            }
        }

        assert_eq!(approved, 2);
        assert!(state.month_spend("2026-12") <= 25.0);
    }

    #[test]
    fn tail_cost_prices_only_what_is_left() {
        let models = Models::default();
        let tail = |sort_entries, entries, areas| tail_cost(&models, &Tail { sort_entries, entries, areas, ..Tail::default() });

        assert!(tail(true, 100, 5) > tail(true, 10, 5));
        assert_eq!(tail(false, 100, 5), tail(false, 10, 5), "entries cost nothing when they need no sorting");
        assert!(tail(false, 10, 6) > tail(false, 10, 5));
        assert_eq!(tail(false, 500, 0), overview_cost(&models));
    }

    #[test]
    fn tail_cost_prices_grouping_with_its_retry_and_every_feature_page() {
        let models = Models::default();
        let nothing = tail_cost(&models, &Tail::default());
        let grouping = |group_areas| tail_cost(&models, &Tail { group_areas, ..Tail::default() }) - nothing;
        let pages = |feature_pages| tail_cost(&models, &Tail { feature_pages, ..Tail::default() }) - nothing;
        let one_call = dollars(&models.lead, GROUPING_INPUT_TOKENS, GROUPING_OUTPUT_TOKENS);

        assert_eq!(nothing, overview_cost(&models));
        assert!((grouping(1) - 2.0 * one_call).abs() < 1e-12, "both attempts are counted");
        assert!((grouping(3) - 3.0 * grouping(1)).abs() < 1e-12);
        assert!(pages(1) > 0.0 && (pages(10) - 10.0 * pages(1)).abs() < 1e-12);
        // A whole product's features and areas stay a few dollars, as measured.
        let upgrade = tail_cost(&models, &Tail { group_areas: 6, feature_pages: 80, areas: 6, ..Tail::default() });
        assert!((0.5..5.0).contains(&upgrade), "{upgrade}");
    }

    #[test]
    fn recorded_usage_is_priced_by_its_model() {
        let mut state = State::new();
        let usage = Usage { input: 1_000, output: 1_000 };

        record_usage(&mut state, "claude-opus-5-5", &usage);
        record_usage(&mut state, "claude-opus-5-5", &usage);
        let day = &state.tokens[&today()];

        assert_eq!((day.input, day.calls), (2_000, 2));
        assert!((day.dollars - 2.0 * call_cost("claude-opus-5-5", 1_000, 1_000)).abs() < 1e-12);
    }

    #[test]
    fn the_join_step_and_renames_are_priced() {
        let models = Models::default();

        let join = dollars(&models.lead, RECONCILE_INPUT_TOKENS, RECONCILE_OUTPUT_TOKENS) * RETRY_FACTOR;
        let small = lead::CHUNK_CHARS / 2;

        assert!(lead_cost(&models, small, 1) < join, "one small part has no join step");
        assert!(lead_cost(&models, small + 1, 1) - lead_cost(&models, small, 1) > join * 0.99);
        assert_eq!(rename_cost(&models, 0), 0.0);
        assert!(rename_cost(&models, 3) > rename_cost(&models, 1));
    }
}
