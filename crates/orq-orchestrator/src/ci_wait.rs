//! The CI-wait stage: after the review request exists, poll the provider for the
//! checks of the pushed head SHA until they finish or a timeout passes, and record
//! the result. Only read-only API calls are made. Nothing that is not positively
//! green counts as green: a missing, malformed or unrecognised answer is recorded
//! as an error, never as a pass.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::implement::{next_event_id, now_rfc3339};
use crate::review_draft::{run_drafter, DraftSession};
use crate::review_request::{provider_environment, repository_url};
use crate::store::{Event, RunRecord, RunStore, StoreError};

const STAGE: &str = "ci";
/// One page of results; an answer that says there are more than it holds is unusable.
const PAGE: usize = 100;
/// A GitLab pipeline row carries urls and timestamps, so a smaller page keeps the whole
/// listing well inside the output cap of one provider call.
pub(crate) const GITLAB_PAGE: usize = 30;
/// Keeps only what the verdict reads; a full page of raw check runs would not fit the output cap.
const CHECK_RUN_FIELDS: &str =
    "{total_count, check_runs: [.check_runs[] | {name, status, conclusion}]}";
/// The `--jq` projection of the commit-status answer: only what the verdict reads,
/// so a long status list still fits the output cap.
const STATUS_FIELDS: &str = "{state, total_count, statuses: [.statuses[] | {state, context}]}";
/// Consecutive failed polls tolerated before the stage gives up on the provider.
const MAX_POLL_FAILURES: u32 = 3;
/// Floor on the pause between polls, so a zero interval cannot hammer the provider.
const MIN_POLL_INTERVAL: Duration = Duration::from_millis(50);
/// The longest wait for a retried CI to show it restarted.
const RESTART_LIMIT: Duration = Duration::from_secs(120);
const MAX_FAILING_NAMES: usize = 20;
const MAX_NAME_CHARS: usize = 100;

#[derive(Debug, Clone)]
pub struct CiWaitConfig {
    /// A disabled stage does nothing and asks the provider nothing.
    pub enabled: bool,
    pub poll_interval: Duration,
    /// How long to keep waiting for checks that are missing or unfinished.
    pub timeout: Duration,
    /// How long one provider call may take.
    pub command_timeout: Duration,
    /// How long a repository with no CI configuration may report no checks before the stage
    /// is skipped: a workflow file just pushed can take a moment to register.
    pub no_ci_grace: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CiOutcome {
    /// The stage is disabled, or the repository has no CI configured.
    Skipped,
    /// Every check for the head SHA finished green.
    Passed,
    /// These checks (or the pipeline) finished red.
    Failed { failing: Vec<String> },
    /// Checks were still missing or unfinished when the timeout passed.
    TimedOut,
    /// The provider could not be asked or answered with something unusable.
    Errored { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    Passed,
    Failed(Vec<String>),
    Pending,
    /// The source reported nothing at all for the commit.
    Empty,
    Unusable(String),
}

#[derive(Clone, Copy)]
enum Kind {
    GitHub,
    GitLab,
}

/// Wait for the CI of `head_sha` on the run's repository with the provider CLI at `program`.
pub fn wait_for_ci(
    store: &RunStore,
    run_id: &str,
    program: &Path,
    head_sha: &str,
    config: &CiWaitConfig,
) -> Result<CiOutcome, StoreError> {
    wait_for_ci_logged(store, run_id, program, head_sha, config, None)
}

/// `wait_for_ci`, writing a line to `log` after each look at the checks, so someone watching can see it is waiting.
pub fn wait_for_ci_logged(
    store: &RunStore,
    run_id: &str,
    program: &Path,
    head_sha: &str,
    config: &CiWaitConfig,
    log: Option<&Path>,
) -> Result<CiOutcome, StoreError> {
    let record = store.load(run_id)?;
    if !config.enabled {
        record_event(
            store,
            &record,
            "stage.skipped",
            serde_json::json!({ "reason": "disabled" }),
        )?;
        return Ok(CiOutcome::Skipped);
    }
    let kind = match record.provider.as_str() {
        "github" => Kind::GitHub,
        "gitlab" => Kind::GitLab,
        other => {
            return Err(StoreError::Corrupt(format!(
                "the provider {other} has no CI to wait for"
            )))
        }
    };
    let repo = repository_url(&record)?;
    let Some(sessions) = poll_sessions(&record, program, kind, &repo, head_sha) else {
        let reason = "the repository or commit cannot be addressed safely".to_string();
        let payload =
            serde_json::json!({ "result": "errored", "reason": reason, "head_sha": head_sha });
        return fail(store, &record, payload, CiOutcome::Errored { reason });
    };
    record_event(
        store,
        &record,
        "stage.started",
        serde_json::json!({ "provider": record.provider, "head_sha": head_sha }),
    )?;
    let deadline = Instant::now() + config.timeout;
    let mut failures = 0;
    loop {
        // A call never runs past the stage deadline, so nothing is accepted after it.
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            note(
                log,
                &format!("CI timed out waiting for the checks of {}", short(head_sha)),
            );
            let payload = serde_json::json!({ "result": "timed_out", "head_sha": head_sha });
            return fail(store, &record, payload, CiOutcome::TimedOut);
        }
        let verdict = poll_once(&sessions, kind, head_sha, config, deadline);
        let waited = config
            .timeout
            .saturating_sub(deadline.saturating_duration_since(Instant::now()));
        match &verdict {
            Verdict::Pending => note(log, &format!("CI waiting: checks of {} still running ({}s of {}s)", short(head_sha), waited.as_secs(), config.timeout.as_secs())),
            Verdict::Empty => note(log, &format!("CI waiting: no checks reported for {} yet ({}s of {}s)", short(head_sha), waited.as_secs(), config.timeout.as_secs())),
            Verdict::Unusable(_) => note(log, &format!("CI waiting: the provider did not answer usably, trying again ({failures_so_far} so far)", failures_so_far = failures + 1)),
            _ => {}
        }
        if verdict == Verdict::Empty
            && waited >= config.no_ci_grace
            && !has_ci_config(&record.worktree, kind)
        {
            note(
                log,
                &format!(
                    "CI skipped: no CI is configured and no checks were reported for {}",
                    short(head_sha)
                ),
            );
            record_event(
                store,
                &record,
                "stage.skipped",
                serde_json::json!({ "reason": "no CI configured", "head_sha": head_sha }),
            )?;
            return Ok(CiOutcome::Skipped);
        }
        match verdict {
            Verdict::Passed => {
                record_event(
                    store,
                    &record,
                    "stage.completed",
                    serde_json::json!({ "result": "passed", "head_sha": head_sha }),
                )?;
                return Ok(CiOutcome::Passed);
            }
            Verdict::Failed(failing) => {
                let payload = serde_json::json!({ "result": "failed", "failing": failing, "head_sha": head_sha });
                return fail(store, &record, payload, CiOutcome::Failed { failing });
            }
            Verdict::Unusable(reason) => {
                failures += 1;
                if failures >= MAX_POLL_FAILURES {
                    let payload = serde_json::json!({ "result": "errored", "reason": reason, "head_sha": head_sha });
                    return fail(store, &record, payload, CiOutcome::Errored { reason });
                }
            }
            Verdict::Pending | Verdict::Empty => failures = 0,
        }
        std::thread::sleep(
            config
                .poll_interval
                .max(MIN_POLL_INTERVAL)
                .min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}

/// Whether the checked-out head defines any CI for the provider: a workflow file for GitHub,
/// the pipeline file for GitLab. A directory that cannot be read counts as configured, so an
/// unreadable one is waited on, never skipped.
fn has_ci_config(worktree: &Path, kind: Kind) -> bool {
    match kind {
        // Only a missing file proves there is no config: any other error means "unknown".
        Kind::GitLab => match std::fs::symlink_metadata(worktree.join(".gitlab-ci.yml")) {
            Ok(_) => true,
            Err(err) => err.kind() != std::io::ErrorKind::NotFound,
        },
        Kind::GitHub => match std::fs::read_dir(worktree.join(".github/workflows")) {
            // An unreadable entry might be a workflow: treat it as configured.
            Ok(entries) => has_workflow_entry(entries),
            Err(err) => err.kind() != std::io::ErrorKind::NotFound,
        },
    }
}

/// Whether `entries` hold a workflow file; an entry that cannot be read might be one, so it counts.
fn has_workflow_entry(
    entries: impl IntoIterator<Item = std::io::Result<std::fs::DirEntry>>,
) -> bool {
    entries.into_iter().any(|entry| match entry {
        Ok(entry) => matches!(
            entry.path().extension().and_then(|e| e.to_str()),
            Some("yml" | "yaml")
        ),
        Err(_) => true,
    })
}

fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// A line for whoever is watching; a log that cannot be written never fails the wait.
fn note(log: Option<&Path>, text: &str) {
    use std::io::Write;
    if let Some(mut file) = log.and_then(|path| crate::implement::open_log(path).ok()) {
        let _ = writeln!(file, "{text}");
    }
}

/// One poll: every call is made in turn and the answers are combined. A red or unreadable
/// answer ends the poll early, since nothing the later calls say could change it.
fn poll_once(
    sessions: &[DraftSession],
    kind: Kind,
    head_sha: &str,
    config: &CiWaitConfig,
    deadline: Instant,
) -> Verdict {
    let mut verdicts = Vec::new();
    for (index, session) in sessions.iter().enumerate() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let verdict = match run_drafter(session, config.command_timeout.min(remaining)) {
            Ok(text) => match (kind, index) {
                (Kind::GitHub, 0) => github_verdict(&text),
                (Kind::GitHub, _) => github_status_verdict(&text),
                (Kind::GitLab, _) => gitlab_verdict(&text, head_sha),
            },
            Err(reason) => Verdict::Unusable(reason),
        };
        if matches!(verdict, Verdict::Failed(_) | Verdict::Unusable(_)) {
            return verdict;
        }
        verdicts.push(verdict);
    }
    if verdicts.contains(&Verdict::Pending) {
        Verdict::Pending
    } else if verdicts.contains(&Verdict::Passed) {
        Verdict::Passed
    } else if !verdicts.is_empty() && verdicts.iter().all(|v| *v == Verdict::Empty) {
        Verdict::Empty
    } else {
        Verdict::Pending
    }
}

/// The read-only API calls that list the checks of one commit. Everything that ends up in the
/// request path is checked first, since it comes from a remote url and a recorded sha.
fn poll_calls(kind: Kind, repo: &str, head_sha: &str) -> Option<Vec<Vec<String>>> {
    let (host, path) = address(repo, head_sha)?;
    let strings = |parts: &[&str]| parts.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    Some(match kind {
        Kind::GitHub => vec![
            strings(&[
                "api",
                "--hostname",
                host,
                &format!("repos/{path}/commits/{head_sha}/check-runs?per_page={PAGE}"),
                "--jq",
                CHECK_RUN_FIELDS,
            ]),
            // Older integrations report through commit statuses, which check runs do not include.
            strings(&[
                "api",
                "--hostname",
                host,
                &format!("repos/{path}/commits/{head_sha}/status"),
                "--jq",
                STATUS_FIELDS,
            ]),
        ],
        Kind::GitLab => {
            let project = path.replace('/', "%2F");
            vec![strings(&[
                "api",
                "--hostname",
                host,
                &format!("projects/{project}/pipelines?sha={head_sha}&per_page={GITLAB_PAGE}"),
            ])]
        }
    })
}

/// The host and project path of `repo`, once they and `head_sha` are checked safe to put in a request.
pub(crate) fn address<'a>(repo: &'a str, head_sha: &str) -> Option<(&'a str, &'a str)> {
    let sha_ok =
        (40..=64).contains(&head_sha.len()) && head_sha.chars().all(|c| c.is_ascii_hexdigit());
    let (_, rest) = repo.split_once("://")?;
    let (host, path) = rest.split_once('/')?;
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let safe = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | ':'))
    };
    if !sha_ok
        || !safe(host)
        || !safe(path)
        || path
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == "..")
    {
        return None;
    }
    Some((host, path))
}

/// Start the failed CI of `head_sha` again, with no change: on GitHub each failed workflow run of
/// the commit reruns its failed jobs; on GitLab the commit's latest pipeline, if it failed, is
/// retried. An error says why nothing (or not everything) could be started.
pub fn retry_ci(
    store: &RunStore,
    run_id: &str,
    program: &Path,
    head_sha: &str,
    config: &CiWaitConfig,
) -> Result<(), String> {
    let record = store.load(run_id).map_err(|e| format!("{e:?}"))?;
    let repo = repository_url(&record).map_err(|e| format!("{e:?}"))?;
    let (host, path) = address(&repo, head_sha)
        .ok_or_else(|| "the repository or commit cannot be addressed safely".to_string())?;
    let call = |args: &[&str]| {
        let session = DraftSession {
            program: program.to_string_lossy().into_owned(),
            args: args.iter().map(|a| a.to_string()).collect(),
            env: provider_environment(),
            cwd: record.worktree.clone(),
        };
        run_drafter(&session, config.command_timeout)
    };
    match record.provider.as_str() {
        "github" => {
            let repo = format!("{host}/{path}");
            let listed = call(&[
                "run",
                "list",
                "-R",
                &repo,
                "--commit",
                head_sha,
                "--json",
                "databaseId,conclusion",
                "--limit",
                "100",
            ])?;
            for id in github_failed_runs(&listed)? {
                call(&["run", "rerun", &id.to_string(), "--failed", "-R", &repo])?;
            }
        }
        "gitlab" => {
            let project = path.replace('/', "%2F");
            let listed = call(&[
                "api",
                "--hostname",
                host,
                &format!("projects/{project}/pipelines?sha={head_sha}&per_page={GITLAB_PAGE}"),
            ])?;
            let id = gitlab_failed_pipeline(&listed, head_sha)?;
            call(&[
                "api",
                "--hostname",
                host,
                "--method",
                "POST",
                &format!("projects/{project}/pipelines/{id}/retry"),
            ])?;
        }
        other => return Err(format!("the provider {other} has no CI to re-run")),
    }
    await_restart(&record, program, &repo, head_sha, config)
}

/// After a retry starts, the provider can still show the failure it replaces for a while; read then, that
/// old failure would be taken for the re-run's. Wait until CI shows something else (running, waiting or
/// passed), for no more than `RESTART_LIMIT` (and never past the CI timeout). A provider error on the way
/// proves nothing, so the wait goes on through it. A restart never seen is an error, not a started re-run:
/// either CI went on showing only the old failure, or it could not be read at all.
fn await_restart(
    record: &RunRecord,
    program: &Path,
    repo: &str,
    head_sha: &str,
    config: &CiWaitConfig,
) -> Result<(), String> {
    let kind = if record.provider == "gitlab" {
        Kind::GitLab
    } else {
        Kind::GitHub
    };
    let sessions = poll_sessions(record, program, kind, repo, head_sha)
        .ok_or_else(|| "the repository or commit cannot be addressed safely".to_string())?;
    let limit = config.timeout.min(RESTART_LIMIT);
    let deadline = Instant::now() + limit;
    let mut seen_failure = false;
    let mut last_error = None;
    while Instant::now() < deadline {
        match poll_once(&sessions, kind, head_sha, config, deadline) {
            Verdict::Failed(_) => seen_failure = true,
            Verdict::Unusable(reason) => last_error = Some(reason),
            Verdict::Passed | Verdict::Pending | Verdict::Empty => return Ok(()),
        }
        std::thread::sleep(
            config
                .poll_interval
                .max(MIN_POLL_INTERVAL)
                .min(deadline.saturating_duration_since(Instant::now())),
        );
    }
    let waited = limit.as_secs();
    match last_error {
        Some(reason) if !seen_failure => Err(format!(
            "CI could not be read after the re-run was requested ({waited}s): {reason}"
        )),
        _ => Err(format!(
            "CI still showed only the failure it replaces {waited}s after the re-run was requested"
        )),
    }
}

/// The sessions that list the checks of `head_sha`, or `None` when it cannot be addressed safely.
fn poll_sessions(
    record: &RunRecord,
    program: &Path,
    kind: Kind,
    repo: &str,
    head_sha: &str,
) -> Option<Vec<DraftSession>> {
    let calls = poll_calls(kind, repo, head_sha)?;
    Some(
        calls
            .into_iter()
            .map(|args| DraftSession {
                program: program.to_string_lossy().into_owned(),
                args,
                env: provider_environment(),
                cwd: record.worktree.clone(),
            })
            .collect(),
    )
}

/// The ids of the failed workflow runs in a `gh run list --json databaseId,conclusion` answer.
pub(crate) fn github_failed_runs(text: &str) -> Result<Vec<u64>, String> {
    let Ok(serde_json::Value::Array(rows)) = serde_json::from_str::<serde_json::Value>(text.trim())
    else {
        return Err("the workflow run listing is not a json array".to_string());
    };
    let mut failed = Vec::new();
    for row in &rows {
        let conclusion = row.get("conclusion").and_then(|c| c.as_str());
        if matches!(
            conclusion,
            Some("failure" | "timed_out" | "cancelled" | "startup_failure")
        ) {
            let id = row.get("databaseId").and_then(|i| i.as_u64());
            failed.push(id.ok_or_else(|| "a failed workflow run has no readable id".to_string())?);
        }
    }
    if failed.is_empty() {
        return Err("no failed workflow run of the commit to re-run".to_string());
    }
    Ok(failed)
}

/// The id of the commit's latest pipeline, when it failed.
pub(crate) fn gitlab_failed_pipeline(text: &str, head_sha: &str) -> Result<u64, String> {
    match latest_pipeline(text, head_sha)? {
        Some((id, "failed" | "canceled")) => Ok(id),
        Some((id, status)) => Err(format!(
            "the latest pipeline {id} of the commit is {status}, not failed"
        )),
        None => Err("no pipeline of the commit to retry".to_string()),
    }
}

/// The newest pipeline for exactly `head_sha` in a pipeline listing, with its status.
/// Every row for it must be well formed: a row that cannot be read might be the newest.
fn latest_pipeline(text: &str, head_sha: &str) -> Result<Option<(u64, &'static str)>, String> {
    let Ok(serde_json::Value::Array(rows)) = serde_json::from_str::<serde_json::Value>(text.trim())
    else {
        return Err("not a json array".to_string());
    };
    if rows.len() >= GITLAB_PAGE {
        return Err("more pipelines than one page holds".to_string());
    }
    let mut matching = Vec::new();
    for row in rows
        .iter()
        .filter(|row| row.get("sha").and_then(|s| s.as_str()) == Some(head_sha))
    {
        let (Some(id), Some(status)) = (
            row.get("id").and_then(|i| i.as_u64()),
            row.get("status").and_then(|s| s.as_str()),
        ) else {
            return Err("a pipeline for the commit has no readable id or status".to_string());
        };
        matching.push((id, known_status(status)));
    }
    Ok(matching.into_iter().max_by_key(|(id, _)| *id))
}

/// A pipeline status as one of the names the verdict knows, or "unknown".
fn known_status(status: &str) -> &'static str {
    const KNOWN: [&str; 9] = [
        "success",
        "failed",
        "canceled",
        "created",
        "waiting_for_resource",
        "preparing",
        "pending",
        "running",
        "scheduled",
    ];
    KNOWN
        .iter()
        .find(|known| **known == status)
        .copied()
        .unwrap_or("unknown")
}

fn github_verdict(text: &str) -> Verdict {
    let unusable =
        |why: &str| Verdict::Unusable(format!("the check-run listing is unusable: {why}"));
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text.trim()) else {
        return unusable("not json");
    };
    let (Some(total), Some(runs)) = (
        value.get("total_count").and_then(|t| t.as_u64()),
        value.get("check_runs").and_then(|r| r.as_array()),
    ) else {
        return unusable("no check runs");
    };
    if total as usize > runs.len() {
        return unusable("more check runs than one page holds");
    }
    let (mut failing, mut pending) = (Vec::new(), false);
    for run in runs {
        let name = run.get("name").and_then(|n| n.as_str()).map(clean_name);
        let status = run.get("status").and_then(|s| s.as_str());
        let conclusion = run.get("conclusion").and_then(|c| c.as_str());
        match (status, conclusion) {
            (Some("queued" | "in_progress" | "waiting" | "pending" | "requested"), _) => {
                pending = true
            }
            (Some("completed"), Some("success" | "neutral" | "skipped")) => {}
            (
                Some("completed"),
                Some(
                    "failure" | "timed_out" | "cancelled" | "action_required" | "startup_failure"
                    | "stale",
                ),
            ) => {
                if failing.len() < MAX_FAILING_NAMES {
                    failing.push(name.unwrap_or_else(|| "unnamed check".to_string()));
                }
            }
            _ => return unusable("a check run has an unrecognised state"),
        }
    }
    if !failing.is_empty() {
        Verdict::Failed(failing)
    } else if pending {
        Verdict::Pending
    } else if runs.is_empty() {
        Verdict::Empty
    } else {
        Verdict::Passed
    }
}

/// The combined status of a commit: its own `state` sums up every status, so a list cut short
/// by paging cannot hide a red one.
fn github_status_verdict(text: &str) -> Verdict {
    let unusable = |why: &str| Verdict::Unusable(format!("the commit status is unusable: {why}"));
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text.trim()) else {
        return unusable("not json");
    };
    let (Some(total), Some(state), Some(statuses)) = (
        value.get("total_count").and_then(|t| t.as_u64()),
        value.get("state").and_then(|s| s.as_str()),
        value.get("statuses").and_then(|s| s.as_array()),
    ) else {
        return unusable("no state");
    };
    if total == 0 {
        return Verdict::Empty;
    }
    match state {
        "success" => Verdict::Passed,
        "pending" => Verdict::Pending,
        "failure" | "error" => {
            let mut failing: Vec<String> = statuses
                .iter()
                .filter(|s| {
                    matches!(
                        s.get("state").and_then(|s| s.as_str()),
                        Some("failure" | "error")
                    )
                })
                .filter_map(|s| s.get("context").and_then(|c| c.as_str()).map(clean_name))
                .take(MAX_FAILING_NAMES)
                .collect();
            if failing.is_empty() {
                failing.push("commit status".to_string());
            }
            Verdict::Failed(failing)
        }
        _ => unusable("an unrecognised state"),
    }
}

fn gitlab_verdict(text: &str, head_sha: &str) -> Verdict {
    let latest = match latest_pipeline(text, head_sha) {
        Ok(latest) => latest,
        Err(why) => return Verdict::Unusable(format!("the pipeline listing is unusable: {why}")),
    };
    match latest {
        None => Verdict::Empty,
        Some((_, "success")) => Verdict::Passed,
        Some((id, "failed" | "canceled")) => Verdict::Failed(vec![format!("pipeline {id}")]),
        Some((
            _,
            "created" | "waiting_for_resource" | "preparing" | "pending" | "running" | "scheduled",
        )) => Verdict::Pending,
        Some(_) => Verdict::Unusable(
            "the pipeline listing is unusable: a pipeline has an unrecognised state".to_string(),
        ),
    }
}

/// A check's name is the provider's text: stripped of control characters and bounded.
fn clean_name(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect()
}

fn fail(
    store: &RunStore,
    record: &RunRecord,
    payload: serde_json::Value,
    outcome: CiOutcome,
) -> Result<CiOutcome, StoreError> {
    record_event(store, record, "stage.failed", payload)?;
    Ok(outcome)
}

fn record_event(
    store: &RunStore,
    record: &RunRecord,
    kind: &str,
    payload: serde_json::Value,
) -> Result<(), StoreError> {
    store.append_event(&Event {
        schema_version: 1,
        event_id: next_event_id(&record.run_id),
        run_id: record.run_id.clone(),
        project_id: record.project_id.clone(),
        feature_id: record.feature_id.clone(),
        kind: kind.to_string(),
        stage: Some(STAGE.to_string()),
        attempt: 1,
        occurred_at: now_rfc3339(),
        payload,
    })
}

/// Recorded when the person's Push and watch CI of a ready quick fix starts, and when the watch is over.
/// A run's phase ignores the push and CI stage events between them: it stays ready to merge.
pub const QUICK_FIX_CI_STARTED: &str = "quick_fix.ci_started";
pub const QUICK_FIX_CI_FINISHED: &str = "quick_fix.ci_finished";
/// How much of the end of a failing job's log the run page keeps.
const LOG_TAIL_CHARS: usize = 4000;
/// The largest CI file the syntax check reads.
const MAX_CI_FILE_BYTES: u64 = 1 << 20;

/// Whether `name` (a path in the repository) is a CI file `has_ci_config` knows: the GitLab pipeline file or
/// anything under `.github/workflows/`.
fn is_ci_file(name: &str) -> bool {
    name == ".gitlab-ci.yml" || name.starts_with(".github/workflows/")
}

/// The CI files among `names`, in order.
pub fn ci_files_changed(names: &[String]) -> Vec<String> {
    names
        .iter()
        .filter(|name| is_ci_file(name))
        .cloned()
        .collect()
}

/// The files the quick fix `record` changed against its target, as git names them.
pub fn quick_fix_changed_files(record: &RunRecord) -> Result<Vec<String>, String> {
    let target = format!("refs/heads/{}", record.target_branch);
    let base = crate::outcome::git_raw(&record.worktree, &["merge-base", &target, "HEAD"])
        .map_err(|e| e.to_string())?;
    let base = if base.success {
        base.stdout.trim().to_string()
    } else {
        record.base_sha.clone()
    };
    let diff = crate::outcome::git_raw(
        &record.worktree,
        &[
            "diff",
            "--name-only",
            "-z",
            // A move is then a delete and an add: the CI file that moved away is named, not only where it went.
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            &base,
            "HEAD",
            "--",
        ],
    )
    .map_err(|e| e.to_string())?;
    if !diff.success {
        return Err(format!("git diff failed: {}", diff.stderr.trim()));
    }
    Ok(diff
        .stdout
        .split('\0')
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect())
}

/// A quick syntax check of the YAML CI files among `files` in `worktree`, before anything is pushed: the first
/// problem found, naming the file and line. A file that is not YAML, or is gone (deleted by the fix), is not checked.
pub fn check_ci_syntax(worktree: &Path, files: &[String]) -> Result<(), String> {
    for file in files {
        if !(file.ends_with(".yml") || file.ends_with(".yaml")) || !is_ci_file(file) {
            continue;
        }
        let path = worktree.join(file);
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_CI_FILE_BYTES {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Err(format!("{file} is not readable text"));
        };
        if let Some(problem) = yaml_problem(&text) {
            return Err(format!("{file} does not parse: {problem}"));
        }
    }
    Ok(())
}

/// The first thing wrong with `text` as YAML that a quick look finds: a tab indenting a line, or a quoted
/// string, `[...]` or `{...}` opened as a value and never closed. Block scalars are not looked into.
fn yaml_problem(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    // The indent of the line that opened the block scalar being skipped.
    let mut block: Option<usize> = None;
    let mut n = 0;
    while n < lines.len() {
        let line = lines[n];
        let indent = line.len() - line.trim_start().len();
        let content = line.trim_start();
        if let Some(parent) = block {
            if content.is_empty() || indent > parent {
                n += 1;
                continue;
            }
            block = None;
        }
        if content.is_empty() || content.starts_with('#') {
            n += 1;
            continue;
        }
        if line[..indent].contains('\t') {
            return Some(format!("line {}: a tab indents the line", n + 1));
        }
        let mut value = content;
        while let Some(rest) = value.strip_prefix("- ") {
            value = rest.trim_start();
        }
        let after_key = match value.split_once(": ") {
            Some((key, rest)) if !key.starts_with(['"', '\'', '[', '{']) => rest.trim_start(),
            _ => value,
        };
        if after_key.starts_with(['|', '>']) {
            block = Some(indent);
        } else if after_key.starts_with(['[', '{', '"', '\'']) {
            let rest: Vec<&str> = std::iter::once(after_key)
                .chain(lines[n + 1..].iter().copied())
                .collect();
            match flow_value_end(&rest.join("\n")) {
                Ok(consumed) => n += consumed,
                Err(why) => return Some(format!("line {}: {why}", n + 1)),
            }
        }
        n += 1;
    }
    None
}

/// How many line breaks the flow collection or quoted string that `text` starts with spans, or why it is not closed.
fn flow_value_end(text: &str) -> Result<usize, &'static str> {
    let mut stack: Vec<char> = Vec::new();
    let mut breaks = 0;
    let mut last = ' ';
    let mut chars = text.chars().peekable();
    let mut first = true;
    while let Some(c) = chars.next() {
        // A quote starts a string at the start of the value, or inside a collection where a value may start.
        let opens_string = matches!(c, '"' | '\'')
            && (first || (!stack.is_empty() && matches!(last, '[' | '{' | ',' | ':')));
        if c == '\n' {
            breaks += 1;
        } else if opens_string {
            loop {
                match chars.next() {
                    None => return Err("a quoted string is not closed"),
                    Some('\n') => breaks += 1,
                    Some('\\') if c == '"' => {
                        if chars.next() == Some('\n') {
                            breaks += 1;
                        }
                    }
                    Some('\'') if c == '\'' && chars.peek() == Some(&'\'') => {
                        chars.next();
                    }
                    Some(end) if end == c => break,
                    Some(_) => {}
                }
            }
            if stack.is_empty() {
                return Ok(breaks);
            }
        } else if c == '[' || c == '{' {
            stack.push(c);
        } else if c == ']' || c == '}' {
            let open = if c == ']' { '[' } else { '{' };
            if stack.pop() != Some(open) {
                return Err("a bracket does not match");
            }
            if stack.is_empty() {
                return Ok(breaks);
            }
        } else if c == '#' && last.is_whitespace() {
            for skipped in chars.by_ref() {
                if skipped == '\n' {
                    breaks += 1;
                    break;
                }
            }
        }
        if !c.is_whitespace() {
            last = c;
        }
        first = false;
    }
    Err(if stack.last() == Some(&'{') {
        "a { is not closed"
    } else {
        "a [ is not closed"
    })
}

/// How the CI of a ready quick fix's head stands, from what its watch recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickFixCi {
    /// `not_pushed` (nothing watched at this head), `watching`, `passed`, `failed`, `timed_out`, `errored`,
    /// `skipped` or `push_failed`.
    pub state: String,
    /// The failing checks, for a `failed` state.
    pub failing: Vec<String>,
    /// The end of the failing jobs' logs, for a `failed` state.
    pub log_tail: String,
    /// Why a watch ended without a result, for a `timed_out`, `errored` or `push_failed` state.
    pub reason: String,
}

/// The state of the CI watch of the run with `events` at `head`: a watch that ended at another head says nothing.
pub fn quick_fix_ci_state(events: &[Event], head: &str) -> QuickFixCi {
    let mut state = QuickFixCi {
        state: "not_pushed".to_string(),
        failing: Vec::new(),
        log_tail: String::new(),
        reason: String::new(),
    };
    let last = events
        .iter()
        .rev()
        .find(|event| event.kind == QUICK_FIX_CI_STARTED || event.kind == QUICK_FIX_CI_FINISHED);
    let Some(last) = last else {
        return state;
    };
    if last.kind == QUICK_FIX_CI_STARTED {
        state.state = "watching".to_string();
        return state;
    }
    let payload = &last.payload;
    if payload["head_sha"].as_str() != Some(head) {
        return state;
    }
    state.state = payload["result"].as_str().unwrap_or("errored").to_string();
    state.failing = payload["failing"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|name| name.as_str().map(str::to_string))
        .collect();
    state.log_tail = payload["log_tail"].as_str().unwrap_or_default().to_string();
    state.reason = payload["reason"].as_str().unwrap_or_default().to_string();
    state
}

/// Why the quick fix `record` may not be merged yet although it is ready: it changed CI files and its CI has not
/// passed at `head`. `None` when it changed none, or CI passed.
pub fn quick_fix_ci_merge_refusal(
    record: &RunRecord,
    events: &[Event],
    head: &str,
) -> Option<String> {
    let files = match quick_fix_changed_files(record) {
        Ok(names) => ci_files_changed(&names),
        Err(why) => return Some(format!("its changed files cannot be read: {why}")),
    };
    if files.is_empty() || quick_fix_ci_state(events, head).state == "passed" {
        return None;
    }
    Some(format!(
        "{} is not merged until its CI passes: it changed {}; push it and watch CI first",
        record.run_id,
        files.join(", ")
    ))
}

/// Whether the person's Push and watch CI of the quick fix `run_id` may start, checked before anything is pushed:
/// the CI files it changed, or the reason. It must be ready to merge in a merge-local project, have changed CI
/// files and have them at the head its related tests passed at, and the YAML among them must parse.
pub fn quick_fix_ci_check(store: &RunStore, run_id: &str) -> Result<Vec<String>, String> {
    let record = store.load(run_id).map_err(|e| e.to_string())?;
    let events = store.events(run_id).map_err(|e| e.to_string())?;
    if let Some(refusal) = crate::accept::quick_fix_merge_refusal(&record, &events) {
        return Err(refusal);
    }
    if !crate::accept::quick_fix_ready(&events) {
        return Err(format!("{run_id} is not a quick fix ready to merge"));
    }
    let files = ci_files_changed(&quick_fix_changed_files(&record)?);
    if files.is_empty() {
        return Err(format!(
            "{run_id} changed no CI files: there is no CI to watch, merge it instead"
        ));
    }
    let head = crate::outcome::git_raw(&record.worktree, &["rev-parse", "HEAD"])
        .map_err(|e| e.to_string())?
        .stdout;
    if crate::accept::gate_head(&events).as_deref() != Some(head.trim()) {
        return Err(format!(
            "{run_id} is not a quick fix ready to merge: its head changed after its related tests ran; \
             send it back to run them again"
        ));
    }
    check_ci_syntax(&record.worktree, &files)
        .map_err(|why| format!("{why}; nothing was pushed"))?;
    Ok(files)
}

/// Why the pipeline of a quick fix's push is not watched: the push published `pushed`, not the commit `checked`
/// (its CI files parsed and its tests ran there), because the branch moved in between. `None` when they are one.
pub fn quick_fix_ci_pushed_other_head(checked: &str, pushed: &str) -> Option<String> {
    (checked != pushed).then(|| {
        format!(
            "the branch moved while it was pushed: {checked} was checked and {pushed} was pushed; \
             push it again"
        )
    })
}

/// Push the branch of the quick fix `run_id` (never its target) and watch the pipeline of the pushed head with
/// the provider CLI at `program`, recording the watch's start and its end on the run. Logs go under `logs`.
/// What the watch found is recorded, never returned: an error here means the run's own record could not be written.
pub fn push_and_watch_quick_fix_ci(
    store: &RunStore,
    run_id: &str,
    program: &Path,
    logs: &Path,
    config: &CiWaitConfig,
) -> Result<(), StoreError> {
    let record = store.load(run_id)?;
    let _ = std::fs::create_dir_all(logs);
    let head = crate::outcome::git_raw(&record.worktree, &["rev-parse", "HEAD"])?
        .stdout
        .trim()
        .to_string();
    let loose = |kind: &str, payload: serde_json::Value| {
        store.append_event(&Event {
            schema_version: 1,
            event_id: next_event_id(&record.run_id),
            run_id: record.run_id.clone(),
            project_id: record.project_id.clone(),
            feature_id: record.feature_id.clone(),
            kind: kind.to_string(),
            stage: None,
            attempt: 1,
            occurred_at: now_rfc3339(),
            payload,
        })
    };
    loose(
        QUICK_FIX_CI_STARTED,
        serde_json::json!({ "head_sha": head, "branch": record.branch }),
    )?;
    let finished = |result: &str, extra: serde_json::Value| {
        let mut payload = serde_json::json!({ "result": result, "head_sha": head });
        if let (Some(into), Some(from)) = (payload.as_object_mut(), extra.as_object()) {
            into.extend(from.clone());
        }
        loose(QUICK_FIX_CI_FINISHED, payload)
    };
    let pushed = match crate::push_stage::push_run_branch(store, run_id, &logs.join("ci-push.log"))
    {
        Ok(pushed) => pushed,
        Err(err) => {
            return finished(
                "push_failed",
                serde_json::json!({ "reason": err.to_string() }),
            )
        }
    };
    let pushed_head = match pushed {
        crate::push_stage::PushOutcome::Pushed { head_sha } => head_sha,
        crate::push_stage::PushOutcome::Failed { reason } => {
            return finished("push_failed", serde_json::json!({ "reason": reason }))
        }
    };
    if let Some(reason) = quick_fix_ci_pushed_other_head(&head, &pushed_head) {
        return finished("errored", serde_json::json!({ "reason": reason }));
    }
    let outcome = wait_for_ci_logged(
        store,
        run_id,
        program,
        &pushed_head,
        config,
        Some(&logs.join("ci.log")),
    );
    match outcome {
        Ok(CiOutcome::Passed) => finished("passed", serde_json::json!({})),
        Ok(CiOutcome::Skipped) => finished("skipped", serde_json::json!({})),
        Ok(CiOutcome::TimedOut) => finished("timed_out", serde_json::json!({})),
        Ok(CiOutcome::Errored { reason }) => {
            finished("errored", serde_json::json!({ "reason": reason }))
        }
        Ok(CiOutcome::Failed { failing }) => {
            let text = crate::ci_fix::failing_job_logs(
                store,
                run_id,
                program,
                &pushed_head,
                config.command_timeout,
            )
            .text;
            let skip = text.chars().count().saturating_sub(LOG_TAIL_CHARS);
            let tail: String = text.chars().skip(skip).collect();
            finished(
                "failed",
                serde_json::json!({ "failing": failing, "log_tail": tail }),
            )
        }
        Err(err) => finished("errored", serde_json::json!({ "reason": err.to_string() })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_github_retry_reruns_each_failed_workflow_run_of_the_commit_and_nothing_else() {
        let listed = r#"[{"databaseId":42,"conclusion":"failure"},{"databaseId":41,"conclusion":"success"},{"databaseId":43,"conclusion":"timed_out"},{"databaseId":44,"conclusion":"cancelled"},{"databaseId":45,"conclusion":""}]"#;
        assert_eq!(github_failed_runs(listed), Ok(vec![42, 43, 44]));
        assert!(
            github_failed_runs(r#"[{"databaseId":41,"conclusion":"success"}]"#)
                .unwrap_err()
                .contains("no failed workflow run")
        );
        assert!(github_failed_runs("not json").is_err());
        assert!(
            github_failed_runs(r#"[{"conclusion":"failure"}]"#).is_err(),
            "a failed run without an id is unusable"
        );
    }

    #[test]
    fn a_gitlab_retry_retries_the_latest_pipeline_of_the_commit_only_when_it_failed() {
        let text = pipelines(&[
            (7, SHA, "failed"),
            (9, SHA, "failed"),
            (12, "b".repeat(40).as_str(), "failed"),
        ]);
        assert_eq!(gitlab_failed_pipeline(&text, SHA), Ok(9));
        assert!(gitlab_failed_pipeline(
            &pipelines(&[(7, SHA, "failed"), (9, SHA, "success")]),
            SHA
        )
        .is_err());
        assert!(gitlab_failed_pipeline("[]", SHA).is_err());
    }

    fn runs(rows: &str, total: usize) -> String {
        format!("{{\"total_count\":{total},\"check_runs\":[{rows}]}}")
    }
    fn run(name: &str, status: &str, conclusion: &str) -> String {
        let c = if conclusion.is_empty() {
            "null".to_string()
        } else {
            format!("\"{conclusion}\"")
        };
        format!("{{\"name\":\"{name}\",\"status\":\"{status}\",\"conclusion\":{c}}}")
    }

    #[test]
    fn github_all_completed_successfully_passes() {
        let text = runs(
            &[
                run("a", "completed", "success"),
                run("b", "completed", "skipped"),
            ]
            .join(","),
            2,
        );
        assert_eq!(github_verdict(&text), Verdict::Passed);
    }

    #[test]
    fn github_a_failed_run_fails_even_while_others_are_pending() {
        let text = runs(
            &[
                run("a", "in_progress", ""),
                run("b", "completed", "failure"),
            ]
            .join(","),
            2,
        );
        assert_eq!(
            github_verdict(&text),
            Verdict::Failed(vec!["b".to_string()])
        );
    }

    #[test]
    fn github_unfinished_or_absent_runs_keep_waiting() {
        assert_eq!(
            github_verdict(&runs(&run("a", "queued", ""), 1)),
            Verdict::Pending
        );
        assert_eq!(github_verdict(&runs("", 0)), Verdict::Empty);
    }

    #[test]
    fn github_an_unusable_answer_is_never_green() {
        assert!(matches!(github_verdict("not json"), Verdict::Unusable(_)));
        assert!(matches!(
            github_verdict(&runs(&run("a", "completed", "success"), 150)),
            Verdict::Unusable(_)
        ));
        assert!(matches!(
            github_verdict(&runs(&run("a", "completed", "mystery"), 1)),
            Verdict::Unusable(_)
        ));
        assert!(matches!(
            github_verdict(&runs(&run("a", "wobbling", ""), 1)),
            Verdict::Unusable(_)
        ));
    }

    const SHA: &str = "abc";

    fn pipelines(rows: &[(u64, &str, &str)]) -> String {
        let parts: Vec<String> = rows
            .iter()
            .map(|(id, sha, st)| format!("{{\"id\":{id},\"sha\":\"{sha}\",\"status\":\"{st}\"}}"))
            .collect();
        format!("[{}]", parts.join(","))
    }

    #[test]
    fn gitlab_the_latest_pipeline_for_the_sha_decides() {
        let text = pipelines(&[
            (5, SHA, "success"),
            (9, SHA, "failed"),
            (12, "other", "success"),
        ]);
        assert_eq!(
            gitlab_verdict(&text, SHA),
            Verdict::Failed(vec!["pipeline 9".to_string()])
        );
        assert_eq!(
            gitlab_verdict(&pipelines(&[(9, SHA, "success")]), SHA),
            Verdict::Passed
        );
    }

    #[test]
    fn gitlab_a_malformed_row_for_the_sha_is_unusable_not_ignored() {
        let text = format!("[{{\"id\":4,\"sha\":\"{SHA}\",\"status\":\"success\"}},{{\"id\":9,\"sha\":\"{SHA}\"}}]");
        assert!(matches!(gitlab_verdict(&text, SHA), Verdict::Unusable(_)));
        let text = format!("[{{\"id\":4,\"sha\":\"{SHA}\",\"status\":\"success\"}},{{\"id\":\"9\",\"sha\":\"{SHA}\",\"status\":\"failed\"}}]");
        assert!(matches!(gitlab_verdict(&text, SHA), Verdict::Unusable(_)));
    }

    #[test]
    fn gitlab_running_or_absent_pipelines_keep_waiting_and_odd_ones_are_unusable() {
        assert_eq!(
            gitlab_verdict(&pipelines(&[(9, SHA, "running")]), SHA),
            Verdict::Pending
        );
        assert_eq!(gitlab_verdict("[]", SHA), Verdict::Empty);
        assert!(matches!(
            gitlab_verdict(&pipelines(&[(9, SHA, "manual")]), SHA),
            Verdict::Unusable(_)
        ));
        assert!(matches!(gitlab_verdict("{}", SHA), Verdict::Unusable(_)));
    }
    #[test]
    fn a_workflow_directory_entry_that_cannot_be_read_counts_as_configured() {
        let unreadable: Vec<std::io::Result<std::fs::DirEntry>> = vec![Err(std::io::Error::from(
            std::io::ErrorKind::PermissionDenied,
        ))];
        assert!(has_workflow_entry(unreadable));
        let none: Vec<std::io::Result<std::fs::DirEntry>> = Vec::new();
        assert!(!has_workflow_entry(none));
    }

    #[cfg(unix)]
    #[test]
    fn a_config_that_cannot_be_inspected_counts_as_configured_not_absent() {
        // `loop/x` fails with ELOOP, an error that is not NotFound.
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-ci-wait-loop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink("loop", dir.join("loop")).unwrap();
        let worktree = dir.join("loop");
        assert!(has_ci_config(&worktree, Kind::GitLab));
        assert!(has_ci_config(&worktree, Kind::GitHub));
        // A missing directory is the only thing that proves absence.
        assert!(!has_ci_config(&dir.join("missing"), Kind::GitLab));
        assert!(!has_ci_config(&dir.join("missing"), Kind::GitHub));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
