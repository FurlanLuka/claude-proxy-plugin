use std::fs::OpenOptions;
use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result};
use tracing_subscriber::{fmt, prelude::*, EnvFilter};

pub const LOG_FILE: &str = "crew-docs.log";

/// Structured JSON logs at info (or `RUST_LOG`) go to `<output>/crew-docs.log`; only warnings and errors
/// reach the terminal, so the progress lines stay readable.
pub fn init(output: &Path) -> Result<()> {
    std::fs::create_dir_all(output)
        .with_context(|| format!("creating output folder {}", output.display()))?;
    let file = open_log(output)?;
    install(Some(file));

    Ok(())
}

/// Like [`init`], but a log file that cannot be opened (a map nobody may write to) leaves warnings on
/// the terminal only. Returns why there is no file log, if there is none.
pub fn init_or_terminal(output: &Path) -> Option<anyhow::Error> {
    match open_log(output) {
        Ok(file) => {
            install(Some(file));
            None
        }
        Err(e) => {
            install(None);
            Some(e)
        }
    }
}

fn open_log(output: &Path) -> Result<std::fs::File> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(output.join(LOG_FILE))
        .context("opening log file")
}

fn install(file: Option<std::fs::File>) {
    let file_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let file_layer = file.map(|file| fmt::layer().json().with_writer(Mutex::new(file)).with_filter(file_filter));
    let stderr_layer = fmt::layer()
        .with_writer(std::io::stderr)
        .with_target(false)
        .with_filter(EnvFilter::new("warn"));

    tracing_subscriber::registry()
        .with(file_layer)
        .with(stderr_layer)
        .try_init()
        .ok();
}
