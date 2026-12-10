use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use anyhow::{bail, Result};
use tracing::{info, warn};

use crate::agents::lead;
use crate::agents::llm::{Effort, Llm, LlmError, LlmRequest, Task};
use crate::agents::rename;
use crate::config::Config;
use crate::git;
use crate::graph::candidates::{self, CandidateKind, GroupInput, LeftoverKind};
use crate::graph::entry_points::{self, EntryPoint};
use crate::graph::links;
use crate::graph::routes;
use crate::graph::reach::{self, build_graph, Corpus, Graph, NameIndex};
use crate::map::assemble::{self, AssembleInput};
use crate::map::catchup;
use crate::map::coverage;
use crate::map::decisions::{self, CandidateInfo, Plan};
use crate::map::model::{Entry, RunSource, RunStatus, State, TokenDay, STEP_BOUNDARIES, STEP_READ};
use crate::map::second_look;
use crate::map::store;
use crate::parse::units::UnitParser;
use crate::pipeline::cost;
use crate::map::evidence::{candidate_info, matches_by_unit};
use crate::pipeline::boundaries::decide;
use crate::pipeline::files::FileFilter;
use crate::pipeline::lock::Lock;
use crate::pipeline::run::{save, set_phase, set_step, Head, Progress, ScanOptions, Snapshot};
use crate::util::{now_ms, slugify};
use crate::pipeline::write;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ScanSummary {
    pub entries: usize,
    pub written: usize,
    pub failed: usize,
    pub calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub dollars: f64,
    pub coverage_percent: f64,
}

/// One run: a full scan on an empty output folder, a catch-up on an existing map. Same steps either way;
/// only how much is new differs.
pub fn run(config: &Config, options: &ScanOptions) -> Result<ScanSummary> {
    let output = config.output.as_path();
    let _lock = Lock::acquire(output)?;
    let mut state = store::load(output)?.unwrap_or_else(State::new);
    let before = token_totals(&state);
    let map_only = options.llm.is_none();

    store::write_gitignore(output)?;
    let sources = config.sources.iter().map(|s| RunSource { name: s.name.clone(), branch: s.branch.clone() }).collect();
    state.run = RunStatus { running: true, map_only, phase: "reading code".into(), started_ms: now_ms(), step: STEP_READ, sources, ..RunStatus::default() };
    save(output, &mut state)?;

    let result = run_steps(&mut state, config, options);
    let after = token_totals(&state);
    state.run.running = false;
    state.run.active.clear();
    state.run.queue.clear();
    state.run.mapping = None;
    state.run.finished_ms = Some(now_ms());

    let outcome = match result {
        Ok(outcome) => outcome,
        Err(error) => {
            state.run.phase = "failed".into();
            state.run.failed = true;
            state.run.paused = error.downcast_ref::<cost::SpendRefused>().is_some();
            state.run.message = format!("{error:#}");

            // The run's own error is the one to report: serve tells a budget pause from a failure by it.
            if let Err(save_error) = save(output, &mut state) {
                warn!(error = %format!("{save_error:#}"), "the failed run's state could not be saved");
            }

            return Err(error);
        }
    };

    state.run.phase = "done".into();
    state.run.message = if map_only {
        "map only: boundaries are the script's draft, no prose".into()
    } else {
        format!("{} written, {} failed", outcome.written, outcome.failed)
    };
    save(output, &mut state)?;

    Ok(ScanSummary {
        entries: state.entries.len(),
        written: outcome.written,
        failed: outcome.failed,
        calls: after.calls - before.calls,
        input_tokens: after.input - before.input,
        output_tokens: after.output - before.output,
        dollars: after.dollars - before.dollars,
        coverage_percent: state.coverage.percent,
    })
}

/// Totals over every day, so a run that crosses midnight still adds up.
fn token_totals(state: &State) -> TokenDay {
    state.tokens.values().fold(TokenDay::default(), |sum, day| TokenDay {
        input: sum.input + day.input,
        output: sum.output + day.output,
        calls: sum.calls + day.calls,
        dollars: sum.dollars + day.dollars,
    })
}

fn run_steps(state: &mut State, config: &Config, options: &ScanOptions) -> Result<write::Outcome> {
    let output = config.output.as_path();
    let snapshot = read_sources(config, state, options.progress)?;
    let before_sync = state.clone();
    let report = catchup::sync_units(state, &snapshot.corpus);
    info!(new_units = report.new_units.len(), gone_units = report.gone.len(), "units synced");

    if let Some(llm) = options.llm {
        let asked = check_rename_cost(state, config, options, &report).and_then(|()| match_renames(state, llm, config, &snapshot, &report));

        // Renamed code can only be matched while the old units are still known. A run that stops here
        // (no budget, a rejected key) puts them back, so the next run asks the same questions.
        if let Err(error) = asked {
            let run = std::mem::take(&mut state.run);
            *state = before_sync;
            state.run = run;
            return Err(error);
        }
    }

    set_step(state, STEP_BOUNDARIES, None);
    set_phase(output, state, "drawing boundaries")?;
    map_sources(state, config, &snapshot, options)?;

    for (slug, kind) in catchup::remove_empty_entries(state) {
        store::delete_doc(output, kind, &slug)?;
        state.overview_stale = true;
        (options.progress)(&format!("removed {slug}: no code left"));
    }

    finish_map(state, config, &snapshot)?;

    if take_second_look(state, config, options)? {
        finish_map(state, config, &snapshot)?;
    }

    if write::sync_pages(output, state)? {
        state.overview_stale = true;
    }

    write::render_all(output, state)?;
    save(output, state)?;

    let coverage = &state.coverage;
    (options.progress)(&format!(
        "mapped {} entries, {:.1}% of {} lines covered",
        state.entries.len(),
        coverage.percent,
        coverage.total_lines
    ));

    let outcome = match options.llm {
        Some(llm) => {
            check_write_cost(state, config, options)?;
            write::write_docs(state, config, &snapshot, llm, options.progress)?
        }
        None => write::Outcome::default(),
    };

    write::render_all(output, state)?;
    Ok(outcome)
}

/// Takes the second look every new entry gets once, before any doc is written for it. What is owed
/// a look is kept on the entries, not in this run: a run stopped after drawing boundaries leaves the
/// look to the next one, and so does a look the decision model stopped answering partway. Entries
/// already looked at or written are never changed, so a scan that draws nothing asks nothing. Returns
/// whether anything moved.
fn take_second_look(state: &mut State, config: &Config, options: &ScanOptions) -> Result<bool> {
    let scope = state.second_look_scope();

    // One entry alone has nothing to be compared with.
    let look = match scope.len() >= MIN_ENTRIES_TO_COMPARE {
        true => look_again(state, config, options, &scope)?,
        false => Look { moved: false, finished: true },
    };

    if look.finished {
        for slug in &scope {
            if let Some(entry) = state.entries.get_mut(slug) {
                entry.looked = true;
            }
        }
    }

    Ok(look.moved)
}

/// Fewest entries a second look can be taken at.
const MIN_ENTRIES_TO_COMPARE: usize = 2;

struct Look {
    /// A file changed entry or two entries became one.
    moved: bool,
    /// Every question was asked. Without a decision model the folder rule always runs to the end.
    finished: bool,
}

/// Checks the entries in `scope`: a file that reads as another entry's is moved, and two entries that
/// read as one are merged.
fn look_again(state: &mut State, config: &Config, options: &ScanOptions, scope: &BTreeSet<String>) -> Result<Look> {
    set_step(state, STEP_BOUNDARIES, None);
    set_phase(&config.output, state, "taking a second look at the boundaries")?;
    let report = second_look::look(state, options.checker, Some(scope), config.workers);
    let finished = report.stopped.is_none();
    info!(
        with_checker = options.checker.is_some(),
        questions = report.questions,
        flagged = report.flagged.len(),
        moves = report.moves.len(),
        merges = report.merges.len(),
        stopped = ?report.stopped,
        "second look"
    );

    if let Some(reason) = &report.stopped {
        (options.progress)(&format!("second look: stopped asking the decision model ({reason}); kept what it had answered"));
    }

    if report.moves.is_empty() && report.merges.is_empty() {
        return Ok(Look { moved: false, finished });
    }

    second_look::apply_to_map(state, &report, &config.output)?;

    (options.progress)(&format!("second look: moved {} files, merged {} pairs of entries", report.moves.len(), report.merges.len()));
    Ok(Look { moved: true, finished })
}

/// Fewest entries an area is assumed to hold when pricing a sorting that may add areas.
const ENTRIES_PER_AREA_GUESS: usize = 4;
/// The sorting prompt expects 3 to 10 areas for a typical product.
const MAX_AREAS_GUESS: usize = 10;
/// Fewest parts a feature is assumed to hold when pricing the pages of a grouping not made yet.
const PARTS_PER_FEATURE_GUESS: usize = 2;

/// Asks before writing docs whose cost was not already approved with the boundaries, and before the
/// writing that follows them (features, areas, overview), which runs even when no doc is pending.
fn check_write_cost(state: &State, config: &Config, options: &ScanOptions) -> Result<()> {
    let Some(gate) = options.gate else { return Ok(()) };
    let pending: Vec<&String> = state.entries.keys().filter(|slug| state.ready_to_write(slug)).collect();

    if pending.is_empty() && !state.has_unwritten_tail() {
        return Ok(());
    }

    let lines = pending.iter().map(|slug| state.units_of(slug).map(|u| u64::from(u.lines)).sum::<u64>());
    let dollars = cost::writer_cost(&config.models, lines) + cost::tail_cost(&config.models, &write_tail(state, &pending));
    let what = match pending.len() {
        0 => "updating features, product areas and the overview".to_string(),
        n => format!("writing {n} docs"),
    };

    gate.check(&what, cost::Step::Remaining, dollars, state)
}

/// How many areas a map of `entries` entries is priced for while a sorting may still add some.
fn areas_guess(state: &State, entries: usize) -> usize {
    state.areas.len().max(entries.div_ceil(ENTRIES_PER_AREA_GUESS).min(MAX_AREAS_GUESS)).max(1)
}

/// What follows a sorting of `entries` entries into areas, at its most: every area grouped again and
/// a feature page for every entry.
fn sorted_tail(state: &State, entries: usize) -> cost::Tail {
    let areas = areas_guess(state, entries);

    cost::Tail { sort_entries: true, entries, group_areas: areas, feature_pages: entries, areas }
}

/// What the writing after the `pending` docs will take, counted before any of it runs. It leans high
/// where the answer depends on a call not made yet: a sorting can move any entry to any area, so when
/// one is due every area may be grouped again and every part may end up a feature of its own, and a
/// grouping decides how many feature pages its area has.
fn write_tail(state: &State, pending: &[&String]) -> cost::Tail {
    let pending: Vec<&Entry> = pending.iter().filter_map(|slug| state.entries.get(*slug)).collect();
    let entries = state.entries.len();
    let settled = pending.is_empty() && !state.needs_taxonomy();
    // An entry with no area is sorted as soon as it has prose.
    let sorting_due = state.needs_taxonomy() || state.settled_entries().any(|e| e.area.is_none());

    if sorting_due {
        return sorted_tail(state, entries);
    }

    // An entry's first prose gives its area something new to group by.
    let first_prose = pending.iter().filter(|e| e.what_it_does.is_none()).filter_map(|e| e.area.as_deref().map(slugify));
    let regroup: BTreeSet<String> = state.areas_needing_grouping().into_iter().chain(first_prose).collect();
    let regrouped_pages: usize = regroup.iter().map(|slug| (state.area_members(slug).len() / PARTS_PER_FEATURE_GUESS).max(1)).sum();
    let rewritten = pending.iter().filter_map(|e| state.feature_of(e)).map(|f| f.id.clone());
    let pages: BTreeSet<String> = state
        .features_needing_write()
        .into_iter()
        .chain(rewritten)
        .filter(|id| state.features.get(id).is_some_and(|f| !regroup.contains(&f.area)))
        .collect();

    cost::Tail {
        sort_entries: !settled,
        entries,
        group_areas: regroup.len(),
        feature_pages: pages.len() + regrouped_pages,
        // A doc written can change any area's page.
        areas: match settled {
            true => state.areas_needing_write().into_iter().chain(regroup).collect::<BTreeSet<String>>().len(),
            false => areas_guess(state, entries),
        },
    }
}

/// The most times attaching and claiming by file feed each other before the map is taken as settled.
const SETTLE_ROUNDS: usize = 8;

/// The least code an uncalled function must lead to before it counts as a way into the product.
const MIN_ROOT_LINES: u64 = 40;

/// Reads every source at the head of its branch, carries file renames over to the map, and parses.
pub fn read_sources(config: &Config, state: &mut State, progress: Progress) -> Result<Snapshot> {
    let mut parser = UnitParser::new();
    let mut files = Vec::new();
    let mut heads = Vec::new();

    for source in &config.sources {
        let commit = git::resolve_commit(&source.path, &source.branch)?;
        let previous = state.sources.iter().find(|s| s.name == source.name).and_then(|s| s.last_commit.clone())
            .filter(|commit| crate::util::is_commit_id(commit));
        progress(&format!("scanning {} @ {} ({})", source.name, source.branch, &commit[..commit.len().min(8)]));

        if let Some(previous) = previous.as_deref().filter(|p| *p != commit) {
            if git::is_ancestor(&source.path, previous, &commit) {
                let renames = git::renames(&source.path, previous, &commit)?;
                catchup::apply_renames(state, &source.name, &renames);
            } else {
                warn!(source = %source.name, "branch history was rewritten since the last scan; comparing code only");
            }
        }

        let output = config.output.canonicalize().unwrap_or_else(|_| config.output.clone());
        let output_prefix = output
            .strip_prefix(&source.path)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"));
        let filter = FileFilter::new(&config.exclude, &source.include, output_prefix)?;
        let tree = git::list_files(&source.path, &commit)?;
        let mut skipped: BTreeMap<&'static str, usize> = BTreeMap::new();
        let wanted: Vec<_> = tree
            .iter()
            .filter(|f| match filter.skip_by_path(&f.path, f.size) {
                Some(reason) => {
                    *skipped.entry(reason).or_default() += 1;
                    false
                }
                None => true,
            })
            .collect();
        refuse_narrower_scope(state, &source.name, &tree, &filter)?;
        let blobs: Vec<String> = wanted.iter().map(|f| f.blob.clone()).collect();
        let contents = git::read_blobs(&source.path, &blobs)?;
        let mut parsed = 0usize;

        for file in wanted {
            let Some(bytes) = contents.get(&file.blob) else { continue };

            if let Some(reason) = FileFilter::skip_by_content(bytes) {
                *skipped.entry(reason).or_default() += 1;
                continue;
            }

            files.push(parser.parse(&source.name, &file.path, &String::from_utf8_lossy(bytes)));
            parsed += 1;
        }

        info!(source = %source.name, files = parsed, tracked = tree.len(), skipped = ?skipped, "source parsed");
        heads.push(Head { source: source.name.clone(), branch: source.branch.clone(), commit, previous });
    }

    let corpus = Corpus::new(files);
    let names = NameIndex::new(&corpus);
    let graph = build_graph(&corpus, &names);
    let mut entry_points = entry_points::detect(&corpus, &graph, &names, &config.entry_points);
    entry_points::drop_unscanned_handlers(&corpus, &graph, &mut entry_points);
    let mut reach = reach_all(&corpus, &graph, &entry_points);
    let reached: HashSet<usize> = reach.iter().flatten().copied().collect();
    let roots = entry_points::unreached_roots(&corpus, &graph, &reached, &entry_points);

    if !roots.is_empty() {
        let first = entry_points.len();
        entry_points.extend(roots);
        reach = reach_all(&corpus, &graph, &entry_points);

        // A root that leads to almost nothing is dead code, not a way in.
        let keep: Vec<bool> = reach
            .iter()
            .enumerate()
            .map(|(e, units)| {
                e < first || units.iter().map(|&u| u64::from(corpus.unit(u).own_lines)).sum::<u64>() >= MIN_ROOT_LINES
            })
            .collect();
        let mut kept = keep.iter();
        entry_points.retain(|_| *kept.next().unwrap_or(&true));
        reach = reach_all(&corpus, &graph, &entry_points);
    }
    routes::apply_mounts(&corpus, &names, &mut entry_points);
    let matches = links::cross_source_matches(&corpus, &entry_points, &routes::called_routes(&corpus));

    Ok(Snapshot { corpus, graph, entry_points, reach, matches, heads })
}

/// A map made from more of a source than this run would read must not be caught up by it: every
/// file left out now would count as deleted, and the docs written for it would be removed.
fn refuse_narrower_scope(state: &State, source: &str, tree: &[git::TreeFile], filter: &FileFilter) -> Result<()> {
    let mapped: HashSet<&str> = state.units.values().filter(|u| u.source == source).map(|u| u.path.as_str()).collect();
    let left_out: Vec<&str> = tree
        .iter()
        .filter(|f| mapped.contains(f.path.as_str()))
        .filter(|f| matches!(filter.skip_by_path(&f.path, f.size), Some("outside include" | "excluded by config")))
        .map(|f| f.path.as_str())
        .collect();

    match left_out.first() {
        None => Ok(()),
        Some(example) => bail!(
            "{source}: this map covers {} files that `include` and `exclude` now leave out (for example {example}). Scanning would delete their docs. Scan with the scope the map was made with, or give a partial scan its own output folder.",
            left_out.len()
        ),
    }
}

fn reach_all(corpus: &Corpus, graph: &Graph, entry_points: &[EntryPoint]) -> Vec<Vec<usize>> {
    let mut seed_owners: HashMap<usize, usize> = HashMap::new();

    for ep in entry_points {
        for &seed in &ep.seeds {
            *seed_owners.entry(seed).or_default() += 1;
        }
    }

    entry_points
        .iter()
        .map(|ep| {
            let own: HashSet<usize> = ep.seeds.iter().copied().collect();
            let others: HashSet<usize> = seed_owners.keys().copied().filter(|s| !own.contains(s)).collect();

            reach::reach(corpus, graph, &ep.seeds, &others)
        })
        .collect()
}

pub fn unit_code(corpus: &Corpus, id: &str) -> String {
    let Some(&index) = corpus.by_id.get(id) else { return String::new() };
    let unit = corpus.unit(index);
    let file = corpus.file_of(index);

    file.text
        .lines()
        .skip(unit.start_line.saturating_sub(1) as usize)
        .take((unit.end_line + 1).saturating_sub(unit.start_line) as usize)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Asks before the rename questions, the first paid step of a catch-up.
fn check_rename_cost(state: &State, config: &Config, options: &ScanOptions, report: &catchup::SyncReport) -> Result<()> {
    let Some(gate) = options.gate else { return Ok(()) };
    let cases = catchup::rename_cases(state, report).len();

    if cases == 0 {
        return Ok(());
    }

    gate.check(&format!("checking {cases} entries for renamed code"), cost::Step::New, cost::rename_cost(&config.models, cases), state)
}

/// Asks the small model whether code that vanished from an entry reappeared under a new name.
fn match_renames(state: &mut State, llm: &dyn Llm, config: &Config, snapshot: &Snapshot, report: &catchup::SyncReport) -> Result<()> {
    for case in catchup::rename_cases(state, report) {
        let request = LlmRequest {
            task: Task::Rename,
            key: case.entry.clone(),
            model: config.models.small.clone(),
            effort: Effort::Low,
            system: rename::SYSTEM.into(),
            prompt: rename::prompt(&case, |id| unit_code(&snapshot.corpus, id)),
            schema: rename::schema(),
            max_tokens: 4000,
        };

        match llm.call(&request) {
            Ok(response) => {
                cost::record_usage(state, &request.model, &response.usage);

                match rename::parse(response.value, &case) {
                    Ok(pairs) => {
                        let applied = catchup::apply_rename_pairs(state, &case, &pairs);
                        info!(entry = %case.entry, applied, "renames matched");
                    }
                    Err(e) => warn!(entry = %case.entry, error = %e, "rename answer rejected"),
                }
            }
            // A key that does not work fails every question: the run stops, as it does at the lead.
            Err(e @ LlmError::Auth(_)) => return Err(e.into()),
            Err(e) => warn!(entry = %case.entry, error = %e, "rename matching failed; treating as removed and new"),
        }
    }

    Ok(())
}

/// Attaches what the graph proves, then groups what is left per source, in config order, and has the
/// lead (or the script, without a model) decide where each group goes.
fn map_sources(state: &mut State, config: &Config, snapshot: &Snapshot, options: &ScanOptions) -> Result<()> {
    let Snapshot { corpus, graph, entry_points, reach, matches, heads } = snapshot;
    let mut fresh = HashSet::new();

    for head in heads {
        let pending = state.sources.iter().any(|s| s.name == head.source && s.lead_pending);

        if head.previous.is_none() || (pending && options.llm.is_some()) {
            if pending {
                for (slug, kind) in catchup::drop_provisional(state, &head.source) {
                    store::delete_doc(&config.output, kind, &slug)?;
                }
            }

            fresh.insert(head.source.clone());
        }
    }

    let mapped: BTreeSet<String> = heads.iter().map(|h| h.source.clone()).filter(|s| !fresh.contains(s)).collect();

    if !mapped.is_empty() {
        let attached = catchup::attach_deterministic(state, corpus, graph, entry_points, reach, &mapped);
        info!(attached = attached.len(), "attached new code without a model");
    }

    let by_unit = matches_by_unit(matches);
    let mut next_id = 0;

    for head in heads {
        let eligible: HashSet<usize> = (0..corpus.len())
            .filter(|&u| {
                let unit = corpus.unit(u);
                unit.source == head.source
                    && !unit.is_test
                    && state.units.get(&unit.id).is_some_and(|r| r.entry.is_none())
            })
            .collect();

        if eligible.is_empty() {
            continue;
        }

        let groups = candidates::group(&GroupInput {
            corpus,
            graph,
            entry_points,
            reach,
            source: &head.source,
            eligible: &eligible,
            first_id: next_id,
        });
        next_id += groups.len();

        let infos: Vec<CandidateInfo> =
            groups.iter().map(|c| candidate_info(corpus, graph, entry_points, c, state, &by_unit)).collect();
        let (open, settled): (Vec<_>, Vec<_>) = infos.into_iter().partition(|c| needs_decision(c, state));
        let linked = open.iter().filter(|c| !c.evidence.is_empty()).count();
        let only_through = open
            .iter()
            .filter(|c| !c.evidence.is_empty() && c.evidence.iter().all(|e| e.reason.contains("(through code it calls)")))
            .count();

        info!(source = %head.source, groups = open.len(), linked, only_through, "groups with links to existing entries");

        decisions::apply(state, &Plan { entries: Vec::new(), file_moves: Vec::new() }, &settled, false);

        if open.is_empty() {
            continue;
        }

        let lines: u64 = open.iter().map(|c| u64::from(c.lines)).sum();
        (options.progress)(&format!(
            "{}: {} groups to place ({} lines of code); every new entry then gets one writer call. Use --map-only for a free preview.",
            head.source,
            open.len(),
            lines
        ));
        check_lead_cost(state, config, options, &head.source, &open)?;
        decide(state, config, options, &head.source, &head.branch, &open)?;
    }

    Ok(())
}

/// Asks before the lead runs, pricing the whole backfill of these groups: the lead calls, a doc for
/// every feature or system group, and the sorting, feature pages, area pages and overview that follow
/// new docs. Priced here in full, the docs are not asked about a second time once they are drawn.
fn check_lead_cost(
    state: &State,
    config: &Config,
    options: &ScanOptions,
    source: &str,
    open: &[CandidateInfo],
) -> Result<()> {
    let Some(gate) = options.gate.filter(|_| options.llm.is_some()) else { return Ok(()) };
    let prompt_chars = lead::prompt(open, &lead::existing_entries(state), &lead::product_names(state, source)).len();
    let docs: Vec<u64> = open
        .iter()
        .filter(|c| matches!(c.kind, CandidateKind::Feature | CandidateKind::System))
        .map(|c| u64::from(c.lines))
        .collect();
    // Existing entries the new code is linked to gain code and are written again, at their new size.
    let mut gaining: BTreeMap<&str, u64> = BTreeMap::new();

    for candidate in open {
        for evidence in &candidate.evidence {
            *gaining.entry(evidence.entry.as_str()).or_default() += u64::from(candidate.lines);
        }
    }

    let rewrites: Vec<u64> = gaining
        .iter()
        .filter(|(slug, _)| state.entries.contains_key(**slug))
        .map(|(slug, added)| state.units_of(slug).map(|u| u64::from(u.lines)).sum::<u64>() + added)
        .collect();
    let entries = state.entries.len() + docs.len();
    // Each new doc is an entry with no area yet, so the sorting is due, counted as `write_tail` will
    // count it. Groups that become no doc leave the features as they are.
    let tail = match docs.is_empty() {
        true => cost::Tail { group_areas: 0, feature_pages: 0, ..sorted_tail(state, entries) },
        false => sorted_tail(state, entries),
    };
    let dollars = cost::lead_cost(&config.models, prompt_chars, open.len())
        + cost::writer_cost(&config.models, docs.iter().copied())
        + cost::writer_cost(&config.models, rewrites.iter().copied())
        + cost::tail_cost(&config.models, &tail);
    let rewriting = if rewrites.is_empty() {
        String::new()
    } else {
        format!(" and rewriting up to {} existing docs that gain code", rewrites.len())
    };

    gate.check(
        &format!("{source}: placing {} groups, writing up to {} docs{rewriting}", open.len(), docs.len()),
        cost::Step::New,
        dollars,
        state,
    )
}

/// Dead code needs no decision; other leftovers only when something about them is new.
fn needs_decision(candidate: &CandidateInfo, state: &State) -> bool {
    match candidate.kind {
        CandidateKind::Feature | CandidateKind::System => true,
        CandidateKind::Leftover(LeftoverKind::Dead) => false,
        CandidateKind::Leftover(kind) => !candidate
            .unit_ids
            .iter()
            .all(|id| state.units.get(id).is_some_and(|u| u.leftover == Some(kind))),
    }
}

/// Recomputes everything derived from code: connections, status, coverage, colours, and where each
/// source now stands.
fn finish_map(state: &mut State, config: &Config, snapshot: &Snapshot) -> Result<()> {
    // Decisions can make more code provable (an entry point's seeds now have an owner). Attaching it
    // here, not on the next catch-up, keeps a comment-only commit from rewriting docs.
    let all: BTreeSet<String> = snapshot.heads.iter().map(|h| h.source.clone()).collect();
    // Each step can make the other able to do more (a file claimed by its neighbours gives its callers
    // one owner), so they repeat until nothing moves: a second scan of unchanged code must find the
    // map exactly as the first left it, or it would rewrite docs for nothing.
    for round in 0..SETTLE_ROUNDS {
        let attached = catchup::attach_deterministic(
            state,
            &snapshot.corpus,
            &snapshot.graph,
            &snapshot.entry_points,
            &snapshot.reach,
            &all,
        );
        let claimed = catchup::claim_by_file(state);
        info!(round, attached = attached.len(), claimed, "attached after decisions");

        if attached.is_empty() && claimed == 0 {
            break;
        }
    }

    let mut dates = HashMap::new();

    for (source, head) in config.sources.iter().zip(&snapshot.heads) {
        dates.insert(head.source.clone(), git::last_change_dates(&source.path, &head.commit)?);
    }

    assemble::assemble(
        state,
        &AssembleInput {
            corpus: &snapshot.corpus,
            graph: &snapshot.graph,
            entry_points: &snapshot.entry_points,
            matches: &snapshot.matches,
            dates: &dates,
        },
    );
    state.coverage = coverage::compute(state);
    state.refresh_unit_states();

    for (configured, head) in config.sources.iter().zip(&snapshot.heads) {
        let source = state.source_mut(&head.source, &head.branch);
        source.last_commit = Some(head.commit.clone());
        source.scope = Some(config.scope_of(configured));
        source.branch = head.branch.clone();
    }

    let known: HashSet<&str> = config.sources.iter().map(|s| s.name.as_str()).collect();
    state.sources.retain(|s| known.contains(s.name.as_str()));

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::model::{DocStatus, Overview, UnitRecord, DOC_FORMAT};

    fn part(slug: &str, area: &str, feature: &str) -> Entry {
        Entry {
            slug: slug.into(),
            name: slug.into(),
            area: Some(area.into()),
            group: Some(feature.into()),
            what_it_does: Some(format!("Does {slug}.")),
            doc: DocStatus::Written,
            format: DOC_FORMAT,
            ..Entry::default()
        }
    }

    /// Bookings (three parts in two features) and Billing (one part), everything written and current.
    fn current() -> State {
        let mut state = State::new();

        for entry in [part("slots", "Bookings", "Table booking"), part("confirm", "Bookings", "Table booking"), part("queue", "Bookings", "Waitlist"), part("invoice", "Billing", "Invoices")] {
            state.units.insert(entry.slug.clone(), UnitRecord { id: entry.slug.clone(), entry: Some(entry.slug.clone()), fingerprint: "1".into(), written_fingerprint: Some("1".into()), ..UnitRecord::default() });
            state.entries.insert(entry.slug.clone(), entry);
        }

        state.sync_areas();

        for slug in ["bookings", "billing"] {
            state.areas.get_mut(slug).unwrap().grouped_from = Some(state.grouping_input_hash(slug));
        }

        state.sync_features();

        for id in state.features.keys().cloned().collect::<Vec<_>>() {
            let hash = state.feature_input_hash(&id);
            let feature = state.features.get_mut(&id).unwrap();
            feature.doc = DocStatus::Written;
            feature.written_from = Some(hash);
        }

        for slug in ["bookings", "billing"] {
            let hash = state.area_input_hash(slug);
            let area = state.areas.get_mut(slug).unwrap();
            area.doc = DocStatus::Written;
            area.written_from = Some(hash);
        }

        state.taxonomy_from = Some(state.taxonomy_input_hash());
        state.overview = Some(Overview::default());
        state
    }

    fn tail(state: &State) -> cost::Tail {
        let pending: Vec<&String> = state.entries.keys().filter(|slug| state.ready_to_write(slug)).collect();

        write_tail(state, &pending)
    }

    #[test]
    fn a_current_map_has_only_its_overview_left_to_price() {
        let state = current();

        assert!(!state.has_unwritten_tail());
        assert_eq!(tail(&state), cost::Tail { entries: 4, ..cost::Tail::default() });
    }

    #[test]
    fn a_map_from_before_features_is_priced_for_every_grouping_and_page_with_no_doc_pending() {
        let mut state = current();
        state.features.clear();

        for area in state.areas.values_mut() {
            area.grouped_from = None;
        }

        // Bookings: three parts, so one page at least; Billing: one part, one page. Both area pages follow.
        assert_eq!(tail(&state), cost::Tail { sort_entries: false, entries: 4, group_areas: 2, feature_pages: 2, areas: 2 });
        assert!(state.has_unwritten_tail());
    }

    #[test]
    fn a_stale_grouping_prices_its_own_area_and_a_stale_page_its_own_feature() {
        let mut state = current();
        state.areas.get_mut("billing").unwrap().grouped_from = Some("old".into());
        state.features.get_mut("billing/invoices").unwrap().written_from = None;
        state.features.get_mut("bookings/waitlist").unwrap().written_from = None;

        // The Billing page is counted with its grouping, not twice.
        assert_eq!(tail(&state), cost::Tail { sort_entries: false, entries: 4, group_areas: 1, feature_pages: 2, areas: 1 });
    }

    #[test]
    fn a_changed_part_prices_its_feature_page_and_no_grouping() {
        let mut state = current();
        state.units.get_mut("queue").unwrap().fingerprint = "2".into();

        assert_eq!(tail(&state), cost::Tail { sort_entries: true, entries: 4, group_areas: 0, feature_pages: 1, areas: 2 });
    }

    #[test]
    fn a_part_with_no_prose_or_no_area_yet_prices_the_grouping_it_will_cause() {
        let mut state = current();
        let queue = state.entries.get_mut("queue").unwrap();
        queue.what_it_does = None;
        queue.doc = DocStatus::Failed;
        state.areas.get_mut("bookings").unwrap().grouped_from = Some(state.grouping_input_hash("bookings"));

        assert_eq!(tail(&state).group_areas, 1, "its first prose regroups its area");

        state.entries.get_mut("queue").unwrap().area = None;
        state.taxonomy_from = Some(state.taxonomy_input_hash());

        // It can land in any area and change the features of the one it left and the one it joins.
        assert_eq!(tail(&state), cost::Tail { sort_entries: true, entries: 4, group_areas: 2, feature_pages: 4, areas: 2 });
    }

    #[test]
    fn a_sorting_that_is_due_prices_every_area_as_regrouped_and_a_page_for_every_part() {
        let mut state = current();
        state.taxonomy_from = Some("another entry list".into());

        assert!(state.areas_needing_grouping().is_empty() && state.features_needing_write().is_empty());
        assert_eq!(tail(&state), cost::Tail { sort_entries: true, entries: 4, group_areas: 2, feature_pages: 4, areas: 2 });
    }
}
