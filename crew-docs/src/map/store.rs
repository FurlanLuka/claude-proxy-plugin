use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use tracing::info;

use crate::map::model::{EntryKind, State, STATE_VERSION};
use crate::util::slugify;

pub const STATE_FILE: &str = "state.json";
pub const OVERVIEW_FILE: &str = "overview.md";

pub fn state_path(output: &Path) -> PathBuf {
    output.join(STATE_FILE)
}

/// The map was written by a crew-docs that keeps its state differently.
#[derive(Debug, thiserror::Error)]
#[error("{} was written by another crew-docs version ({found}, expected {STATE_VERSION}); move it away to rescan", path.display())]
pub struct OtherVersion {
    pub path: PathBuf,
    pub found: u32,
}

pub fn load(output: &Path) -> Result<Option<State>> {
    let path = state_path(output);

    if !path.exists() {
        return Ok(None);
    }

    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;

    // The version first: another version's state may not parse as this one's at all.
    #[derive(serde::Deserialize)]
    struct Versioned {
        version: u32,
    }

    if let Ok(Versioned { version }) = serde_json::from_str::<Versioned>(&text) {
        if version != STATE_VERSION {
            return Err(OtherVersion { path, found: version }.into());
        }
    }

    let state: State =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;

    Ok(Some(state))
}

/// Write to a temp file in the same folder, then rename: a reader (the app) never sees half a
/// file, and a crash leaves the previous version intact.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }

    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;

    Ok(())
}

/// What a map's `.gitignore` must hold: the log, the lock and half-written files.
const IGNORED: [&str; 3] = ["crew-docs.log", ".crew-docs.lock", "*.tmp-*"];

/// Keeps the log, the lock and half-written files out of git, whoever commits the map. Lines someone
/// added to the map's `.gitignore` stay.
pub fn write_gitignore(output: &Path) -> Result<()> {
    let path = output.join(".gitignore");
    let existing = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        // Rewriting a file that could not be read would lose what is in it.
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let missing: Vec<&str> = IGNORED.iter().copied().filter(|entry| !existing.lines().any(|l| l.trim() == *entry)).collect();

    if missing.is_empty() {
        return Ok(());
    }

    let mut text = existing;

    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }

    for entry in missing {
        text.push_str(entry);
        text.push('\n');
    }

    write_atomic(&path, text.as_bytes())
}

pub fn save_state(output: &Path, state: &State) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(state).context("serializing state")?;
    write_atomic(&state_path(output), &bytes)
}

/// Where an entry's doc lives. Slugs are re-checked here so nothing outside `output` is ever touched.
pub fn doc_path(output: &Path, kind: EntryKind, slug: &str) -> Result<PathBuf> {
    if slug.is_empty() || slugify(slug) != slug {
        bail!("refusing unsafe entry slug {slug:?}");
    }

    Ok(output.join(kind.folder()).join(format!("{slug}.md")))
}

/// Writes only when the content differs, so unchanged docs keep their bytes and timestamps.
pub fn write_doc(output: &Path, kind: EntryKind, slug: &str, content: &str) -> Result<bool> {
    let path = doc_path(output, kind, slug)?;

    if std::fs::read_to_string(&path).ok().as_deref() == Some(content) {
        return Ok(false);
    }

    write_atomic(&path, content.as_bytes())?;
    Ok(true)
}

pub fn delete_doc(output: &Path, kind: EntryKind, slug: &str) -> Result<()> {
    let path = doc_path(output, kind, slug)?;

    if path.exists() {
        std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        info!(slug, path = %path.display(), "removed doc of empty entry");
    }

    Ok(())
}

pub const AREAS_FOLDER: &str = "areas";

/// Where an area's page lives; the same slug check as entry docs.
pub fn area_path(output: &Path, slug: &str) -> Result<PathBuf> {
    if slug.is_empty() || slugify(slug) != slug {
        bail!("refusing unsafe area slug {slug:?}");
    }

    Ok(output.join(AREAS_FOLDER).join(format!("{slug}.md")))
}

pub fn write_area(output: &Path, slug: &str, content: &str) -> Result<bool> {
    let path = area_path(output, slug)?;

    if std::fs::read_to_string(&path).ok().as_deref() == Some(content) {
        return Ok(false);
    }

    write_atomic(&path, content.as_bytes())?;
    Ok(true)
}

pub fn delete_area(output: &Path, slug: &str) -> Result<()> {
    let path = area_path(output, slug)?;

    if path.exists() {
        std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
    }

    Ok(())
}

/// Where a feature's page lives: in a folder named after its area, beside the area's own page. Both
/// halves of the id get the same slug check as entry docs.
pub fn feature_path(output: &Path, id: &str) -> Result<PathBuf> {
    match id.split_once('/') {
        Some((area, feature)) if [area, feature].iter().all(|slug| !slug.is_empty() && slugify(slug) == *slug) => {
            Ok(output.join(AREAS_FOLDER).join(area).join(format!("{feature}.md")))
        }
        _ => bail!("refusing unsafe feature id {id:?}"),
    }
}

pub fn write_feature(output: &Path, id: &str, content: &str) -> Result<bool> {
    let path = feature_path(output, id)?;

    if std::fs::read_to_string(&path).ok().as_deref() == Some(content) {
        return Ok(false);
    }

    write_atomic(&path, content.as_bytes())?;
    Ok(true)
}

/// Removes a feature's page, and its area's folder once the last page in it is gone.
pub fn delete_feature(output: &Path, id: &str) -> Result<()> {
    let path = feature_path(output, id)?;

    if path.exists() {
        std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
    }

    if let Some(folder) = path.parent() {
        // Fails while other pages are in it, which is when it should stay.
        let _ = std::fs::remove_dir(folder);
    }

    Ok(())
}

pub fn write_overview(output: &Path, content: &str) -> Result<()> {
    write_atomic(&output.join(OVERVIEW_FILE), content.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trips_and_rejects_other_versions() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::new();
        state.add_calls("2026-12-08", 10, 5, 0.01, 1);

        save_state(dir.path(), &state).unwrap();
        let loaded = load(dir.path()).unwrap().unwrap();

        assert_eq!(loaded.tokens["2026-12-08"].calls, 1);

        state.version = 99;
        save_state(dir.path(), &state).unwrap();
        assert!(load(dir.path()).is_err());
    }

    #[test]
    fn docs_stay_inside_output() {
        let dir = tempfile::tempdir().unwrap();

        assert!(doc_path(dir.path(), EntryKind::Feature, "../x").is_err());
        assert!(doc_path(dir.path(), EntryKind::Feature, "a/b").is_err());
        assert!(write_doc(dir.path(), EntryKind::System, "mail", "x").unwrap());
        assert!(!write_doc(dir.path(), EntryKind::System, "mail", "x").unwrap());
        delete_doc(dir.path(), EntryKind::System, "mail").unwrap();
        assert!(!dir.path().join("systems/mail.md").exists());
        assert!(area_path(dir.path(), "../x").is_err());
        assert!(write_area(dir.path(), "b2b", "x").unwrap());
        delete_area(dir.path(), "b2b").unwrap();
        assert!(!dir.path().join("areas/b2b.md").exists());
    }

    #[test]
    fn feature_pages_live_in_their_areas_folder_and_take_it_with_them() {
        let dir = tempfile::tempdir().unwrap();

        for id in ["bookings", "bookings/", "/waitlist", "../x/waitlist", "bookings/../x", "bookings/a/b", "Bookings/waitlist"] {
            assert!(feature_path(dir.path(), id).is_err(), "{id}");
        }

        assert!(write_feature(dir.path(), "bookings/waitlist", "x").unwrap());
        assert!(!write_feature(dir.path(), "bookings/waitlist", "x").unwrap());
        assert!(write_feature(dir.path(), "bookings/table-booking", "y").unwrap());
        assert!(dir.path().join("areas/bookings/waitlist.md").exists());

        delete_feature(dir.path(), "bookings/waitlist").unwrap();
        assert!(dir.path().join("areas/bookings/table-booking.md").exists(), "the folder stays while a page is in it");

        delete_feature(dir.path(), "bookings/table-booking").unwrap();
        delete_feature(dir.path(), "bookings/table-booking").unwrap();
        assert!(!dir.path().join("areas/bookings").exists());
    }

    #[test]
    fn missing_state_is_none() {
        let dir = tempfile::tempdir().unwrap();

        assert!(load(dir.path()).unwrap().is_none());
    }

    #[test]
    fn the_gitignore_gains_what_it_misses_and_keeps_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".gitignore"), "drafts/\ncrew-docs.log").unwrap();

        write_gitignore(dir.path()).unwrap();
        write_gitignore(dir.path()).unwrap();

        assert_eq!(std::fs::read_to_string(dir.path().join(".gitignore")).unwrap(), "drafts/\ncrew-docs.log\n.crew-docs.lock\n*.tmp-*\n");
    }
}
