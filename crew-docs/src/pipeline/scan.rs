use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use anyhow::{bail, Context, Result};
use tracing::{info, warn};

use crate::agents::lead;
use crate::agents::llm::{Effort, Llm, LlmRequest, Task};
use crate::agents::reconcile;
use crate::agents::rename;
use crate::config::Config;
use crate::git;
use crate::graph::candidates::{self, Candidate, CandidateKind, GroupInput, LeftoverKind};
use crate::graph::entry_points::{self, EntryPoint};
use crate::graph::links::{self, SignalKind, SignalMatch};
use crate::graph::routes;
use crate::graph::reach::{self, build_graph, Corpus, Graph, NameIndex};
use crate::map::assemble::{self, AssembleInput};
use crate::map::catchup;
use crate::map::coverage;
use crate::map::decisions::{self, CandidateInfo, Evidence, Plan};
use crate::map::model::{RunStatus, State, TokenDay};
use crate::map::store;
use crate::parse::units::{UnitParser, TOP_LEVEL};
use crate::pipeline::cost::{self, CostGate};
use crate::pipeline::files::FileFilter;
use crate::pipeline::write;
use crate::util::{now_ms, today};

pub type Progress<'a> = &'a (dyn Fn(&str) + Sync);

pub struct ScanOptions<'a> {
    /// `None` maps without any model call (`--map-only`).
    pub llm: Option<&'a dyn Llm>,
    pub progress: Progress<'a>,
    /// Asks before spending; `None` spends without asking (tests, evals).
    pub gate: Option<&'a CostGate<'a>>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ScanSummary {
    pub entries: usize,
    pub written: usize,
    pub failed: usize,
    pub calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub coverage_percent: f64,
}

/// Everything parsed from the sources at their current heads, shared by the mapping and writing steps.
pub struct Snapshot {
    pub corpus: Corpus,
    pub graph: Graph,
    pub entry_points: Vec<EntryPoint>,
    pub reach: Vec<Vec<usize>>,
    pub matches: Vec<SignalMatch>,
    pub heads: Vec<Head>,
}

#[derive(Debug, Clone)]
pub struct Head {
    pub source: String,
    pub branch: String,
    pub commit: String,
    pub previous: Option<String>,
}

/// One run: a full scan on an empty output folder, a catch-up on an existing map. Same steps either way;
/// only how much is new differs.
pub fn run(config: &Config, options: &ScanOptions) -> Result<ScanSummary> {
    let output = config.output.as_path();
    let _lock = Lock::acquire(output)?;
    let mut state = store::load(output)?.unwrap_or_else(State::new);
    let before = token_totals(&state);
    let map_only = options.llm.is_none();

    write_gitignore(output)?;
    state.run = RunStatus { running: true, map_only, phase: "reading code".into(), ..RunStatus::default() };
    save(output, &mut state)?;

    let result = run_steps(&mut state, config, options);
    let after = token_totals(&state);
    state.run.running = false;
    state.run.active.clear();
    state.run.queue.clear();

    let outcome = match result {
        Ok(outcome) => outcome,
        Err(error) => {
            state.run.phase = "failed".into();
            state.run.message = format!("{error:#}");
            save(output, &mut state)?;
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
        coverage_percent: state.coverage.percent,
    })
}

/// Totals over every day, so a run that crosses midnight still adds up.
fn token_totals(state: &State) -> TokenDay {
    state.tokens.values().fold(TokenDay::default(), |sum, day| TokenDay {
        input: sum.input + day.input,
        output: sum.output + day.output,
        calls: sum.calls + day.calls,
    })
}

fn run_steps(state: &mut State, config: &Config, options: &ScanOptions) -> Result<write::Outcome> {
    let output = config.output.as_path();
    let snapshot = read_sources(config, state, options.progress)?;
    let report = catchup::sync_units(state, &snapshot.corpus);
    info!(new_units = report.new_units.len(), gone_units = report.gone.len(), "units synced");

    if let Some(llm) = options.llm {
        match_renames(state, llm, config, &snapshot, &report);
    }

    set_phase(output, state, "drawing boundaries")?;
    map_sources(state, config, &snapshot, options)?;

    for (slug, kind) in catchup::remove_empty_entries(state) {
        store::delete_doc(output, kind, &slug)?;
        state.overview_stale = true;
        (options.progress)(&format!("removed {slug}: no code left"));
    }

    finish_map(state, config, &snapshot)?;

    for slug in state.sync_areas() {
        store::delete_area(output, &slug)?;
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

/// Asks before writing docs whose cost was not already approved with the boundaries.
fn check_write_cost(state: &State, config: &Config, options: &ScanOptions) -> Result<()> {
    let Some(gate) = options.gate else { return Ok(()) };
    let pending: Vec<&String> = state.entries.keys().filter(|slug| state.ready_to_write(slug)).collect();

    if pending.is_empty() {
        return Ok(());
    }

    let lines = pending.iter().map(|slug| state.units_of(slug).map(|u| u64::from(u.lines)).sum::<u64>());
    let dollars = cost::writer_cost(&config.models, lines) + cost::overview_cost(&config.models);

    gate.check(&format!("writing {} docs", pending.len()), dollars)
}

pub fn save(output: &Path, state: &mut State) -> Result<()> {
    state.run.updated_ms = now_ms();
    store::save_state(output, state)
}

fn set_phase(output: &Path, state: &mut State, phase: &str) -> Result<()> {
    state.run.phase = phase.into();
    save(output, state)
}

fn write_gitignore(output: &Path) -> Result<()> {
    let path = output.join(".gitignore");

    if !path.exists() {
        store::write_atomic(&path, b"crew-docs.log\n.crew-docs.lock\n*.tmp-*\n")?;
    }

    Ok(())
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
        let previous = state.sources.iter().find(|s| s.name == source.name).and_then(|s| s.last_commit.clone());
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
        let wanted: Vec<_> = tree.iter().filter(|f| filter.skip_by_path(&f.path, f.size).is_none()).collect();
        let blobs: Vec<String> = wanted.iter().map(|f| f.blob.clone()).collect();
        let contents = git::read_blobs(&source.path, &blobs)?;
        let mut parsed = 0usize;

        for file in wanted {
            let Some(bytes) = contents.get(&file.blob) else { continue };

            if FileFilter::skip_by_content(bytes).is_some() {
                continue;
            }

            files.push(parser.parse(&source.name, &file.path, &String::from_utf8_lossy(bytes)));
            parsed += 1;
        }

        info!(source = %source.name, files = parsed, tracked = tree.len(), "source parsed");
        heads.push(Head { source: source.name.clone(), branch: source.branch.clone(), commit, previous });
    }

    let corpus = Corpus::new(files);
    let names = NameIndex::new(&corpus);
    let graph = build_graph(&corpus, &names);
    let mut entry_points = entry_points::detect(&corpus, &graph, &names, &config.entry_points);
    let mut reach = reach_all(&corpus, &graph, &entry_points);
    let reached: HashSet<usize> = reach.iter().flatten().copied().collect();
    let roots = entry_points::unreached_roots(&corpus, &graph, &reached);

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

/// Asks the small model whether code that vanished from an entry reappeared under a new name.
fn match_renames(state: &mut State, llm: &dyn Llm, config: &Config, snapshot: &Snapshot, report: &catchup::SyncReport) {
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
                state.add_tokens(&today(), response.usage.input, response.usage.output);

                match rename::parse(response.value, &case) {
                    Ok(pairs) => {
                        let applied = catchup::apply_rename_pairs(state, &case, &pairs);
                        info!(entry = %case.entry, applied, "renames matched");
                    }
                    Err(e) => warn!(entry = %case.entry, error = %e, "rename answer rejected"),
                }
            }
            Err(e) => warn!(entry = %case.entry, error = %e, "rename matching failed; treating as removed and new"),
        }
    }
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
/// every feature or system group, and the overview.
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
    let dollars = cost::lead_cost(&config.models, prompt_chars, open.len())
        + cost::writer_cost(&config.models, docs.iter().copied())
        + cost::writer_cost(&config.models, rewrites.iter().copied())
        + cost::overview_cost(&config.models);
    let rewriting = if rewrites.is_empty() {
        String::new()
    } else {
        format!(" and rewriting up to {} existing docs that gain code", rewrites.len())
    };

    gate.check(
        &format!("{source}: placing {} groups, writing up to {} docs{rewriting}", open.len(), docs.len()),
        dollars,
    )
}

fn matches_by_unit(matches: &[SignalMatch]) -> HashMap<usize, Vec<&SignalMatch>> {
    let mut by_unit: HashMap<usize, Vec<&SignalMatch>> = HashMap::new();

    for m in matches {
        by_unit.entry(m.a).or_default().push(m);
        by_unit.entry(m.b).or_default().push(m);
    }

    by_unit
}

const EVIDENCE_ENTRIES: usize = 6;
const REASONS_PER_ENTRY: usize = 3;
const SYMBOLS_PER_FILE: usize = 8;
const FILES_WITH_SYMBOLS: usize = 80;

/// One thing a candidate shares with an entry: the kind of link, whether it holds only through code
/// the candidate calls, and the shared value.
type SharedLink = (SignalKind, bool, String);

/// How far below a candidate a link still speaks for it: screen → data hook → API function.
const THROUGH_DEPTH: usize = 3;
/// Code with more callers than this serves everyone (a session lookup, the current organization) and
/// says nothing about which feature a caller belongs to.
const THROUGH_MAX_CALLERS: usize = 8;

/// The code a candidate calls outside itself, a few steps down, leaving out what everything calls.
fn called_below(corpus: &Corpus, graph: &Graph, candidate: &Candidate) -> BTreeSet<usize> {
    let own: BTreeSet<usize> = candidate.units.iter().copied().collect();
    let mut found: BTreeSet<usize> = BTreeSet::new();
    let mut frontier: Vec<usize> = candidate.units.clone();

    for _ in 0..THROUGH_DEPTH {
        let mut next = Vec::new();

        for &from in &frontier {
            for &to in &graph.exact_out[from] {
                let specific = graph.incoming[to].len() <= THROUGH_MAX_CALLERS;

                if specific && !own.contains(&to) && corpus.unit(to).source == candidate.source && found.insert(to) {
                    next.push(to);
                }
            }
        }

        frontier = next;
    }

    found
}

fn candidate_info(
    corpus: &Corpus,
    graph: &Graph,
    entry_points: &[EntryPoint],
    candidate: &Candidate,
    state: &State,
    by_unit: &HashMap<usize, Vec<&SignalMatch>>,
) -> CandidateInfo {
    let mut files = BTreeSet::new();
    let mut per_file: BTreeMap<String, Vec<String>> = BTreeMap::new();
    // entry → what it shares with this candidate (and whether only through code it calls), strongest
    // kind of link first
    let mut shared: BTreeMap<String, BTreeSet<SharedLink>> = BTreeMap::new();
    let mut lines = 0u32;

    for &u in &candidate.units {
        let unit = corpus.unit(u);
        files.insert(unit.path.clone());
        lines += unit.own_lines;

        if unit.name != TOP_LEVEL {
            let names = per_file.entry(unit.path.clone()).or_default();

            if names.len() < SYMBOLS_PER_FILE {
                names.push(unit.qualified.clone());
            }
        }

        for m in by_unit.get(&u).into_iter().flatten() {
            let other = if m.a == u { m.b } else { m.a };
            let Some(entry) = state.units.get(&corpus.unit(other).id).and_then(|r| r.entry.clone()) else { continue };
            shared.entry(entry).or_default().insert((m.kind, false, m.value.clone()));
        }
    }

    // A screen rarely makes its own requests: it calls an API function or a data hook that does. The
    // routes and events that code shares with an entry speak for the screen too.
    for u in called_below(corpus, graph, candidate) {
        for m in by_unit.get(&u).into_iter().flatten().filter(|m| matches!(m.kind, SignalKind::Route | SignalKind::WireName)) {
            let other = if m.a == u { m.b } else { m.a };
            let Some(entry) = state.units.get(&corpus.unit(other).id).and_then(|r| r.entry.clone()) else { continue };
            let links = shared.entry(entry).or_default();

            if !links.contains(&(m.kind, false, m.value.clone())) {
                links.insert((m.kind, true, m.value.clone()));
            }
        }
    }

    // The entries with the strongest and most links first, a few reasons each: ten routes to one entry
    // must not hide that another entry is linked too.
    let mut ranked: Vec<(&String, &BTreeSet<SharedLink>)> = shared.iter().collect();
    ranked.sort_by_key(|(entry, links)| (links.iter().next().map(|(kind, _, _)| *kind), std::cmp::Reverse(links.len()), *entry));
    let evidence: Vec<Evidence> = ranked
        .into_iter()
        .take(EVIDENCE_ENTRIES)
        .map(|(entry, links)| {
            let mut reasons: Vec<String> = links
                .iter()
                .take(REASONS_PER_ENTRY)
                .map(|(kind, through, value)| match through {
                    true => format!("{} (through code it calls)", kind.reason(value)),
                    false => kind.reason(value),
                })
                .collect();

            if links.len() > REASONS_PER_ENTRY {
                reasons.push(format!("and {} more", links.len() - REASONS_PER_ENTRY));
            }

            Evidence { entry: entry.clone(), reason: reasons.join("; ") }
        })
        .collect();

    let symbols = per_file
        .into_iter()
        .take(FILES_WITH_SYMBOLS)
        .map(|(file, names)| format!("{file}: {}", names.join(", ")))
        .collect();
    let eps: Vec<&EntryPoint> = candidate.entry_points.iter().map(|&e| &entry_points[e]).collect();

    CandidateInfo {
        id: candidate.id.clone(),
        source: candidate.source.clone(),
        kind: candidate.kind,
        unit_ids: candidate.units.iter().map(|&u| corpus.unit(u).id.clone()).collect(),
        lines,
        files: files.into_iter().collect(),
        entry_points: eps.iter().map(|e| e.label.clone()).collect(),
        routes: eps.iter().filter_map(|e| e.route.clone()).collect(),
        symbols,
        directory: candidate.directory.clone(),
        part_of: candidate.part_of.clone(),
        evidence,
    }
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

fn decide(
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
    let chunks = lead::chunk(open, lead::CHUNK_CHARS);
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
        (options.progress)(&phase);
        set_phase(&config.output, state, &phase)?;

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
            state.add_tokens(&today(), answer.input, answer.output);

            match answer.decision.and_then(|decision| {
                decisions::settle(&decision, chunk, state, &created)
                    .map_err(|errors| anyhow::anyhow!("decision no longer fits the map: {}", errors.join("; ")))
            }) {
                Ok(plan) => {
                    created.extend(plan.entries.iter().filter(|e| !e.existing).map(|e| e.slug.clone()));
                    decisions::apply(state, &plan, chunk, false);
                }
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
        state.add_tokens(&today(), response.usage.input, response.usage.output);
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
    let mut last = Vec::new();

    for attempt in 0..2 {
        let response = match llm.call(&request) {
            Ok(response) => response,
            Err(e) => return LeadAnswer { decision: Err(e.into()), input, output },
        };
        input += response.usage.input;
        output += response.usage.output;

        let errors = match lead::parse(response.value) {
            // The first answer must fit as it is, so the lead gets to redraw an entry that is too
            // large. A second answer that is only too large is kept, with room made for it.
            Ok(decision) => {
                // Very small entries are sent back once: the lead folds them into a neighbour or, by
                // answering the same again, says they stand alone.
                let checked = match attempt {
                    0 => decisions::validate(&decision, chunk, state).and_then(|plan| {
                        let small = decisions::very_small(&decision, chunk);
                        if small.is_empty() { Ok(plan) } else { Err(small) }
                    }),
                    _ => decisions::fit(&decision, chunk, state),
                };

                match checked {
                    Ok(_) => return LeadAnswer { decision: Ok(decision), input, output },
                    Err(errors) => errors,
                }
            }
            Err(error) => vec![error],
        };

        warn!(source, attempt, errors = ?errors, "lead decision rejected");
        request.prompt = lead::retry_prompt(&original, &errors);
        last = errors;
    }

    LeadAnswer { decision: Err(anyhow::anyhow!("decision rejected: {}", last.join("; "))), input, output }
}

fn apply_script(state: &mut State, candidates: &[CandidateInfo]) -> Result<()> {
    let decision = decisions::script_decision(candidates, state);
    let plan = decisions::fit(&decision, candidates, state)
        .map_err(|errors| anyhow::anyhow!("script decision invalid: {}", errors.join("; ")))?;

    decisions::apply(state, &plan, candidates, true);
    Ok(())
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

    for head in &snapshot.heads {
        let source = state.source_mut(&head.source, &head.branch);
        source.last_commit = Some(head.commit.clone());
        source.branch = head.branch.clone();
    }

    let known: HashSet<&str> = config.sources.iter().map(|s| s.name.as_str()).collect();
    state.sources.retain(|s| known.contains(s.name.as_str()));

    Ok(())
}

/// One scan per output folder at a time. A lock left by a crashed run is taken over.
struct Lock {
    path: std::path::PathBuf,
}

impl Lock {
    fn acquire(output: &Path) -> Result<Self> {
        std::fs::create_dir_all(output).with_context(|| format!("creating {}", output.display()))?;
        let path = output.join(".crew-docs.lock");

        for _ in 0..2 {
            let created = std::fs::OpenOptions::new().write(true).create_new(true).open(&path);

            match created {
                Ok(mut file) => {
                    std::io::Write::write_all(&mut file, std::process::id().to_string().as_bytes())
                        .context("writing lock file")?;
                    return Ok(Self { path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let pid = std::fs::read_to_string(&path).unwrap_or_default();

                    if process_alive(pid.trim()) {
                        bail!("another crew-docs scan (pid {}) is writing to {}", pid.trim(), output.display());
                    }

                    warn!(pid = pid.trim(), "taking over a lock left by a stopped scan");
                    let _ = std::fs::remove_file(&path);
                }
                Err(e) => return Err(e).context("creating lock file"),
            }
        }

        bail!("could not take the lock in {}", output.display())
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn process_alive(pid: &str) -> bool {
    if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }

    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}
