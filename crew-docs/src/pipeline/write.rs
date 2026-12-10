use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Result;
use tracing::{info, warn};

use crate::agents::llm::{Effort, Llm, LlmError, LlmRequest, LlmResponse, Task, Usage};
use crate::agents::features::{self, Grouping};
use crate::agents::{area, overview, taxonomy};
use crate::agents::writer::{self, UsedSystem, WriterInput, WriterOutput};
use crate::config::Config;
use crate::map::catchup::{writer_size, WriterSize};
use crate::map::model::{DocStatus, Entry, EntryKind, State, DOC_FORMAT, STEP_AREAS, STEP_AREA_PAGES, STEP_DOCS, STEP_OVERVIEW};
use crate::map::render::{clean_model_text, render_area, render_entry, render_feature, render_overview};
use crate::map::store;
use crate::pipeline::cost;
use crate::pipeline::run::{save, set_step, Progress, Snapshot};
use crate::pipeline::workers::{self, Owner};
use crate::util::{slugify, today};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub written: usize,
    pub failed: usize,
}

/// Renders every doc and the overview from the state. A doc whose content did not change is not
/// rewritten, so a catch-up only touches the files that actually moved.
pub fn render_all(output: &Path, state: &State) -> Result<()> {
    for entry in state.entries.values() {
        store::write_doc(output, entry.kind(), &entry.slug, &render_entry(state, entry))?;
    }

    for slug in state.areas.keys() {
        store::write_area(output, slug, &render_area(state, slug))?;
    }

    for id in state.features.keys() {
        store::write_feature(output, id, &render_feature(state, id))?;
    }

    store::write_overview(output, &render_overview(state))
}

/// Makes the areas and features match what entries carry and removes the pages of those that are
/// gone. Returns whether any went: the overview then lists something that no longer exists.
pub fn sync_pages(output: &Path, state: &mut State) -> Result<bool> {
    let areas = state.sync_areas();
    let features = state.sync_features();

    for id in &features {
        store::delete_feature(output, id)?;
    }

    for slug in &areas {
        store::delete_area(output, slug)?;
    }

    Ok(!areas.is_empty() || !features.is_empty())
}

pub struct WriteJob {
    slug: String,
    request: LlmRequest,
    allowed: HashSet<String>,
    known: HashSet<String>,
    fingerprints: Vec<(String, String)>,
}

pub struct WriteResult {
    outcome: Result<WriterOutput, String>,
    /// The credentials stopped working: stop the run instead of failing every remaining doc.
    auth_failed: bool,
    usage: Usage,
    calls: u64,
    /// The model the calls went to, for pricing them.
    model: String,
    fingerprints: Vec<(String, String)>,
}

/// Writes every entry whose code changed or whose doc is missing or failed, at most `workers` at a time.
pub fn write_docs(
    state: &mut State,
    config: &Config,
    snapshot: &Snapshot,
    llm: &dyn Llm,
    progress: Progress,
) -> Result<Outcome> {
    let pending: Vec<String> = state.entries.keys().filter(|slug| state.ready_to_write(slug)).cloned().collect();
    let output = config.output.as_path();

    if !pending.is_empty() {
        let systems = pending.iter().filter(|s| state.entries[*s].kind() == EntryKind::System).count();
        progress(&format!(
            "writing {} docs ({} systems, {} features), about {}–{} model calls",
            pending.len(),
            systems,
            pending.len() - systems,
            pending.len(),
            pending.len() * 2
        ));
    }

    let items = workers::order(
        pending,
        |slug| state.entries[slug].kind() == EntryKind::System,
        |slug| state.entries[slug].used_by.len(),
        |slug| state.entries[slug].uses.clone(),
    );
    state.run.phase = "writing docs".into();
    set_step(state, STEP_DOCS, None);
    // Saved now, so the sync page moves to writing before the first doc is back.
    save(output, state)?;

    let mut owner = WriteOwner {
        state,
        config,
        snapshot,
        output,
        progress,
        outcome: Outcome::default(),
        last_save: Instant::now() - Duration::from_secs(1),
        error: None,
        stopped: None,
        pace: workers::Pace::new(config.workers, config.max_workers),
        llm,
    };

    workers::run(items, config.workers, &mut owner, &|job: WriteJob| write_entry(llm, job));

    if let Some(error) = owner.error.take() {
        return Err(error);
    }

    if let Some(reason) = owner.stopped.take() {
        anyhow::bail!("stopped writing docs: {reason}. Docs not written yet stay queued for the next scan");
    }

    let outcome = owner.outcome;
    assign_areas(state, config, llm, progress)?;
    group_features(state, config, llm, progress)?;
    write_features(state, config, llm, progress)?;

    // The overview is written from the docs and the feature pages, not from the area pages, so it is
    // asked for while they are being written.
    let stale = state.overview_stale || state.overview.is_none() || !areas_to_write(state).is_empty();
    let request = (stale && !state.entries.is_empty()).then(|| overview_request(state, config));
    let answer = std::thread::scope(|scope| -> Result<_> {
        let call = request.as_ref().map(|request| scope.spawn(move || llm.call(request)));

        write_areas(state, config, llm, progress)?;

        if call.is_some() {
            set_step(state, STEP_OVERVIEW, None);
            state.run.phase = "writing overview".into();
            save(output, state)?;
        }

        Ok(call.map(|call| call.join().expect("overview call panicked")))
    })?;

    if let Some(answer) = answer {
        apply_overview(state, &config.models.overview, answer, progress);
    }

    Ok(outcome)
}

struct WriteOwner<'a> {
    state: &'a mut State,
    config: &'a Config,
    snapshot: &'a Snapshot,
    output: &'a Path,
    progress: Progress<'a>,
    outcome: Outcome,
    last_save: Instant,
    error: Option<anyhow::Error>,
    stopped: Option<String>,
    pace: workers::Pace,
    llm: &'a dyn Llm,
}

impl WriteOwner<'_> {
    fn persist(&mut self) {
        if let Err(e) = save(self.output, self.state) {
            warn!(error = %e, "saving state failed");
            self.error.get_or_insert(e);
        }

        self.last_save = Instant::now();
    }
}

impl Owner<WriteJob, WriteResult> for WriteOwner<'_> {
    fn prepare(&mut self, slug: &str) -> WriteJob {
        let job = prepare_job(self.state, self.config, self.snapshot, slug);
        (self.progress)(&format!("writing {}", self.state.entries[slug].name));
        job
    }

    fn limit(&self, _configured: usize) -> usize {
        self.pace.limit()
    }

    fn finish(&mut self, slug: &str, result: WriteResult) {
        if let Some(limit) = self.pace.finished(self.llm.throttled()) {
            info!(limit, "docs written side by side");
        }

        let dollars = cost::call_cost(&result.model, result.usage.input, result.usage.output);
        self.state.add_calls(&today(), result.usage.input, result.usage.output, dollars, result.calls);

        if result.auth_failed {
            self.stopped = result.outcome.err();
            self.persist();
            return;
        }

        let Some(entry) = self.state.entries.get_mut(slug) else { return };
        let name = entry.name.clone();

        match result.outcome {
            Ok(doc) => {
                entry.what_it_does = Some(clean_model_text(&doc.what_it_does));
                entry.walkthrough = Some(clean_model_text(&doc.walkthrough)).filter(|w| !w.is_empty());
                entry.format = DOC_FORMAT;
                entry.how_it_works = Some(clean_model_text(&doc.how_it_works));
                entry.doc = DocStatus::Written;
                entry.error = None;
                entry.written_at = self
                    .state
                    .sources
                    .iter()
                    .filter(|s| entry.sources.contains(&s.name))
                    .filter_map(|s| s.last_commit.as_ref().map(|c| format!("{}@{}", s.name, &c[..c.len().min(12)])))
                    .collect();

                for (id, fingerprint) in &result.fingerprints {
                    if let Some(unit) = self.state.units.get_mut(id) {
                        unit.written_fingerprint = Some(fingerprint.clone());
                    }
                }

                self.outcome.written += 1;
                self.state.overview_stale = true;
                (self.progress)(&format!("✓ {name}"));
            }
            Err(error) => {
                entry.doc = DocStatus::Failed;
                entry.error = Some(error.clone());
                self.outcome.failed += 1;
                (self.progress)(&format!("✗ {name}: {error}"));
            }
        }

        self.state.refresh_unit_states();

        if let Some(entry) = self.state.entries.get(slug) {
            if let Err(e) = store::write_doc(self.output, entry.kind(), slug, &render_entry(self.state, entry)) {
                self.error.get_or_insert(e);
            }
        }

        self.persist();
    }

    fn crashed(&mut self, slug: &str, message: String) {
        warn!(entry = slug, %message, "writer crashed");

        if let Some(entry) = self.state.entries.get_mut(slug) {
            entry.doc = DocStatus::Failed;
            entry.error = Some(format!("internal error: {message}"));
        }

        self.outcome.failed += 1;
        self.state.refresh_unit_states();
        self.persist();
    }

    fn should_stop(&self) -> bool {
        self.stopped.is_some() || self.error.is_some()
    }

    fn progress(&mut self, active: &[String], queued: &[String], done: usize, total: usize) {
        let run = &mut self.state.run;
        let active_changed = run.active != active;
        run.active = active.to_vec();
        run.queue = queued.to_vec();
        run.done = done as u32;
        run.total = total as u32;

        // The view must see who is writing now; only plain counter updates wait for the throttle.
        if active_changed || self.last_save.elapsed() >= Duration::from_millis(300) {
            self.persist();
        }
    }
}

fn prepare_job(state: &State, config: &Config, snapshot: &Snapshot, slug: &str) -> WriteJob {
    let entry = &state.entries[slug];
    let own: Vec<_> = state.units_of(slug).collect();
    let own_ids: HashSet<String> = own.iter().map(|u| u.id.clone()).collect();
    let blocks = writer::code_blocks(&snapshot.corpus, &own_ids);
    let (code, trimmed_note) = writer::assemble_code(&blocks, writer::CODE_BUDGET);
    let mut allowed: HashSet<String> = own.iter().flat_map(|u| [u.qualified.clone(), u.name.clone()]).collect();
    let mut systems = Vec::new();
    let mut neighbours = BTreeSet::new();

    for used in &entry.uses {
        let Some(other) = state.entries.get(used) else { continue };

        allowed.extend(state.units_of(used).flat_map(|u| [u.qualified.clone(), u.name.clone()]));

        if other.kind() != EntryKind::System {
            neighbours.insert(other.name.clone());
            continue;
        }

        systems.push(UsedSystem {
            name: other.name.clone(),
            what_it_does: other.what_it_does.clone(),
            symbols: called_symbols(state, snapshot, &own_ids, used),
        });
    }

    for user in &entry.used_by {
        if let Some(other) = state.entries.get(user) {
            neighbours.insert(other.name.clone());
        }
    }

    let size = writer_size(state, slug);
    let changed: Vec<String> = own
        .iter()
        .filter(|u| u.written_fingerprint.as_deref() != Some(u.fingerprint.as_str()))
        .map(|u| u.qualified.clone())
        .collect();
    let previous = match (size, &entry.what_it_does, &entry.how_it_works) {
        (WriterSize::Small, Some(what), Some(how)) => Some((what.clone(), how.clone())),
        _ => None,
    };
    let known: HashSet<String> = state.units.values().flat_map(|u| [u.qualified.clone(), u.name.clone()]).collect();
    allowed.extend(writer::external_names(&code, &known));
    let input = WriterInput {
        name: entry.name.clone(),
        kind: match entry.kind() {
            EntryKind::Feature => "feature".into(),
            EntryKind::System => "system".into(),
        },
        code,
        trimmed_note,
        entry_points: entry.entry_points.clone(),
        systems,
        neighbours: neighbours.into_iter().collect(),
        previous,
        previous_walkthrough: entry.walkthrough.clone().unwrap_or_default(),
        changed,
    };
    let (task, model, effort, max_tokens) = match size {
        WriterSize::Small => (Task::SmallWriter, config.models.small.clone(), Effort::Low, 6000),
        WriterSize::Full => (Task::Writer, config.models.writer.clone(), Effort::Medium, 24_000),
    };

    WriteJob {
        slug: slug.to_string(),
        request: LlmRequest {
            task,
            key: slug.to_string(),
            model,
            effort,
            system: writer::SYSTEM.into(),
            prompt: writer::prompt(&input),
            schema: writer::schema(),
            max_tokens,
        },
        allowed,
        known,
        fingerprints: own.iter().map(|u| (u.id.clone(), u.fingerprint.clone())).collect(),
    }
}

/// The functions of a system this entry actually calls, so the writer can name them.
fn called_symbols(state: &State, snapshot: &Snapshot, own_ids: &HashSet<String>, system: &str) -> Vec<String> {
    let corpus = &snapshot.corpus;
    let mut symbols = BTreeSet::new();

    for id in own_ids {
        let Some(&u) = corpus.by_id.get(id) else { continue };

        for &v in &snapshot.graph.out[u] {
            let target = corpus.unit(v);

            if state.units.get(&target.id).and_then(|r| r.entry.as_deref()) == Some(system) {
                symbols.insert(target.qualified.clone());
            }
        }
    }

    symbols.into_iter().collect()
}

/// Runs on a worker thread: one call, a check, and one retry that is told what was wrong.
/// What to do with a writer's answer that parsed.
#[derive(Debug, PartialEq)]
enum DocVerdict {
    Accept(WriterOutput),
    /// Worth one more call. `fallback` is this answer made safe to keep, for when the next is worse.
    Retry { problems: Vec<String>, fallback: WriterOutput },
}

/// Naming real code that another entry owns is harmless: the name becomes plain text and the doc
/// stands. A name that exists nowhere, or a walkthrough that runs long, is worth one request to fix.
/// A second answer is kept whatever it holds: a doc with a flaw beats no doc.
fn judge_doc(attempt: usize, doc: WriterOutput, allowed: &HashSet<String>, known: &HashSet<String>) -> DocVerdict {
    let names = writer::name_problems(&doc, allowed, known);
    let invented: Vec<String> = names
        .iter()
        .filter(|(name, _)| !writer::is_known_name(name, known))
        .map(|(_, problem)| problem.clone())
        .collect();
    let problems: Vec<String> = writer::too_long(&doc).into_iter().chain(invented).collect();
    let kept = writer::unmark_names(doc, &names);

    match attempt == 0 && !problems.is_empty() {
        true => DocVerdict::Retry { problems, fallback: kept },
        false => DocVerdict::Accept(kept),
    }
}

fn write_entry(llm: &dyn Llm, job: WriteJob) -> WriteResult {
    let mut usage = Usage::default();
    let mut calls = 0;
    let mut request = job.request.clone();
    let mut last_error = String::new();
    let mut fallback: Option<WriterOutput> = None;
    let done = |outcome, auth_failed, usage, calls| WriteResult { outcome, auth_failed, usage, calls, model: job.request.model.clone(), fingerprints: job.fingerprints.clone() };

    for attempt in 0..2 {
        calls += 1;

        let problems = match llm.call(&request) {
            Ok(response) => {
                usage.input += response.usage.input;
                usage.output += response.usage.output;

                match writer::parse(response.value).map(|doc| judge_doc(attempt, doc, &job.allowed, &job.known)) {
                    Ok(DocVerdict::Accept(doc)) => {
                        info!(entry = %job.slug, attempt, "doc written");
                        return done(Ok(doc), false, usage, calls);
                    }
                    Ok(DocVerdict::Retry { problems, fallback: kept }) => {
                        fallback = Some(kept);
                        problems
                    }
                    Err(problem) => vec![problem],
                }
            }
            // Cut off is not a fault of the answer: ask the same thing again with more room. Telling
            // the writer to be shorter makes it drop sections.
            Err(LlmError::Truncated) => {
                request.max_tokens = request.max_tokens.saturating_mul(2);
                last_error = LlmError::Truncated.to_string();
                warn!(entry = %job.slug, attempt, "doc cut off at the token limit; asking again with more room");
                continue;
            }
            Err(e @ (LlmError::Refused(_) | LlmError::InvalidOutput(_))) => vec![e.to_string()],
            Err(e @ LlmError::Auth(_)) => {
                warn!(entry = %job.slug, error = %e, "writer call failed");
                return done(Err(e.to_string()), true, usage, calls);
            }
            // The service is unreachable: asking again now would fail the same way.
            Err(e) => {
                warn!(entry = %job.slug, error = %e, "writer call failed");
                last_error = e.to_string();
                break;
            }
        };

        last_error = problems.join("; ");
        warn!(entry = %job.slug, attempt, problems = %last_error, "doc rejected");
        request.prompt = writer::retry_prompt(&job.request.prompt, &problems);
    }

    match fallback {
        Some(doc) => {
            warn!(entry = %job.slug, problems = %last_error, "no better second answer; keeping the first");
            done(Ok(doc), false, usage, calls)
        }
        None => done(Err(last_error), false, usage, calls),
    }
}

const OVERVIEW_BASE_TOKENS: u32 = 8_000;
const OVERVIEW_TOKENS_PER_ENTRY: u32 = 120;
const TAXONOMY_BASE_TOKENS: u32 = 8_000;
const TAXONOMY_TOKENS_PER_ENTRY: u32 = 80;
const GROUPING_BASE_TOKENS: u32 = 6_000;
const GROUPING_TOKENS_PER_PART: u32 = 80;
/// A grouping is asked for this many times before the area keeps the one it had.
const GROUPING_ATTEMPTS: usize = 2;
const FEATURE_PAGE_TOKENS: u32 = 4_000;
const AREA_PAGE_TOKENS: u32 = 4_000;

/// Gives an entry its area. A feature belongs to one area, so an entry that changes area leaves its
/// feature behind; one that stays keeps it, whatever the sorting renamed around it.
fn place_in_area(entry: &mut Entry, area: String) {
    if entry.area.as_deref().map(slugify) != Some(slugify(&area)) {
        entry.group = None;
    }

    entry.area = Some(area);
}

/// Sorts entries into product areas from their written docs, when the entry list changed since the
/// last time. One call; a rejected answer gets one retry, then the old placement stays.
fn assign_areas(state: &mut State, config: &Config, llm: &dyn Llm, progress: Progress) -> Result<()> {
    let output = config.output.clone();

    if !state.needs_taxonomy() || state.entries.values().all(|e| e.what_it_does.is_none()) {
        return Ok(());
    }

    set_step(state, STEP_AREAS, None);
    state.run.phase = "sorting entries into product areas".into();
    save(&output, state)?;
    let original = taxonomy::prompt(state);
    let mut request = LlmRequest {
        task: Task::Taxonomy,
        key: "areas".into(),
        model: config.models.lead.clone(),
        effort: Effort::Medium,
        system: taxonomy::SYSTEM.into(),
        prompt: original.clone(),
        schema: taxonomy::schema(),
        // One assignment per entry: the answer grows with the map.
        max_tokens: TAXONOMY_BASE_TOKENS + TAXONOMY_TOKENS_PER_ENTRY * state.settled_entries().count() as u32,
    };

    for attempt in 0..2 {
        let response = match llm.call(&request) {
            Ok(response) => response,
            Err(error) => {
                warn!(%error, "area assignment failed");
                progress(&format!("✗ product areas: {error}"));
                return Ok(());
            }
        };
        cost::record_usage(state, &request.model, &response.usage);

        match taxonomy::parse(response.value, state) {
            Ok(placed) => {
                for (slug, area) in placed {
                    if let Some(entry) = state.entries.get_mut(&slug) {
                        place_in_area(entry, area);
                    }
                }

                state.taxonomy_from = Some(state.taxonomy_input_hash());
                state.overview_stale = true;
                sync_pages(&output, state)?;
                render_all(&output, state)?;
                progress(&format!("✓ product areas: {}", state.areas.len()));
                return Ok(());
            }
            Err(errors) => {
                warn!(attempt, ?errors, "area assignment rejected");

                if attempt == 1 {
                    progress(&format!("✗ product areas: {}", errors.join("; ")));
                } else {
                    request.prompt = writer::retry_prompt(&original, &errors);
                }
            }
        }
    }

    Ok(())
}

struct GroupJob {
    area: String,
    name: String,
    request: LlmRequest,
    parts: BTreeSet<String>,
    /// What the grouping is made from, recorded on the area once it is applied.
    grouped_from: String,
}

struct GroupResult {
    outcome: Result<Grouping, String>,
    /// One per call made, whether or not its answer was taken.
    usage: Vec<Usage>,
}

/// Groups the entries of every area whose entries changed since its last grouping into features. One
/// call per area, side by side; a rejected answer gets one retry. An area whose grouping fails keeps
/// the features it had and is asked about again on the next run.
fn group_features(state: &mut State, config: &Config, llm: &dyn Llm, progress: Progress) -> Result<()> {
    let output = config.output.clone();
    let jobs: Vec<GroupJob> = state.areas_needing_grouping().iter().map(|slug| group_job(state, config, slug)).collect();

    if jobs.is_empty() {
        return Ok(());
    }

    let mut regrouped = false;

    for batch in jobs.chunks(config.workers.max(1)) {
        set_step(state, STEP_AREAS, None);
        state.run.phase = match batch {
            [job] => format!("grouping features: {}", job.name),
            _ => format!("grouping the features of {} areas", batch.len()),
        };
        save(&output, state)?;

        let results: Vec<GroupResult> = std::thread::scope(|scope| {
            let calls: Vec<_> = batch.iter().map(|job| scope.spawn(move || group_area(llm, job))).collect();

            calls.into_iter().map(|call| call.join().expect("grouping call panicked")).collect()
        });

        for (job, result) in batch.iter().zip(results) {
            for usage in &result.usage {
                cost::record_usage(state, &job.request.model, usage);
            }

            match result.outcome {
                Ok(grouping) => {
                    let features: BTreeSet<&String> = grouping.values().collect();
                    progress(&format!("✓ features of {}: {}", job.name, features.len()));
                    regrouped |= apply_grouping(state, job, &grouping);
                }
                Err(error) => {
                    warn!(area = %job.area, %error, "feature grouping failed");
                    progress(&format!("✗ features of {}: {error}", job.name));
                }
            }
        }
    }

    if sync_pages(&output, state)? || regrouped {
        state.overview_stale = true;
    }

    render_all(&output, state)
}

fn group_job(state: &State, config: &Config, area_slug: &str) -> GroupJob {
    let area = &state.areas[area_slug];
    let parts: BTreeSet<String> = state.area_members(area_slug).iter().map(|e| e.slug.clone()).collect();

    GroupJob {
        area: area_slug.to_string(),
        name: area.name.clone(),
        request: LlmRequest {
            task: Task::Features,
            key: area_slug.to_string(),
            model: config.models.lead.clone(),
            effort: Effort::Medium,
            system: features::GROUP_SYSTEM.into(),
            prompt: features::group_prompt(state, area_slug, area.grouped_from.is_some()),
            schema: features::group_schema(),
            // One line per part: the answer grows with the area.
            max_tokens: GROUPING_BASE_TOKENS + GROUPING_TOKENS_PER_PART * parts.len() as u32,
        },
        grouped_from: state.grouping_input_hash(area_slug),
        parts,
    }
}

/// Runs on its own thread: one call, a check, and one retry that is told what was wrong. A call that
/// fails outright is not repeated: asking again now would fail the same way.
fn group_area(llm: &dyn Llm, job: &GroupJob) -> GroupResult {
    let mut request = job.request.clone();
    let mut usage = Vec::new();
    let mut rejected = String::new();

    for attempt in 0..GROUPING_ATTEMPTS {
        let response = match llm.call(&request) {
            Ok(response) => response,
            Err(error) => return GroupResult { outcome: Err(error.to_string()), usage },
        };
        usage.push(response.usage);

        match features::parse_groups(response.value, &job.parts) {
            Ok(grouping) => return GroupResult { outcome: Ok(grouping), usage },
            Err(errors) => {
                warn!(area = %job.area, attempt, ?errors, "feature grouping rejected");
                rejected = errors.join("; ");
                request.prompt = writer::retry_prompt(&job.request.prompt, &errors);
            }
        }
    }

    GroupResult { outcome: Err(rejected), usage }
}

/// Puts each part under the feature the grouping names and records what the grouping was made from.
/// Returns whether the area's features changed: a part under another name, or an area's first features.
fn apply_grouping(state: &mut State, job: &GroupJob, grouping: &Grouping) -> bool {
    let mut changed = false;

    for (slug, feature) in grouping {
        if let Some(entry) = state.entries.get_mut(slug) {
            changed |= entry.group.as_ref() != Some(feature);
            entry.group = Some(feature.clone());
        }
    }

    if let Some(area) = state.areas.get_mut(&job.area) {
        changed |= area.grouped_from.is_none();
        area.grouped_from = Some(job.grouped_from.clone());
    }

    changed
}

/// Asks for pages that do not depend on each other side by side; the answers come back in order.
fn call_side_by_side(llm: &dyn Llm, requests: &[&LlmRequest]) -> Vec<Result<LlmResponse, LlmError>> {
    std::thread::scope(|scope| {
        let calls: Vec<_> = requests.iter().map(|request| scope.spawn(move || llm.call(request))).collect();

        calls.into_iter().map(|call| call.join().expect("page call panicked")).collect()
    })
}

/// Rewrites the page of every feature whose parts' plain sections changed. One small call each, from
/// text only; a failure leaves that page for the next run. The features of an area whose grouping
/// failed wait with it: they may not be its features once it succeeds.
fn write_features(state: &mut State, config: &Config, llm: &dyn Llm, progress: Progress) -> Result<()> {
    let output = config.output.clone();
    let ungrouped = state.areas_needing_grouping();
    // (feature, its name, the call, what the page is written from)
    let mut jobs: Vec<(String, String, LlmRequest, String)> = Vec::new();

    for id in state.features_needing_write() {
        let feature = &state.features[&id];

        if ungrouped.contains(&feature.area) {
            continue;
        }

        let request = LlmRequest {
            task: Task::FeaturePage,
            key: id.clone(),
            model: config.models.writer.clone(),
            effort: Effort::Low,
            system: features::PAGE_SYSTEM.into(),
            prompt: features::page_prompt(&feature.name, &state.feature_members(&id)),
            schema: features::page_schema(),
            max_tokens: FEATURE_PAGE_TOKENS,
        };
        let hash = state.feature_input_hash(&id);

        jobs.push((id.clone(), feature.name.clone(), request, hash));
    }

    for batch in jobs.chunks(config.workers.max(1)) {
        set_step(state, STEP_AREA_PAGES, None);
        state.run.phase = match batch {
            [(_, name, ..)] => format!("writing feature: {name}"),
            _ => format!("writing {} feature pages", batch.len()),
        };
        save(&output, state)?;

        let responses = call_side_by_side(llm, &batch.iter().map(|(_, _, request, _)| request).collect::<Vec<_>>());

        for ((id, name, _, hash), response) in batch.iter().zip(responses) {
            let result = response.map_err(|e| e.to_string()).and_then(|response| {
                cost::record_usage(state, &config.models.writer, &response.usage);
                features::parse_page(response.value)
            });
            let feature = state.features.get_mut(id).expect("feature listed above");

            match result {
                Ok(page) => {
                    feature.what_it_is = Some(clean_model_text(&page.what_it_is));
                    feature.how_it_works = Some(clean_model_text(&page.how_it_works));
                    feature.worth_knowing = page.worth_knowing.iter().map(|rule| clean_model_text(rule)).collect();
                    feature.written_from = Some(hash.clone());
                    feature.doc = DocStatus::Written;
                    state.overview_stale = true;
                    progress(&format!("✓ feature {name}"));
                }
                Err(error) => {
                    feature.doc = DocStatus::Failed;
                    warn!(feature = %id, %error, "feature page failed");
                    progress(&format!("✗ feature {name}: {error}"));
                }
            }

            store::write_feature(&output, id, &render_feature(state, id))?;
        }
    }

    Ok(())
}

/// The areas whose page this run writes: behind what it is written from, grouped, and with prose to
/// write from. An area whose grouping failed waits for it, and so does one with no doc yet.
fn areas_to_write(state: &State) -> Vec<String> {
    let ungrouped = state.areas_needing_grouping();

    state
        .areas_needing_write()
        .into_iter()
        .filter(|slug| !ungrouped.contains(slug) && state.area_members(slug).iter().any(|e| e.what_it_does.is_some()))
        .collect()
}

/// Rewrites the page of every area whose features or entries' plain sections changed. One small call
/// each, from text only; a failure leaves that page for the next run, and so does a failed grouping.
fn write_areas(state: &mut State, config: &Config, llm: &dyn Llm, progress: Progress) -> Result<()> {
    let output = config.output.clone();
    // (area, its name, the call, what the page is written from)
    let mut jobs: Vec<(String, String, LlmRequest, String)> = Vec::new();

    for slug in areas_to_write(state) {
        let name = state.areas[&slug].name.clone();
        let request = LlmRequest {
            task: Task::Area,
            key: slug.clone(),
            model: config.models.writer.clone(),
            effort: Effort::Low,
            system: area::SYSTEM.into(),
            prompt: area::prompt(state, &slug),
            schema: area::schema(),
            max_tokens: AREA_PAGE_TOKENS,
        };
        let hash = state.area_input_hash(&slug);

        jobs.push((slug, name, request, hash));
    }

    for batch in jobs.chunks(config.workers.max(1)) {
        set_step(state, STEP_AREA_PAGES, None);
        state.run.phase = match batch {
            [(_, name, ..)] => format!("writing area: {name}"),
            _ => format!("writing {} area pages", batch.len()),
        };
        save(&output, state)?;

        let responses = call_side_by_side(llm, &batch.iter().map(|(_, _, request, _)| request).collect::<Vec<_>>());

        for ((slug, name, _, hash), response) in batch.iter().zip(responses) {
            let result = response.map_err(|e| e.to_string()).and_then(|response| {
                cost::record_usage(state, &config.models.writer, &response.usage);
                area::parse(response.value)
            });
            let area = state.areas.get_mut(slug).expect("area listed above");

            match result {
                Ok(summary) => {
                    area.summary = Some(clean_model_text(&summary));
                    area.written_from = Some(hash.clone());
                    area.doc = DocStatus::Written;
                    state.overview_stale = true;
                    progress(&format!("✓ area {name}"));
                }
                Err(error) => {
                    area.doc = DocStatus::Failed;
                    warn!(area = %slug, %error, "area page failed");
                    progress(&format!("✗ area {name}: {error}"));
                }
            }

            store::write_area(&output, slug, &render_area(state, slug))?;
        }
    }

    Ok(())
}

fn overview_request(state: &State, config: &Config) -> LlmRequest {
    LlmRequest {
        task: Task::Overview,
        key: "overview".into(),
        model: config.models.overview.clone(),
        effort: Effort::Medium,
        system: overview::SYSTEM.into(),
        prompt: overview::prompt(state),
        schema: overview::schema(),
        // The overview names every entry: its length grows with the map.
        max_tokens: OVERVIEW_BASE_TOKENS + OVERVIEW_TOKENS_PER_ENTRY * state.settled_entries().count() as u32,
    }
}

fn apply_overview(state: &mut State, model: &str, answer: Result<LlmResponse, LlmError>, progress: Progress) {
    match answer {
        Ok(response) => {
            cost::record_usage(state, model, &response.usage);

            match overview::parse(response.value) {
                Ok(mut written) => {
                    written.summary = clean_model_text(&written.summary);
                    written.how_it_connects = clean_model_text(&written.how_it_connects);
                    state.overview = Some(written);
                    state.overview_stale = false;
                    progress("✓ overview");
                }
                Err(e) => progress(&format!("✗ overview: {e}")),
            }
        }
        Err(e) => progress(&format!("✗ overview: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(items: &[&str]) -> HashSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn doc(walkthrough_words: usize, how: &str, mentioned: &[&str]) -> WriterOutput {
        WriterOutput {
            what_it_does: "Sends reminders.".into(),
            walkthrough: "word ".repeat(walkthrough_words),
            how_it_works: how.into(),
            functions_mentioned: mentioned.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn judge(attempt: usize, doc: WriterOutput) -> DocVerdict {
        judge_doc(attempt, doc, &names(&["sendDue"]), &names(&["sendDue", "exportCsv"]))
    }

    #[test]
    fn an_entry_keeps_its_feature_while_it_stays_in_its_area() {
        let mut entry = Entry { area: Some("Bookings".into()), group: Some("Waitlist".into()), ..Entry::default() };

        place_in_area(&mut entry, "bookings".into());
        assert_eq!((entry.area.as_deref(), entry.group.as_deref()), (Some("bookings"), Some("Waitlist")));

        place_in_area(&mut entry, "Billing".into());
        assert_eq!((entry.area.as_deref(), entry.group.as_deref()), (Some("Billing"), None), "a feature does not follow a part to another area");
    }

    #[test]
    fn a_clean_doc_is_accepted_at_once() {
        assert!(matches!(judge(0, doc(50, "`sendDue` runs.", &["sendDue"])), DocVerdict::Accept(_)));
    }

    #[test]
    fn a_name_another_entry_owns_becomes_plain_text_without_a_retry() {
        match judge(0, doc(50, "Then `exportCsv` runs.", &["exportCsv"])) {
            DocVerdict::Accept(kept) => {
                assert_eq!(kept.how_it_works, "Then exportCsv runs.");
                assert!(kept.functions_mentioned.is_empty());
            }
            other => panic!("expected the doc to stand, got {other:?}"),
        }
    }

    #[test]
    fn an_invented_name_or_a_long_walkthrough_is_sent_back_once_with_every_problem() {
        let long = writer::WALKTHROUGH_WORDS * 2;

        match judge(0, doc(long, "Calls `madeUp`.", &["madeUp"])) {
            DocVerdict::Retry { problems, fallback } => {
                assert!(problems.iter().any(|p| p.contains("or fewer")), "{problems:?}");
                assert!(problems.iter().any(|p| p.contains("madeUp")), "{problems:?}");
                assert_eq!(fallback.how_it_works, "Calls madeUp.");
            }
            other => panic!("expected a retry, got {other:?}"),
        }

        assert!(matches!(judge(0, doc(long, "`sendDue` runs.", &["sendDue"])), DocVerdict::Retry { .. }));
        assert!(matches!(judge(0, doc(50, "Calls `madeUp`.", &["madeUp"])), DocVerdict::Retry { .. }));
    }

    #[test]
    fn a_second_answer_is_kept_whatever_it_holds() {
        match judge(1, doc(writer::WALKTHROUGH_WORDS * 2, "Calls `madeUp`.", &["madeUp"])) {
            DocVerdict::Accept(kept) => assert_eq!(kept.how_it_works, "Calls madeUp."),
            other => panic!("expected the second answer to stand, got {other:?}"),
        }
    }
}
