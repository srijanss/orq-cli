//! `orq review build|show|backfill`: the deterministic review report, built from Git
//! and the run's recorded evidence and kept in Orq's own storage. Resolving, dismissing,
//! reopening and refreshing a review are done from the web's Reviews page; the server's
//! refresher is what contacts a provider, and it only reads.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use orq_core::review_input::{load_review_findings, load_review_input};
use orq_core::review_intelligence::{apply_intelligence, repository_base, LinkSource};
use orq_core::review_lifecycle::{ProviderState, ReviewLifecycle, LOCAL_PROVIDER};
use orq_core::review_report::{
    build_report, load_test_evidence, render_markdown, ReportFile, ReportInputs,
};
use orq_core::review_summary::{apply_model_summary, SummaryConfig};
use orq_core::storage::{check_run_id, save_run_file, write_atomic, RunFile, StorageRoots};
use orq_core::store::Store;

use crate::{fail, pipeline, usage_error};

/// What the removed `orq review resolve|dismiss|reopen|refresh` say instead of doing anything.
const REVIEW_ACTIONS_MOVED: &str = "this is done from the web's Reviews page now (resolve, dismiss and reopen need remote actions on); `orq serve` refreshes reviews itself";

pub(crate) fn review(args: &[OsString]) -> ExitCode {
    match args.first().and_then(|arg| arg.to_str()) {
        Some("build") => build(&args[1..]),
        Some("show") => show(&args[1..]),
        Some("backfill") if args.len() == 1 => backfill(),
        Some(name)
            if name == "refresh" || orq_core::review_inbox::ReviewAction::parse(name).is_some() =>
        {
            crate::group_error(REVIEW_ACTIONS_MOVED.to_string())
        }
        _ => usage_error(),
    }
}

/// `orq review backfill`: resolves the reviews of runs merged locally before a local merge resolved
/// its review, and keeps the PR/MR each run created or adopted before creation recorded it, unverified
/// until it is looked at. Running it again changes nothing.
fn backfill() -> ExitCode {
    let Some(state) = pipeline::state_root() else {
        return fail("no state location: set XDG_STATE_HOME or HOME");
    };
    let runs = orq_orchestrator::RunStore::new(&state);
    let (merges, created) = match (
        orq_orchestrator::local_merges(&runs),
        orq_orchestrator::created_reviews(&runs),
    ) {
        (Ok(merges), Ok(created)) => (merges, created),
        (Err(err), _) | (_, Err(err)) => return fail(format!("cannot read the runs: {err:?}")),
    };
    let store = match review_index() {
        Ok(store) => store,
        Err(err) => return fail(err),
    };
    // Local merges first: a run merged here is resolved as such, and its PR/MR is then left alone.
    match orq_core::review_inbox::backfill_local_merges(&store, &merges) {
        Ok(changed) => println!("{changed} locally merged run(s) resolved"),
        Err(err) => return fail(format!("cannot resolve the merged runs' reviews: {err}")),
    }
    match orq_core::review_inbox::backfill_created_reviews(&store, &created) {
        Ok(changed) => {
            println!("{changed} review request(s) recorded");
            ExitCode::SUCCESS
        }
        Err(err) => fail(format!("cannot record the runs' review requests: {err}")),
    }
}

/// Resolves the review of a run this repository merged at `head_sha`. Returns how many reports it resolved.
pub(crate) fn record_local_merge(run_id: &str, head_sha: &str) -> Result<usize, String> {
    orq_core::review_inbox::record_local_merge(&review_index()?, run_id, head_sha)
}

/// Keeps the PR/MR `run_id` just created for its pushed `head` as seen open there now, or, when it was
/// `adopted`, as unverified, since an adopted one may already be merged.
pub(crate) fn record_created_review(
    run_id: &str,
    provider: &str,
    review: &orq_orchestrator::ReviewRef,
    head: &str,
    adopted: bool,
) -> Result<(), String> {
    let created = orq_core::review_inbox::CreatedReview {
        run_id: run_id.into(),
        provider: provider.into(),
        review_id: review.id.clone(),
        url: review.url.clone(),
    };
    let store = review_index()?;
    if adopted {
        orq_core::review_inbox::record_adopted_review(&store, &created, head)
    } else {
        orq_core::review_inbox::record_created_review(&store, &created, head)
    }
}

/// The review index in Orq's data directory.
fn review_index() -> Result<Store, String> {
    Store::open(&roots()?.database()).map_err(|err| format!("cannot open the review index: {err}"))
}

/// How long the optional summary session may run before it is dropped.
const SUMMARY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);

/// Adds the generated summary when the config enables it. Off by default; a bad config is a named gap and a
/// failed model run changes nothing, so the report always builds.
fn add_model_summary(roots: &StorageRoots, report: &mut serde_json::Value) {
    let Ok(text) = std::fs::read_to_string(roots.config_file()) else {
        return;
    };
    let config = match SummaryConfig::parse(&text) {
        Ok(Some(config)) => config,
        Ok(None) => return,
        Err(err) => {
            if let Some(gaps) = report["gaps"].as_array_mut() {
                gaps.push(serde_json::json!(format!(
                    "review_summary config ignored: {err}"
                )));
            }
            return;
        }
    };
    let Some(program) = pipeline::find_program("claude") else {
        return;
    };
    let model = config.model.clone();
    apply_model_summary(report, &model, &|evidence| {
        let argv = orq_agents::summary_argv(&model, evidence).map_err(|err| format!("{err:?}"))?;
        run_summary_session(&program, &argv, &roots.data)
    });
}

/// Runs the one-shot session in `cwd` (not the project) and returns its stdout, within the session's time limit.
fn run_summary_session(program: &Path, argv: &[String], cwd: &Path) -> Result<String, String> {
    run_session(program, argv, cwd, summary_timeout())
}

/// Runs `program` in `cwd` and returns its stdout. The `timeout` covers the whole run, including a descendant
/// that keeps stdout open after the session exits; output past the size limit is refused rather than truncated.
fn run_session(
    program: &Path,
    argv: &[String],
    cwd: &Path,
    timeout: std::time::Duration,
) -> Result<String, String> {
    use std::io::Read;
    const MAX_OUTPUT: u64 = 64 * 1024;
    let mut command = std::process::Command::new(program);
    // Its own process group, so everything the session started can be stopped together.
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command
        .args(argv)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|err| err.to_string())?;
    let mut stdout = child.stdout.take().ok_or("no output")?;
    let (sender, receiver) = std::sync::mpsc::channel();
    // Detached on a timeout: it ends when the pipe closes, and nothing waits for it.
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.by_ref().take(MAX_OUTPUT + 1).read_to_end(&mut bytes);
        let _ = sender.send(bytes);
    });
    let deadline = std::time::Instant::now() + timeout;
    let outcome = (|| {
        // Watched without reaping it, so the group's id stays the session's until it is killed below.
        loop {
            match crate::process_group::exited(&child).map_err(|err| err.to_string())? {
                true => break,
                false if std::time::Instant::now() >= deadline => {
                    return Err("the summary session timed out".to_string())
                }
                false => std::thread::sleep(std::time::Duration::from_millis(25)),
            }
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        receiver
            .recv_timeout(left)
            .map_err(|_| "the summary output did not finish in time".to_string())
    })();
    // Whatever the outcome, nothing the session started is left running, and only then is it reaped.
    let status = crate::process_group::end_and_reap(&mut child).map_err(|err| err.to_string());
    let bytes = outcome?;
    let status = status?;
    if !status.success() {
        return Err(format!("the summary session exited with {status}"));
    }
    if bytes.len() as u64 > MAX_OUTPUT {
        return Err("the summary output is too large".to_string());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The session's time limit; `ORQ_REVIEW_SUMMARY_TIMEOUT_MS` shortens it for tests.
fn summary_timeout() -> std::time::Duration {
    std::env::var("ORQ_REVIEW_SUMMARY_TIMEOUT_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map(std::time::Duration::from_millis)
        .unwrap_or(SUMMARY_TIMEOUT)
}

fn roots() -> Result<StorageRoots, String> {
    let roots = StorageRoots::resolve(&|name| std::env::var(name).ok())
        .map_err(|err| format!("cannot locate the Orq data directory: {err}"))?;
    roots
        .create_all()
        .map_err(|err| format!("cannot prepare the Orq data directory: {err}"))?;
    Ok(roots)
}

struct BuildArgs {
    run_id: String,
    repo: PathBuf,
    feature: String,
    base: String,
    head: String,
    review_input: Option<PathBuf>,
}

fn parse_build(args: &[OsString]) -> Option<BuildArgs> {
    let run_id = args.first()?.to_str()?.to_string();
    let (mut repo, mut feature, mut base, mut head, mut review_input) =
        (None, None, None, "HEAD".to_string(), None);
    let mut rest = args[1..].chunks(2);
    for pair in &mut rest {
        let [flag, value] = pair else { return None };
        match flag.to_str()? {
            "--repo" => repo = Some(PathBuf::from(value)),
            "--feature" => feature = Some(value.to_str()?.to_string()),
            "--base" => base = Some(value.to_str()?.to_string()),
            "--head" => head = value.to_str()?.to_string(),
            "--review-input" => review_input = Some(PathBuf::from(value)),
            _ => return None,
        }
    }
    Some(BuildArgs {
        run_id,
        repo: repo?,
        feature: feature?,
        base: base?,
        head,
        review_input,
    })
}

fn build(args: &[OsString]) -> ExitCode {
    let Some(parsed) = parse_build(args) else {
        return usage_error();
    };
    match publish(&parsed, Summary::IfConfigured, None) {
        Ok(path) => {
            println!("{}", path.display());
            ExitCode::SUCCESS
        }
        Err(err) => fail(err),
    }
}

/// Whether a build may start the optional model session.
#[derive(Clone, Copy, PartialEq)]
enum Summary {
    IfConfigured,
    Never,
}

/// The report a finished run leaves for its pushed commit. A run does not wait for the model session (up to 90
/// seconds), so its report has no generated summary; `orq review build` adds one when asked.
/// `tests` and `review` are what the run knows about `head`: they are stored with the run first, so
/// the report reads the run's own evidence; without review details the report keeps that gap.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_for_run(
    repo: &Path,
    run_id: &str,
    feature: &str,
    base: &str,
    head: &str,
    tests: &serde_json::Value,
    review: Option<&serde_json::Value>,
    turn: &crate::run_evidence::ReportTurn,
) -> Result<PathBuf, String> {
    check_run_id(run_id).map_err(|err| format!("invalid run id: {err}"))?;
    let roots = roots()?;
    let save = |file: RunFile, evidence: &serde_json::Value| {
        let bytes = serde_json::to_vec_pretty(evidence).map_err(|err| err.to_string())?;
        save_run_file(&roots.data, run_id, file, &bytes)
            .map_err(|err| format!("cannot store the run's {}: {err}", file.file_name()))
    };
    let review_input = turn.write(|| {
        save(RunFile::Tests, tests)?;
        match review {
            Some(review) => {
                save(RunFile::ReviewRounds, review)?;
                Ok(Some(
                    roots
                        .runs()
                        .join(run_id)
                        .join(RunFile::ReviewRounds.file_name()),
                ))
            }
            None => Ok(None),
        }
    })?;
    let args = BuildArgs {
        run_id: run_id.to_string(),
        repo: repo.to_path_buf(),
        feature: feature.to_string(),
        base: base.to_string(),
        head: head.to_string(),
        review_input,
    };
    publish(&args, Summary::Never, Some(turn))
}

/// Builds the report, stores both copies and indexes it. Returns where the report landed.
/// A run's build stores nothing once a later build of the run has started (see [`crate::run_evidence::ReportTurn`]).
fn publish(
    parsed: &BuildArgs,
    summary: Summary,
    turn: Option<&crate::run_evidence::ReportTurn>,
) -> Result<PathBuf, String> {
    check_run_id(&parsed.run_id).map_err(|err| format!("invalid run id: {err}"))?;
    let project = orq_git::resolve_project(&parsed.repo)
        .map_err(|err| format!("cannot resolve project: {err:?}"))?;
    let diff = orq_git::diff_evidence(&project.root, &parsed.base, &parsed.head)
        .map_err(|err| format!("cannot read the diff: {err:?}"))?;
    let roots = roots()?;
    let project_id = pipeline::project_id(&project);
    let inputs = ReportInputs {
        run_id: parsed.run_id.clone(),
        project_id: project_id.clone(),
        feature_id: parsed.feature.clone(),
        base_sha: diff.base_sha,
        head_sha: diff.head_sha.clone(),
        files: diff
            .files
            .into_iter()
            .map(|f| ReportFile {
                path: f.path,
                old_path: f.old_path,
                added: f.added,
                deleted: f.deleted,
            })
            .collect(),
        tests: load_test_evidence(&roots.runs().join(&parsed.run_id).join("tests.json")),
        review: match &parsed.review_input {
            Some(path) => load_review_input(path),
            None => Err(orq_core::review_input::InputError::Missing),
        },
        generated_at: utc_now(),
    };
    let store = Store::open(&roots.database())
        .map_err(|err| format!("cannot open the review index: {err}"))?;
    let mut report = build_report(&inputs);
    let link_target = provider_link_target(&store, &parsed.run_id);
    let exists = |path: &str| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(&project.root)
            .args(["cat-file", "-e", &format!("{}:{path}", inputs.head_sha)])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    };
    let links = link_target.as_ref().map(|(provider, base)| LinkSource {
        provider,
        base_url: base,
        sha: &inputs.head_sha,
        exists: &exists,
    });
    let rounds = match &parsed.review_input {
        None => Ok(Vec::new()),
        Some(path) => load_review_findings(path),
    };
    match rounds {
        Ok(rounds) => apply_intelligence(&mut report, &inputs.files, &rounds, links.as_ref()),
        Err(err) => {
            apply_intelligence(&mut report, &inputs.files, &[], links.as_ref());
            if let Some(gaps) = report["gaps"].as_array_mut() {
                gaps.push(serde_json::json!(format!(
                    "review findings could not be read ({err:?}), so no risks are listed"
                )));
            }
            report["status"] = serde_json::json!("incomplete");
        }
    }
    // The run's delivery review of this very head is kept with its review rounds.
    let delivery = pipeline::state_root().and_then(|root| {
        orq_orchestrator::stored_delivery_review(
            &orq_orchestrator::RunStore::new(&root),
            &parsed.run_id,
        )
        .ok()
        .flatten()
    });
    if let Some(delivery) = delivery.filter(|d| d["head_sha"] == inputs.head_sha.as_str()) {
        orq_core::review_report::attach_delivery_review(&mut report, &delivery);
    }
    if summary == Summary::IfConfigured {
        add_model_summary(&roots, &mut report);
    }
    let json = serde_json::to_vec_pretty(&report).map_err(|err| err.to_string())?;
    // The readable copy goes first: if it cannot be written nothing is
    // published or indexed, so a failed build leaves no half-visible report.
    let markdown = orq_core::redact::redact(&render_markdown(&report));
    let markdown_path = format!("runs/{}/review/{}/review.md", parsed.run_id, diff.head_sha);
    // One publisher per run and commit at a time, so a rollback can never undo
    // another build's successful publication.
    let lock = || {
        lock_publication(&roots.data, &parsed.run_id, &diff.head_sha)
            .map_err(|err| format!("cannot lock the report directory: {err}"))
    };
    let store_report = |_lock: std::fs::File| {
        let previous = std::fs::read(roots.data.join(&markdown_path)).ok();
        write_atomic(&roots.data, Path::new(&markdown_path), markdown.as_bytes())
            .map_err(|err| format!("cannot store the readable report: {err}"))?;
        let record = match store.save_review(
            &roots.data,
            &parsed.run_id,
            &project_id,
            &parsed.feature,
            &diff.head_sha,
            &json,
        ) {
            Ok(record) => record,
            Err(err) => {
                // Put the readable copy back as it was (the old one, or none).
                let undo = match previous {
                    Some(old) => write_atomic(&roots.data, Path::new(&markdown_path), &old),
                    None => std::fs::remove_file(roots.data.join(&markdown_path)),
                };
                return Err(match undo {
                    Ok(()) => format!("cannot store the review report: {err}"),
                    Err(undo) => format!("cannot store the review report: {err}; and restoring the previous readable report failed: {undo}"),
                });
            }
        };
        Ok(roots.data.join(&record.report_path))
    };
    match turn {
        // The publication lock is taken outside the turn: waiting on another publisher must not
        // hold back the run's next build.
        Some(turn) => turn.write_holding(lock, store_report),
        None => store_report(lock()?),
    }
}

/// The provider and repository page of the run's associated review, when it has one.
fn provider_link_target(store: &Store, run_id: &str) -> Option<(String, String)> {
    let lifecycles = store.lifecycles_for_run(run_id).ok()?;
    lifecycles
        .iter()
        .find_map(|l| repository_base(&l.provider, &l.url).map(|base| (l.provider.clone(), base)))
}

pub(crate) fn lock_publication(
    data_root: &Path,
    run_id: &str,
    head_sha: &str,
) -> std::io::Result<std::fs::File> {
    let dir = data_root
        .join("runs")
        .join(run_id)
        .join("review")
        .join(head_sha);
    std::fs::create_dir_all(&dir)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(".publish.lock"))?;
    file.lock()?;
    Ok(file)
}

fn show(args: &[OsString]) -> ExitCode {
    let (run_id, json) = match args {
        [run] => (run.to_str(), false),
        [run, flag] if flag == "--json" => (run.to_str(), true),
        _ => return usage_error(),
    };
    let Some(run_id) = run_id else {
        return usage_error();
    };
    if let Err(err) = check_run_id(run_id) {
        return fail(format!("invalid run id: {err}"));
    }
    let roots = match roots() {
        Ok(roots) => roots,
        Err(err) => return fail(err),
    };
    let store = match Store::open(&roots.database()) {
        Ok(store) => store,
        Err(err) => return fail(format!("cannot open the review index: {err}")),
    };
    let records = match store.reviews_for_run(run_id) {
        Ok(records) => records,
        Err(err) => return fail(format!("cannot read the review index: {err}")),
    };
    let Some(record) = records.last() else {
        return fail(format!("no review report for run {run_id}"));
    };
    let bytes = match std::fs::read(roots.data.join(&record.report_path)) {
        Ok(bytes) => bytes,
        Err(err) => {
            return fail(format!(
                "cannot read the stored report for run {run_id}: {err}"
            ))
        }
    };
    let report: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(report) => report,
        Err(err) => {
            return fail(format!(
                "the stored report for run {run_id} is unreadable: {err}"
            ))
        }
    };
    if json {
        println!("{}", String::from_utf8_lossy(&bytes));
    } else {
        print!("{}", render_markdown(&report));
        match store.lifecycles_for_run(run_id) {
            Ok(lifecycles) => lifecycles.iter().for_each(|l| print!("\n{}", describe(l))),
            Err(err) => return fail(format!("cannot read the provider review state: {err}")),
        }
    }
    ExitCode::SUCCESS
}

/// The provider side of a review, as plain lines.
fn describe(lifecycle: &ReviewLifecycle) -> String {
    let mut text = format!(
        "Provider review {} ({}): {}\nstate: {}\ngate: {}\nreport head: {}\n",
        lifecycle.review_id,
        lifecycle.provider,
        lifecycle.url,
        lifecycle.state.as_str(),
        lifecycle.gate.as_str(),
        lifecycle.reported_head_sha,
    );
    if let (true, Some(seen)) = (lifecycle.stale, &lifecycle.observed_head_sha) {
        text.push_str(&format!(
            "stale: the provider shows {seen}, not the reported commit\n"
        ));
    }
    if let Some(error) = &lifecycle.last_error {
        text.push_str(&format!("last error: {error}\n"));
    }
    text
}

/// Looks at `run_id`'s review on its provider (read-only, within 60 s) and saves what it shows on the
/// review of the run's latest report, or why it could not be looked at. Returns the saved lifecycle and
/// whether the look failed. Used by the server's refresher.
pub(crate) fn refresh_lifecycle(
    roots: &orq_core::storage::StorageRoots,
    run_id: &str,
) -> Result<(ReviewLifecycle, bool), String> {
    let store = Store::open(&roots.database())
        .map_err(|err| format!("cannot open the review index: {err}"))?;
    let reported = match store.reviews_for_run(run_id) {
        Ok(records) => records.last().map(|r| r.head_sha.clone()),
        Err(err) => return Err(format!("cannot read the review index: {err}")),
    };
    let Some(reported) = reported else {
        return Err(format!(
            "no review report for run {run_id}: build one first with `orq review build`"
        ));
    };

    let Some(state_root) = pipeline::state_root() else {
        return Err("no state location: set XDG_STATE_HOME or HOME".into());
    };
    let runs = orq_orchestrator::RunStore::new(&state_root);
    let record = match runs.load(run_id) {
        Ok(record) => record,
        Err(err) => return Err(format!("cannot read run {run_id}: {err:?}")),
    };
    let cli = if record.provider == "gitlab" {
        "glab"
    } else {
        "gh"
    };
    let Some(program) = pipeline::find_program(cli) else {
        return Err(format!("{cli} is not on PATH"));
    };
    // What is kept now; the look is saved only while it still is, so a change made meanwhile (a local
    // merge, a person's action) is never replaced by what the provider showed.
    let at_head = |store: &Store| {
        store
            .lifecycles_for_run(run_id)
            .map(|all| all.into_iter().find(|l| l.reported_head_sha == reported))
            .map_err(|err| format!("cannot read the provider review state: {err}"))
    };
    let existing = at_head(&store)?;
    // Merged or set aside here, the review is final: the provider is not asked about it again.
    if let Some(done) = existing.as_ref().filter(|l| {
        l.provider == LOCAL_PROVIDER
            && matches!(l.state, ProviderState::Merged | ProviderState::Closed)
    }) {
        return Ok((done.clone(), false));
    }
    let observed = match orq_orchestrator::observe_review(
        &runs,
        run_id,
        &program,
        std::time::Duration::from_secs(60),
    ) {
        Ok(observed) => observed,
        Err(err) => return Err(format!("cannot look at the review: {err:?}")),
    };

    let (base, observation) = match observed {
        Ok(seen) => {
            let same_review = existing
                .as_ref()
                .is_some_and(|l| l.review_id == seen.review.review_id);
            let base = match existing.clone() {
                Some(l) if same_review => l,
                _ => ReviewLifecycle::associate(
                    &record.provider,
                    &seen.review.review_id,
                    &seen.review.url,
                    &reported,
                ),
            };
            if !seen.duplicates.is_empty() {
                let ids: Vec<&str> = seen
                    .duplicates
                    .iter()
                    .map(|d| d.review_id.as_str())
                    .collect();
                eprintln!(
                    "note: other reviews exist for this branch ({}); tracking {}",
                    ids.join(", "),
                    seen.review.review_id
                );
            }
            (base, Ok(seen.observation))
        }
        Err(error) => {
            let base = match existing.clone() {
                Some(l) => l,
                None => match orq_orchestrator::recorded_review(&runs, run_id) {
                    Ok(Some(r)) => {
                        ReviewLifecycle::associate(&record.provider, &r.id, &r.url, &reported)
                    }
                    _ => return Err(format!("the review could not be looked at: {error:?}")),
                },
            };
            (base, Err(error))
        }
    };
    let failed = observation.is_err();
    let next = base.apply(observation);
    if !store
        .replace_lifecycle(run_id, existing.as_ref(), &next)
        .map_err(|err| format!("cannot store the provider review state: {err}"))?
    {
        let kept = at_head(&store)?
            .ok_or_else(|| format!("the review of run {run_id} changed while it was looked at"))?;
        return Ok((kept, false));
    }
    Ok((next, failed))
}

/// The current UTC time as RFC 3339, without a date-time dependency.
pub(crate) fn utc_now() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let (days, rem) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod summary_session_tests {
    use super::*;

    /// The state letter in /proc/<pid>/stat, or None once the pid is gone.
    fn state(pid: libc::pid_t) -> Option<String> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // The command name is in parentheses and may hold spaces; the state follows it.
        let after = &stat[stat.rfind(')')? + 1..];
        after.split_whitespace().next().map(str::to_string)
    }

    /// Still running: a killed orphan left as a zombie, waiting on a reaper outside this test's
    /// control, is not.
    fn running(pid: libc::pid_t) -> bool {
        state(pid).is_some_and(|state| state != "Z")
    }

    #[test]
    fn a_session_past_its_deadline_is_refused_and_its_whole_group_is_gone() {
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-summary-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = "echo $$ > pids; sleep 30 & echo $! >> pids; sleep 30".to_string();
        let outcome = run_session(
            Path::new("/bin/sh"),
            &["-c".to_string(), script],
            &dir,
            std::time::Duration::from_millis(500),
        );
        assert_eq!(outcome, Err("the summary session timed out".to_string()));
        let pids: Vec<libc::pid_t> = std::fs::read_to_string(dir.join("pids"))
            .unwrap()
            .lines()
            .map(|pid| pid.parse().unwrap())
            .collect();
        assert_eq!(pids.len(), 2, "{pids:?}");
        // The session itself is reaped before run_session returns.
        let leader = state(pids[0]);
        // Its orphaned child is killed; whoever reaps orphans may not have done so yet.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while running(pids[1]) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let left: Vec<_> = pids.iter().filter(|&&pid| running(pid)).collect();
        for &&pid in &left {
            // SAFETY: cleans up after a failed run; the pid was this test's own.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(leader, None, "the session was not reaped");
        assert!(left.is_empty(), "still running: {left:?}");
    }
}
