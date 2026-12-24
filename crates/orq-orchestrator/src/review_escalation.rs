//! Whether a run's implement session stopped because its review loop escalated, read off the
//! review ledger the session left in its worktree. Such a run waits for a human decision; it has
//! not failed.

use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::path::Path;

use serde_json::Value;

use crate::outcome::git_raw;

const ROUNDS_FILE: &str = ".tdd-review-rounds.json";
const FINDINGS_FILE: &str = ".tdd-review-findings.json";
/// A ledger is a few kilobytes; anything far larger is not one and is not read whole.
const MAX_LEDGER_BYTES: u64 = 4 * 1024 * 1024;
const CONFIG_FILE: &str = ".tdd-config.json";
/// The review loop escalates when a blocking finding remains after this many rounds, unless the
/// project's TDD config sets another limit.
const DEFAULT_ROUND_LIMIT: u64 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EscalatedReview {
    /// The commit the escalated review started from.
    pub start: String,
    /// The head the last round reviewed.
    pub reviewed_head: String,
    /// Rounds run in that review.
    pub rounds: u64,
    /// The findings open in the review's last round, at any severity, with their status now: those that
    /// blocked it and the low ones it would have finished with.
    pub findings: Vec<EscalatedFinding>,
    /// Commits made after the last reviewed head, oldest first: no reviewer has seen them.
    pub unreviewed_commits: Vec<UnreviewedCommit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EscalatedFinding {
    pub id: String,
    pub severity: String,
    pub file: Option<String>,
    pub line: Option<u64>,
    pub claim: String,
    /// The checklist category the reviewer gave it (`bugs`, `missing-tests`, `security`,
    /// `performance`); older rounds have none.
    pub category: Option<String>,
    /// What the reviewer suggested doing about it, when it said.
    pub suggestion: Option<String>,
    /// `open`, `rejected` or `deferred` as the ledger has it now, or `fixed` once it left it.
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreviewedCommit {
    pub sha: String,
    pub subject: String,
}

/// The review in `worktree` that escalated, if its latest round did. Only reviews of this run's
/// work count: one starting at `base` or after it, whose reviewed head comes after its start and
/// is still in the branch. Reviews of anything else are passed over, however recent.
/// No ledger, or a latest round that did not escalate, is `None`.
pub fn escalated_review(worktree: &Path, base: &str) -> Result<Option<EscalatedReview>, String> {
    latest_review(worktree, base, Wanted::Escalated)
}

/// The review of this run's work in `worktree`, as [`escalated_review`] finds it, whose latest
/// round left a blocking finding (medium or above) open, whatever its round number: what a session
/// that finished left open. A review its own round 1 ended this way, such as the one round run on a
/// crate sweep's fixes, counts as much as one stopped at the round limit. No such review is `None`.
pub fn review_left_open(worktree: &Path, base: &str) -> Result<Option<EscalatedReview>, String> {
    latest_review(worktree, base, Wanted::LeftOpen)
}

/// The last review of this run's work in `worktree`, as [`escalated_review`] finds it, whether or
/// not it escalated: what a failed run's review again starts from. No such review is `None`.
pub fn last_review(worktree: &Path, base: &str) -> Result<Option<EscalatedReview>, String> {
    latest_review(worktree, base, Wanted::Any)
}

/// Which latest review [`latest_review`] gives back.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wanted {
    /// Whatever its latest round left.
    Any,
    /// Only one whose latest round left a blocking finding open.
    LeftOpen,
    /// Only one whose latest round left a blocking finding open at the round limit, or one
    /// rejected twice.
    Escalated,
}

fn latest_review(
    worktree: &Path,
    base: &str,
    wanted: Wanted,
) -> Result<Option<EscalatedReview>, String> {
    let Some(rounds) = read_json(&worktree.join(ROUNDS_FILE))? else {
        return Ok(None);
    };
    let Some(scopes) = rounds.as_object() else {
        return Err(format!("{ROUNDS_FILE} is not a JSON object"));
    };
    // Every round, newest first; the latest one of a review of this run's work is the one that
    // counts.
    let mut candidates: Vec<(&str, &Value)> = scopes
        .values()
        .filter_map(Value::as_array)
        .flatten()
        .map(|round| (text(round, "recordedAt").unwrap_or(""), round))
        .collect();
    candidates.sort_by(|a, b| b.0.cmp(a.0));
    // The history is asked once for the run's commits; each round is then checked against that,
    // and only a start and head both among them are asked whether they come in order, once per pair.
    let Some(run_commits) = run_commits(worktree, base)? else {
        return Ok(None);
    };
    let mut in_order: HashMap<(&str, &str), bool> = HashMap::new();
    let mut latest = None;
    for (_, round) in candidates {
        let Some(named_start) = text(round, "start") else {
            continue;
        };
        // A ledger may name a commit by an abbreviation; it counts as the run commit it names.
        let (Some(start), Some(head)) = (
            run_commit(&run_commits, named_start),
            text(round, "head").and_then(|h| run_commit(&run_commits, h)),
        ) else {
            continue;
        };
        let ordered = match in_order.get(&(start, head)) {
            Some(&known) => known,
            None => {
                let known = is_ancestor(worktree, start, head)?;
                in_order.insert((start, head), known);
                known
            }
        };
        if ordered {
            latest = Some((round, named_start, start, head));
            break;
        }
    }
    let Some((round, named_start, start, head)) = latest else {
        return Ok(None);
    };
    let number = round.get("round").and_then(Value::as_u64).unwrap_or(0);
    // Whether the review escalated is a question of its blocking findings; what it left is every
    // finding still open in its round, at any severity.
    let open: Vec<&Value> = round
        .get("findings")
        .and_then(Value::as_array)
        .map(|f| {
            f.iter()
                .filter(|f| text(f, "status") == Some("open"))
                .collect()
        })
        .unwrap_or_default();
    let blocking: Vec<&Value> = open.iter().copied().filter(|f| is_blocking(f)).collect();
    let counts = match wanted {
        Wanted::Any => true,
        Wanted::LeftOpen => !blocking.is_empty(),
        Wanted::Escalated => {
            let rejected_twice = blocking
                .iter()
                .any(|f| f.get("rejectedCount").and_then(Value::as_u64).unwrap_or(0) >= 2);
            !blocking.is_empty() && (rejected_twice || number >= round_limit(worktree))
        }
    };
    if !counts {
        return Ok(None);
    }
    let live = read_json(&worktree.join(FINDINGS_FILE))?;
    let live = live
        .as_ref()
        .and_then(|l| l.get(format!("review:{named_start}")))
        .and_then(Value::as_array);
    // Each finding's live status, by id; a finding listed twice keeps its first entry's status.
    let mut live_status: HashMap<&str, Option<&str>> = HashMap::new();
    for entry in live.into_iter().flatten() {
        if let Some(id) = text(entry, "id") {
            live_status
                .entry(id)
                .or_insert_with(|| text(entry, "status"));
        }
    }
    let findings = open
        .iter()
        .map(|f| {
            let id = text(f, "id").unwrap_or("").to_string();
            let status = live_status
                .get(id.as_str())
                .copied()
                .flatten()
                .unwrap_or("fixed")
                .to_string();
            EscalatedFinding {
                severity: text(f, "severity").unwrap_or("").to_string(),
                file: text(f, "file").map(str::to_string),
                line: f.get("line").and_then(Value::as_u64),
                claim: text(f, "claim").unwrap_or("").to_string(),
                category: text(f, "category").map(str::to_string),
                suggestion: text(f, "suggestion").map(str::to_string),
                id,
                status,
            }
        })
        .collect();
    Ok(Some(EscalatedReview {
        start: start.to_string(),
        reviewed_head: head.to_string(),
        rounds: number,
        findings,
        unreviewed_commits: commits_after(worktree, head)?,
    }))
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// The ids of the findings the review records in `worktree` have open, in any scope. `None` when
/// there are no records, and an error when they cannot be read.
pub(crate) fn open_finding_ids(worktree: &Path) -> Result<Option<Vec<String>>, String> {
    let Some(records) = read_json(&worktree.join(FINDINGS_FILE))? else {
        return Ok(None);
    };
    let Some(scopes) = records.as_object() else {
        return Err(format!("{FINDINGS_FILE} is not a JSON object"));
    };
    let mut open = Vec::new();
    for entries in scopes.values() {
        let Some(entries) = entries.as_array() else {
            return Err(format!("a scope of {FINDINGS_FILE} is not a list"));
        };
        for finding in entries {
            let (Some(id), Some(status)) = (text(finding, "id"), text(finding, "status")) else {
                return Err(format!(
                    "a finding in {FINDINGS_FILE} has no id or no status"
                ));
            };
            if status == "open" {
                open.push(id.to_string());
            }
        }
    }
    Ok(Some(open))
}

/// The review loop's round limit: the one orq set for the run (a quick fix's one round), whatever the
/// config says; else `reviewers.maxRounds` in the worktree's TDD config, which the TDD server escalates
/// at; [`DEFAULT_ROUND_LIMIT`] when it sets no positive whole number there, or has no config it can read.
fn round_limit(worktree: &Path) -> u64 {
    if let Some(limit) = crate::orq_written::recorded_round_limit(worktree) {
        return limit;
    }
    read_json(&worktree.join(CONFIG_FILE))
        .ok()
        .flatten()
        .and_then(|config| config.get("reviewers")?.get("maxRounds")?.as_u64())
        .filter(|&limit| limit > 0)
        .unwrap_or(DEFAULT_ROUND_LIMIT)
}

/// Open and at medium severity or above: what keeps a review loop from ending.
fn is_blocking(finding: &Value) -> bool {
    text(finding, "status") == Some("open")
        && matches!(
            text(finding, "severity"),
            Some("medium" | "high" | "critical")
        )
}

/// Read a ledger or config file, `None` when there is none. Opened without following a link and without
/// waiting on a pipe, then judged by the handle, since the path may be swapped after a check.
fn read_json(path: &Path) -> Result<Option<Value>, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot open {name}: {e}")),
    };
    let meta = file
        .metadata()
        .map_err(|e| format!("cannot read {name}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{name} is not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_LEDGER_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read {name}: {e}"))?;
    if bytes.len() as u64 > MAX_LEDGER_BYTES {
        return Err(format!("{name} is larger than {MAX_LEDGER_BYTES} bytes"));
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| format!("{name} is not valid JSON: {e}"))
}

/// The full names of the commits of this run's work: `base` and every commit after it that `HEAD`
/// has. `None` when `base` is not a commit `HEAD` has, so no review can be of this run's work.
fn run_commits(worktree: &Path, base: &str) -> Result<Option<BTreeSet<String>>, String> {
    if !is_commit_name(base) {
        return Ok(None);
    }
    let commit = format!("{base}^{{commit}}");
    // `base` is a hexadecimal name, so git cannot read it as an option; one it does not know is
    // a failure, and no review is of this run's work.
    let names =
        git_raw(worktree, &["rev-parse", "--quiet", &commit, "HEAD"]).map_err(|e| e.to_string())?;
    if !names.success {
        return Ok(None);
    }
    let mut names = names.stdout.lines();
    let (Some(base), Some(head)) = (names.next(), names.next()) else {
        return Ok(None);
    };
    let range = format!("{base}..{head}");
    let out = git_raw(worktree, &["rev-list", "--ancestry-path", &range, "--"])
        .map_err(|e| e.to_string())?;
    if !out.success {
        return Err(format!(
            "git rev-list {range} failed: {}",
            out.stderr.trim()
        ));
    }
    let mut commits: BTreeSet<String> = out.stdout.lines().map(str::to_string).collect();
    // An empty path means `HEAD` is `base` or does not have it.
    if commits.is_empty() && base != head {
        return Ok(None);
    }
    commits.insert(base.to_string());
    Ok(Some(commits))
}

/// The one commit of `commits` that `name` names in full or abbreviated, if exactly one has it
/// as a prefix.
fn run_commit<'a>(commits: &'a BTreeSet<String>, name: &str) -> Option<&'a str> {
    if !is_commit_name(name) {
        return None;
    }
    let name = name.to_ascii_lowercase();
    let mut named = commits
        .range(name.clone()..)
        .take_while(|c| c.starts_with(&name));
    let commit = named.next()?;
    named.next().is_none().then_some(commit.as_str())
}

/// Whether `ancestor` is `descendant` or one of its ancestors. A name git does not know is not.
fn is_ancestor(worktree: &Path, ancestor: &str, descendant: &str) -> Result<bool, String> {
    if !is_commit_name(ancestor) || !is_commit_name(descendant) {
        return Ok(false);
    }
    let out = git_raw(
        worktree,
        &["merge-base", "--is-ancestor", ancestor, descendant],
    )
    .map_err(|e| e.to_string())?;
    Ok(out.success)
}

/// A hexadecimal object name, so a ledger value can never be read by git as an option.
fn is_commit_name(name: &str) -> bool {
    (4..=64).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_hexdigit())
}

fn commits_after(worktree: &Path, head: &str) -> Result<Vec<UnreviewedCommit>, String> {
    let range = format!("{head}..HEAD");
    let out = git_raw(
        worktree,
        &["log", "--reverse", "--format=%H%x09%s", &range, "--"],
    )
    .map_err(|e| e.to_string())?;
    if !out.success {
        return Err(format!("git log {range} failed: {}", out.stderr.trim()));
    }
    Ok(out
        .stdout
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(sha, subject)| UnreviewedCommit {
            sha: sha.to_string(),
            subject: subject.to_string(),
        })
        .collect())
}
