//! What changed on a review's MR branch since orq reviewed it. When the refresher finds a review stale,
//! the run branch is fetched once into the project repository (fetch only: nothing is checked out) and
//! the provider's head is compared with the reviewed one. The result is kept per observed head, so the
//! Reviews page shows it without running git.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// How long the fetch of the run branch may take.
const FETCH_LIMIT: Duration = Duration::from_secs(60);
/// The most conflict-resolution files listed for a merge.
const MAX_FILES: usize = 20;
/// The most commit subjects listed.
const MAX_SUBJECTS: usize = 5;
/// The longest commit subject shown, in characters.
const MAX_SUBJECT_CHARS: usize = 100;
/// The most first-parent commits looked at between the two heads.
const MAX_COMMITS: usize = 500;

/// What was worked out for one observed head: the comparison to keep, and why the fetch failed when it did.
#[derive(Debug, Clone, PartialEq)]
pub struct Noted {
    pub change: Value,
    pub fetch_error: Option<String>,
}

/// Where the run's branch lives and what it targets.
#[derive(Debug, Clone, Copy)]
pub struct Branch<'a> {
    pub remote: &'a str,
    pub name: &'a str,
    pub target: &'a str,
}

/// Fetches `branch` (and its target, in the same fetch) from its remote into `repo`, then says how `head`
/// relates to `reviewed`. A fetch that fails leaves the comparison unknown.
pub fn work_out(repo: &Path, branch: Branch<'_>, reviewed: &str, head: &str) -> Noted {
    match fetch(repo, branch) {
        Ok(()) => Noted {
            change: compare(repo, branch, reviewed, head),
            fetch_error: None,
        },
        Err(error) => Noted {
            change: unknown(reviewed, head),
            fetch_error: Some(error),
        },
    }
}

/// How `head` relates to `reviewed` in `repo`, with no fetch.
pub fn compare(repo: &Path, branch: Branch<'_>, reviewed: &str, head: &str) -> Value {
    if !has_commit(repo, reviewed) || !has_commit(repo, head) {
        return unknown(reviewed, head);
    }
    match ancestor(repo, reviewed, head) {
        Some(true) => {}
        Some(false) => {
            return json!({
                "kind": "rewritten",
                "summary": "Branch rewritten since review (force push)",
                "reviewed": short(reviewed),
                "head": short(head),
            })
        }
        None => return unknown(reviewed, head),
    }
    let Some(path) = first_parent_path(repo, reviewed, head, MAX_COMMITS) else {
        return unknown(reviewed, head);
    };
    let targets = target_refs(repo, branch);
    let from_target = |commit: &(String, Vec<String>)| {
        commit.1.len() >= 2
            && commit.1[1..].iter().all(|parent| {
                targets
                    .iter()
                    .any(|target| ancestor(repo, parent, target) == Some(true))
            })
    };
    let own: Vec<&(String, Vec<String>)> = path.iter().filter(|c| !from_target(c)).collect();
    if own.is_empty() && !path.is_empty() {
        // A remerge-diff git could not give is not a clean one: the comparison is then unknown.
        let Some(files) = merge_files(path.iter().map(|(merge, _)| remerge_stat(repo, merge)))
        else {
            return unknown(reviewed, head);
        };
        return json!({
            "kind": "merge",
            "summary": format!("Updated with {} (merge)", branch.target),
            "reviewed": short(reviewed),
            "head": short(head),
            "target": branch.target,
            "files": files,
        });
    }
    let subjects: Vec<String> = own
        .iter()
        .take(MAX_SUBJECTS)
        .filter_map(|(commit, _)| git(repo, &["show", "-s", "--format=%s", commit]))
        .map(|subject| cut(&orq_core::redact::redact(subject.trim())))
        .collect();
    let mut changed = std::collections::BTreeSet::new();
    for (commit, parents) in &own {
        let Some(first) = parents.first() else {
            continue;
        };
        if let Some(names) = git(repo, &["diff", "--name-only", "-z", first, commit]) {
            changed.extend(
                names
                    .split('\0')
                    .filter(|n| !n.is_empty())
                    .map(String::from),
            );
        }
    }
    let count = own.len();
    json!({
        "kind": "commits",
        "summary": format!("{count} new commit{} since review", if count == 1 { "" } else { "s" }),
        "reviewed": short(reviewed),
        "head": short(head),
        "target": branch.target,
        "count": count,
        "commits": subjects,
        "files_changed": changed.len(),
    })
}

fn unknown(reviewed: &str, head: &str) -> Value {
    json!({
        "kind": "unknown",
        "summary": "Changed since review",
        "reviewed": short(reviewed),
        "head": short(head),
    })
}

fn short(sha: &str) -> String {
    sha.chars().take(7).collect()
}

fn cut(text: &str) -> String {
    if text.chars().count() <= MAX_SUBJECT_CHARS {
        return text.to_string();
    }
    let mut out: String = text.chars().take(MAX_SUBJECT_CHARS - 1).collect();
    out.push('…');
    out
}

/// The commits on the first-parent path from `head` back to `reviewed`, newest first, each with its parents.
/// `None` when that path does not reach `reviewed` (it is reachable only through a merge's other parent,
/// so the path holds history that is not the branch's), or it is longer than `max` commits; git is asked
/// for one more than `max`, so a long history is never read in full.
fn first_parent_path(
    repo: &Path,
    reviewed: &str,
    head: &str,
    max: usize,
) -> Option<Vec<(String, Vec<String>)>> {
    let range = format!("{reviewed}..{head}");
    let count = format!("--max-count={}", max + 1);
    let listed = git(
        repo,
        &[
            "log",
            "--first-parent",
            &count,
            "--format=%H %P",
            &range,
            "--",
        ],
    )?;
    let path: Vec<(String, Vec<String>)> = listed
        .lines()
        .filter_map(|line| {
            let mut shas = line.split_whitespace().map(String::from);
            Some((shas.next()?, shas.collect()))
        })
        .collect();
    let reaches = path.last().is_none_or(|(_, parents)| {
        parents
            .first()
            .is_some_and(|first| first.eq_ignore_ascii_case(reviewed))
    });
    (path.len() <= max && reaches).then_some(path)
}

/// The refs the target branch is known by in `repo`.
fn target_refs(repo: &Path, branch: Branch<'_>) -> Vec<String> {
    [
        format!("refs/remotes/{}/{}", branch.remote, branch.target),
        format!("refs/heads/{}", branch.target),
    ]
    .into_iter()
    .filter(|name| {
        git(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{name}^{{commit}}"),
            ],
        )
        .is_some()
    })
    .collect()
}

/// What `git show --remerge-diff --numstat` says of `merge`, or `None` when git could not say.
fn remerge_stat(repo: &Path, merge: &str) -> Option<String> {
    git(
        repo,
        &[
            "show",
            "--remerge-diff",
            "--numstat",
            "-z",
            "--format=",
            merge,
        ],
    )
}

/// The files the merges' conflict resolutions changed, with their added and removed lines, at most
/// `MAX_FILES`, from each merge's remerge numstat. `None` when any of them could not be read.
fn merge_files(stats: impl IntoIterator<Item = Option<String>>) -> Option<Vec<Value>> {
    let mut files = Vec::new();
    for stat in stats {
        // Every merge is still checked for failure, but entries past the limit are never built.
        let stat = stat?;
        files.extend(numstat_files(&stat).take(MAX_FILES - files.len()));
    }
    Some(files)
}

fn numstat_files(stat: &str) -> impl Iterator<Item = Value> + '_ {
    stat.split('\0').filter_map(|entry| {
        let mut fields = entry.trim_start_matches('\n').splitn(3, '\t');
        let (added, removed, path) = (fields.next()?, fields.next()?, fields.next()?);
        if path.is_empty() {
            return None;
        }
        Some(json!({
            "path": orq_core::redact::redact(path),
            "added": added.parse::<u64>().ok(),
            "removed": removed.parse::<u64>().ok(),
        }))
    })
}

pub(crate) fn has_commit(repo: &Path, sha: &str) -> bool {
    sha.chars().all(|c| c.is_ascii_hexdigit())
        && git(repo, &["cat-file", "-e", &format!("{sha}^{{commit}}")]).is_some()
}

/// Whether `older` is an ancestor of `newer`; `None` when git could not say.
fn ancestor(repo: &Path, older: &str, newer: &str) -> Option<bool> {
    let status = command(repo)
        .args(["merge-base", "--is-ancestor", older, newer])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    match status.code() {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    }
}

/// What a local git command printed, when it succeeded.
fn git(repo: &Path, args: &[&str]) -> Option<String> {
    let out = command(repo)
        .args(args)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn command(repo: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(repo);
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_NAMESPACE",
        "GIT_PREFIX",
    ] {
        command.env_remove(name);
    }
    command.env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null());
    command
}

/// A remote or branch name that git can only read as that name.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.contains("..")
        && !name.ends_with('/')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
}

/// `git fetch --no-tags <remote> <branch> <target>` in `repo`, given at most a minute. Only remote-tracking
/// refs change.
fn fetch(repo: &Path, branch: Branch<'_>) -> Result<(), String> {
    fetch_within(repo, branch, FETCH_LIMIT)
}

/// [`fetch`] given at most `limit`, counting the wait for its error text: a helper git started that keeps the
/// pipe open after git exits doesn't hold the refresher past it.
fn fetch_within(repo: &Path, branch: Branch<'_>, limit: Duration) -> Result<(), String> {
    for (what, name) in [
        ("remote", branch.remote),
        ("branch", branch.name),
        ("target", branch.target),
    ] {
        if !plain_name(name) {
            return Err(format!("not fetched: unusable {what} name {name:?}"));
        }
    }
    let mut child = command(repo)
        .args(["fetch", "--quiet", "--no-tags", "--no-write-fetch-head"])
        .args([branch.remote, branch.name, branch.target])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|err| format!("git fetch could not start: {err}"))?;
    let group = libc::pid_t::try_from(child.id()).ok();
    let stderr = child.stderr.take();
    let (sender, received) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = Vec::new();
        if let Some(stderr) = stderr {
            let _ = stderr.take(8 * 1024).read_to_end(&mut text);
        }
        let _ = sender.send(String::from_utf8_lossy(&text).into_owned());
    });
    let deadline = Instant::now() + limit;
    let mut status = None;
    let mut said = None;
    loop {
        if status.is_none() {
            match child.try_wait() {
                Ok(Some(exited)) => status = Some(exited),
                Ok(None) => {}
                Err(_) => break,
            }
        }
        if said.is_none() {
            match received.try_recv() {
                Ok(text) => said = Some(text),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => said = Some(String::new()),
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if status.is_some() && said.is_some() {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if status.is_none() || said.is_none() {
        if let Some(group) = group {
            // The whole group goes, so an ssh it started can't keep the pipe open.
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
        if status.is_none() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    let said = orq_git::redact_urls(said.unwrap_or_default().trim());
    match status {
        Some(status) if status.success() => Ok(()),
        Some(_) => Err(format!("git fetch of {} failed: {said}", branch.name)),
        None => Err(format!(
            "git fetch of {} took longer than {}s",
            branch.name,
            limit.as_secs()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh repository in a temporary folder named after `label`.
    fn repo(label: &str) -> std::path::PathBuf {
        let dir =
            orq_test_support::process_temp_dir().join(format!("orq-stale-change-unit-{label}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        run(&dir, &["init", "-q", "-b", "main"]);
        dir
    }

    /// Runs git in `dir` with a test identity, giving back what it printed, trimmed.
    fn run(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn commit(dir: &Path, subject: &str) -> String {
        run(dir, &["commit", "-q", "--allow-empty", "-m", subject]);
        run(dir, &["rev-parse", "HEAD"])
    }

    #[test]
    fn a_fetch_whose_helper_leaves_stderr_open_still_ends_at_its_limit() {
        let dir = repo("stderr-held");
        // The remote's helper exits at once, so git fails at once, but leaves a process behind that
        // holds git's stderr open for half a minute.
        run(&dir, &["config", "protocol.ext.allow", "always"]);
        run(
            &dir,
            &[
                "remote",
                "add",
                "origin",
                "ext::sh -c sleep% 30% >/dev/null% </dev/null% &% exit% 1",
            ],
        );
        let branch = Branch {
            remote: "origin",
            name: "orq/run-1",
            target: "main",
        };
        let started = Instant::now();
        let fetched = fetch_within(&dir, branch, Duration::from_secs(2));
        assert!(fetched.is_err(), "{fetched:?}");
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_first_parent_path_longer_than_the_limit_is_not_read_past_it() {
        let dir = repo("limit");
        let reviewed = commit(&dir, "reviewed");
        for n in 0..3 {
            commit(&dir, &format!("after {n}"));
        }
        let head = run(&dir, &["rev-parse", "HEAD"]);
        assert_eq!(first_parent_path(&dir, &reviewed, &head, 2), None);
        assert_eq!(
            first_parent_path(&dir, &reviewed, &head, 3).map(|path| path.len()),
            Some(3)
        );
    }

    #[test]
    fn a_merge_whose_conflict_resolution_could_not_be_read_lists_no_files() {
        assert_eq!(
            merge_files([Some(String::new()), None]),
            None,
            "a remerge-diff that failed is not a clean one"
        );
        assert_eq!(merge_files([Some(String::new())]), Some(vec![]));
        assert_eq!(
            merge_files([Some("1\t5\tmodels.py\0".to_string())]),
            Some(vec![json!({"path": "models.py", "added": 1, "removed": 5})])
        );
    }

    #[test]
    fn merge_files_keeps_the_first_files_in_order_up_to_the_limit_across_merges() {
        let stat = |prefix: &str, count: usize| {
            (0..count)
                .map(|n| format!("1\t2\t{prefix}{n}.py\0"))
                .collect::<String>()
        };
        let files = merge_files([
            Some(stat("a", 15)),
            Some(stat("b", 15)),
            Some(stat("c", 15)),
        ])
        .expect("every merge was read");
        let paths: Vec<&str> = files.iter().filter_map(|f| f["path"].as_str()).collect();
        let expected: Vec<String> = (0..15)
            .map(|n| format!("a{n}.py"))
            .chain((0..5).map(|n| format!("b{n}.py")))
            .collect();
        assert_eq!(paths, expected);
        assert_eq!(
            merge_files([Some(stat("a", 30)), None]),
            None,
            "a merge past the limit that could not be read still makes the comparison unknown"
        );
    }
}
