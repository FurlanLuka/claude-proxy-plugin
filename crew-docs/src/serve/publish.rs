//! Commits the map after a run and pushes it when the map's repo has a remote. The map's folder gets a
//! repo of its own when it is not inside one; inside someone's bigger repo only the map's own files
//! are committed.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use tracing::{info, warn};

use crate::git;
use crate::map::store;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Published {
    pub committed: bool,
    pub unpushed: u64,
    /// The push failed or cannot happen; the commits stay local and the next check tries again.
    pub push_error: Option<String>,
}

/// Commits whatever changed under `output` with `message`, then pushes what origin lacks. Only a map
/// with a repo of its own is pushed: in a bigger repo the branch also carries its owner's commits,
/// which are not the server's to publish.
pub fn publish(output: &Path, message: &str, push_timeout: Duration) -> Result<Published> {
    let (root, path) = repo_of(output)?;
    let mut published = Published::default();
    // The log exists from the server's start, before any scan has written the map's .gitignore.
    store::write_gitignore(output)?;

    if git::has_changes(&root, &path)? {
        git::commit_path(&root, &path, message)?;
        published.committed = true;
        info!(root = %root.display(), message, "committed the map");
    }

    if path != "." || !git::has_remote(&root, "origin") {
        return Ok(published);
    }

    let Ok(branch) = git::current_branch(&root) else {
        published.push_error = Some("the map's repo is not on a branch (detached HEAD), so nothing is pushed".into());
        return Ok(published);
    };

    if git::unpushed(&root, &branch)? > 0 {
        if let Err(error) = git::push(&root, &branch, push_timeout) {
            warn!(%error, "pushing the map failed; the next check tries again");
            published.push_error = Some(format!("{error:#}"));
        }
    }

    published.unpushed = git::unpushed(&root, &branch)?;
    Ok(published)
}

/// The repo the map lives in and the map's folder inside it, making the folder a repo if it is in none.
fn repo_of(output: &Path) -> Result<(PathBuf, String)> {
    std::fs::create_dir_all(output).with_context(|| format!("creating {}", output.display()))?;
    let output = output.canonicalize().with_context(|| format!("resolving {}", output.display()))?;

    if git::is_outside_any_repo(&output)? {
        git::init(&output)?;
    }

    let root = git::repo_root(&output)?;
    let relative = output.strip_prefix(&root).context("the map is outside its own repo")?;
    let path = match relative.to_string_lossy().as_ref() {
        "" => ".".to_string(),
        other => other.to_string(),
    };

    Ok((root, path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::test_support::{commit_files, init_repo, run};
    use std::process::Command;

    const TIMEOUT: Duration = Duration::from_secs(30);

    fn git_out(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn committed_files(dir: &Path) -> Vec<String> {
        git_out(dir, &["ls-tree", "-r", "--name-only", "HEAD"]).lines().map(String::from).collect()
    }

    fn write(dir: &Path, path: &str, text: &str) {
        let full = dir.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }

    /// A map folder as a scan leaves it, log and lock included.
    fn map_files(map: &Path) {
        write(map, ".gitignore", "crew-docs.log\n.crew-docs.lock\n*.tmp-*\n");
        write(map, "state.json", "{}");
        write(map, "overview.md", "# Map overview\n");
        write(map, "features/tasks.md", "# Tasks\n");
        write(map, "crew-docs.log", "log line\n");
        write(map, ".crew-docs.lock", "");
    }

    #[test]
    fn a_map_in_no_repo_gets_its_own_and_is_committed_without_log_or_lock() {
        let dir = tempfile::tempdir().unwrap();
        let map = dir.path().join("map");
        map_files(&map);

        let published = publish(&map, "Update docs: api@abc1234", TIMEOUT).unwrap();
        let files = committed_files(&map);

        assert!(published.committed);
        assert_eq!(published.unpushed, 0);
        assert!(files.contains(&"state.json".to_string()) && files.contains(&"features/tasks.md".to_string()), "{files:?}");
        assert!(!files.iter().any(|f| f == "crew-docs.log" || f == ".crew-docs.lock"), "{files:?}");
        assert_eq!(git_out(&map, &["log", "-1", "--format=%an %s"]), "crew-docs Update docs: api@abc1234");
    }

    #[test]
    fn the_log_is_never_committed_even_before_a_scan_wrote_the_gitignore() {
        let dir = tempfile::tempdir().unwrap();
        let map = dir.path().join("map");
        write(&map, "crew-docs.log", "server started\n");
        write(&map, "state.json", "{}");

        publish(&map, "first", TIMEOUT).unwrap();

        assert!(!committed_files(&map).contains(&"crew-docs.log".to_string()), "{:?}", committed_files(&map));
    }

    #[test]
    fn a_folder_git_cannot_read_is_an_error_not_a_new_repo() {
        let dir = tempfile::tempdir().unwrap();
        let map = dir.path().join("docs-map");
        write(&map, "overview.md", "# Map\n");
        std::fs::write(map.join(".git"), "gitdir: /no/such/place\n").unwrap();

        assert!(publish(&map, "Update docs", TIMEOUT).is_err());
        assert_eq!(std::fs::read_to_string(map.join(".git")).unwrap(), "gitdir: /no/such/place\n");
    }

    #[test]
    fn nothing_changed_means_no_commit() {
        let dir = tempfile::tempdir().unwrap();
        let map = dir.path().join("map");
        map_files(&map);
        publish(&map, "first", TIMEOUT).unwrap();

        let published = publish(&map, "second", TIMEOUT).unwrap();

        assert!(!published.committed);
        assert_eq!(git_out(&map, &["rev-list", "--count", "HEAD"]), "1");
    }

    #[test]
    fn a_removed_doc_is_removed_in_the_commit() {
        let dir = tempfile::tempdir().unwrap();
        let map = dir.path().join("map");
        map_files(&map);
        publish(&map, "first", TIMEOUT).unwrap();
        std::fs::remove_file(map.join("features/tasks.md")).unwrap();

        assert!(publish(&map, "second", TIMEOUT).unwrap().committed);
        assert!(!committed_files(&map).contains(&"features/tasks.md".to_string()));
    }

    #[test]
    fn inside_a_bigger_repo_only_the_map_is_committed_and_nothing_is_pushed() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let remote = elsewhere.path().join("team.git");
        run(elsewhere.path(), &["init", "-q", "--bare", "team.git"]);
        init_repo(dir.path(), "main", &[("crew-docs.json", "{}"), ("wip.txt", "someone's unpushed work\n")]);
        run(dir.path(), &["remote", "add", "origin", &remote.to_string_lossy()]);
        let map = dir.path().join("map");
        map_files(&map);
        write(dir.path(), "notes.txt", "someone's own work\n");
        write(dir.path(), "crew-docs.json", "{\"edited\": true}");
        run(dir.path(), &["add", "crew-docs.json"]);

        let published = publish(&map, "Update docs", TIMEOUT).unwrap();
        let last_commit = git_out(dir.path(), &["show", "--name-only", "--format=", "HEAD"]);

        assert!(published.committed);
        assert!(last_commit.lines().all(|f| f.starts_with("map/")), "{last_commit}");
        assert_eq!(git_out(&remote, &["rev-list", "--all", "--count"]), "0", "nothing of theirs is pushed");
        assert!(git_out(dir.path(), &["status", "--porcelain"]).contains("notes.txt"));
        assert!(git_out(dir.path(), &["diff", "--cached", "--name-only"]).contains("crew-docs.json"));
    }

    #[test]
    fn commits_are_pushed_and_a_failed_push_is_caught_up_later() {
        let dir = tempfile::tempdir().unwrap();
        let remote = dir.path().join("docs.git");
        run(dir.path(), &["init", "-q", "--bare", "docs.git"]);
        let map = dir.path().join("map");
        map_files(&map);
        publish(&map, "first", TIMEOUT).unwrap();
        run(&map, &["remote", "add", "origin", &remote.to_string_lossy()]);

        let published = publish(&map, "nothing new", TIMEOUT).unwrap();
        assert_eq!((published.push_error.clone(), published.unpushed), (None, 0));

        let parked = dir.path().join("parked.git");
        std::fs::rename(&remote, &parked).unwrap();
        write(&map, "features/tasks.md", "# Tasks\n\nchanged\n");
        let failed = publish(&map, "second", TIMEOUT).unwrap();
        assert!(failed.committed);
        assert!(failed.push_error.is_some());
        assert_eq!(failed.unpushed, 1);

        std::fs::rename(&parked, &remote).unwrap();
        write(&map, "overview.md", "# Map overview\n\nchanged\n");
        let caught_up = publish(&map, "third", TIMEOUT).unwrap();
        let branch = git_out(&map, &["symbolic-ref", "--short", "HEAD"]);

        assert_eq!((caught_up.push_error, caught_up.unpushed), (None, 0));
        assert_eq!(git_out(&remote, &["rev-parse", &branch]), git_out(&map, &["rev-parse", "HEAD"]));
    }

    #[test]
    fn a_map_repo_on_a_detached_head_commits_and_says_why_it_cannot_push() {
        let dir = tempfile::tempdir().unwrap();
        run(dir.path(), &["init", "-q", "--bare", "docs.git"]);
        let map = dir.path().join("map");
        map_files(&map);
        publish(&map, "first", TIMEOUT).unwrap();
        run(&map, &["remote", "add", "origin", &dir.path().join("docs.git").to_string_lossy()]);
        run(&map, &["checkout", "-q", "--detach"]);
        write(&map, "overview.md", "# Map overview\n\nchanged\n");

        let published = publish(&map, "second", TIMEOUT).unwrap();

        assert!(published.committed);
        assert!(published.push_error.unwrap().contains("detached HEAD"));
    }

    #[test]
    fn a_push_waiting_with_nothing_new_to_commit_is_still_sent() {
        let dir = tempfile::tempdir().unwrap();
        let remote = dir.path().join("docs.git");
        run(dir.path(), &["init", "-q", "--bare", "docs.git"]);
        let map = dir.path().join("map");
        map_files(&map);
        publish(&map, "first", TIMEOUT).unwrap();
        commit_files(&map, &[("features/extra.md", "# Extra\n")], "made by hand");
        run(&map, &["remote", "add", "origin", &remote.to_string_lossy()]);

        let published = publish(&map, "nothing new", TIMEOUT).unwrap();

        assert!(!published.committed);
        assert_eq!(published.unpushed, 0);
        assert_eq!(git_out(&remote, &["rev-list", "--all", "--count"]), "2");
    }
}
