use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Deserialize;

use crate::git;

pub const CONFIG_FILE: &str = "crew-docs.json";
pub const DEFAULT_OUTPUT: &str = "docs-map";

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    output: Option<String>,
    #[serde(default)]
    sources: Vec<RawSource>,
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default)]
    entry_points: Vec<EntryPointHint>,
    models: Option<RawModels>,
    workers: Option<usize>,
    max_workers: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSource {
    name: Option<String>,
    path: String,
    branch: Option<String>,
    #[serde(default)]
    include: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawModels {
    lead: Option<String>,
    writer: Option<String>,
    small: Option<String>,
    overview: Option<String>,
}

/// A place the script cannot find an entry point by itself, such as a handler a framework registers
/// from config.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EntryPointHint {
    pub source: Option<String>,
    pub file: String,
    pub symbol: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Models {
    pub lead: String,
    pub writer: String,
    pub small: String,
    pub overview: String,
}

impl Default for Models {
    fn default() -> Self {
        Self {
            lead: "claude-opus-5-5".into(),
            writer: "claude-sonnet-5-5".into(),
            small: "claude-haiku-5-5".into(),
            overview: "claude-opus-5-5".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub name: String,
    /// Root of the git checkout.
    pub path: PathBuf,
    /// Branch as configured; resolution may fall back to `origin/<branch>`.
    pub branch: String,
    /// When not empty, only files matching one of these globs are mapped: a way to try one module of a
    /// large repo first.
    pub include: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub output: PathBuf,
    pub sources: Vec<Source>,
    pub exclude: Vec<String>,
    pub entry_points: Vec<EntryPointHint>,
    pub models: Models,
    /// Model calls side by side to start with.
    pub workers: usize,
    /// How far doc writing may climb above that while the service does not push back.
    pub max_workers: usize,
}

/// Model calls that run side by side when the config does not say. Calls wait on the model, not on
/// this machine; a rate limit is retried with a pause.
pub const DEFAULT_WORKERS: usize = 8;
/// The most calls ever run side by side.
pub const MAX_WORKERS: usize = 32;

/// Loads `explicit` if given, else `crew-docs.json` in `cwd`, else the zero-setup default: the git repo
/// at `cwd` following `main` (or `master`), writing into `<repo>/docs-map`.
pub fn load(cwd: &Path, explicit: Option<&Path>) -> Result<Config> {
    let candidate = explicit
        .map(Path::to_path_buf)
        .unwrap_or_else(|| cwd.join(CONFIG_FILE));

    if explicit.is_some() || candidate.exists() {
        let text = std::fs::read_to_string(&candidate)
            .with_context(|| format!("reading config {}", candidate.display()))?;
        let raw: RawConfig = serde_json::from_str(&text)
            .with_context(|| format!("parsing config {}", candidate.display()))?;
        let base = candidate
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| cwd.to_path_buf());

        return from_raw(raw, &base);
    }

    zero_setup(cwd)
}

fn zero_setup(cwd: &Path) -> Result<Config> {
    let root = git::repo_root(cwd).with_context(|| {
        format!(
            "{} is not inside a git repo and has no {CONFIG_FILE}",
            cwd.display()
        )
    })?;

    from_raw(
        RawConfig {
            sources: vec![RawSource {
                name: None,
                path: root.to_string_lossy().into_owned(),
                branch: None,
                include: Vec::new(),
            }],
            output: Some(root.join(DEFAULT_OUTPUT).to_string_lossy().into_owned()),
            ..RawConfig::default()
        },
        cwd,
    )
}

fn from_raw(raw: RawConfig, base: &Path) -> Result<Config> {
    if raw.sources.is_empty() {
        bail!("config lists no sources");
    }

    let mut sources = Vec::new();

    for raw_source in raw.sources {
        let path = base.join(&raw_source.path);
        let root = git::repo_root(&path)
            .with_context(|| format!("source {} is not a git repo", path.display()))?;
        let name = raw_source.name.unwrap_or_else(|| {
            root.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "source".into())
        });
        let branch = match raw_source.branch {
            Some(branch) => branch,
            None => git::default_branch(&root)?,
        };

        if sources.iter().any(|s: &Source| s.name == name) {
            bail!("two sources are named {name}; give them distinct names");
        }

        if name.contains(':') || name.contains('#') {
            bail!("source name {name} may not contain ':' or '#'");
        }

        for pattern in &raw_source.include {
            globset::Glob::new(pattern).with_context(|| format!("bad include glob {pattern:?} in source {name}"))?;
        }

        sources.push(Source {
            name,
            path: root,
            branch,
            include: raw_source.include,
        });
    }

    let output = match raw.output {
        Some(output) => base.join(output),
        None => base.join(DEFAULT_OUTPUT),
    };

    let raw_models = raw.models.unwrap_or_default();
    let defaults = Models::default();
    let workers = raw.workers.unwrap_or(DEFAULT_WORKERS);

    if workers == 0 || workers > MAX_WORKERS {
        bail!("workers must be between 1 and {MAX_WORKERS}, got {workers}");
    }

    // One at a time is a choice (a tight budget, a debugging run): it does not climb unless told to.
    let max_workers = raw.max_workers.unwrap_or(if workers == 1 { 1 } else { (workers * 3).min(MAX_WORKERS) });

    if max_workers < workers || max_workers > MAX_WORKERS {
        bail!("max_workers must be between workers ({workers}) and {MAX_WORKERS}, got {max_workers}");
    }

    for pattern in raw.exclude.iter().chain(raw.entry_points.iter().map(|h| &h.file)) {
        globset::Glob::new(pattern).with_context(|| format!("bad glob {pattern:?} in config"))?;
    }

    for hint in &raw.entry_points {
        if let Some(source) = &hint.source {
            if !sources.iter().any(|s| &s.name == source) {
                bail!("entry_points names unknown source {source}");
            }
        }
    }

    Ok(Config {
        output,
        sources,
        exclude: raw.exclude,
        entry_points: raw.entry_points,
        models: Models {
            lead: raw_models.lead.unwrap_or(defaults.lead),
            writer: raw_models.writer.unwrap_or(defaults.writer),
            small: raw_models.small.unwrap_or(defaults.small),
            overview: raw_models.overview.unwrap_or(defaults.overview),
        },
        workers,
        max_workers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::test_support::init_repo;

    #[test]
    fn relative_paths_resolve_against_config_file() {
        let dir = tempfile::tempdir().unwrap();
        let backend = dir.path().join("backend");
        init_repo(&backend, "main", &[("a.py", "def a():\n    pass\n")]);
        let docs = dir.path().join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::write(
            docs.join(CONFIG_FILE),
            r#"{"output": "out", "sources": [{"path": "../backend"}], "workers": 2}"#,
        )
        .unwrap();

        let config = load(dir.path(), Some(&docs.join(CONFIG_FILE))).unwrap();

        assert_eq!(config.output, docs.join("out"));
        assert_eq!(config.sources[0].name, "backend");
        assert_eq!(config.sources[0].branch, "main");
        assert_eq!(config.workers, 2);
        assert_eq!(config.models, Models::default());
    }

    #[test]
    fn unknown_field_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), r#"{"sorces": []}"#).unwrap();

        let error = load(dir.path(), None).unwrap_err();

        assert!(format!("{error:#}").contains("sorces"));
    }

    #[test]
    fn zero_setup_uses_repo_and_master_fallback() {
        let dir = tempfile::tempdir().unwrap();
        init_repo(dir.path(), "master", &[("a.go", "package a\n")]);
        let nested = dir.path().join("sub");
        std::fs::create_dir_all(&nested).unwrap();

        let config = load(&nested, None).unwrap();
        let root = git::repo_root(dir.path()).unwrap();

        assert_eq!(config.sources.len(), 1);
        assert_eq!(config.sources[0].path, root);
        assert_eq!(config.sources[0].branch, "master");
        assert_eq!(config.output, root.join(DEFAULT_OUTPUT));
    }

    #[test]
    fn duplicate_source_names_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        init_repo(&dir.path().join("a"), "main", &[("x.py", "x = 1\n")]);
        std::fs::write(
            dir.path().join(CONFIG_FILE),
            r#"{"sources": [{"path": "a", "name": "s"}, {"path": "a", "name": "s"}]}"#,
        )
        .unwrap();

        assert!(load(dir.path(), None).is_err());
    }
}
