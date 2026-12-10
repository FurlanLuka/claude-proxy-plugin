use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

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
    server: Option<RawServer>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSource {
    name: Option<String>,
    path: Option<String>,
    url: Option<String>,
    branch: Option<String>,
    #[serde(default)]
    include: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawServer {
    listen: Option<String>,
    #[serde(default)]
    hosts: Vec<String>,
    check_minutes: Option<u64>,
    monthly_budget_dollars: Option<f64>,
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
    /// Where `serve` clones and fetches from. `None` for a checkout someone else keeps current.
    pub url: Option<String>,
}

/// How `crew-docs serve` runs. Only `serve` reads it; the other commands ignore it.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerConfig {
    /// Address the view and the MCP endpoint listen on, exactly: agents keep this URL.
    pub listen: SocketAddr,
    /// Host names the view answers to besides `listen` (a tailnet name), with or without the port.
    pub hosts: Vec<String>,
    pub check_every: Duration,
    /// Dollars a calendar month (UTC) may spend on model calls. Required by `serve`.
    pub monthly_budget: Option<f64>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT)),
            hosts: Vec::new(),
            check_every: Duration::from_secs(DEFAULT_CHECK_MINUTES * 60),
            monthly_budget: None,
        }
    }
}

/// A source `serve` must clone before the config can be loaded in full.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloneTarget {
    pub name: String,
    pub url: String,
    pub path: PathBuf,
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
    pub server: ServerConfig,
}

impl Config {
    /// What decides which of a source's files are mapped: its `include` and the config's `exclude`. The
    /// map records it, so the server can tell when the scope changed with no new commit.
    pub fn scope_of(&self, source: &Source) -> String {
        let mut include = source.include.clone();
        let mut exclude = self.exclude.clone();
        include.sort();
        exclude.sort();

        format!("include={};exclude={}", include.join(","), exclude.join(","))
    }
}

pub const DEFAULT_PORT: u16 = 4777;
const DEFAULT_CHECK_MINUTES: u64 = 5;
/// Clones for sources given only a `url` go here, next to the config.
const CLONES_FOLDER: &str = "repos";

/// Model calls that run side by side when the config does not say. Calls wait on the model, not on
/// this machine; a rate limit is retried with a pause.
pub const DEFAULT_WORKERS: usize = 8;
/// The most calls ever run side by side.
pub const MAX_WORKERS: usize = 32;

/// Loads `explicit` if given, else `crew-docs.json` in `cwd`, else the zero-setup default: the git repo
/// at `cwd` following `main` (or `master`), writing into `<repo>/docs-map`.
pub fn load(cwd: &Path, explicit: Option<&Path>) -> Result<Config> {
    match read_raw(cwd, explicit)? {
        Some((raw, base)) => from_raw(raw, &base),
        None => zero_setup(cwd),
    }
}

/// The sources with a `url`, and where each is cloned. Read before [`load`], which needs the clones to
/// exist.
pub fn clone_targets(cwd: &Path, explicit: Option<&Path>) -> Result<Vec<CloneTarget>> {
    let Some((raw, base)) = read_raw(cwd, explicit)? else { return Ok(Vec::new()) };
    let mut targets: Vec<CloneTarget> = Vec::new();

    for source in &raw.sources {
        let Some(url) = &source.url else { continue };
        check_url(url)?;
        let target = CloneTarget { name: source_name(source, None), url: url.clone(), path: source_path(source, &base)? };

        if let Some(other) = targets.iter().find(|t| t.path == target.path) {
            bail!("sources {} and {} would share the clone {}; give them distinct names", other.name, target.name, target.path.display());
        }

        targets.push(target);
    }

    Ok(targets)
}

/// What `serve` needs beyond a scan, checked from the config file before anything is cloned: a budget,
/// and every source given only as a `url`. The server moves each clone's local branch to the remote's,
/// so it must own the clone: a `path` could point at someone's own checkout. Returns the budget.
pub fn check_serve(cwd: &Path, explicit: Option<&Path>) -> Result<f64> {
    let Some((raw, _)) = read_raw(cwd, explicit)? else {
        bail!("serve needs a {CONFIG_FILE} in this folder (or --config) listing each source's url");
    };

    for source in &raw.sources {
        let name = source_name(source, None);

        if source.url.is_none() {
            bail!("source {name} has no \"url\": serve keeps its own clones and fetches them, so give every source the repo's url");
        }

        if source.path.is_some() {
            bail!("source {name} has a \"path\": serve clones into {CLONES_FOLDER}/ itself and moves the clone's branch on every fetch, so it never uses a checkout someone works in. Remove \"path\"");
        }
    }

    match server_from_raw(raw.server)?.monthly_budget {
        Some(budget) => Ok(budget),
        None => bail!("serve spends without anyone watching: set \"server\": {{ \"monthly_budget_dollars\": … }} in {CONFIG_FILE}"),
    }
}

fn read_raw(cwd: &Path, explicit: Option<&Path>) -> Result<Option<(RawConfig, PathBuf)>> {
    let candidate = explicit
        .map(Path::to_path_buf)
        .unwrap_or_else(|| cwd.join(CONFIG_FILE));

    if explicit.is_none() && !candidate.exists() {
        return Ok(None);
    }

    let text = std::fs::read_to_string(&candidate)
        .with_context(|| format!("reading config {}", candidate.display()))?;
    let raw: RawConfig = serde_json::from_str(&text)
        .with_context(|| format!("parsing config {}", candidate.display()))?;
    let base = candidate
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| cwd.to_path_buf());

    Ok(Some((raw, base)))
}

/// A configured name, else the folder's or the repo's own name.
fn source_name(raw: &RawSource, root: Option<&Path>) -> String {
    if let Some(name) = &raw.name {
        return name.clone();
    }

    let from_root = root.and_then(|r| r.file_name()).map(|n| n.to_string_lossy().into_owned());
    let from_url = raw.url.as_deref().and_then(|url| {
        url.trim_end_matches('/')
            .rsplit(['/', ':'])
            .next()
            .map(|last| last.trim_end_matches(".git").to_string())
            .filter(|n| !n.is_empty())
    });

    from_root.or(from_url).unwrap_or_else(|| "source".into())
}

fn source_path(raw: &RawSource, base: &Path) -> Result<PathBuf> {
    match (&raw.path, &raw.url) {
        (Some(path), _) => Ok(base.join(path)),
        (None, Some(_)) => Ok(base.join(CLONES_FOLDER).join(crate::util::slugify(&source_name(raw, None)))),
        (None, None) => bail!("a source needs a \"path\" or a \"url\""),
    }
}

/// A url is handed to git and can end up in an error message, a log or the status page, so it may not
/// carry a password or token. Credentials come from git's own setup: an SSH key or a credential helper.
fn check_url(url: &str) -> Result<()> {
    if url.starts_with('-') || url.chars().any(char::is_whitespace) {
        bail!("source url {url:?} is not a repo url");
    }

    if let Some((scheme, rest)) = url.split_once("://") {
        let authority = rest.split('/').next().unwrap_or("");

        if let Some((user, _)) = authority.rsplit_once('@') {
            if user.contains(':') || scheme.starts_with("http") {
                bail!("source url for {} carries credentials; use an SSH deploy key or a git credential helper instead", authority.rsplit('@').next().unwrap_or(""));
            }
        }
    }

    Ok(())
}

fn server_from_raw(raw: Option<RawServer>) -> Result<ServerConfig> {
    let raw = raw.unwrap_or_default();
    let defaults = ServerConfig::default();
    let listen = match raw.listen {
        Some(text) => text.parse().with_context(|| format!("server.listen {text:?} is not an address like 100.64.0.1:4777"))?,
        None => defaults.listen,
    };
    let minutes = raw.check_minutes.unwrap_or(DEFAULT_CHECK_MINUTES);

    if !(1..=1440).contains(&minutes) {
        bail!("server.check_minutes must be between 1 and 1440, got {minutes}");
    }

    if let Some(budget) = raw.monthly_budget_dollars {
        if !budget.is_finite() || budget <= 0.0 {
            bail!("server.monthly_budget_dollars must be above 0, got {budget}");
        }
    }

    if let Some(host) = raw.hosts.iter().find(|h| h.is_empty() || h.contains(['/', ' ', '@'])) {
        bail!("server.hosts entry {host:?} is not a host name");
    }

    Ok(ServerConfig {
        listen,
        hosts: raw.hosts,
        check_every: Duration::from_secs(minutes * 60),
        monthly_budget: raw.monthly_budget_dollars,
    })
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
                path: Some(root.to_string_lossy().into_owned()),
                url: None,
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
        if let Some(url) = &raw_source.url {
            check_url(url)?;
        }

        let path = source_path(&raw_source, base)?;
        let root = match git::repo_root(&path) {
            Ok(root) => root,
            Err(_) if raw_source.url.is_some() => {
                bail!("source {} is not cloned yet: crew-docs serve clones it on start", path.display())
            }
            Err(e) => return Err(e).with_context(|| format!("source {} is not a git repo", path.display())),
        };
        let name = source_name(&raw_source, raw_source.path.as_ref().map(|_| root.as_path()));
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

        if branch.starts_with('-') || branch.chars().any(|c| c.is_whitespace() || c == ':') {
            bail!("branch {branch:?} of source {name} is not a branch name");
        }

        for pattern in &raw_source.include {
            globset::Glob::new(pattern).with_context(|| format!("bad include glob {pattern:?} in source {name}"))?;
        }

        sources.push(Source {
            name,
            path: root,
            branch,
            include: raw_source.include,
            url: raw_source.url,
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
        server: server_from_raw(raw.server)?,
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

    fn write_config(dir: &Path, json: &str) {
        std::fs::write(dir.join(CONFIG_FILE), json).unwrap();
    }

    #[test]
    fn a_url_source_is_cloned_into_repos_named_after_the_repo() {
        let dir = tempfile::tempdir().unwrap();
        write_config(dir.path(), r#"{"sources": [{"url": "git@github.com:acme/billing-api.git"}, {"url": "https://github.com/acme/ios", "name": "app"}]}"#);

        let targets = clone_targets(dir.path(), None).unwrap();

        assert_eq!(targets[0].name, "billing-api");
        assert_eq!(targets[0].path, dir.path().join("repos/billing-api"));
        assert_eq!(targets[1].path, dir.path().join("repos/app"));
    }

    #[test]
    fn a_url_source_loads_once_its_clone_exists() {
        let dir = tempfile::tempdir().unwrap();
        write_config(dir.path(), r#"{"sources": [{"url": "git@github.com:acme/api.git"}], "server": {"monthly_budget_dollars": 50}}"#);

        let error = load(dir.path(), None).unwrap_err();
        assert!(format!("{error:#}").contains("not cloned yet"), "{error:#}");

        init_repo(&dir.path().join("repos/api"), "main", &[("a.py", "x = 1\n")]);
        let config = load(dir.path(), None).unwrap();

        assert_eq!(config.sources[0].name, "api");
        assert_eq!(config.sources[0].url.as_deref(), Some("git@github.com:acme/api.git"));
        assert_eq!(check_serve(dir.path(), None).unwrap(), 50.0);
    }

    #[test]
    fn urls_with_credentials_are_refused() {
        for url in ["https://x-access-token:ghp_abc@github.com/acme/api.git", "https://ghp_abc@github.com/acme/api.git", "ssh://git:secret@host/repo.git", "--upload-pack=touch"] {
            let dir = tempfile::tempdir().unwrap();
            write_config(dir.path(), &format!(r#"{{"sources": [{{"url": "{url}"}}]}}"#));

            assert!(clone_targets(dir.path(), None).is_err(), "{url}");
        }

        for url in ["git@github.com:acme/api.git", "ssh://git@host/repo.git", "https://github.com/acme/api.git"] {
            assert!(check_url(url).is_ok(), "{url}");
        }
    }

    #[test]
    fn two_sources_cannot_share_a_clone() {
        let dir = tempfile::tempdir().unwrap();
        write_config(dir.path(), r#"{"sources": [{"url": "git@h:a/one.git", "name": "api.v1"}, {"url": "git@h:b/two.git", "name": "api-v1"}]}"#);

        let error = clone_targets(dir.path(), None).unwrap_err().to_string();

        assert!(error.contains("share the clone"), "{error}");
    }

    #[test]
    fn serve_needs_a_budget_and_sources_it_clones_itself() {
        let dir = tempfile::tempdir().unwrap();
        let cases = [
            (r#"{"sources": [{"path": "api"}], "server": {"monthly_budget_dollars": 10}}"#, "no \"url\""),
            (r#"{"sources": [{"path": "../work", "url": "git@host:acme/api.git"}], "server": {"monthly_budget_dollars": 10}}"#, "has a \"path\""),
            (r#"{"sources": [{"url": "git@host:acme/api.git"}]}"#, "monthly_budget_dollars"),
            (r#"{"sources": [{"url": "git@host:acme/api.git"}], "server": {"monthly_budget_dollars": -1}}"#, "above 0"),
            (r#"{"sources": [{"url": "git@host:acme/api.git"}], "server": {"monthly_budget_dollars": 5, "listen": "nowhere"}}"#, "server.listen"),
        ];

        for (json, expected) in cases {
            write_config(dir.path(), json);
            let error = check_serve(dir.path(), None).unwrap_err().to_string();

            assert!(error.contains(expected), "{json}: {error}");
        }

        let empty = tempfile::tempdir().unwrap();
        assert!(check_serve(empty.path(), None).is_err(), "no config at all");
    }

    #[test]
    fn server_settings_are_read_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        init_repo(&dir.path().join("api"), "main", &[("a.py", "x = 1\n")]);
        write_config(
            dir.path(),
            r#"{"sources": [{"path": "api"}], "server": {"listen": "100.64.0.7:4800", "hosts": ["docs.tail.ts.net"], "check_minutes": 2}}"#,
        );

        let server = load(dir.path(), None).unwrap().server;

        assert_eq!(server.listen.to_string(), "100.64.0.7:4800");
        assert_eq!(server.hosts, vec!["docs.tail.ts.net"]);
        assert_eq!(server.check_every, Duration::from_secs(120));

        for bad in [r#"{"listen": "nowhere"}"#, r#"{"check_minutes": 0}"#, r#"{"monthly_budget_dollars": -1}"#, r#"{"hosts": ["a b"]}"#] {
            write_config(dir.path(), &format!(r#"{{"sources": [{{"path": "api"}}], "server": {bad}}}"#));
            assert!(load(dir.path(), None).is_err(), "{bad}");
        }
    }
}
