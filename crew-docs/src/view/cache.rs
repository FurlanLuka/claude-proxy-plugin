//! The map and its search index, loaded once and kept until state.json changes.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use tracing::{info, warn};

use crate::map::model::State;
use crate::map::store::{self, OtherVersion};
use crate::search::index::Index;
use crate::view::api::ApiError;

/// A writing scan saves state.json every few seconds; checking it more often only rebuilds the index
/// for one doc's change at a time.
const RECHECK_EVERY: Duration = Duration::from_secs(1);

/// What tells two versions of state.json apart. An atomic save is a new file, so its inode changes even
/// when the time and size happen to match.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    modified: Option<SystemTime>,
    len: u64,
    inode: u64,
}

fn key_of(meta: &std::fs::Metadata) -> Key {
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(meta);
    #[cfg(not(unix))]
    let inode = 0;

    Key { modified: meta.modified().ok(), len: meta.len(), inode }
}

#[derive(Default)]
struct Cached {
    key: Option<Key>,
    state: Option<Arc<State>>,
    /// Built the first time a search asks for it, for the state above.
    index: Option<Arc<Index>>,
    checked: Option<Instant>,
}

/// The map, and its search index once one is asked for, kept until state.json changes. The sync page
/// polls the state every second during a run; only a search pays for building the index.
#[derive(Default)]
pub struct IndexCache {
    cached: Mutex<Cached>,
}

impl IndexCache {
    pub fn state(&self, output: &Path) -> Result<Arc<State>, ApiError> {
        let mut cached = self.cached.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        fresh(&mut cached, output)
    }

    pub fn get(&self, output: &Path) -> Result<(Arc<State>, Arc<Index>), ApiError> {
        let mut cached = self.cached.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let state = fresh(&mut cached, output)?;

        if let Some(index) = &cached.index {
            return Ok((state, index.clone()));
        }

        let started = Instant::now();
        let index = Arc::new(Index::build(&state));
        info!(docs = index.docs.len(), code = index.code.len(), ms = started.elapsed().as_millis() as u64, "search index built");
        cached.index = Some(index.clone());

        Ok((state, index))
    }
}

/// The cached state, reloaded when state.json changed (looked at no more than once a second).
fn fresh(cached: &mut Cached, output: &Path) -> Result<Arc<State>, ApiError> {
    if let (Some(state), Some(checked)) = (&cached.state, cached.checked) {
        if checked.elapsed() < RECHECK_EVERY {
            return Ok(state.clone());
        }
    }

    let meta = std::fs::metadata(store::state_path(output)).map_err(|_| ApiError::NoMap)?;
    let key = key_of(&meta);
    cached.checked = Some(Instant::now());

    if let (Some(state), true) = (&cached.state, cached.key.as_ref() == Some(&key)) {
        return Ok(state.clone());
    }

    let started = Instant::now();
    let loaded = store::load(output);
    let failure = match &loaded {
        Ok(Some(_)) => None,
        Ok(None) => Some(ApiError::NoMap),
        Err(e) if e.downcast_ref::<OtherVersion>().is_some() => Some(ApiError::OtherVersion),
        Err(_) => Some(ApiError::Unreadable),
    };

    if let Some(failure) = failure {
        // Serving the previous map between failures would flip the page between two answers.
        if let Err(e) = &loaded {
            warn!(error = %format!("{e:#}"), "the map cannot be loaded");
        }

        *cached = Cached::default();
        return Err(failure);
    }

    let Ok(Some(state)) = loaded else { unreachable!("failures returned above") };
    let state = Arc::new(state);
    info!(ms = started.elapsed().as_millis() as u64, "map loaded");
    cached.key = Some(key);
    cached.state = Some(state.clone());
    cached.index = None;

    Ok(state)
}
