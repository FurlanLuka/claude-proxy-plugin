//! One scan per output folder at a time.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;

use anyhow::{bail, Context, Result};

const LOCK_FILE: &str = ".crew-docs.lock";
/// A process started while a scan held the lock (a `git` call) carries the lock for the instant
/// before it becomes that program. A scan that follows straight after waits that instant out; a
/// scan that is really running holds on for minutes.
const TRIES: u32 = 20;
const PAUSE: std::time::Duration = std::time::Duration::from_millis(25);

/// Held for the length of a scan. The operating system owns the lock and releases it when the process
/// ends, however it ends, so a crashed run leaves nothing to clean up and two runs can never both
/// believe the other one is gone.
#[derive(Debug)]
pub struct Lock {
    _file: File,
}

impl Lock {
    pub fn acquire(output: &Path) -> Result<Self> {
        std::fs::create_dir_all(output).with_context(|| format!("creating {}", output.display()))?;
        let path = output.join(LOCK_FILE);
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;

        for _ in 0..TRIES {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(TryLockError::WouldBlock) => std::thread::sleep(PAUSE),
                Err(TryLockError::Error(e)) => return Err(e).with_context(|| format!("locking {}", path.display())),
            }
        }

        bail!("another crew-docs scan is writing to {}", output.display())
    }
}

/// Whether a scan holds `output` now: `Some(true)` while one runs, `Some(false)` when none does (a
/// run that died lets go), `None` when that cannot be told.
pub fn is_held(output: &Path) -> Option<bool> {
    let file = match OpenOptions::new().write(true).open(output.join(LOCK_FILE)) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(false),
        Err(_) => return None,
    };

    // A shared lock: refused while a scan holds the folder, never by another probe.
    match file.try_lock_shared() {
        Ok(()) => Some(false),
        Err(TryLockError::WouldBlock) => Some(true),
        Err(TryLockError::Error(_)) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_scan_is_refused_until_the_first_ends() {
        let dir = tempfile::tempdir().unwrap();
        let first = Lock::acquire(dir.path()).unwrap();

        assert!(Lock::acquire(dir.path()).unwrap_err().to_string().contains("another crew-docs scan"));

        drop(first);

        // A `git` child another test starts at this moment can hold a copy of the lock for an instant.
        let free = (0..TRIES).any(|_| is_held(dir.path()) == Some(false) || { std::thread::sleep(PAUSE); false });
        assert!(free);
        let again = Lock::acquire(dir.path()).unwrap();
        assert_eq!(is_held(dir.path()), Some(true));
        drop(again);

        // The file a finished or crashed run leaves behind does not hold the folder.
        assert!(dir.path().join(LOCK_FILE).exists());
        assert!(Lock::acquire(dir.path()).is_ok());
    }
}
