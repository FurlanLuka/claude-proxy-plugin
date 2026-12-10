//! Drawing a source's boundaries with the lead model: its candidates are decided in parts side by
//! side, each answer is checked, and one look afterwards joins what the parts drew apart.

use std::collections::BTreeSet;

use anyhow::Result;
use tracing::{info, warn};

use crate::agents::lead;
use crate::agents::llm::{Effort, Llm, LlmError, LlmRequest, Task, Usage};
use crate::agents::reconcile;
use crate::config::Config;
use crate::map::decisions::{self, CandidateInfo};
use crate::map::model::{Mapping, State, STEP_BOUNDARIES};
use crate::pipeline::cost;
use crate::pipeline::run::{set_phase, set_step, ScanOptions};

pub fn decide(
    state: &mut State,
    config: &Config,
    options: &ScanOptions,
    source: &str,
    branch: &str,
    open: &[CandidateInfo],
) -> Result<()> {
    let Some(llm) = options.llm else {
        apply_script(state, open)?;
        state.source_mut(source, branch).lead_pending = true;
        return Ok(());
    };

    let mut pending = false;
    let chunks = lead::chunk(open, options.part_chars.unwrap_or(lead::CHUNK_CHARS));
    let total = chunks.len();
    // Entries this source's parts have created so far, so a later part can join them.
    let mut created: BTreeSet<String> = BTreeSet::new();

    // Lead calls on a large repo run for minutes each, so the parts are decided side by side. Each sees
    // the entries that existed before its batch; two parts that name the same capability are joined
    // when their answers are applied, in order.
    for (b, batch) in chunks.chunks(config.workers).enumerate() {
        let first = b * config.workers + 1;
        let phase = match (total, batch.len()) {
            (1, _) => format!("drawing boundaries: {source}"),
            (_, 1) => format!("drawing boundaries: {source}, part {first} of {total}"),
            (_, n) => format!("drawing boundaries: {source}, parts {first} to {} of {total}", first + n - 1),
        };
        set_step(state, STEP_BOUNDARIES, Some(Mapping { source: source.to_string(), part: first, parts: total }));
        set_phase(&config.output, state, &phase)?;
        (options.progress)(&phase);

        let existing = lead::existing_entries(state);
        let answers: Vec<LeadAnswer> = {
            let (snapshot, existing): (&State, &[lead::ExistingEntry]) = (state, &existing);

            std::thread::scope(|scope| {
                let calls: Vec<_> = batch
                    .iter()
                    .map(|chunk| scope.spawn(move || ask_lead(snapshot, existing, llm, config, source, chunk)))
                    .collect();

                calls.into_iter().map(|call| call.join().expect("lead call panicked")).collect()
            })
        };

        for (chunk, answer) in batch.iter().zip(answers) {
            cost::record_usage(state, &config.models.lead, &Usage { input: answer.input, output: answer.output });

            match answer.decision.and_then(|decision| {
                decisions::settle(&decision, chunk, state, &created)
                    .map_err(|errors| anyhow::anyhow!("decision no longer fits the map: {}", errors.join("; ")))
            }) {
                Ok(plan) => {
                    info!(source, entries = plan.entries.len(), groups = chunk.len(), "boundary part applied");
                    created.extend(plan.entries.iter().filter(|e| !e.existing).map(|e| e.slug.clone()));
                    decisions::apply(state, &plan, chunk, false);
                }
                Err(e) if e.downcast_ref::<LlmError>().is_some_and(|e| matches!(e, LlmError::Auth(_))) => return Err(e),
                Err(e) => {
                    warn!(source, error = %e, "lead failed twice; using the script's draft for now");
                    (options.progress)(&format!("{source}: lead failed ({e}); kept the script's draft, the next scan retries"));
                    apply_script(state, chunk)?;
                    pending = true;
                }
            }
        }
    }

    if total > 1 && created.len() > 1 {
        reconcile(state, config, options, llm, source, &created)?;
    }

    state.source_mut(source, branch).lead_pending = pending;
    Ok(())
}

/// The parts could not see each other: one short call looks over the entries they created, joins what
/// two parts named differently and names what a part left with a placeholder. A failure changes nothing.
fn reconcile(
    state: &mut State,
    config: &Config,
    options: &ScanOptions,
    llm: &dyn Llm,
    source: &str,
    created: &BTreeSet<String>,
) -> Result<()> {
    let phase = format!("drawing boundaries: {source}, joining the parts");
    (options.progress)(&phase);
    set_phase(&config.output, state, &phase)?;

    let request = LlmRequest {
        task: Task::Reconcile,
        key: source.to_string(),
        model: config.models.lead.clone(),
        effort: Effort::Medium,
        system: reconcile::SYSTEM.into(),
        prompt: reconcile::prompt(state, created, &lead::product_names(state, source)),
        schema: reconcile::schema(),
        max_tokens: 8_000,
    };

    match llm.call(&request).map_err(anyhow::Error::from).and_then(|response| {
        cost::record_usage(state, &request.model, &response.usage);
        reconcile::parse(response.value).map_err(|e| anyhow::anyhow!(e))
    }) {
        Ok(decided) => {
            let skipped = decisions::reconcile(state, &decided, created);
            info!(source, merges = decided.merges.len(), renames = decided.renames.len(), skipped = ?skipped, "parts joined");
        }
        Err(e) => warn!(source, error = %e, "joining the parts failed; entries stay as the parts drew them"),
    }

    Ok(())
}

/// What the lead answered for one part, and what asking cost.
struct LeadAnswer {
    decision: Result<decisions::LeadDecision>,
    input: u64,
    output: u64,
}

/// What to do with a lead answer that parsed.
#[derive(Debug, PartialEq)]
enum LeadVerdict {
    Accept,
    /// Worth one more call. `sound` says this answer fits the map as it is and was only sent back to
    /// reconsider small entries, so it stands when the next one is worse.
    Retry { errors: Vec<String>, sound: bool },
}

/// The first answer must fit as it is, so the lead gets to redraw an entry that is too large, and to
/// fold very small entries into a neighbour or say, by answering the same again, that they stand
/// alone. A second answer that is only too large is kept, with room made for it.
fn judge_lead(attempt: usize, decision: &decisions::LeadDecision, chunk: &[CandidateInfo], state: &State) -> LeadVerdict {
    if attempt > 0 {
        return match decisions::fit(decision, chunk, state) {
            Ok(_) => LeadVerdict::Accept,
            Err(errors) => LeadVerdict::Retry { errors, sound: false },
        };
    }

    if let Err(errors) = decisions::validate(decision, chunk, state) {
        return LeadVerdict::Retry { errors, sound: false };
    }

    match decisions::very_small(decision, chunk) {
        small if small.is_empty() => LeadVerdict::Accept,
        small => LeadVerdict::Retry { errors: small, sound: true },
    }
}

fn ask_lead(
    state: &State,
    existing: &[lead::ExistingEntry],
    llm: &dyn Llm,
    config: &Config,
    source: &str,
    chunk: &[CandidateInfo],
) -> LeadAnswer {
    let original = lead::prompt(chunk, existing, &lead::product_names(state, source));
    let mut request = LlmRequest {
        task: Task::Lead,
        key: source.to_string(),
        model: config.models.lead.clone(),
        effort: Effort::High,
        system: lead::SYSTEM.into(),
        prompt: original.clone(),
        schema: lead::schema(),
        max_tokens: 32_000,
    };
    let (mut input, mut output) = (0, 0);
    let mut sound: Option<decisions::LeadDecision> = None;
    let mut last: anyhow::Error = anyhow::anyhow!("the lead was not asked");

    for attempt in 0..2 {
        let response = match llm.call(&request) {
            Ok(response) => response,
            // A key that does not work fails every part: the run stops, it does not fall back.
            Err(e @ LlmError::Auth(_)) => return LeadAnswer { decision: Err(e.into()), input, output },
            Err(e) => {
                last = e.into();
                break;
            }
        };
        input += response.usage.input;
        output += response.usage.output;

        let errors = match lead::parse(response.value) {
            Ok(decision) => match judge_lead(attempt, &decision, chunk, state) {
                LeadVerdict::Accept => return LeadAnswer { decision: Ok(decision), input, output },
                LeadVerdict::Retry { errors, sound: fits } => {
                    if fits {
                        sound = Some(decision);
                    }

                    errors
                }
            },
            Err(error) => vec![error],
        };

        warn!(source, attempt, errors = ?errors, "lead decision rejected");
        request.prompt = lead::retry_prompt(&original, &errors);
        last = anyhow::anyhow!("decision rejected: {}", errors.join("; "));
    }

    match sound {
        Some(first) => {
            warn!(source, error = %last, "no better second lead answer; keeping the first, which fit");
            LeadAnswer { decision: Ok(first), input, output }
        }
        None => LeadAnswer { decision: Err(last), input, output },
    }
}

fn apply_script(state: &mut State, candidates: &[CandidateInfo]) -> Result<()> {
    let decision = decisions::script_decision(candidates, state);
    let plan = decisions::fit(&decision, candidates, state)
        .map_err(|errors| anyhow::anyhow!("script decision invalid: {}", errors.join("; ")))?;

    decisions::apply(state, &plan, candidates, true);
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;
    use crate::agents::llm::Task;
    use crate::config::Models;
    use crate::graph::candidates::CandidateKind;
    use crate::testing::{Failure, ScriptedLlm};

    fn candidate(id: &str, lines: u32) -> CandidateInfo {
        CandidateInfo {
            id: id.into(),
            source: "api".into(),
            kind: CandidateKind::Feature,
            unit_ids: vec![format!("api:{id}.js#{id}~fn")],
            lines,
            files: vec![format!("{id}.js")],
            entry_points: vec![],
            routes: vec![],
            symbols: vec![],
            directory: None,
            part_of: None,
            evidence: vec![],
        }
    }

    /// Two ordinary features and one of ten lines, which the first answer is sent back over.
    fn chunk() -> Vec<CandidateInfo> {
        vec![candidate("orders", 400), candidate("billing", 400), candidate("badge", 10)]
    }

    fn one_entry_each() -> Value {
        let entry = |id: &str| json!({ "slug": id, "name": format!("{id} feature"), "kind": "feature", "existing": false, "candidates": [id] });

        json!({ "entries": [entry("orders"), entry("billing"), entry("badge")], "file_moves": [], "unassigned": [] })
    }

    fn places_nothing() -> Value {
        json!({ "entries": [], "file_moves": [], "unassigned": [] })
    }

    fn ask(llm: &ScriptedLlm) -> LeadAnswer {
        let config = Config {
            output: "map".into(),
            sources: vec![],
            exclude: vec![],
            entry_points: vec![],
            models: Models::default(),
            workers: 1,
            max_workers: 1,
            server: Default::default(),
        };

        ask_lead(&State::new(), &[], llm, &config, "api", &chunk())
    }

    fn scripted(answers: Vec<Failure>) -> ScriptedLlm {
        let llm = ScriptedLlm::new();
        llm.fail(Task::Lead, "api", answers);
        llm
    }

    #[test]
    fn a_first_answer_that_fits_is_sent_back_once_over_a_very_small_entry() {
        let first: decisions::LeadDecision = serde_json::from_value(one_entry_each()).unwrap();

        match judge_lead(0, &first, &chunk(), &State::new()) {
            LeadVerdict::Retry { errors, sound } => {
                assert!(sound);
                assert!(errors[0].contains("badge holds only 10 lines"), "{errors:?}");
            }
            other => panic!("expected a retry, got {other:?}"),
        }

        // Answering the same again says the small entry stands alone.
        assert_eq!(judge_lead(1, &first, &chunk(), &State::new()), LeadVerdict::Accept);
    }

    #[test]
    fn an_answer_that_leaves_groups_out_is_never_sound() {
        let empty: decisions::LeadDecision = serde_json::from_value(places_nothing()).unwrap();

        for attempt in 0..2 {
            assert!(matches!(judge_lead(attempt, &empty, &chunk(), &State::new()), LeadVerdict::Retry { sound: false, .. }));
        }
    }

    #[test]
    fn a_sound_first_answer_stands_when_the_second_is_worse_or_never_arrives() {
        for second in [Failure::Reply(places_nothing()), Failure::Error(LlmError::Transport("reset".into()))] {
            let llm = scripted(vec![Failure::Reply(one_entry_each()), second]);
            let answer = ask(&llm);

            assert_eq!(answer.decision.unwrap().entries.len(), 3);
            assert_eq!(llm.calls().len(), 2);
            assert!(llm.calls()[1].prompt.contains("badge holds only 10 lines"));
        }
    }

    #[test]
    fn two_answers_that_do_not_fit_fail_the_part() {
        let llm = scripted(vec![Failure::Reply(places_nothing()), Failure::Reply(places_nothing())]);

        assert!(ask(&llm).decision.unwrap_err().to_string().contains("is not assigned"));
    }

    #[test]
    fn a_rejected_key_fails_at_once_and_keeps_its_kind() {
        let llm = scripted(vec![Failure::Error(LlmError::Auth("bad key".into()))]);
        let error = ask(&llm).decision.unwrap_err();

        assert!(matches!(error.downcast_ref::<LlmError>(), Some(LlmError::Auth(_))));
        assert_eq!(llm.calls().len(), 1);
    }
}
