//! What every step of a run shares: its options, the parsed sources, and saving progress.

use std::path::Path;

use anyhow::Result;

use crate::agents::checker::Checker;
use crate::agents::llm::Llm;
use crate::graph::entry_points::EntryPoint;
use crate::graph::links::SignalMatch;
use crate::graph::reach::{Corpus, Graph};
use crate::map::model::{Mapping, State};
use crate::map::store;
use crate::pipeline::cost::CostGate;
use crate::util::now_ms;

pub type Progress<'a> = &'a (dyn Fn(&str) + Sync);

pub struct ScanOptions<'a> {
    /// `None` maps without any model call (`--map-only`).
    pub llm: Option<&'a dyn Llm>,
    pub progress: Progress<'a>,
    /// Asks before spending; `None` spends without asking (tests, evals).
    pub gate: Option<&'a CostGate<'a>>,
    /// Size of one boundary part in characters; `None` uses `lead::CHUNK_CHARS`. Evals set it low so a
    /// small fixture is decided in several parts, as a large repo is.
    pub part_chars: Option<usize>,
    /// A decision model for the second look at new boundaries; `None` goes by folders alone.
    pub checker: Option<&'a dyn Checker>,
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

pub fn save(output: &Path, state: &mut State) -> Result<()> {
    state.run.updated_ms = now_ms();
    store::save_state(output, state)
}

/// Moves the run to one of the [`crate::map::model::STEPS`]; drawing boundaries also says which part.
pub fn set_step(state: &mut State, step: u8, mapping: Option<Mapping>) {
    state.run.step = step;
    state.run.mapping = mapping;
}

pub fn set_phase(output: &Path, state: &mut State, phase: &str) -> Result<()> {
    state.run.phase = phase.into();
    save(output, state)
}
