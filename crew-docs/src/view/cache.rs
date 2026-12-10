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
    loaded: Option<(Arc<State>, Arc<Index>)>,
    checked: Option<Instant>,
}

/// The map and its search index, kept until state.json changes.
#[derive(Default)]
pub struct IndexCache {
    cached: Mutex<Cached>,
}

impl IndexCache {
    pub fn get(&self, output: &Path) -> Result<(Arc<State>, Arc<Index>), ApiError> {
        let mut cached = self.cached.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        if let (Some(loaded), Some(checked)) = (&cached.loaded, cached.checked) {
            if checked.elapsed() < RECHECK_EVERY {
                return Ok(loaded.clone());
            }
        }

        let meta = std::fs::metadata(store::state_path(output)).map_err(|_| ApiError::NoMap)?;
        let key = key_of(&meta);
        cached.checked = Some(Instant::now());

        if let (Some(loaded), true) = (&cached.loaded, cached.key.as_ref() == Some(&key)) {
            return Ok(loaded.clone());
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
                warn!(error = %format!("{e:#}"), "the map cannot be loaded for search");
            }

            cached.key = None;
            cached.loaded = None;
            return Err(failure);
        }

        let Ok(Some(state)) = loaded else { unreachable!("failures returned above") };
        let index = Index::build(&state);
        info!(docs = index.docs.len(), code = index.code.len(), ms = started.elapsed().as_millis() as u64, "search index built");

        let loaded = (Arc::new(state), Arc::new(index));
        cached.key = Some(key);
        cached.loaded = Some(loaded.clone());

        Ok(loaded)
    }
}

