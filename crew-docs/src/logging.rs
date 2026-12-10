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
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(output.join(LOG_FILE))
        .context("opening log file")?;

    let file_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let file_layer = fmt::layer()
        .json()
        .with_writer(Mutex::new(file))
        .with_filter(file_filter);
    let stderr_layer = fmt::layer()
        .with_writer(std::io::stderr)
        .with_target(false)
        .with_filter(EnvFilter::new("warn"));

    tracing_subscriber::registry()
        .with(file_layer)
        .with(stderr_layer)
        .try_init()
        .ok();

    Ok(())
}
