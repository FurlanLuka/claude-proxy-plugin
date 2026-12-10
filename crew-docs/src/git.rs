use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use tracing::{debug, info};

/// Every git call goes through here: no shell, arguments passed as a list.
fn git(dir: &Path, args: &[&str]) -> Result<String> {
    debug!(dir = %dir.display(), ?args, "git");
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .with_context(|| format!("running git {}", args.join(" ")))?;

    if !output.status.success() {
        bail!(
            "git {} failed in {}: {}",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Whether `dir` is inside no git repo at all. Any other reason git cannot answer (a folder owned by
/// someone else, a broken repo) is an error: it must not be taken for "no repo here".
pub fn is_outside_any_repo(dir: &Path) -> Result<bool> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--show-toplevel"])
        .env("LC_ALL", "C")
        .output()
        .context("running git rev-parse --show-toplevel")?;

    if output.status.success() {
        return Ok(false);
    }

    let stderr = String::from_utf8_lossy(&output.stderr);

    // Git's wording for "no repo here or above"; a broken or unreadable repo words it differently.
    if stderr.contains("not a git repository (or any") {
        return Ok(true);
    }

    bail!("git cannot tell which repo {} is in: {}", dir.display(), stderr.trim())
}

pub fn repo_root(dir: &Path) -> Result<PathBuf> {
    let out = git(dir, &["rev-parse", "--show-toplevel"])?;
    let root = PathBuf::from(out.trim());

    Ok(root.canonicalize().unwrap_or(root))
}

/// `main` if it exists locally or on origin, else `master`.
pub fn default_branch(root: &Path) -> Result<String> {
    for branch in ["main", "master"] {
        if resolve_commit(root, branch).is_ok() {
            return Ok(branch.into());
        }
    }

    bail!(
        "{} has neither a main nor a master branch; set \"branch\" for this source",
        root.display()
    )
}

/// The commit a branch points at, trying the local branch, then `origin/<branch>`.
pub fn resolve_commit(root: &Path, branch: &str) -> Result<String> {
    for candidate in [branch.to_string(), format!("origin/{branch}")] {
        let spec = format!("{candidate}^{{commit}}");

        if let Ok(out) = git(root, &["rev-parse", "--verify", "--quiet", &spec]) {
            let sha = out.trim().to_string();

            if !sha.is_empty() {
                return Ok(sha);
            }
        }
    }

    bail!("branch {branch} not found in {}", root.display())
}

pub fn is_ancestor(root: &Path, ancestor: &str, commit: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["merge-base", "--is-ancestor", ancestor, commit])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[derive(Debug, Clone)]
pub struct TreeFile {
    pub path: String,
    pub blob: String,
    pub size: u64,
}

pub fn list_files(root: &Path, commit: &str) -> Result<Vec<TreeFile>> {
    let out = git(root, &["ls-tree", "-r", "-z", "--long", commit])?;
    let mut files = Vec::new();

    for record in out.split('\0').filter(|r| !r.is_empty()) {
        let Some((meta, path)) = record.split_once('\t') else {
            continue;
        };
        let parts: Vec<&str> = meta.split_whitespace().collect();

        if parts.len() < 4 || parts[1] != "blob" {
            continue;
        }

        files.push(TreeFile {
            path: path.to_string(),
            blob: parts[2].to_string(),
            size: parts[3].parse().unwrap_or(0),
        });
    }

    Ok(files)
}

/// Reads blob contents in one `git cat-file --batch` process.
pub fn read_blobs(root: &Path, blobs: &[String]) -> Result<HashMap<String, Vec<u8>>> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("starting git cat-file")?;

    let mut stdin = child.stdin.take().context("cat-file stdin")?;
    let request: String = blobs.iter().map(|b| format!("{b}\n")).collect();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(request.as_bytes());
    });

    let mut reader = BufReader::new(child.stdout.take().context("cat-file stdout")?);
    let mut contents = HashMap::new();

    for _ in blobs {
        let mut header = String::new();

        if reader.read_line(&mut header)? == 0 {
            break;
        }

        let parts: Vec<&str> = header.split_whitespace().collect();

        if parts.len() < 3 {
            continue;
        }

        let size: usize = parts[2].parse().unwrap_or(0);
        let mut data = vec![0u8; size];
        reader.read_exact(&mut data)?;
        let mut newline = [0u8; 1];
        reader.read_exact(&mut newline)?;
        contents.insert(parts[0].to_string(), data);
    }

    let _ = writer.join();
    child.wait()?;

    Ok(contents)
}

/// Old path → new path for files git sees as renamed between two commits.
pub fn renames(root: &Path, from: &str, to: &str) -> Result<HashMap<String, String>> {
    let out = git(
        root,
        &["diff", "--find-renames", "--name-status", "-z", from, to],
    )?;
    let fields: Vec<&str> = out.split('\0').collect();
    let mut renamed = HashMap::new();
    let mut i = 0;

    while i < fields.len() {
        let status = fields[i];

        if status.starts_with('R') && i + 2 < fields.len() {
            renamed.insert(fields[i + 1].to_string(), fields[i + 2].to_string());
            i += 3;
        } else if status.starts_with('C') {
            i += 3;
        } else {
            i += 2;
        }
    }

    info!(root = %root.display(), from, to, renamed = renamed.len(), "renames since last scan");

    Ok(renamed)
}

/// Date of the most recent commit touching each path, from the last few thousand commits.
pub fn last_change_dates(root: &Path, commit: &str) -> Result<HashMap<String, String>> {
    let out = git(
        root,
        &[
            "-c",
            "core.quotePath=false",
            "log",
            "-n",
            "3000",
            "--format=%x00%cs",
            "--name-only",
            commit,
        ],
    )?;
    let mut dates = HashMap::new();

    for block in out.split('\0').filter(|b| !b.trim().is_empty()) {
        let mut lines = block.lines();
        let Some(date) = lines.next() else { continue };

        for path in lines.filter(|l| !l.trim().is_empty()) {
            dates
                .entry(path.trim().to_string())
                .or_insert_with(|| date.trim().to_string());
        }
    }

    Ok(dates)
}

// Remotes and commits: what `serve` needs to keep its own clones current and to commit the map.

/// How long one clone, fetch or push may take before it is stopped.
pub const NETWORK_TIMEOUT: Duration = Duration::from_secs(300);

/// Who the map's commits are made as: the server, not whoever set up the machine.
const COMMIT_IDENTITY: [&str; 6] = ["-c", "user.name=crew-docs", "-c", "user.email=crew-docs@localhost", "-c", "commit.gpgsign=false"];

/// A git call that talks to a remote. It never prompts, because a server has nobody to answer, and it
/// is stopped after `timeout`, so one hung connection cannot stall every later check.
fn git_remote(dir: &Path, args: &[&str], timeout: Duration) -> Result<String> {
    debug!(dir = %dir.display(), ?args, "git (remote)");
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());

    // Output goes to files, not pipes: a helper git starts (an SSH connection kept open for reuse) can
    // outlive git and would hold a pipe open past the deadline.
    let mut stdout = tempfile::tempfile().context("creating a file for git's output")?;
    let mut stderr = tempfile::tempfile().context("creating a file for git's errors")?;
    command.stdout(stdout.try_clone()?).stderr(stderr.try_clone()?);

    // SSH asks on the terminal for an unknown host or a key passphrase; batch mode fails instead. A
    // command the operator set (a deploy key) is left alone.
    if std::env::var_os("GIT_SSH_COMMAND").is_none() && git(dir, &["config", "--get", "core.sshCommand"]).is_err() {
        command.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }

    let mut child = command.spawn().with_context(|| format!("running git {}", args.join(" ")))?;
    drop(command);
    let deadline = Instant::now() + timeout;

    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }

        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("git {} in {} took longer than {}s and was stopped", args.join(" "), dir.display(), timeout.as_secs());
        }

        std::thread::sleep(Duration::from_millis(50));
    };
    let mut out = String::new();
    let mut err = String::new();
    stdout.seek(SeekFrom::Start(0))?;
    stdout.read_to_string(&mut out)?;
    stderr.seek(SeekFrom::Start(0))?;
    stderr.read_to_string(&mut err)?;

    if !status.success() {
        bail!("git {} failed in {}: {}", args.join(" "), dir.display(), err.trim());
    }

    Ok(out)
}

/// How long a first clone may take: far longer than a fetch, since it brings a repo's whole history.
pub const CLONE_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// Clones `url` into `path` without checking files out: the scan reads commits, never the work tree.
/// The clone is made beside `path` and moved into place when it is whole, so one that fails or is
/// stopped half way leaves nothing a later start would take for a finished clone.
pub fn clone(url: &str, path: &Path, timeout: Duration) -> Result<()> {
    let parent = path.parent().context("clone path has no parent folder")?;
    let name = path.file_name().context("clone path has no folder name")?.to_string_lossy();
    std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let partial = parent.join(format!(".{name}.cloning"));

    if partial.exists() {
        std::fs::remove_dir_all(&partial).with_context(|| format!("removing the unfinished clone {}", partial.display()))?;
    }

    let target = partial.to_string_lossy();

    if let Err(error) = git_remote(parent, &["clone", "--quiet", "--no-checkout", "--", url, &target], timeout) {
        let _ = std::fs::remove_dir_all(&partial);
        return Err(error);
    }

    std::fs::rename(&partial, path).with_context(|| format!("moving the clone to {}", path.display()))?;
    info!(path = %path.display(), "cloned");

    Ok(())
}

/// Fetches `branch` from origin and points the local branch at it, so a scan, which reads the local
/// branch, sees what the remote has. A force-pushed branch is followed. Only for clones the server
/// owns: it moves the local branch whatever was on it.
pub fn fetch_branch(root: &Path, branch: &str, timeout: Duration) -> Result<String> {
    let remote_ref = format!("refs/remotes/origin/{branch}");

    git_remote(root, &["fetch", "--quiet", "origin", &format!("+refs/heads/{branch}:{remote_ref}")], timeout)?;
    git(root, &["update-ref", &format!("refs/heads/{branch}"), &remote_ref])?;

    let commit = git(root, &["rev-parse", "--verify", &format!("{remote_ref}^{{commit}}")])?;

    Ok(commit.trim().to_string())
}

/// Makes `dir` a repo of its own.
pub fn init(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    git(dir, &["init", "--quiet"])?;
    info!(dir = %dir.display(), "started a git repo for the map");

    Ok(())
}

/// Whether anything under `path` (relative to `root`) differs from the last commit, new files included.
pub fn has_changes(root: &Path, path: &str) -> Result<bool> {
    let out = git(root, &["status", "--porcelain", "--untracked-files=all", "--", path])?;

    Ok(!out.trim().is_empty())
}

/// Commits everything under `path` and nothing else, so a map inside a bigger repo never takes along
/// someone's other changes. That repo's hooks are skipped: one that waits for input would stall the
/// server.
pub fn commit_path(root: &Path, path: &str, message: &str) -> Result<()> {
    git(root, &["add", "--all", "--", path])?;

    let mut args: Vec<&str> = COMMIT_IDENTITY.to_vec();
    args.extend(["commit", "--quiet", "--no-verify", "-m", message, "--", path]);
    git(root, &args)?;

    Ok(())
}

pub fn current_branch(root: &Path) -> Result<String> {
    Ok(git(root, &["symbolic-ref", "--short", "HEAD"])?.trim().to_string())
}

pub fn has_remote(root: &Path, name: &str) -> bool {
    git(root, &["remote"]).is_ok_and(|out| out.lines().any(|line| line.trim() == name))
}

/// Commits on the current branch that origin does not have yet, as far as this clone last saw.
pub fn unpushed(root: &Path, branch: &str) -> Result<u64> {
    if git(root, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_err() {
        return Ok(0);
    }

    let tracking = format!("refs/remotes/origin/{branch}");
    let range = match git(root, &["rev-parse", "--verify", "--quiet", &tracking]) {
        Ok(_) => format!("{tracking}..HEAD"),
        Err(_) => "HEAD".to_string(),
    };
    let out = git(root, &["rev-list", "--count", &range])?;

    Ok(out.trim().parse().unwrap_or(0))
}

/// Pushes the current branch to origin's branch of the same name.
pub fn push(root: &Path, branch: &str, timeout: Duration) -> Result<()> {
    git_remote(root, &["push", "--quiet", "origin", &format!("HEAD:refs/heads/{branch}")], timeout)?;
    git(root, &["update-ref", &format!("refs/remotes/origin/{branch}"), "HEAD"])?;
    info!(root = %root.display(), branch, "pushed the map");

    Ok(())
}

#[doc(hidden)]
pub mod test_support {
    use std::path::Path;
    use std::process::Command;

    pub fn run(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=crew-docs-test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .expect("git runs");

        assert!(
            status.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&status.stderr)
        );
    }

    pub fn init_repo(dir: &Path, branch: &str, files: &[(&str, &str)]) {
        std::fs::create_dir_all(dir).unwrap();
        run(dir, &["init", "-q", "-b", branch]);
        commit_files(dir, files, "init");
    }

    pub fn commit_files(dir: &Path, files: &[(&str, &str)], message: &str) {
        for (path, text) in files {
            let full = dir.join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        }

        run(dir, &["add", "-A"]);
        run(dir, &["commit", "-q", "--allow-empty", "-m", message]);
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    #[test]
    fn a_clone_that_fails_leaves_nothing_behind_and_a_later_one_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let origin = dir.path().join("origin");
        init_repo(&origin, "main", &[("a.txt", "hi\n")]);
        let target = dir.path().join("repos/api");
        // What a clone stopped half way would have left.
        std::fs::create_dir_all(dir.path().join("repos/.api.cloning/objects")).unwrap();

        assert!(clone(&dir.path().join("missing").to_string_lossy(), &target, NETWORK_TIMEOUT).is_err());
        assert!(!target.exists());
        assert!(!dir.path().join("repos/.api.cloning").exists());

        clone(&origin.to_string_lossy(), &target, NETWORK_TIMEOUT).unwrap();

        assert!(resolve_commit(&target, "main").is_ok());
        assert!(!dir.path().join("repos/.api.cloning").exists());
    }

    #[test]
    fn only_a_folder_in_no_repo_counts_as_outside_one() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("plain");
        let broken = dir.path().join("broken");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join(".git"), "gitdir: /no/such/place\n").unwrap();
        init_repo(&dir.path().join("repo"), "main", &[("a.txt", "hi\n")]);

        // A temp folder can sit inside a repo on a developer's machine; then nothing here is outside one.
        if is_outside_any_repo(dir.path()).unwrap() {
            assert!(is_outside_any_repo(&plain).unwrap());
        }

        assert!(!is_outside_any_repo(&dir.path().join("repo")).unwrap());
        assert!(is_outside_any_repo(&broken).is_err(), "a repo git cannot read is not \"no repo\"");
    }

    #[test]
    fn lists_reads_and_tracks_renames() {
        let dir = tempfile::tempdir().unwrap();
        init_repo(
            dir.path(),
            "main",
            &[("src/a.py", "def a():\n    return 1\n"), ("b.txt", "hi\n")],
        );
        let first = resolve_commit(dir.path(), "main").unwrap();
        run(dir.path(), &["mv", "src/a.py", "src/moved.py"]);
        commit_files(dir.path(), &[], "move");
        let second = resolve_commit(dir.path(), "main").unwrap();

        let files = list_files(dir.path(), &second).unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        let blobs = read_blobs(dir.path(), &[files[1].blob.clone()]).unwrap();
        let renamed = renames(dir.path(), &first, &second).unwrap();

        assert_eq!(paths, vec!["b.txt", "src/moved.py"]);
        assert_eq!(
            blobs.values().next().unwrap(),
            b"def a():\n    return 1\n"
        );
        assert_eq!(renamed.get("src/a.py").map(String::as_str), Some("src/moved.py"));
        assert!(is_ancestor(dir.path(), &first, &second));
        assert!(!is_ancestor(dir.path(), &second, &first));
        assert_eq!(default_branch(dir.path()).unwrap(), "main");
        assert!(last_change_dates(dir.path(), &second)
            .unwrap()
            .contains_key("src/moved.py"));
    }

    #[test]
    fn a_remote_call_that_hangs_is_stopped_at_its_deadline() {
        let dir = tempfile::tempdir().unwrap();
        init_repo(dir.path(), "main", &[("a.txt", "a\n")]);
        let started = Instant::now();

        let error = git_remote(dir.path(), &["-c", "protocol.ext.allow=always", "ls-remote", "ext::sh -c sleep% 10"], Duration::from_millis(300))
            .unwrap_err()
            .to_string();

        assert!(error.contains("took longer"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
