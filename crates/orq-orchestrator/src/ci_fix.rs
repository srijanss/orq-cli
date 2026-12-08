//! When CI is red on the pushed branch: let a harness session fix it, gate and push the
//! fix, and wait on CI again, up to a number of attempts. A CI still red after that fails
//! the run; the worktree is left as it is for inspection.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::ci_wait::{address, github_failed_runs, gitlab_failed_pipeline, CiOutcome, GITLAB_PAGE};
use crate::gate::Gate;
use crate::gate_fix::{clear_report, read_report, FixSessionSpec, UNRELATED_FAILURE_FILE};
use crate::gate_stage::{run_gate_attempt, GateOutcome};
use crate::implement::{next_event_id, now_rfc3339, run_session_stage, ImplementSession};
use crate::push_stage::PushOutcome;
use crate::review_draft::{run_captured, run_tail, DraftSession, Kept, SessionFailure};
use crate::review_request::{provider_environment, repository_url};
use crate::store::{Event, RunRecord, RunStore, StoreError};

const FIX_STAGE: &str = "ci_fix";
const CI_STAGE: &str = "ci";
/// How much of the end of a job's log is kept.
const JOB_LOG_BYTES: usize = 64 * 1024;
/// How much of a log before its kept end is read too: it tells whether the end starts a line,
/// and a secret the cut falls inside is only recognised whole.
const JOB_LOG_LEAD_IN: usize = 16 * 1024;
/// How many failing jobs' logs are fetched: what a fix session waits for and reads stays bounded.
const MAX_JOB_LOGS: usize = 10;
/// One page of a pipeline's failed jobs.
const JOB_PAGE: usize = 100;
/// A job's name and url are the provider's text: bounded, like a check's name.
const MAX_JOB_TEXT_CHARS: usize = 300;

/// The logs of the failing jobs of a commit's CI, as text a fix session reads: a session cannot
/// run the provider's CLI itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailingJobLogs {
    /// A section per failing job: its name, its id and url, and its log or why there is none.
    pub text: String,
    /// Whether every failing job's log is in `text`.
    pub complete: bool,
}

/// A failing job, and the provider call that prints its log, or why its log is not fetched.
struct FailingJob {
    name: String,
    id: u64,
    url: Option<String>,
    log_call: Result<Vec<String>, String>,
}

/// Fetch the log of every failing job of `head_sha`'s CI with the provider CLI at `program`,
/// each call given `timeout`. Nothing here fails the run: a job that cannot be listed or read
/// says so in the text.
pub fn failing_job_logs(
    store: &RunStore,
    run_id: &str,
    program: &Path,
    head_sha: &str,
    timeout: Duration,
) -> FailingJobLogs {
    let unlisted = |why: String| FailingJobLogs {
        text: format!("The failing jobs could not be listed: {why}\n"),
        complete: false,
    };
    let record = match store.load(run_id) {
        Ok(record) => record,
        Err(err) => return unlisted(format!("{err:?}")),
    };
    let session = |args: Vec<String>| DraftSession {
        program: program.to_string_lossy().into_owned(),
        args,
        env: provider_environment(),
        cwd: record.worktree.clone(),
    };
    let call = |args: Vec<String>| {
        run_captured(&session(args), timeout).map_err(|failure| describe(program, &failure))
    };
    let Listing { jobs, unread } = match failing_jobs(&record, head_sha, &call) {
        Ok(listing) => listing,
        Err(why) => return unlisted(why),
    };
    if jobs.is_empty() {
        let none = "the provider lists no failing job of the commit";
        return unlisted(match unread {
            Some(unread) => format!("{none}. {unread}"),
            None => none.to_string(),
        });
    }
    let mut text = String::new();
    let mut complete = true;
    let mut fetched = 0;
    for job in &jobs {
        let place = match &job.url {
            Some(url) => format!("id {}, {url}", job.id),
            None => format!("id {}", job.id),
        };
        text.push_str(&format!("== Failing job: {} ({place}) ==\n", job.name));
        let log_call = match &job.log_call {
            Ok(_) if fetched >= MAX_JOB_LOGS => Err(format!(
                "only the first {MAX_JOB_LOGS} failing jobs' logs are."
            )),
            Ok(log_call) => Ok(log_call.clone()),
            Err(why) => Err(why.clone()),
        };
        let log_call = match log_call {
            Ok(log_call) => log_call,
            Err(why) => {
                complete = false;
                text.push_str(&format!("This job's log was not fetched: {why}\n\n"));
                continue;
            }
        };
        fetched += 1;
        let read = JOB_LOG_BYTES + JOB_LOG_LEAD_IN;
        match run_tail(&session(log_call), timeout, read) {
            Ok(log) => text.push_str(&log_end(&log)),
            Err(failure) => {
                complete = false;
                let why = describe(program, &failure);
                text.push_str(&format!("This job's log could not be fetched: {why}"));
            }
        }
        text.push_str("\n\n");
    }
    if let Some(unread) = unread {
        complete = false;
        text.push_str(&format!("{unread}\n"));
    }
    FailingJobLogs { text, complete }
}

/// The end of a job's log: all of it when it fits in `JOB_LOG_BYTES`, else its last lines that
/// do, under a line saying how much was left out. `log` holds the lead-in before that end too.
fn log_end(log: &Kept) -> String {
    if log.total <= JOB_LOG_BYTES {
        return plain_text(&log.bytes);
    }
    // The kept part starts after the first line break from the byte before the last
    // `JOB_LOG_BYTES`; a last line too long to fit is cut there instead.
    let cut = log.bytes.len().saturating_sub(JOB_LOG_BYTES);
    let from = cut.saturating_sub(1);
    let start = log.bytes[from..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map(|at| from + at + 1)
        .filter(|start| *start < log.bytes.len())
        .unwrap_or(cut);
    let (lead_in, end) = log.bytes.split_at(start);
    format!(
        "(the first {} bytes of this log were left out; its last {} bytes follow)\n{}",
        log.total - end.len(),
        end.len(),
        cut_end(lead_in, end, log.total > log.bytes.len())
    )
}

/// The kept `end` of a cut log as plain text. Its secrets are those found reading it together
/// with the `lead_in` before it: one the cut falls inside is not recognised by its end alone.
/// `mid_log` says the lead-in does not start the log.
fn cut_end(lead_in: &[u8], end: &[u8], mid_log: bool) -> String {
    let end = unstyled(end);
    let alone = orq_core::redact::redact(end.trim_end());
    let mut read = format!("{}{end}", unstyled(lead_in));
    if mid_log && starts_inside_a_private_key(&read) {
        // The block's BEGIN line was not read: one stands in for it, so the block is recognised.
        read.insert_str(0, "-----BEGIN PRIVATE KEY-----\n");
    }
    let whole = orq_core::redact::redact(read.trim_end());
    // What both readings end with is the end as the whole reading has it: a secret that starts
    // before the cut is gone from it.
    let shared: usize = alone
        .chars()
        .rev()
        .zip(whole.chars().rev())
        .take_while(|(alone, whole)| alone == whole)
        .map(|(c, _)| c.len_utf8())
        .sum();
    if shared == alone.len() {
        return alone;
    }
    format!(
        "{}{}",
        orq_core::redact::REDACTED,
        &alone[alone.len() - shared..]
    )
}

/// Whether `text` has the END line of a private key block before any BEGIN line of one: it
/// starts inside the block.
fn starts_inside_a_private_key(text: &str) -> bool {
    // Both lines end alike, so the first such ending is the first of either.
    let Some(at) = text.find("PRIVATE KEY-----") else {
        return false;
    };
    let Some(dashes) = text[..at].rfind("-----") else {
        return false;
    };
    let label = &text[dashes + "-----".len()..at];
    label.starts_with("END ") && label.chars().all(|c| c.is_ascii_uppercase() || c == ' ')
}

/// A log as plain text: a terminal's colour and cursor codes and other control characters are
/// dropped (a line break and a tab stay), and so are secrets.
fn plain_text(log: &[u8]) -> String {
    orq_core::redact::redact(unstyled(log).trim_end())
}

/// A log without a terminal's colour and cursor codes and other control characters; a line
/// break and a tab stay.
fn unstyled(log: &[u8]) -> String {
    let text = String::from_utf8_lossy(log);
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            // A control sequence ends at its first character from `@` to `~`.
            chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        } else if !c.is_control() || c == '\n' || c == '\t' {
            plain.push(c);
        }
    }
    plain
}

/// The failing jobs found of a commit's CI, and what of that CI was not looked at for more.
struct Listing {
    jobs: Vec<FailingJob>,
    unread: Option<String>,
}

/// The failing jobs of `head_sha`'s CI, as the provider lists them.
fn failing_jobs(
    record: &RunRecord,
    head_sha: &str,
    call: &dyn Fn(Vec<String>) -> Result<String, String>,
) -> Result<Listing, String> {
    let repo = repository_url(record).map_err(|err| format!("{err:?}"))?;
    let (host, path) = address(&repo, head_sha)
        .ok_or_else(|| "the repository or commit cannot be addressed safely".to_string())?;
    match record.provider.as_str() {
        "github" => github_failing_jobs(&format!("{host}/{path}"), head_sha, call),
        "gitlab" => gitlab_failing_jobs(host, path, head_sha, call)
            .map(|jobs| Listing { jobs, unread: None }),
        other => Err(format!("the provider {other} has no CI job logs")),
    }
}

/// The text of a field of a provider's json row, cleaned.
fn text_field(row: &serde_json::Value, name: &str) -> Option<String> {
    row.get(name).and_then(|v| v.as_str()).map(clean_text)
}

/// The failed jobs of each failed workflow run of the commit; a job's log is that of its failed
/// steps.
fn github_failing_jobs(
    repo: &str,
    head_sha: &str,
    call: &dyn Fn(Vec<String>) -> Result<String, String>,
) -> Result<Listing, String> {
    let gh = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    let listed = call(gh(&[
        "run",
        "list",
        "-R",
        repo,
        "--commit",
        head_sha,
        "--json",
        "databaseId,conclusion",
        "--limit",
        "100",
    ]))?;
    let mut failed = Vec::new();
    let mut cancelled = Vec::new();
    let runs = github_failed_runs(&listed)?;
    let mut looked_at = 0;
    for run in &runs {
        // Looking at a run is a provider call: no more runs are looked at than jobs' logs are
        // fetched, and none once that many failed jobs are found.
        if looked_at == MAX_JOB_LOGS || failed.len() >= MAX_JOB_LOGS {
            break;
        }
        looked_at += 1;
        let run = run.to_string();
        let viewed = call(gh(&["run", "view", &run, "--json", "jobs", "-R", repo]))?;
        let rows = serde_json::from_str::<serde_json::Value>(viewed.trim())
            .ok()
            .and_then(|view| view.get("jobs").and_then(|jobs| jobs.as_array()).cloned())
            .ok_or_else(|| format!("the jobs of workflow run {run} are not a json list"))?;
        for row in &rows {
            // A cancelled job has no failed step: its whole log is what there is to read.
            let (jobs, log) = match row.get("conclusion").and_then(|c| c.as_str()) {
                Some("failure" | "timed_out" | "startup_failure") => (&mut failed, "--log-failed"),
                Some("cancelled") => (&mut cancelled, "--log"),
                _ => continue,
            };
            let id = row
                .get("databaseId")
                .and_then(|id| id.as_u64())
                .ok_or_else(|| "a failing job has no readable id".to_string())?;
            jobs.push(FailingJob {
                name: text_field(row, "name").unwrap_or_else(|| "unnamed job".to_string()),
                id,
                url: text_field(row, "url"),
                log_call: Ok(gh(&[
                    "run",
                    "view",
                    &run,
                    log,
                    "--job",
                    &id.to_string(),
                    "-R",
                    repo,
                ])),
            });
        }
    }
    let unread = match runs.len() - looked_at {
        0 => None,
        1 => Some("1 more failed workflow run of the commit was not looked at.".to_string()),
        more => Some(format!(
            "{more} more failed workflow runs of the commit were not looked at."
        )),
    };
    if failed.is_empty() {
        return Ok(Listing {
            jobs: cancelled,
            unread,
        });
    }
    // Beside a job that failed, a cancelled one is mostly a sibling stopped because of it: it is
    // named, and its log is left where it is.
    for job in &mut cancelled {
        job.log_call = Err("the job was cancelled, and another job failed.".to_string());
    }
    failed.append(&mut cancelled);
    Ok(Listing {
        jobs: failed,
        unread,
    })
}

/// The failed jobs of the commit's latest pipeline; a job's log is its trace.
fn gitlab_failing_jobs(
    host: &str,
    path: &str,
    head_sha: &str,
    call: &dyn Fn(Vec<String>) -> Result<String, String>,
) -> Result<Vec<FailingJob>, String> {
    let project = path.replace('/', "%2F");
    let api = |endpoint: String| {
        vec![
            "api".to_string(),
            "--hostname".to_string(),
            host.to_string(),
            endpoint,
        ]
    };
    let pipelines = call(api(format!(
        "projects/{project}/pipelines?sha={head_sha}&per_page={GITLAB_PAGE}"
    )))?;
    let pipeline = gitlab_failed_pipeline(&pipelines, head_sha)?;
    let listed = call(api(format!(
        "projects/{project}/pipelines/{pipeline}/jobs?scope[]=failed&per_page={JOB_PAGE}"
    )))?;
    let Ok(serde_json::Value::Array(rows)) =
        serde_json::from_str::<serde_json::Value>(listed.trim())
    else {
        return Err("the job listing is not a json array".to_string());
    };
    rows.iter()
        // A job allowed to fail did not fail the pipeline.
        .filter(|row| row.get("allow_failure").and_then(|a| a.as_bool()) != Some(true))
        .map(|row| {
            let id = row
                .get("id")
                .and_then(|id| id.as_u64())
                .ok_or_else(|| "a failing job has no readable id".to_string())?;
            Ok(FailingJob {
                name: text_field(row, "name").unwrap_or_else(|| "unnamed job".to_string()),
                id,
                url: text_field(row, "web_url"),
                log_call: Ok(api(format!("projects/{project}/jobs/{id}/trace"))),
            })
        })
        .collect()
}

/// Why a provider call gave nothing, in the CLI's own words where it said any.
fn describe(program: &Path, failure: &SessionFailure) -> String {
    let cli = program
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "the provider CLI".to_string());
    let reason = failure.reason.replace("the drafting session", &cli);
    let said = failure.stderr.trim();
    orq_core::redact::redact(&if said.is_empty() {
        reason
    } else {
        format!("{reason}: {said}")
    })
}

/// The provider's text for a name or a url: stripped of control characters and bounded.
fn clean_text(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_JOB_TEXT_CHARS)
        .collect()
}

/// What the loop needs from the outside world. The orchestrator owns the order of events;
/// the caller owns talking to the CI provider, pushing, and describing failures.
pub trait CiFixSteps {
    /// Wait for CI on the commit `head_sha`.
    fn wait(&mut self, head_sha: &str) -> Result<CiOutcome, StoreError>;
    /// Publish the branch again after a fix.
    fn push(&mut self) -> Result<PushOutcome, StoreError>;
    /// The text of the failure log for these failing checks (fetched from the provider).
    fn failure_log(&mut self, failing: &[String]) -> String;
    /// The fix session of attempt `attempt` (from 1), given the file holding the failure log; an
    /// error starts no session and stops the loop with it.
    fn fix_session(
        &mut self,
        attempt: u32,
        failure_log: &Path,
    ) -> Result<FixSessionSpec, StoreError>;
    /// The fix session just ended, before anything else runs: what it sees is the session's doing
    /// and nothing the gate or a later step did.
    fn fix_session_ended(&mut self) {}
    /// Start the failed CI of `head_sha` again, with no change, as the provider's retry does. An error
    /// says why it could not start.
    fn retry(&mut self, head_sha: &str) -> Result<(), String> {
        let _ = head_sha;
        Err("this provider's CI cannot be re-run".to_string())
    }
}

pub struct CiFixConfig<'a> {
    pub gate: &'a Gate,
    pub gate_enabled: bool,
    pub gate_log: &'a Path,
    /// Where each attempt's failure log is written (created if missing).
    pub log_dir: &'a Path,
    pub max_attempts: u32,
    /// Set for every gate run after a fix.
    pub env: &'a [(String, String)],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CiFixOutcome {
    /// CI is green, after `fix_attempts` fix sessions.
    Passed { fix_attempts: u32 },
    /// CI is disabled for the run.
    Skipped,
    /// CI never gave a verdict in time; nothing was fixed.
    TimedOut { fix_attempts: u32 },
    /// CI could not be read.
    Errored { fix_attempts: u32, reason: String },
    /// Still red after `fix_attempts` fix sessions; the run has failed.
    Failed {
        fix_attempts: u32,
        failing: Vec<String>,
    },
    /// A fix left the gate red, so it was not pushed; the run has failed.
    GateFailed {
        fix_attempts: u32,
        step: usize,
        exit_code: Option<i32>,
    },
    /// A fix could not be pushed; the run has failed.
    PushFailed { fix_attempts: u32, reason: String },
    /// The fix session reported that the failure is not caused by this run's changes and left it
    /// alone; `summary` is what it wrote, for the person to decide on. CI was retried once without
    /// a change and did not pass; `rerun` says how that went. The run has not failed.
    Unrelated {
        fix_attempts: u32,
        summary: String,
        rerun: String,
    },
}

/// Wait on CI for `head_sha`; while it is red and fewer than `config.max_attempts` fixes
/// were tried, write the failure log, run a fix session, rerun the gate, push, and wait on
/// the pushed commit.
pub fn run_ci_fix_loop(
    store: &RunStore,
    run_id: &str,
    head_sha: &str,
    config: &CiFixConfig,
    steps: &mut impl CiFixSteps,
) -> Result<CiFixOutcome, StoreError> {
    let worktree = store.load(run_id)?.worktree;
    let mut head = head_sha.to_string();
    let mut fix_attempts = 0;
    loop {
        let failing = match steps.wait(&head)? {
            CiOutcome::Passed => return Ok(CiFixOutcome::Passed { fix_attempts }),
            CiOutcome::Skipped => return Ok(CiFixOutcome::Skipped),
            CiOutcome::TimedOut => return Ok(CiFixOutcome::TimedOut { fix_attempts }),
            CiOutcome::Errored { reason } => {
                return Ok(CiFixOutcome::Errored {
                    fix_attempts,
                    reason,
                })
            }
            CiOutcome::Failed { failing } => failing,
        };
        if fix_attempts >= config.max_attempts {
            let reason = format!("CI is still failing after {fix_attempts} fix attempt(s)");
            fail_run(
                store,
                run_id,
                fix_attempts + 1,
                serde_json::json!({ "reason": reason, "failing": failing }),
            )?;
            return Ok(CiFixOutcome::Failed {
                fix_attempts,
                failing,
            });
        }
        fix_attempts += 1;

        let failure_log = config
            .log_dir
            .join(format!("ci-failure-{fix_attempts}.log"));
        let failure_log = write_failure_log(
            &worktree,
            config.log_dir,
            &failure_log,
            &steps.failure_log(&failing),
        )?;

        // A report left by an earlier session or run must not speak for this one.
        let report = config.log_dir.join(UNRELATED_FAILURE_FILE);
        if let Err(e) = clear_report(&report) {
            return Err(StoreError::Corrupt(format!(
                "cannot clear the earlier unrelated-failure report {}: {e}",
                report.display()
            )));
        }
        let spec = steps.fix_session(fix_attempts, &failure_log)?;
        let session = ImplementSession {
            program: &spec.program,
            args: &spec.args,
            env: &spec.env,
            cwd: &spec.cwd,
            session_id: spec.session_id.as_deref(),
            log: &spec.log,
            terminal: spec.terminal,
            exit_marker: spec.exit_marker.as_deref(),
        };
        // The session's own result is not trusted: the gate and CI decide.
        let ran = run_session_stage(store, run_id, &session, FIX_STAGE, fix_attempts);
        steps.fix_session_ended();
        ran?;
        if let Some(summary) = read_report(&report) {
            return retry_unrelated(store, run_id, &head, fix_attempts, summary, &failing, steps);
        }

        match run_gate_attempt(
            store,
            run_id,
            config.gate,
            config.gate_enabled,
            config.gate_log,
            fix_attempts,
            config.env,
            None,
        )? {
            GateOutcome::Passed | GateOutcome::Skipped { .. } => {}
            GateOutcome::Failed { step, exit_code } => {
                let reason = format!(
                    "the gate failed after CI fix attempt {fix_attempts}; nothing was pushed"
                );
                fail_run(
                    store,
                    run_id,
                    fix_attempts,
                    serde_json::json!({ "reason": reason }),
                )?;
                return Ok(CiFixOutcome::GateFailed {
                    fix_attempts,
                    step,
                    exit_code,
                });
            }
        }

        match steps.push()? {
            PushOutcome::Pushed { head_sha } => head = head_sha,
            PushOutcome::Failed { reason } => {
                let message = format!("pushing CI fix attempt {fix_attempts} failed: {reason}");
                fail_run(
                    store,
                    run_id,
                    fix_attempts,
                    serde_json::json!({ "reason": message }),
                )?;
                return Ok(CiFixOutcome::PushFailed {
                    fix_attempts,
                    reason,
                });
            }
        }
    }
}

/// CI reported unrelated is mostly a flaky test: retry it once, with no change and no fix session.
/// A pass is a pass, noted as a flake; anything red blocks on the report as before.
fn retry_unrelated(
    store: &RunStore,
    run_id: &str,
    head: &str,
    fix_attempts: u32,
    summary: String,
    failing: &[String],
    steps: &mut impl CiFixSteps,
) -> Result<CiFixOutcome, StoreError> {
    let (rerun, started, refusal) = match steps.retry(head) {
        Err(reason) => (
            format!("the re-run could not be started: {reason}"),
            false,
            Some(reason),
        ),
        Ok(()) => match steps.wait(head)? {
            CiOutcome::Passed => {
                let payload = serde_json::json!({ "summary": summary, "failing": failing });
                record_ci_event(store, run_id, "ci.flaky", fix_attempts, payload)?;
                return Ok(CiFixOutcome::Passed { fix_attempts });
            }
            CiOutcome::Skipped => return Ok(CiFixOutcome::Skipped),
            CiOutcome::TimedOut => return Ok(CiFixOutcome::TimedOut { fix_attempts }),
            CiOutcome::Errored { reason } => {
                return Ok(CiFixOutcome::Errored {
                    fix_attempts,
                    reason,
                })
            }
            CiOutcome::Failed { .. } => ("the re-run failed too".to_string(), true, None),
        },
    };
    // `started` tells a retry the provider refused, which never ran, from one that failed again.
    let mut payload = serde_json::json!({ "summary": summary, "failing": failing, "rerun": rerun, "started": started });
    if let Some(reason) = refusal {
        payload["reason"] = reason.into();
    }
    record_ci_event(store, run_id, "ci.rerun_failed", fix_attempts, payload)?;
    Ok(CiFixOutcome::Unrelated {
        fix_attempts,
        summary,
        rerun,
    })
}

/// An event under the CI stage, where the Timeline shows what became of CI.
fn record_ci_event(
    store: &RunStore,
    run_id: &str,
    kind: &str,
    attempt: u32,
    payload: serde_json::Value,
) -> Result<(), StoreError> {
    let record = store.load(run_id)?;
    store.append_event(&Event {
        schema_version: 1,
        event_id: next_event_id(&record.run_id),
        run_id: record.run_id.clone(),
        project_id: record.project_id.clone(),
        feature_id: record.feature_id.clone(),
        kind: kind.to_string(),
        stage: Some(CI_STAGE.to_string()),
        attempt,
        occurred_at: now_rfc3339(),
        payload,
    })
}

/// Write one attempt's failure log and return the path it got. The log directory may sit
/// inside the worktree, so whatever the repository or an earlier session left there is not
/// trusted: the file is created exclusively (never through an existing file or symlink; a
/// taken name moves on to the next free one), owner-only, and neither the directory nor
/// any directory below the worktree on the way to it may be a symlink. CI output can carry
/// secrets. A directory swapped for a symlink between the check and the open is not guarded
/// against; a log directory outside the worktree avoids the question.
fn write_failure_log(
    worktree: &Path,
    dir: &Path,
    path: &Path,
    text: &str,
) -> Result<PathBuf, StoreError> {
    use std::io::Write;
    reject_symlinked_ancestors(worktree, dir)?;
    match fs::symlink_metadata(dir) {
        Ok(meta) if !meta.is_dir() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the CI failure log directory is a symlink or not a directory",
            )
            .into());
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => fs::create_dir_all(dir)?,
        Err(err) => return Err(err.into()),
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    // A log from an earlier invocation (or another run sharing the directory) is never
    // overwritten nor fatal: take the next free name, `ci-failure-N.log`, `ci-failure-N.1.log`, ...
    let mut candidate = path.to_path_buf();
    for suffix in 1u32.. {
        match options.open(&candidate) {
            Ok(mut file) => {
                file.write_all(text.as_bytes())?;
                return Ok(candidate);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                candidate = path.with_extension(format!("{suffix}.log"));
            }
            Err(err) => return Err(err.into()),
        }
    }
    unreachable!("the suffix counter does not run out")
}

/// Every directory between the worktree and the log directory (the worktree's own path is
/// the caller's, and may sit behind system symlinks) must be a real directory if it exists:
/// a repository-planted `.orq -> /elsewhere` must not carry the log out of the tree.
fn reject_symlinked_ancestors(worktree: &Path, dir: &Path) -> Result<(), StoreError> {
    let Ok(relative) = dir.strip_prefix(worktree) else {
        return Ok(());
    };
    let mut current = worktree.to_path_buf();
    for part in relative.components() {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "a directory on the way to the CI failure log directory is a symlink",
                )
                .into());
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

fn fail_run(
    store: &RunStore,
    run_id: &str,
    attempt: u32,
    payload: serde_json::Value,
) -> Result<(), StoreError> {
    let record = store.load(run_id)?;
    // Recorded under this stage, not the gate's: the run failed here, whatever the gate said.
    store.append_event(&Event {
        schema_version: 1,
        event_id: next_event_id(&record.run_id),
        run_id: record.run_id.clone(),
        project_id: record.project_id.clone(),
        feature_id: record.feature_id.clone(),
        kind: "run.failed".to_string(),
        stage: Some(FIX_STAGE.to_string()),
        attempt,
        occurred_at: now_rfc3339(),
        payload,
    })
}
