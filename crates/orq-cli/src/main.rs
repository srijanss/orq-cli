use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod pipeline;
mod progress;
mod push;
mod queue;
mod remote_launch;
mod remote_passkey;
mod remote_serve;
mod review;
mod run_evidence;
mod snapshots;
mod storage;
mod worktree;

use orq_git::ResolveError;

const USAGE: &str = "usage: orq --version | orq project inspect [--cwd <path>] | orq features --repo <path> | orq features archive --repo <path> [--keep <N>] [--dry-run] | orq feature set-status --repo <path> --id <name> --status pending [--reopen] | orq feature add --repo <path> --name <name> [--description <text>] [--depends-on <name>]... [--parallelizable yes|no] [--test-file <path>] [--target-file <path>]... | orq feature edit --repo <path> --name <name> [same field flags as add] | orq feature kind --repo <path> --id <name> frontend|standard | orq models --repo <path> | orq runs --repo <path> [--json] | orq review build <run-id> --repo <path> --feature <id> --base <rev> [--head <rev>] [--review-input <file>] | orq review show <run-id> [--json] | orq review backfill | orq storage status|list|prune [--dry-run]|maintain | orq snapshots list [--project <path>] | orq snapshots diff <snapshot> [--repo <path>] | orq snapshots restore <snapshot> [--repo <path>] [--yes] | orq queue list [--json]|add <feature>...|remove <feature>|pause|resume --repo <path> | orq worktree list|remove --repo <path> [<branch>] [--yes] [--force] | orq push --repo <path> [--branch <target>] [--yes] |orq run merge <run-id> --set-aside [--no-ci-check] [--detach [--in-herdr]] [--repo <path>] | orq run --repo <path> (--feature <id> | --group <id,id,...>) --remote <name> --target <branch> [--delivery review|merge-local] [--detach [--in-herdr] | --check] | orq serve [--repo <path>] [--listen <addr:port>] [--passkey-host <name> [--no-loopback-token]] [--upgrade-now] | orq serve restart (--when-idle | --now [--force]) | orq serve install [--repo <path>] [--listen <addr:port>] [--passkey-host <name> [--no-loopback-token]] | orq serve status | orq serve uninstall | orq remote passkey list | orq remote passkey remove <label> | orq doctor herdr [--cwd <path>] | orq design review --repo <path> --feature <name> | orq design benchmark --repo <path> --cases <dir> [--agent <harness>/<model>[:effort]] [--repeat <1-5>]";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let word = |index: usize| args.get(index).and_then(|arg| arg.to_str());

    match (word(0), word(1)) {
        (Some("--version"), None) => {
            println!("orq {}", remote_serve::BUILD);
            ExitCode::SUCCESS
        }
        (Some("project"), Some("inspect")) => project_inspect(&args[2..]),
        (Some("features"), Some("archive")) => features_archive(&args[2..]),
        (Some("features"), _) => features(&args[1..]),
        (Some("models"), _) => models(&args[1..]),
        (Some("runs"), _) => runs(&args[1..]),
        (Some("review"), _) => review::review(&args[1..]),
        (Some("remote"), Some("serve")) => group_error(remote_serve::REMOTE_SERVE_REMOVED.to_string()),
        (Some("remote"), Some("passkey")) => remote_passkey::passkey(&args[2..]),
        (Some("serve"), _) => remote_serve::serve_plain(&args[1..]),
        (Some("feature"), Some("set-status")) => feature_set_status(&args[2..]),
        (Some("feature"), Some("add")) => feature_add(&args[2..]),
        (Some("feature"), Some("edit")) => feature_edit(&args[2..]),
        (Some("feature"), Some("kind")) => feature_kind(&args[2..]),
        (Some("storage"), _) => storage::storage(&args[1..]),
        (Some("snapshots"), _) => snapshots::snapshots(&args[1..]),
        (Some("queue"), _) => queue::queue(&args[1..]),
        (Some("push"), _) => push::push(&args[1..]),
        (Some("worktree"), _) => worktree::worktree(&args[1..]),
        (Some("run"), Some("pin" | "unpin")) => group_error(storage::PINS_REMOVED.to_string()),
        (Some("run"), Some("pause")) => run_pause(&args[2..]),
        (Some("run"), Some("stop")) => run_stop(&args[2..]),
        (Some("run"), Some("discard")) => run_discard(&args[2..]),
        (Some("run"), Some("switch")) => run_switch(&args[2..]),
        (Some("run"), Some("needs-input")) => run_needs_input(&args[2..]),
        (Some("run"), Some("needs-input-send")) => run_needs_input_send(&args[2..]),
        (Some("run"), Some("push-send")) => run_push_send(&args[2..]),
        (Some("run"), Some("resume")) if args.get(2).is_some_and(|a| !a.to_string_lossy().starts_with("-")) => run_resume(&args[2..], false),
        (Some("run"), Some("merge")) => run_merge(&args[2..]),
        (Some("run"), _) => run(&args[1..]),
        (Some("doctor"), Some("herdr")) => doctor_herdr(&args[2..]),
        (Some("design"), Some("review")) => design_review(&args[2..]),
        (Some("design"), Some("benchmark")) => design_benchmark(&args[2..]),
        _ => usage_error(),
    }
}

fn usage_error() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

/// Diagnostics can carry repository-controlled text (paths, ledger names), so
/// control characters are shown escaped and never reach the terminal raw.
fn printable(text: &str) -> String {
    text.chars()
        .flat_map(|c| if c.is_control() { c.escape_default().collect::<Vec<_>>() } else { vec![c] })
        .collect()
}

fn fail(message: impl std::fmt::Display) -> ExitCode {
    eprintln!("orq: {}", printable(&message.to_string()));
    ExitCode::FAILURE
}

/// The directory `orq` was launched for: `--cwd`, else the Herdr active pane
/// directory, else the process working directory. Fallbacks are only consulted
/// when no higher-priority source is present, so a broken fallback never
/// defeats a valid explicit choice.
fn launch_cwd(explicit: Option<&Path>) -> Result<PathBuf, ExitCode> {
    let pane_cwd = if explicit.is_none() {
        match std::env::var_os("HERDR_ACTIVE_PANE_CWD") {
            None => None,
            Some(value) => match value.into_string() {
                Ok(value) => Some(value),
                Err(_) => return Err(fail("HERDR_ACTIVE_PANE_CWD is not valid UTF-8")),
            },
        }
    } else {
        None
    };
    let process_cwd = if explicit.is_none() && pane_cwd.is_none() {
        match std::env::current_dir() {
            Ok(dir) => dir,
            Err(err) => return Err(fail(format!("cannot determine the working directory: {err}"))),
        }
    } else {
        PathBuf::new() // never consulted: a higher-priority source is present
    };

    orq_herdr::resolve_launch_cwd(explicit, pane_cwd.as_deref(), &process_cwd)
        .map_err(|err| fail(launch_cwd_error_text(&err)))
}

fn launch_cwd_error_text(err: &orq_herdr::LaunchCwdError) -> String {
    use orq_herdr::{CwdSource, LaunchCwdError::*};
    let source = |source: &CwdSource| match source {
        CwdSource::Explicit => "--cwd",
        CwdSource::HerdrActivePaneCwd => "HERDR_ACTIVE_PANE_CWD",
        CwdSource::ProcessCwd => "the process working directory",
    };
    match err {
        Empty { source: s } => format!("invalid working directory: {} is empty", source(s)),
        NotFound { source: s, path } => {
            format!("invalid working directory: {} names {}, which is not a directory", source(s), path.display())
        }
    }
}

fn project_inspect(args: &[OsString]) -> ExitCode {
    let explicit: Option<PathBuf> = match args {
        [] => None,
        [flag, path] if flag == "--cwd" => Some(PathBuf::from(path)),
        _ => return usage_error(),
    };

    let cwd = match launch_cwd(explicit.as_deref()) {
        Ok(cwd) => cwd,
        Err(code) => return code,
    };
    let project = match orq_git::resolve_project(&cwd) {
        Ok(project) => project,
        Err(err) => return fail(format!("cannot resolve project: {err:?}")),
    };

    let (Some(root), Some(common)) = (path_str(&project.root), path_str(&project.git_common_dir)) else {
        return fail("repository path is not valid UTF-8");
    };
    let json = serde_json::json!({
        "name": project.name,
        "id": pipeline::project_id(&project),
        "root": root,
        "git_common_dir": common,
        "is_linked_worktree": project.is_linked_worktree,
    });
    println!("{json}");
    ExitCode::SUCCESS
}

/// `orq features --repo <path>`: the project's ledger as a JSON list. A ledger
/// that cannot be loaded prints its typed reason on stderr and no list.
fn features(args: &[OsString]) -> ExitCode {
    let repo = match args {
        [flag, path] if flag == "--repo" => PathBuf::from(path),
        _ => return usage_error(),
    };
    let project = match orq_git::resolve_project(&repo) {
        Ok(project) => project,
        Err(err) => return fail(format!("cannot resolve project: {err:?}")),
    };
    let entries = match orq_features::load_ledger(&orq_features::ledger_path(&project)) {
        Ok(entries) => entries,
        Err(err) => return fail(ledger_error_text(&err)),
    };
    // Reading the kinds never creates orq.db, so a machine without one lists every feature as standard.
    let frontend = match orq_core::storage::StorageRoots::resolve(&|name| std::env::var(name).ok()) {
        Ok(roots) => match orq_remote::projects::frontend_features_at(&roots.database(), &kind_root(&project)) {
            Ok(frontend) => frontend,
            Err(err) => return fail(err),
        },
        Err(_) => Default::default(),
    };
    let list: Vec<serde_json::Value> = entries
        .iter()
        .map(|entry| {
            let mut json = entry_json(entry);
            json["kind"] = if frontend.contains(&entry.feature_name) { "frontend" } else { "standard" }.into();
            json
        })
        .collect();
    println!("{}", serde_json::Value::Array(list));
    ExitCode::SUCCESS
}

/// The checkout a project's feature kinds are kept under: its main checkout, so a linked worktree shares them.
fn kind_root(project: &orq_git::Project) -> PathBuf {
    orq_git::main_checkout_root(project).unwrap_or_else(|| project.root.clone())
}

/// `orq feature kind --repo <path> --id <name> frontend|standard`: sets a feature's kind in orq.db, never in the
/// ledger. An unknown kind or a feature not in the ledger is refused with the reason.
fn feature_kind(args: &[OsString]) -> ExitCode {
    let (repo, id, kind) = match args {
        [r, repo, i, id, kind] if r == "--repo" && i == "--id" => match (id.to_str(), kind.to_str()) {
            (Some(id), Some(kind)) => (PathBuf::from(repo), id, kind),
            _ => return usage_error(),
        },
        _ => return usage_error(),
    };
    let project = match orq_git::resolve_project(&repo) {
        Ok(project) => project,
        Err(err) => return fail(format!("cannot resolve project: {err:?}")),
    };
    let roots = match storage::open() {
        Ok((roots, _, _)) => roots,
        Err(err) => return fail(err),
    };
    match orq_remote::projects::set_feature_kind_at(&roots.database(), &project, &kind_root(&project), id, kind) {
        Ok(Ok(kind)) => {
            println!("{}", serde_json::json!({ "name": id, "kind": kind.as_str() }));
            ExitCode::SUCCESS
        }
        Ok(Err(why)) => fail(format!("cannot set the kind of {id}: {why}")),
        Err(err) => fail(err),
    }
}

/// `orq features archive --repo <path> [--keep <N>] [--dry-run]`: moves completed features except the
/// newest N (default 100) to the project's archive under the data directory.
fn features_archive(args: &[OsString]) -> ExitCode {
    let (mut repo, mut keep, mut dry_run) = (None, 100usize, false);
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.to_str() {
            Some("--repo") => repo = rest.next().map(PathBuf::from),
            Some("--keep") => match rest.next().and_then(|v| v.to_str()).and_then(|v| v.parse().ok()) {
                Some(n) => keep = n,
                None => return usage_error(),
            },
            Some("--dry-run") => dry_run = true,
            _ => return usage_error(),
        }
    }
    let Some(repo) = repo else { return usage_error() };
    let project = match orq_git::resolve_project(&repo) {
        Ok(project) => project,
        Err(err) => return fail(format!("cannot resolve project: {err:?}")),
    };
    let roots = match orq_core::storage::StorageRoots::resolve(&|name| std::env::var(name).ok()) {
        Ok(roots) => roots,
        Err(err) => return fail(format!("cannot locate the Orq data directory: {err}")),
    };
    let project_id = pipeline::project_id(&project);
    let active = match orq_orchestrator::RunStore::new(&roots.state).active_project_runs(&project_id) {
        Ok(active) => active.len(),
        Err(err) => return fail(format!("cannot read the runs: {err:?}")),
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let stamp = orq_core::storage::readable_utc(now);
    let plan = match orq_features::archive::archive_ledger(&orq_features::ledger_path(&project), &roots.data, &project_id, keep, dry_run, active, &stamp) {
        Ok(plan) => plan,
        Err(err) => return fail(err),
    };
    let verb = if dry_run { "would archive" } else { "archived" };
    println!("{verb} {} completed or abandoned feature(s), keeping the newest {keep} completed", plan.archived.len());
    for (feature, names) in &plan.stripped {
        println!("{} dependsOn drops: {}", printable(feature), names.iter().map(|n| printable(n)).collect::<Vec<_>>().join(", "));
    }
    ExitCode::SUCCESS
}

/// Exit codes of `orq run`, one per outcome (0 is a run that reached review_ready).
const EXIT_INELIGIBLE: u8 = 20;
const EXIT_MODEL_SELECTION: u8 = 21;
const EXIT_BUSY: u8 = 22;
/// The project's run limit or disk floor refused the start.
const EXIT_LIMIT: u8 = 3;
const EXIT_BLOCKED: u8 = 30;
const EXIT_FAILED: u8 = 31;

/// The flags of `orq run`.
#[derive(Default)]
struct RunArgs {
    repo: Option<PathBuf>,
    feature: Option<String>,
    /// `--group A,B,C`: several features for one run.
    group: Option<String>,
    remote: Option<String>,
    target: Option<String>,
    implementer: Option<String>,
    reviewer: Option<String>,
    model: Option<String>,
    context: Option<String>,
    issue: Option<String>,
    mr_assignee: Option<String>,
    mr_reviewer: Option<String>,
    /// `--delivery review|merge-local`: what the run does once its work is ready.
    delivery: Option<String>,
    no_rebase: bool,
    no_gate: bool,
    no_ci_check: bool,
    publish: bool,
    resume: bool,
    /// Set by `orq run resume` for a role whose profile was switched; other roles keep the paused run's.
    switch_implementer: bool,
    switch_reviewer: bool,
    detach: bool,
    /// `--in-herdr`, with `--detach`: while Herdr is running, the run goes in the foreground of a
    /// new Herdr pane instead, where its session can be watched and answered.
    in_herdr: bool,
    /// `--check`: make every check a launch makes, then stop without starting anything.
    check: bool,
    /// `--unattended`: nobody watches the run (the queue started it), so its sessions run headless,
    /// are told never to ask, and the run never waits for an answer.
    unattended: bool,
    /// Set by `orq run merge --set-aside`: a merge-local delivery blocked by uncommitted changes to the
    /// run's files sets those changes aside, merges, and puts them back.
    set_aside: bool,
    /// Set by `orq run resume --fix-conflicts`: a session of the implementer resolves the rebase the
    /// run blocked on.
    fix_conflicts: bool,
    /// Set by `orq run resume --review-again`: the run is reviewed again, a failed one from its last review.
    review_again: bool,
    /// Set by `orq run resume --answer`: what the person resuming answered, for the implement session.
    answer: Option<String>,
    /// Set by a detached launch for the runner it starts; not meant for people.
    run_id: Option<String>,
}

/// The `orq run` flags that take a value; parsing and forwarding both read this list.
const RUN_VALUE_FLAGS: [&str; 15] = [
    "--repo",
    "--feature",
    "--group",
    "--remote",
    "--target",
    "--implementer",
    "--reviewer",
    "--model",
    "--context",
    "--issue",
    "--mr-assignee",
    "--mr-reviewer",
    "--delivery",
    "--run-id",
    "--answer",
];

fn parse_run_args(args: &[OsString]) -> Option<RunArgs> {
    let mut parsed = RunArgs::default();
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        match flag.to_str()? {
            "--no-rebase" => parsed.no_rebase = true,
            "--no-gate" => parsed.no_gate = true,
            "--no-ci-check" => parsed.no_ci_check = true,
            "--publish" => parsed.publish = true,
            "--resume" => parsed.resume = true,
            "--switch-implementer" => parsed.switch_implementer = true,
            "--switch-reviewer" => parsed.switch_reviewer = true,
            "--detach" => parsed.detach = true,
            "--in-herdr" => parsed.in_herdr = true,
            "--check" => parsed.check = true,
            "--unattended" => parsed.unattended = true,
            "--set-aside" => parsed.set_aside = true,
            "--fix-conflicts" => parsed.fix_conflicts = true,
            "--review-again" => parsed.review_again = true,
            name if RUN_VALUE_FLAGS.contains(&name) => {
                let value = iter.next()?;
                match name {
                    "--run-id" => parsed.run_id = Some(value.to_str()?.to_string()),
                    "--answer" => parsed.answer = Some(value.to_str()?.to_string()),
                    "--repo" => parsed.repo = Some(PathBuf::from(value)),
                    "--feature" => parsed.feature = Some(value.to_str()?.to_string()),
                    "--group" => parsed.group = Some(value.to_str()?.to_string()),
                    "--remote" => parsed.remote = Some(value.to_str()?.to_string()),
                    "--target" => parsed.target = Some(value.to_str()?.to_string()),
                    "--implementer" => parsed.implementer = Some(value.to_str()?.to_string()),
                    "--model" => parsed.model = Some(value.to_str()?.to_string()),
                    "--context" => parsed.context = Some(value.to_str()?.to_string()),
                    "--issue" => parsed.issue = Some(value.to_str()?.to_string()),
                    "--mr-assignee" => parsed.mr_assignee = Some(value.to_str()?.to_string()),
                    "--mr-reviewer" => parsed.mr_reviewer = Some(value.to_str()?.to_string()),
                    "--delivery" => parsed.delivery = Some(value.to_str()?.to_string()),
                    _ => parsed.reviewer = Some(value.to_str()?.to_string()),
                }
            }
            _ => return None,
        }
    }
    Some(parsed)
}

/// A `--group` value: feature ids separated by commas, each a plain word, none repeated.
fn checked_group(text: &str) -> Result<Vec<String>, String> {
    let mut ids: Vec<String> = Vec::new();
    for id in text.split(',') {
        let plain = !id.is_empty()
            && !id.starts_with('-')
            && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '@' | '+'));
        if !plain {
            return Err(format!("{} is not a plain feature id", printable(id)));
        }
        if ids.iter().any(|seen| seen == id) {
            return Err(format!("{} is listed twice", printable(id)));
        }
        ids.push(id.to_string());
    }
    Ok(ids)
}

pub(crate) fn group_error(message: String) -> ExitCode {
    eprintln!("orq: {message}");
    ExitCode::from(2)
}

/// The `orq run` arguments without the `--detach` and `--in-herdr` flags, which say how the run is
/// launched, not what it does. An option value spelled like either is kept: values are skipped as
/// the parser reads them.
fn without_detach_flag(args: &[OsString]) -> Vec<OsString> {
    let mut kept = Vec::with_capacity(args.len());
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.to_str() {
            Some("--detach" | "--in-herdr") => {}
            Some(name) if RUN_VALUE_FLAGS.contains(&name) => {
                kept.push(arg.clone());
                kept.extend(iter.next().cloned());
            }
            _ => kept.push(arg.clone()),
        }
    }
    kept
}

/// The `members` (led by the first) a resume of their newest run may take back as its agent left
/// them: those no run that started after it took. All of them when the lead never ran.
fn resumable_features(project: &orq_git::Project, members: &[String]) -> Result<Vec<String>, String> {
    let root = pipeline::state_root().ok_or("cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set")?;
    let store = orq_orchestrator::RunStore::new(&root);
    orq_orchestrator::resumable_members(&store, &pipeline::project_id(project), members)
}

/// `orq run --repo <path> --feature <id> --remote <name> --target <branch>`: check that the
/// feature may start and which models it would use, before anything is created.
fn run(args: &[OsString]) -> ExitCode {
    run_as(args, None)
}

/// A refusal the run makes before it starts anything, worded as a refusal to resume `resuming` when
/// the run continues one, with the same exit code either way.
/// Whether the project's `.mcpctl.lock` pins outside-in-tdd-mcp below 0.5.0, the first version that
/// counts a dependency `awaiting_delivery` on the session's branch as met. No lock, no pin, or a version
/// that cannot be read is not refused for.
fn tdd_server_below_awaiting_delivery(root: &std::path::Path) -> bool {
    let Ok(text) = std::fs::read_to_string(root.join(".mcpctl.lock")) else { return false };
    let Ok(lock) = text.parse::<toml_edit::DocumentMut>() else { return false };
    let Some(servers) = lock.get("mcp").and_then(|mcp| mcp.as_array_of_tables()) else { return false };
    let version = servers
        .iter()
        .find(|server| server.get("name").and_then(|n| n.as_str()) == Some("outside-in-tdd-mcp"))
        .and_then(|server| server.get("version").and_then(|v| v.as_str()));
    let Some(version) = version else { return false };
    // Build metadata (`+...`) does not order; a prerelease (`-...`) is below its release.
    let version = version.trim().trim_start_matches('v').split('+').next().unwrap_or("");
    let (core, prerelease) = match version.split_once('-') {
        Some((core, _)) => (core, true),
        None => (version, false),
    };
    let parts: Option<Vec<u64>> = core.split('.').map(|part| part.parse().ok()).collect();
    let Some(parts) = parts else { return false };
    let at = |i: usize| parts.get(i).copied().unwrap_or(0);
    let triple = (at(0), at(1), at(2));
    triple < (0, 5, 0) || (triple == (0, 5, 0) && prerelease)
}

fn refuse(resuming: Option<&str>, message: &str, code: u8) -> ExitCode {
    match resuming {
        Some(run_id) => eprintln!("orq: cannot resume {}: {message}", printable(run_id)),
        None => eprintln!("orq: {message}"),
    }
    ExitCode::from(code)
}

/// Why a run of `features` may not start when one of them is frontend (marked in orq.db) and the project cannot
/// run its design steps: no `[design]` table (`has_design_table` false), or design agents the project settings do
/// not accept. Names the first frontend feature. `Ok(None)` when it may start, and always when none is frontend.
/// A run whose design is reviewed in the session (`needs_design_agents` false) runs no design review, so its
/// agents are not checked.
fn frontend_design_refusal(project: &orq_git::Project, features: &[String], has_design_table: bool, needs_design_agents: bool) -> Result<Option<String>, String> {
    let Ok(roots) = orq_core::storage::StorageRoots::resolve(&|name| std::env::var(name).ok()) else {
        return Ok(None);
    };
    let frontend = orq_remote::projects::frontend_features_at(&roots.database(), &kind_root(project))?;
    let Some(feature) = features.iter().find(|feature| frontend.contains(feature.as_str())) else {
        return Ok(None);
    };
    let reason = if !has_design_table {
        Some("this frontend feature's project has no design settings: add a [design] table to .orq/run.toml".to_string())
    } else if needs_design_agents {
        checked_design_agents(&project_settings(project)?).err()
    } else {
        None
    };
    Ok(reason.map(|reason| format!("feature {} may not start a run: {}", printable(feature), printable(&reason))))
}

/// The design agents a project with `settings` uses, checked as `orq_core::project_settings::design_agents`
/// does; pi's models are listed only when a design role uses pi.
fn checked_design_agents(settings: &orq_core::project_settings::ProjectSettings) -> Result<orq_core::project_settings::DesignAgents, String> {
    let uses_pi = [&settings.design_reviewer, &settings.design_verifier, &settings.design_preparer]
        .iter()
        .any(|agent| agent.as_ref().is_some_and(|agent| agent.harness == "pi"));
    let listing = if uses_pi {
        find_program("pi").and_then(|program| pi_model_listing(&program, std::time::Duration::from_secs(5)))
    } else {
        None
    };
    orq_core::project_settings::design_agents(settings, orq_agents::effort_levels, listing.as_deref())
}

/// [`run`], for the run that resumes `resuming` when given.
fn run_as(args: &[OsString], resuming: Option<&str>) -> ExitCode {
    let Some(parsed) = parse_run_args(args) else { return usage_error() };
    if let Some(Err(reason)) = parsed.answer.as_deref().map(orq_core::store::run_queue::checked_answer) {
        return fail(format!("cannot resume: {reason}"));
    }
    // A group of one is the feature itself; several features run as one session on one branch.
    let group = match (parsed.group.as_deref(), parsed.feature.as_deref()) {
        (Some(_), Some(_)) => return group_error("--group and --feature cannot be given together".to_string()),
        (Some(text), None) => match checked_group(text) {
            Ok(ids) => Some(ids),
            Err(reason) => return group_error(format!("--group: {reason}")),
        },
        (None, _) => None,
    };
    let named_delivery = match parsed.delivery.as_deref().map(delivery_flag).transpose() {
        Ok(delivery) => delivery,
        Err(message) => return group_error(message),
    };
    let feature = group.as_ref().and_then(|ids| ids.first().map(String::as_str)).or(parsed.feature.as_deref());
    let (Some(repo), Some(feature), Some(remote), Some(target)) =
        (parsed.repo.as_deref(), feature, parsed.remote.as_deref(), parsed.target.as_deref())
    else {
        return usage_error();
    };
    let project = match orq_git::resolve_project(repo) {
        Ok(project) => project,
        Err(err) => return fail(format!("cannot resolve project: {err:?}")),
    };
    let ledger = match orq_features::load_ledger(&orq_features::ledger_path(&project)) {
        Ok(entries) => entries,
        Err(err) => return fail(ledger_error_text(&err)),
    };
    // A resume takes its features as the run's agent left them; a fresh run needs them pending.
    let free = if parsed.resume {
        let members = group.clone().unwrap_or_else(|| vec![feature.to_string()]);
        match resumable_features(&project, &members) {
            Ok(free) => Some(free),
            Err(message) => return fail(message),
        }
    } else {
        None
    };
    // Completed features moved to the archive still count as completed dependencies.
    let archived = match orq_core::storage::StorageRoots::resolve(&|name| std::env::var(name).ok()) {
        Ok(roots) => orq_features::archive::archived_completed_names(&roots.data, &pipeline::project_id(&project)),
        Err(_) => Default::default(),
    };
    // The features of the run, in the order to do them: dependencies first for a group.
    let features: Vec<String> = match &group {
        Some(ids) => match free.as_ref().map_or_else(
            || orq_features::order_run_group_with_archive(&ledger, ids, &archived),
            |free| orq_features::order_resume_group_with_archive(&ledger, ids, free, &archived),
        ) {
            Ok(ordered) => ordered.into_iter().map(|entry| entry.feature_name.clone()).collect(),
            Err(err) => return refuse(resuming, &format!("the group may not start a run: {}", printable(&err.to_string())), EXIT_INELIGIBLE),
        },
        None => {
            let eligible = match &free {
                Some(free) => orq_features::check_resume_eligibility_with_archive(&ledger, feature, free, &archived),
                None => orq_features::check_run_eligibility_with_archive(&ledger, feature, &archived),
            };
            if let Err(err) = eligible {
                return refuse(resuming, &format!("feature {} may not start a run: {}", printable(feature), printable(&err.to_string())), EXIT_INELIGIBLE);
            }
            vec![feature.to_string()]
        }
    };
    // A group member's session needs a TDD server that counts an earlier member awaiting delivery on the
    // run's branch as a met dependency.
    if features.len() > 1 && tdd_server_below_awaiting_delivery(&project.root) {
        return refuse(resuming, "update outside-in-tdd-mcp to 0.5.0 (mcpctl) for group runs", EXIT_INELIGIBLE);
    }
    let feature = features[0].as_str();
    let (profiles, reviewers) = match load_model_config(&project.root) {
        Ok(config) => config,
        Err(message) => return fail(message),
    };
    let project_settings = match project_settings(&project) {
        Ok(settings) => settings,
        Err(message) => return fail(message),
    };
    let delivery = named_delivery.unwrap_or(project_settings.delivery);
    let project_limits = (project_settings.max_active_runs, project_settings.min_free_disk_gb);
    let machine_limits = match load_machine_run_limits() {
        Ok(limits) => limits,
        Err(message) => return fail(message),
    };
    // A record saved before push was removed still names it: the run waits for another choice
    // rather than be delivered some other way. A resumed run keeps the delivery it started with.
    if delivery == orq_core::project_settings::Delivery::Push && !parsed.resume {
        return group_error(orq_core::project_settings::PUSH_REMOVED.to_string());
    }
    let project_agents = agents_of(project_settings);
    let selection = orq_features::RunSelection {
        implementer: parsed.implementer.as_deref(),
        reviewer: parsed.reviewer.as_deref(),
    };
    let models = match orq_features::resolve_project_run_models(&profiles, &reviewers, &selection, &project_agents) {
        Ok(models) => models,
        Err(err) => return refuse(resuming, &printable(&err.to_string()), EXIT_MODEL_SELECTION),
    };
    // Checked before a detached launch spawns anything, so a bad settings file is an error the
    // caller sees, not a runner that exits unseen.
    let context = match parsed.context.as_deref().map(orq_agents::checked_context).transpose() {
        Ok(text) => text.flatten().map(str::to_string),
        Err(err) => return fail(format!("{err}")),
    };
    let issue = match parsed.issue.as_deref().map(orq_orchestrator::issue_number).transpose() {
        Ok(number) => number,
        Err(err) => return fail(format!("--issue: {err}")),
    };
    if let Err(err) = orq_orchestrator::ReviewPeople::checked(parsed.mr_assignee.as_deref(), parsed.mr_reviewer.as_deref()) {
        return fail(format!("--mr-assignee/--mr-reviewer: {err}"));
    }
    if let Some(Err(reason)) = parsed.model.as_deref().map(orq_orchestrator::checked_model) {
        return fail(format!("--model: {reason}"));
    }
    let run_settings = match orq_orchestrator::load_run_settings(&project.root, &|name| std::env::var(name).ok()) {
        Ok(settings) => settings,
        Err(err) => return fail(format!("run settings: {err}")),
    };
    // A frontend run whose design steps cannot run is refused before it is recorded; a resume (run again once
    // the agents are set) and a publish keep what the run itself does.
    if !parsed.resume && !parsed.publish {
        // An attended run reviewed in the session needs no design reviewer; an unattended one keeps the rounds.
        let in_session = !parsed.unattended
            && run_settings.design.as_ref().is_some_and(|design| design.review == orq_orchestrator::DesignReviewBy::Session);
        match frontend_design_refusal(&project, &features, run_settings.design.is_some(), !in_session) {
            Ok(None) => {}
            Ok(Some(message)) => return refuse(resuming, &message, EXIT_INELIGIBLE),
            Err(message) => return fail(message),
        }
    }
    if parsed.detach || parsed.check {
        if parsed.run_id.is_some() || (parsed.detach && parsed.check) {
            return usage_error();
        }
        match pipeline::active_group_run(&project, &features) {
            Ok(None) => {}
            Ok(Some((busy, active))) => {
                return refuse(resuming, &format!("feature {} already has an active run: {}", printable(&busy), printable(&active)), EXIT_BUSY);
            }
            Err(message) => return fail(message),
        }
    }
    let options = pipeline::Options {
        project: &project,
        features: &features,
        remote,
        target,
        implementer: models.implementer,
        reviewer: models.reviewer,
        model: parsed.model.as_deref(),
        rebase: !parsed.no_rebase,
        gate: !parsed.no_gate,
        ci_check: !parsed.no_ci_check,
        run_id: parsed.run_id.as_deref(),
        context: context.as_deref(),
        issue: issue.as_deref(),
        mr_assignee: parsed.mr_assignee.as_deref(),
        mr_reviewer: parsed.mr_reviewer.as_deref(),
        publish: parsed.publish,
        resume: parsed.resume,
        switch_implementer: parsed.switch_implementer,
        switch_reviewer: parsed.switch_reviewer,
        delivery,
        delivery_named: named_delivery.is_some(),
        set_aside: parsed.set_aside,
        fix_conflicts: parsed.fix_conflicts,
        review_again: parsed.review_again,
        answer: parsed.answer.as_deref(),
        max_active_runs: project_limits.0,
        min_free_disk_gb: project_limits.1,
        machine: machine_limits,
        // A detached runner has no terminal, so it stays headless; nobody watches an unattended one.
        interactive: !parsed.unattended && {
            use std::io::IsTerminal;
            std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
        },
        unattended: parsed.unattended,
    };
    let busy = |active: &str| {
        let message = if features.len() > 1 {
            format!("a feature of the group {} already has an active run: {}", printable(&features.join(",")), printable(active))
        } else {
            format!("feature {} already has an active run: {}", printable(feature), printable(active))
        };
        refuse(resuming, &message, EXIT_BUSY)
    };
    // A detached resume the run would refuse is refused here, worded as a resume, before anything is
    // launched. Run in the foreground, the run's own checks refuse it the same way.
    if resuming.is_some() && parsed.detach {
        match pipeline::check(&options) {
            Ok(()) => {}
            Err(pipeline::StartError::Busy(active)) => return busy(&active),
            Err(pipeline::StartError::Limit(message)) => return refuse(resuming, &printable(&message), EXIT_LIMIT),
            Err(pipeline::StartError::Refused(message) | pipeline::StartError::Other(message)) => {
                return refuse(resuming, &printable(&message), 1)
            }
        }
    }
    // A detached start over the project's limits is refused before anything is launched; the run
    // checks them again as it is recorded.
    if resuming.is_none() && parsed.detach {
        match pipeline::check_project_limits(&options) {
            Ok(()) => {}
            Err(pipeline::StartError::Limit(message)) => return refuse(resuming, &printable(&message), EXIT_LIMIT),
            Err(pipeline::StartError::Busy(active)) => return busy(&active),
            Err(pipeline::StartError::Refused(message) | pipeline::StartError::Other(message)) => return fail(message),
        }
    }
    if parsed.detach {
        let forwarded = without_detach_flag(args);
        if parsed.in_herdr && herdr_running(&|name| std::env::var(name).ok()) {
            return launch_in_herdr(&project.root, &forwarded);
        }
        return match pipeline::launch_detached(&forwarded) {
            Ok((run_id, log)) => {
                println!("run: {run_id}");
                println!("log: {}", log.display());
                println!("state: launched");
                ExitCode::SUCCESS
            }
            Err(message) => fail(message),
        };
    }
    // Every refusal the run itself makes before it starts, and nothing started.
    if parsed.check {
        return match pipeline::check(&options) {
            Ok(()) => {
                let fresh = run_branches_from_the_target(parsed.publish, parsed.resume);
                if let Some(warning) = fresh.then(|| target_ahead_warning(&project.root, remote, target)).flatten() {
                    eprintln!("orq: warning: {}", printable(&warning));
                }
                println!("state: ready");
                ExitCode::SUCCESS
            }
            Err(pipeline::StartError::Busy(active)) => busy(&active),
            Err(pipeline::StartError::Limit(message)) => refuse(resuming, &printable(&message), EXIT_LIMIT),
            Err(pipeline::StartError::Refused(message)) => refuse(resuming, &printable(&message), 1),
            Err(pipeline::StartError::Other(message)) => fail(message),
        };
    }
    match pipeline::execute(&options) {
        Ok(report) => {
            println!("run: {}", report.run_id);
            println!("state: {}", report.ending.name());
            if let Some(url) = &report.review_url {
                println!("review: {}", printable(url));
            }
            if let Some(detail) = &report.detail {
                eprintln!("orq: {}", printable(detail));
            }
            ExitCode::from(match report.ending {
                pipeline::Ending::ReviewReady | pipeline::Ending::Paused | pipeline::Ending::Merged => 0,
                pipeline::Ending::Blocked | pipeline::Ending::NeedsReview | pipeline::Ending::DesignFilesNeeded => EXIT_BLOCKED,
                pipeline::Ending::Failed => EXIT_FAILED,
            })
        }
        Err(pipeline::StartError::Busy(active)) => busy(&active),
        Err(pipeline::StartError::Limit(message)) => refuse(resuming, &printable(&message), EXIT_LIMIT),
        Err(pipeline::StartError::Refused(message)) => refuse(resuming, &printable(&message), 1),
        Err(pipeline::StartError::Other(message)) => fail(message),
    }
}

/// A `--delivery` value, spelled as on the command line.
fn delivery_flag(text: &str) -> Result<orq_core::project_settings::Delivery, String> {
    use orq_core::project_settings::Delivery;
    match text {
        "review" => Ok(Delivery::Review),
        "merge-local" => Ok(Delivery::MergeLocal),
        "push" => Err(orq_core::project_settings::PUSH_REMOVED.to_string()),
        _ => Err(format!("--delivery: {} is not one of review, merge-local", printable(text))),
    }
}

/// The agents the project chose for itself in this machine's orq.db, keyed by its main checkout,
/// so a linked worktree reads its project's record. Without a database there are none.
fn project_agents(project: &orq_git::Project) -> Result<orq_features::ProjectAgents, String> {
    project_settings(project).map(agents_of)
}

/// The settings the project saved in this machine's orq.db, keyed by its main checkout, so a
/// linked worktree reads its project's record. Without a database or a record they are the defaults.
fn project_settings(project: &orq_git::Project) -> Result<orq_core::project_settings::ProjectSettings, String> {
    let roots = orq_core::storage::StorageRoots::resolve(&|name| std::env::var(name).ok())
        .map_err(|err| format!("cannot locate the Orq data directory: {err}"))?;
    let database = roots.database();
    if !database.exists() {
        return Ok(Default::default());
    }
    let root = orq_git::main_checkout_root(project).unwrap_or_else(|| project.root.clone());
    if root.to_str().is_none() {
        // Records are keyed by a UTF-8 path, so none can name this checkout.
        return Ok(Default::default());
    }
    Ok(orq_core::store::Store::read_project_settings(&database, &root)
        .map_err(|err| format!("cannot read the project's settings: {err}"))?
        .settings)
}

fn agents_of(settings: orq_core::project_settings::ProjectSettings) -> orq_features::ProjectAgents {
    let resolved = |agent: Option<orq_core::project_settings::ProjectAgent>| {
        agent.map(|agent| orq_features::ResolvedModel { harness: agent.harness, model: agent.model, thinking: agent.effort })
    };
    orq_features::ProjectAgents { implementer: resolved(settings.implementer), reviewer: resolved(settings.reviewer) }
}

/// The machine's run limits, `[runs]` in the user's settings; none when there is no settings file.
fn load_machine_run_limits() -> Result<orq_features::MachineRunLimits, String> {
    let Some(path) = orq_features::settings_path(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    ) else {
        return Ok(orq_features::MachineRunLimits::default());
    };
    orq_features::Settings::load(&path).map_err(|err| err.to_string())?.machine_run_limits()
}

/// The model profiles and the reviewer policy a project is configured with.
fn load_model_config(
    root: &Path,
) -> Result<(orq_features::ModelProfiles, orq_features::TddReviewerConfig), String> {
    let user_config = orq_features::settings_path(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    );
    let profiles = orq_features::load_model_profiles(
        user_config.as_deref().unwrap_or(Path::new("")),
        &root.join(".orq.toml"),
    )
    .map_err(|err| err.to_string())?;
    let reviewers =
        orq_features::load_reviewer_config(&root.join(".tdd-config.json")).map_err(|err| err.to_string())?;
    Ok((profiles, reviewers))
}

/// `orq models --repo <path>`: the model profiles, which roles each can fill,
/// and the defaults a run would use. Unusable defaults are reported in the
/// output; configuration that cannot be read fails the command.
/// `orq runs --repo <path> [--json]`: the runs of the repository's project, from the run store.
/// `orq runs reap --repo <path> [--dry-run] [--yes]`: remove the local worktree and branch of
/// every finished run whose review was merged or closed, then the private rebase refs no live run
/// owns and the test databases of finished runs whose worktree is gone. Without `--yes` it only reports.
fn reap(args: &[OsString]) -> ExitCode {
    let (mut repo, mut yes, mut dry) = (None, false, false);
    let mut words = args.iter();
    while let Some(word) = words.next() {
        match word.to_str() {
            Some("--repo") => match words.next() {
                Some(path) if repo.is_none() => repo = Some(PathBuf::from(path)),
                _ => return usage_error(),
            },
            Some("--yes") => yes = true,
            Some("--dry-run") => dry = true,
            _ => return usage_error(),
        }
    }
    let Some(repo) = repo else { return usage_error() };
    if yes && dry {
        return usage_error();
    }
    let project = match orq_git::resolve_project(&repo) {
        Ok(project) => project,
        Err(err) => return fail(format!("cannot resolve project: {err:?}")),
    };
    let (_, _, store) = match storage::open() {
        Ok(opened) => opened,
        Err(err) => return fail(err),
    };
    let program_for = |provider: &str| pipeline::find_program(if provider == "gitlab" { "glab" } else { "gh" });
    let items = match orq_orchestrator::plan_reap(
        &store,
        &repo,
        &pipeline::project_id(&project),
        &program_for,
        std::time::Duration::from_secs(60),
    ) {
        Ok(items) => items,
        Err(err) => return fail(err),
    };
    let mut failed = false;
    for item in &items {
        match &item.verdict {
            orq_orchestrator::ReapVerdict::Keep(reason) => println!("keep\t{}\t{}\t{reason}", item.run_id, item.feature_id),
            orq_orchestrator::ReapVerdict::Reap if !yes => println!("would remove\t{}\t{}\t{}", item.run_id, item.feature_id, item.branch),
            orq_orchestrator::ReapVerdict::Reap => match orq_orchestrator::reap_run(&repo, item) {
                Ok(()) => {
                    println!("removed\t{}\t{}\t{}", item.run_id, item.feature_id, item.branch);
                    match orq_orchestrator::load_run_settings(&repo, &|name| std::env::var(name).ok()) {
                        Ok(settings) => {
                            for note in orq_orchestrator::reap_run_databases(&repo, &item.branch, &settings) {
                                eprintln!("orq: {}: {note}", item.run_id);
                            }
                        }
                        Err(err) => eprintln!("orq: {}: test databases not dropped, run settings: {err}", item.run_id),
                    }
                }
                Err(err) => {
                    failed = true;
                    eprintln!("orq: {}: {err}", item.run_id);
                }
            },
        }
    }
    let orphans = match orq_orchestrator::plan_orphans(&store, &repo, &pipeline::project_id(&project)) {
        Ok(orphans) => orphans,
        Err(err) => {
            eprintln!("orq: orphaned refs and databases not checked: {err}");
            return ExitCode::from(1);
        }
    };
    for name in &orphans.refs {
        if !yes {
            println!("would remove ref\t{name}");
        } else {
            match orq_orchestrator::reap_orphan_ref(&repo, name) {
                Ok(()) => println!("removed ref\t{name}"),
                Err(err) => {
                    failed = true;
                    eprintln!("orq: {err}");
                }
            }
        }
    }
    if !orphans.database_branches.is_empty() {
        let settings = orq_orchestrator::load_run_settings(&repo, &|name| std::env::var(name).ok());
        for (run_id, branch) in &orphans.database_branches {
            if !yes {
                println!("would drop databases\t{run_id}\t{branch}");
                continue;
            }
            match &settings {
                Ok(settings) => {
                    let notes = orq_orchestrator::reap_run_databases(&repo, branch, settings);
                    println!("dropped databases\t{run_id}\t{branch}");
                    for note in notes {
                        eprintln!("orq: {run_id}: {note}");
                    }
                }
                Err(err) => eprintln!("orq: {run_id}: test databases not dropped, run settings: {err}"),
            }
        }
    }
    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// How a run the queue started unattended is shown in the runs lists.
const UNATTENDED_LABEL: &str = "Unattended (queue)";

fn runs(args: &[OsString]) -> ExitCode {
    if args.first().is_some_and(|a| a == "reap") {
        return reap(&args[1..]);
    }
    let (repo, json) = match args {
        [flag, path] if flag == "--repo" => (PathBuf::from(path), false),
        [flag, path, json] if flag == "--repo" && json == "--json" => (PathBuf::from(path), true),
        _ => return usage_error(),
    };
    let project = match orq_git::resolve_project(&repo) {
        Ok(project) => project,
        Err(err) => return fail(format!("cannot resolve project: {err:?}")),
    };
    let Some(root) = pipeline::state_root() else {
        return fail("cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set");
    };
    let store = orq_orchestrator::RunStore::new(&root);
    let project_id = pipeline::project_id(&project);
    let (listings, unreadable) = match list_runs_reconciled(&store, &project_id, &repo) {
        Ok(list) => (list.runs, list.unreadable),
        Err(err) => return fail(err),
    };
    // A run a resume took over ended as completed, but it is shown as what happened to it.
    let phase = |run: &orq_orchestrator::RunListing| if run.resumed_as.is_some() { "resumed" } else { run.phase.as_str() };
    if json {
        let list: Vec<serde_json::Value> = listings
            .iter()
            .map(|run| {
                serde_json::json!({
                    "run_id": run.run_id,
                    "feature_id": run.feature_id,
                    "phase": phase(run),
                    "stage": run.stage,
                    "reason": run.reason,
                    "implementer_model": run.implementer_model,
                    "reviewer_model": run.reviewer_model,
                    "review_url": run.review_url,
                    "mcp_notes": run.mcp_notes,
                    "resumed_as": run.resumed_as,
                    "unattended": run.unattended,
                })
            })
            .collect();
        println!("{}", serde_json::json!({ "runs": list, "unreadable": unreadable }));
    } else {
        for run in &listings {
            let field = |value: &Option<String>| value.as_deref().unwrap_or("-").to_string();
            println!(
                "{}\t{}\t{}\t{}\t{}/{}\t{}\t{}",
                printable(&run.run_id),
                printable(&run.feature_id),
                phase(run),
                printable(&field(&run.stage)),
                printable(&field(&run.implementer_model)),
                printable(&field(&run.reviewer_model)),
                printable(&field(&run.reason)),
                printable(&field(&run.review_url)),
            );
            // An indented line under its run, so the tab-separated rows stay as they were.
            if run.unattended {
                println!("  {UNATTENDED_LABEL}");
            }
            for note in &run.mcp_notes {
                println!("  mcp: {}", printable(note));
            }
        }
        if unreadable > 0 {
            eprintln!("{unreadable} {} could not be read", if unreadable == 1 { "run" } else { "runs" });
        }
    }
    ExitCode::SUCCESS
}

fn models(args: &[OsString]) -> ExitCode {
    let repo = match args {
        [flag, path] if flag == "--repo" => PathBuf::from(path),
        _ => return usage_error(),
    };
    let project = match orq_git::resolve_project(&repo) {
        Ok(project) => project,
        Err(err) => return fail(format!("cannot resolve project: {err:?}")),
    };
    let user_config = orq_features::settings_path(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    );
    let profiles = match orq_features::load_model_profiles(
        user_config.as_deref().unwrap_or(Path::new("")),
        &project.root.join(".orq.toml"),
    ) {
        Ok(profiles) => profiles,
        Err(err) => return fail(err),
    };
    let reviewers = match orq_features::load_reviewer_config(&project.root.join(".tdd-config.json")) {
        Ok(config) => config,
        Err(err) => return fail(err),
    };

    let list: Vec<serde_json::Value> = profiles
        .profiles()
        .iter()
        .map(|profile| {
            let reviewer = reviewers.allowed_models.as_ref().is_none_or(|allowed| allowed.contains(&profile.model));
            serde_json::json!({
                "name": profile.name,
                "harness": profile.harness,
                "model": profile.model,
                "thinking": profile.thinking,
                "provider": profile.provider,
                "roles": {"implementer": profile.harness == "claude", "reviewer": reviewer},
            })
        })
        .collect();
    let mut out = serde_json::json!({
        "profiles": list,
        "allowedModels": reviewers.allowed_models,
        "defaults": serde_json::Value::Null,
    });
    let project_agents = match project_agents(&project) {
        Ok(agents) => agents,
        Err(message) => return fail(message),
    };
    match orq_features::resolve_project_run_models(&profiles, &reviewers, &orq_features::RunSelection::default(), &project_agents) {
        Ok(resolved) => {
            let role = |m: &orq_features::ResolvedModel| {
                serde_json::json!({"harness": m.harness, "model": m.model, "thinking": m.thinking})
            };
            out["defaults"] = serde_json::json!({
                "implementer": role(&resolved.implementer),
                "reviewer": role(&resolved.reviewer),
            });
        }
        Err(err) => out["defaultsError"] = serde_json::Value::String(err.to_string()),
    }
    println!("{out}");
    ExitCode::SUCCESS
}

fn entry_json(entry: &orq_features::FeatureEntry) -> serde_json::Value {
    serde_json::json!({
        "name": entry.feature_name,
        "status": status_text(&entry.status),
        "description": entry.description,
        "dependsOn": entry.depends_on,
    })
}

/// The flags `feature add` takes; a flag that is not given stays `None`, so
/// the field is left out of the ledger.
#[derive(Default)]
struct FieldFlags {
    repo: Option<PathBuf>,
    name: Option<String>,
    description: Option<String>,
    depends_on: Option<Vec<String>>,
    parallelizable: Option<bool>,
    test_file: Option<String>,
    target_files: Option<Vec<String>>,
}

/// Parses `--flag value` pairs.
/// Errors are the message to show.
fn parse_field_flags(args: &[OsString]) -> Result<FieldFlags, String> {
    let mut flags = FieldFlags::default();
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let flag = flag.to_str().ok_or("arguments must be valid UTF-8")?;
        let value = iter.next().ok_or(format!("{flag} needs a value"))?;
        let text = || value.to_str().map(str::to_string).ok_or("arguments must be valid UTF-8".to_string());
        match flag {
            "--repo" => flags.repo = Some(PathBuf::from(value)),
            "--name" => flags.name = Some(text()?),
            "--description" => flags.description = Some(text()?),
            "--depends-on" => flags.depends_on.get_or_insert_with(Vec::new).push(text()?),
            "--test-file" => flags.test_file = Some(text()?),
            "--target-file" => flags.target_files.get_or_insert_with(Vec::new).push(text()?),
            "--parallelizable" => {
                flags.parallelizable = Some(match text()?.as_str() {
                    "yes" => true,
                    "no" => false,
                    other => return Err(format!("--parallelizable must be yes or no, not {other:?}")),
                })
            }
            other => return Err(format!("unknown flag {other}")),
        }
    }
    Ok(flags)
}

/// The saved entry as printed: the list fields plus the optional ones that are present.
fn saved_entry_json(entry: &orq_features::FeatureEntry) -> serde_json::Value {
    let mut json = entry_json(entry);
    let map = json.as_object_mut().expect("entry_json is an object");
    if let Some(flag) = entry.parallelizable {
        map.insert("parallelizable".into(), flag.into());
    }
    if let Some(test_file) = &entry.test_file {
        map.insert("testFile".into(), test_file.clone().into());
    }
    if !entry.target_files.is_empty() {
        map.insert("targetFiles".into(), entry.target_files.clone().into());
    }
    json
}

/// The names of the project's archived completed features; none when the data directory cannot be located.
fn project_archived_names(project: &orq_git::Project) -> std::collections::HashSet<String> {
    match orq_core::storage::StorageRoots::resolve(&|name| std::env::var(name).ok()) {
        Ok(roots) => orq_features::archive::archived_completed_names(&roots.data, &pipeline::project_id(project)),
        Err(_) => Default::default(),
    }
}

/// `orq feature add --repo <path> --name <name> [...]`: appends a draft and
/// prints it. Never starts an agent, worktree or run.
fn feature_add(args: &[OsString]) -> ExitCode {
    let flags = match parse_field_flags(args) {
        Ok(flags) => flags,
        Err(message) => return fail(message),
    };
    let Some(repo) = flags.repo else { return fail("--repo is required") };
    let Some(name) = flags.name else { return fail("--name is required") };
    // The rule the web and the popup apply, in the same words: it says which character is refused and where.
    if let Some(problem) = orq_features::feature_name_problem(&name) {
        return fail(problem);
    }
    let project = match orq_git::resolve_project(&repo) {
        Ok(project) => project,
        Err(err) => return fail(format!("cannot resolve project: {err:?}")),
    };
    let path = orq_features::ledger_path(&project);
    let loaded = match orq_features::LoadedLedger::load_or_new(&path) {
        Ok(loaded) => loaded,
        Err(err) => return fail(ledger_error_text(&err)),
    };
    let loaded = loaded.with_archive(project_archived_names(&project));
    for note in loaded.archived_dependency_notes(flags.depends_on.as_deref().unwrap_or_default()) {
        eprintln!("{}", printable(&note));
    }
    let draft = orq_features::FeatureDraft {
        feature_name: name,
        description: flags.description,
        depends_on: flags.depends_on,
        parallelizable: flags.parallelizable,
        test_file: flags.test_file,
        target_files: flags.target_files,
    };
    match loaded.append(&draft) {
        Ok(entry) => {
            println!("{}", saved_entry_json(&entry));
            ExitCode::SUCCESS
        }
        Err(err) => fail(err),
    }
}

/// `orq feature edit --repo <path> --name <name> [...]`: changes only the
/// given fields of an existing feature. There is no rename or status flag.
fn feature_edit(args: &[OsString]) -> ExitCode {
    let flags = match parse_field_flags(args) {
        Ok(flags) => flags,
        Err(message) => return fail(message),
    };
    let Some(repo) = flags.repo else { return fail("--repo is required") };
    let Some(name) = flags.name else { return fail("--name is required") };
    let project = match orq_git::resolve_project(&repo) {
        Ok(project) => project,
        Err(err) => return fail(format!("cannot resolve project: {err:?}")),
    };
    let loaded = match orq_features::LoadedLedger::load(&orq_features::ledger_path(&project)) {
        Ok(loaded) => loaded,
        Err(err) => return fail(ledger_error_text(&err)),
    };
    let loaded = loaded.with_archive(project_archived_names(&project));
    for note in loaded.archived_dependency_notes(flags.depends_on.as_deref().unwrap_or_default()) {
        eprintln!("{}", printable(&note));
    }
    let edits = orq_features::FieldEdits {
        description: flags.description,
        depends_on: flags.depends_on,
        parallelizable: flags.parallelizable,
        test_file: flags.test_file,
        target_files: flags.target_files,
    };
    match loaded.edit_fields(&name, &edits) {
        Ok(entry) => {
            println!("{}", saved_entry_json(&entry));
            ExitCode::SUCCESS
        }
        Err(orq_features::EditFieldsError::UnknownFeature) if loaded.is_archived(&name) => {
            fail(format!("{name} is archived and completed: it is read-only"))
        }
        Err(orq_features::EditFieldsError::UnknownFeature) => fail(format!("no feature named {name:?}")),
        Err(err) => fail(err),
    }
}

/// `orq feature set-status --repo <path> --id <name> --status pending`:
/// promotes a draft and prints the updated entry. Every refusal exits
/// non-zero with a specific message and leaves the ledger untouched.
fn feature_set_status(args: &[OsString]) -> ExitCode {
    // `--reopen` moves a completed feature back to pending; nothing else.
    let (args, reopen) = match args {
        [rest @ .., flag] if flag == "--reopen" => (rest, true),
        _ => (args, false),
    };
    let (repo, id, status) = match args {
        [r, repo, i, id, s, status] if r == "--repo" && i == "--id" && s == "--status" => {
            match (id.to_str(), status.to_str()) {
                (Some(id), Some(status)) => (PathBuf::from(repo), id, status),
                _ => return usage_error(),
            }
        }
        _ => return usage_error(),
    };
    if status == "awaiting_delivery" {
        return fail("cannot set status \"awaiting_delivery\": only a run sets it, when a session of the run builds the feature");
    }
    if status != "pending" && status != "completed" {
        return fail(format!("cannot set status {status:?}: only --status pending or completed is supported"));
    }
    let project = match orq_git::resolve_project(&repo) {
        Ok(project) => project,
        Err(err) => return fail(format!("cannot resolve project: {err:?}")),
    };
    let path = orq_features::ledger_path(&project);
    if reopen && status != "pending" {
        return fail("--reopen goes with --status pending only");
    }
    if status == "completed" {
        return feature_set_completed(&project, &path, id);
    }
    let promoted = if reopen {
        let Some(root) = pipeline::state_root() else {
            return fail("cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set");
        };
        let implementing = match implementing_run(&orq_orchestrator::RunStore::new(&root), &pipeline::project_id(&project)) {
            Ok(implementing) => implementing,
            Err(err) => return fail(format!("cannot reopen {id}: cannot tell whether a run of this project is in its implement step: {err}")),
        };
        orq_features::reopen_completed_feature(&path, id, implementing.is_some())
    } else {
        orq_features::promote_feature(&path, id)
    };
    match promoted {
        Ok(entry) => {
            println!("{}", entry_json(&entry));
            ExitCode::SUCCESS
        }
        Err(err) => fail(promote_error_text(&err, id)),
    }
}

/// `orq feature set-status ... --status completed`: allowed only for a feature a session of a run of
/// this project recorded completing (`ledger.session_completed`), whose ledger entry lost that, so a
/// person can repair the ledger without a fake TDD cycle. Prints the updated entry.
fn feature_set_completed(project: &orq_git::Project, path: &std::path::Path, id: &str) -> ExitCode {
    let Some(root) = pipeline::state_root() else {
        return fail("cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set");
    };
    match completed_by_a_session(&orq_orchestrator::RunStore::new(&root), &pipeline::project_id(project), id) {
        Ok(true) => {}
        Ok(false) => return fail(format!("cannot set {id} completed: no run of this project recorded a session completing it")),
        Err(err) => return fail(format!("cannot set {id} completed: cannot tell whether a run's session completed it: {err}")),
    }
    let entries = match orq_features::load_ledger(path) {
        Ok(entries) => entries,
        Err(err) => return fail(ledger_error_text(&err)),
    };
    let Some(entry) = entries.iter().find(|e| e.feature_name == id) else {
        return fail(format!("unknown feature: {id}"));
    };
    if entry.status != orq_features::LedgerStatus::Known(orq_core::FeatureStatus::Completed) {
        if let Err(err) = orq_features::restore_completed_features(path, &[id.to_string()], &review::utc_now()) {
            return fail(err);
        }
    }
    match orq_features::load_ledger(path).map(|entries| entries.into_iter().find(|e| e.feature_name == id)) {
        Ok(Some(entry)) if entry.status == orq_features::LedgerStatus::Known(orq_core::FeatureStatus::Completed) => {
            println!("{}", entry_json(&entry));
            ExitCode::SUCCESS
        }
        Ok(Some(entry)) => fail(format!("feature {id} is {} and is left alone", status_text(&entry.status))),
        Ok(None) => fail(format!("unknown feature: {id}")),
        Err(err) => fail(ledger_error_text(&err)),
    }
}

/// Whether a session of a run of `project_id` recorded completing `feature` (its run's
/// `ledger.session_completed` events). A run that cannot be read vouches for nothing and is skipped;
/// only a run store that cannot be listed is an error.
fn completed_by_a_session(store: &orq_orchestrator::RunStore, project_id: &str, feature: &str) -> Result<bool, String> {
    for run_id in store.run_ids().map_err(|err| format!("{err:?}"))? {
        let Ok(record) = store.load(&run_id) else { continue };
        if record.project_id != project_id {
            continue;
        }
        let Ok(events) = store.events(&run_id) else { continue };
        let names = events.iter().filter(|e| e.kind == pipeline::SESSION_COMPLETED).flat_map(|e| e.payload.get("features").and_then(|f| f.as_array()).cloned().unwrap_or_default());
        if names.into_iter().any(|name| name.as_str() == Some(feature)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The first run of `project_id` that is in its implement step, as its events tell. A run whose record,
/// or whose events, cannot be read cannot be told idle: that is an error naming it, as is a run store
/// that cannot be listed.
fn implementing_run(store: &orq_orchestrator::RunStore, project_id: &str) -> Result<Option<String>, String> {
    // Each run's history is read only when the runs before it did not decide, and one at a time.
    let runs = store.run_ids().map_err(|err| format!("{err:?}"))?.into_iter().filter_map(|run_id| {
        let events = match store.load(&run_id) {
            Ok(record) if record.project_id != project_id => return None,
            Ok(_) => store.events(&run_id).map_err(|err| format!("{err:?}")),
            Err(err) => Err(format!("its record cannot be read: {err:?}")),
        };
        Some((run_id, events.map(|events| events.into_iter().map(|e| (e.kind, e.stage)).collect())))
    });
    orq_features::implementing_run(runs)
}

fn promote_error_text(err: &orq_features::PromoteError, id: &str) -> String {
    use orq_features::PromoteError::*;
    match err {
        Implementing => format!("cannot reopen {id}: a run of this project is in its implement step"),
        Ledger(err) => ledger_error_text(err),
        UnknownFeature(_) => format!("unknown feature: {id}"),
        UnrecognisedStatus(text) => format!("feature {id} has unrecognised status {text:?} and is left alone"),
        IllegalTransition(t) => format!("feature {id}: {:?} to {:?} is not allowed", t.from, t.to),
        Conflict => "ledger changed while it was being edited; nothing was written, try again".to_string(),
        Locked => "ledger is locked by another writer; nothing was written, try again".to_string(),
        Io(err) => format!("ledger could not be written: {err}"),
    }
}

fn status_text(status: &orq_features::LedgerStatus) -> &str {
    use orq_core::FeatureStatus::*;
    match status {
        orq_features::LedgerStatus::Known(Draft) => "draft",
        orq_features::LedgerStatus::Known(Pending) => "pending",
        orq_features::LedgerStatus::Known(InProgress) => "in_progress",
        orq_features::LedgerStatus::Known(AwaitingDelivery) => "awaiting_delivery",
        orq_features::LedgerStatus::Known(Completed) => "completed",
        orq_features::LedgerStatus::Known(Abandoned) => "abandoned",
        orq_features::LedgerStatus::Unrecognised(text) => text,
    }
}

fn ledger_error_text(err: &orq_features::LedgerError) -> String {
    use orq_features::LedgerError::*;
    match err {
        Missing { path } => format!("ledger missing: {}", path.display()),
        Unreadable { path, source } => format!("ledger unreadable: {}: {source}", path.display()),
        Malformed { path, reason, .. } => format!("ledger malformed: {}: {reason}", path.display()),
    }
}

const HERDR_VARS: [&str; 6] = [
    "HERDR_ACTIVE_PANE_CWD",
    "HERDR_ACTIVE_PANE_ID",
    "HERDR_ACTIVE_TAB_ID",
    "HERDR_ACTIVE_WORKSPACE_ID",
    "HERDR_SOCKET_PATH",
    "HERDR_BIN_PATH",
];

/// `orq doctor herdr [--cwd <path>]`: a read-only report of what Herdr passed
/// in and what Orq resolved from it. An unusable launch directory is an error,
/// never a silent fallback to another project.
/// How long the Herdr version probe may run before it is abandoned.
const VERSION_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// The most version output that is read; anything longer is not a version.
const VERSION_PROBE_MAX_BYTES: u64 = 1024;

/// `<bin> --version` stdout, or `None` when it fails, cannot start or does not
/// finish in time. The child is killed and reaped on every path.
fn herdr_version(bin: &OsString) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let mut child = Command::new(bin)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        // One byte past the limit is enough to know the output is too long.
        let _ = stdout.take(VERSION_PROBE_MAX_BYTES + 1).read_to_end(&mut bytes);
        let _ = tx.send(bytes);
    });

    // One deadline covers both the output and the process exiting: a child
    // that closes stdout and keeps running is cut off the same way.
    let deadline = std::time::Instant::now() + VERSION_PROBE_TIMEOUT;
    let bytes = rx
        .recv_timeout(VERSION_PROBE_TIMEOUT)
        .ok()
        .filter(|bytes| bytes.len() as u64 <= VERSION_PROBE_MAX_BYTES);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if bytes.is_some() && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let bytes = bytes?;
    status?.success().then(|| String::from_utf8_lossy(&bytes).trim().to_string())
}

fn doctor_herdr(args: &[OsString]) -> ExitCode {
    let explicit: Option<PathBuf> = match args {
        [] => None,
        [flag, path] if flag == "--cwd" => Some(PathBuf::from(path)),
        _ => return usage_error(),
    };

    for var in HERDR_VARS {
        match std::env::var_os(var) {
            Some(value) => println!("{var}: {}", printable(&value.to_string_lossy())),
            None => println!("{var}: (not set)"),
        }
    }
    let herdr_bin = std::env::var_os("HERDR_BIN_PATH").unwrap_or_else(|| OsString::from("herdr"));
    match herdr_version(&herdr_bin) {
        Some(version) => println!("herdr version: {}", printable(&version)),
        None => println!("herdr version: unavailable ({})", printable(&herdr_bin.to_string_lossy())),
    }

    let cwd = match launch_cwd(explicit.as_deref()) {
        Ok(cwd) => cwd,
        Err(code) => return code,
    };
    println!("launch directory: {}", printable(&cwd.to_string_lossy()));
    let project = match orq_git::resolve_project(&cwd) {
        Ok(project) => project,
        Err(ResolveError::NotARepository { .. }) => {
            println!("repo root: none (not a Git repository)");
            return ExitCode::FAILURE;
        }
        Err(err) => return fail(format!("cannot resolve project: {err:?}")),
    };
    println!("repo root: {}", printable(&project.root.to_string_lossy()));
    println!("linked worktree: {}", if project.is_linked_worktree { "yes" } else { "no" });
    let ledger = orq_features::ledger_path(&project);
    println!("ledger: {}", printable(&ledger.to_string_lossy()));
    match orq_features::load_ledger(&ledger) {
        Ok(entries) => println!("ledger status: ok ({} features)", entries.len()),
        Err(orq_features::LedgerError::Missing { .. }) => println!("ledger status: missing"),
        Err(orq_features::LedgerError::Unreadable { source, .. }) => {
            println!("ledger status: unreadable ({})", printable(&source.to_string()));
        }
        Err(orq_features::LedgerError::Malformed { reason, .. }) => {
            println!("ledger status: malformed ({})", printable(&reason));
        }
    }
    ExitCode::SUCCESS
}

/// `provider/model` names from `pi --list-models` output: a header row, then
/// whitespace-separated rows whose first two columns are provider and model.
fn parse_pi_models(table: &str) -> Vec<String> {
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut columns = line.split_whitespace();
            Some(format!("{}/{}", columns.next()?, columns.next()?))
        })
        .collect()
}

/// Reads at most `cap + 1` bytes; `None` when the read fails, so partial
/// output is never mistaken for a whole listing.
fn read_capped(reader: impl std::io::Read, cap: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    reader.take(cap + 1).read_to_end(&mut out).ok()?;
    Some(out)
}

/// Runs `pi --list-models` (argv only). One deadline covers the output and the
/// process's end; whatever is still running then is killed. Empty when it
/// cannot be listed, in which case the picker falls back to free text.
fn list_pi_models(program: &Path, timeout: std::time::Duration) -> Vec<String> {
    pi_model_listing(program, timeout).map(|listing| parse_pi_models(&listing)).unwrap_or_default()
}

/// The output of `pi --list-models`, as [`list_pi_models`] runs it; `None` when it cannot be listed.
fn pi_model_listing(program: &Path, timeout: std::time::Duration) -> Option<String> {
    const CAP: u64 = 256 * 1024;
    let Ok(mut child) = std::process::Command::new(program)
        .arg("--list-models")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return None;
    };
    let stdout = child.stdout.take()?;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(read_capped(stdout, CAP));
    });
    let deadline = std::time::Instant::now() + timeout;
    let mut output: Option<Option<Vec<u8>>> = None;
    let status = loop {
        if output.is_none() {
            output = receiver.try_recv().ok();
        }
        match child.try_wait() {
            Ok(Some(status)) if output.is_some() => break status,
            Ok(None | Some(_)) if std::time::Instant::now() < deadline => {}
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let output = output.flatten()?;
    if !status.success() || output.len() as u64 > CAP {
        return None;
    }
    Some(String::from_utf8_lossy(&output).into_owned())
}

/// `orq design review --repo <path> --feature <name>`: reviews the page as it is with the project's
/// design reviewer, changing nothing: no implementer, commit or push. Prints the verdict and the
/// report's path; exits 0 on pass, 1 on changes required, 2 when blocked, invalid or refused.
fn design_review(args: &[OsString]) -> ExitCode {
    const AGENT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20 * 60);
    let refuse = |message: String| {
        eprintln!("orq: {}", printable(&message));
        ExitCode::from(2)
    };
    let (repo, feature) = match args {
        [r, repo, f, feature] if r == "--repo" && f == "--feature" => match feature.to_str() {
            Some(feature) => (PathBuf::from(repo), feature.to_string()),
            None => return usage_error(),
        },
        _ => return usage_error(),
    };
    let project = match orq_git::resolve_project(&repo) {
        Ok(project) => project,
        Err(err) => return refuse(format!("cannot resolve project: {err:?}")),
    };
    let env = |name: &str| std::env::var(name).ok();
    let design = match orq_orchestrator::load_run_settings(&project.root, &env) {
        Ok(settings) => match settings.design {
            Some(design) => design,
            None => return refuse("this project has no design settings: add a [design] table to .orq/run.toml".to_string()),
        },
        Err(err) => return refuse(err.to_string()),
    };
    let settings = match project_settings(&project) {
        Ok(settings) => settings,
        Err(err) => return refuse(err),
    };
    let agents = match checked_design_agents(&settings) {
        Ok(agents) => agents,
        Err(err) => return refuse(err),
    };
    let agent = |agent: &orq_core::project_settings::ProjectAgent| orq_orchestrator::DesignAgent {
        program: PathBuf::from(&agent.harness),
        harness: agent.harness.clone(),
        model: agent.model.clone(),
        thinking: agent.effort.clone(),
    };
    let (reviewer, verifier) = (agent(&agents.reviewer), agent(&agents.verifier));
    let roots = match orq_core::storage::StorageRoots::resolve(&env) {
        Ok(roots) => roots,
        Err(err) => return refuse(format!("cannot locate the Orq data directory: {err}")),
    };
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let run_id = format!("design-review-{since}-{}", std::process::id());
    let run_logs = roots.logs().join(&run_id);
    if let Err(err) = std::fs::create_dir_all(&run_logs) {
        return refuse(format!("cannot create {}: {err}", run_logs.display()));
    }
    let main_checkout = kind_root(&project);
    let run = orq_orchestrator::DesignReviewRun {
        run_id: &run_id,
        main_checkout: &main_checkout,
        feature: &feature,
        settings: &design,
        run_logs: &run_logs,
        worktree: &project.root,
        round: 1,
        reviewer: &reviewer,
        verifier: &verifier,
        skill: orq_agents::design_skill("design-review").unwrap_or_default(),
        schema: orq_agents::DESIGN_REVIEW_SCHEMA,
        agent_timeout: AGENT_TIMEOUT,
    };
    let outcome = orq_orchestrator::review_design(&run, &orq_orchestrator::capture_design);
    match &outcome.reason {
        Some(reason) => println!("{}: {}", outcome.verdict.as_str(), printable(reason)),
        None => println!("{}", outcome.verdict.as_str()),
    }
    println!("report: {}", printable(&outcome.report.display().to_string()));
    ExitCode::from(outcome.verdict.exit_code())
}

/// `orq design benchmark --repo <path> --cases <dir> [--agent <harness>/<model>[:effort]] [--repeat N]`:
/// measures a design reviewer (the project's, or `--agent`) on known cases through the real review
/// path, and writes `<state>/design-benchmarks/<time>/report.md` and `results.json`. No run,
/// worktree, commit or settings change. Prints the summary and the report's path; exits 0 when the
/// benchmark ran, 2 when it was refused.
fn design_benchmark(args: &[OsString]) -> ExitCode {
    const AGENT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20 * 60);
    let refuse = |message: String| {
        eprintln!("orq: {}", printable(&message));
        ExitCode::from(2)
    };
    let (mut repo, mut cases, mut agent_flag, mut repeat) = (None, None, None, 1u32);
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        let Some(value) = rest.next() else { return usage_error() };
        match flag.to_str() {
            Some("--repo") if repo.is_none() => repo = Some(PathBuf::from(value)),
            Some("--cases") if cases.is_none() => cases = Some(PathBuf::from(value)),
            Some("--agent") if agent_flag.is_none() => match value.to_str() {
                Some(agent) => agent_flag = Some(agent.to_string()),
                None => return usage_error(),
            },
            // Its range is the benchmark's to refuse.
            Some("--repeat") => match value.to_str().and_then(|n| n.parse::<u32>().ok()) {
                Some(n) => repeat = n,
                None => return refuse(format!("--repeat must be a number, not {:?}", value.to_string_lossy())),
            },
            _ => return usage_error(),
        }
    }
    let (Some(repo), Some(cases)) = (repo, cases) else { return usage_error() };
    let project = match orq_git::resolve_project(&repo) {
        Ok(project) => project,
        Err(err) => return refuse(format!("cannot resolve project: {err:?}")),
    };
    let chosen = match agent_flag {
        Some(flag) => match parse_agent_flag(&flag) {
            Some(agent) => agent,
            None => return refuse(format!("--agent must be <harness>/<model>[:effort], not {flag:?}")),
        },
        None => match project_settings(&project) {
            Ok(settings) => match settings.design_reviewer {
                Some(agent) => agent,
                None => return refuse(orq_core::project_settings::NO_DESIGN_REVIEWER.to_string()),
            },
            Err(err) => return refuse(err),
        },
    };
    let listing = if chosen.harness == "pi" {
        find_program("pi").and_then(|program| pi_model_listing(&program, std::time::Duration::from_secs(5)))
    } else {
        None
    };
    let levels = orq_agents::effort_levels(&chosen.harness);
    if let Some(refusal) = orq_core::project_settings::design_agent_refusal("design reviewer", &chosen, levels, listing.as_deref()) {
        return refuse(refusal);
    }
    let reviewer = orq_orchestrator::DesignAgent {
        program: PathBuf::from(&chosen.harness),
        harness: chosen.harness.clone(),
        model: chosen.model.clone(),
        thinking: chosen.effort.clone(),
    };
    let env = |name: &str| std::env::var(name).ok();
    let roots = match orq_core::storage::StorageRoots::resolve(&env) {
        Ok(roots) => roots,
        Err(err) => return refuse(format!("cannot locate the Orq data directory: {err}")),
    };
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let benchmarks = roots.state.join("design-benchmarks");
    // The process id keeps two benchmarks started in the same second apart; the benchmark makes the
    // folder itself and refuses one that exists.
    let output = benchmarks.join(format!("{}-{}", orq_core::storage::utc_stamp(since), std::process::id()));
    let run = orq_orchestrator::DesignBenchmarkRun {
        cases: &cases,
        output: &output,
        agent: &reviewer,
        repeat,
        skill: orq_agents::design_skill("design-review").unwrap_or_default(),
        schema: orq_agents::DESIGN_REVIEW_SCHEMA,
        agent_timeout: AGENT_TIMEOUT,
    };
    match orq_orchestrator::run_design_benchmark(&run) {
        Ok(outcome) => {
            println!("{}", printable(&outcome.summary));
            println!("report: {}", printable(&outcome.report.display().to_string()));
            ExitCode::SUCCESS
        }
        Err(why) => refuse(why),
    }
}

/// `<harness>/<model>[:effort]` as a design agent; `None` when a part is missing.
fn parse_agent_flag(flag: &str) -> Option<orq_core::project_settings::ProjectAgent> {
    let (harness, rest) = flag.split_once('/')?;
    let (model, effort) = match rest.rsplit_once(':') {
        Some((model, effort)) if !effort.contains('/') => (model, Some(effort)),
        _ => (rest, None),
    };
    if harness.is_empty() || model.is_empty() || effort.is_some_and(str::is_empty) {
        return None;
    }
    Some(orq_core::project_settings::ProjectAgent {
        harness: harness.to_string(),
        model: model.to_string(),
        effort: effort.map(str::to_string),
    })
}

/// The executable for `harness`: a bare name found on PATH, never a path.
/// The harnesses `find` locates and the models each offers: claude lists no models, so its
/// aliases are offered (haiku for Draft with orq's default); pi is asked for its list. The popup
/// and the web choose from this.
fn agent_options(find: &dyn Fn(&str) -> Option<PathBuf>) -> Vec<(String, Vec<String>)> {
    let mut options = Vec::new();
    if find("claude").is_some() {
        options.push(("claude".to_string(), vec!["opus".to_string(), "sonnet".to_string(), "haiku".to_string()]));
    }
    if let Some(program) = find("pi") {
        options.push(("pi".to_string(), list_pi_models(&program, std::time::Duration::from_secs(5))));
    }
    options
}

fn find_program(harness: &str) -> Option<PathBuf> {
    if harness.is_empty() || harness.contains('/') {
        return None;
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join(harness)).find(|candidate| {
        use std::os::unix::fs::PermissionsExt;
        candidate.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

/// The run id `orq run --detach` printed, or the first line it gave as the reason it failed.
fn launch_outcome(success: bool, stdout: &str, stderr: &str) -> Result<String, String> {
    if success {
        return stdout
            .lines()
            .find_map(|line| line.strip_prefix("run: "))
            .map(str::to_string)
            .ok_or_else(|| "the run started but reported no run id".to_string());
    }
    let reason = stderr.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("orq run failed");
    Err(printable(reason.trim_start_matches("orq: ")))
}

/// The `orq run` arguments `args` with `--repo` naming `root`, added when missing. Option values
/// are skipped as the parser reads them, so only the flag itself is replaced.
fn with_repo(args: &[OsString], root: &Path) -> Vec<OsString> {
    let mut kept = Vec::with_capacity(args.len() + 2);
    let mut named = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        kept.push(arg.clone());
        match arg.to_str() {
            Some("--repo") => {
                iter.next();
                kept.push(root.as_os_str().to_owned());
                named = true;
            }
            Some(name) if RUN_VALUE_FLAGS.contains(&name) => kept.extend(iter.next().cloned()),
            _ => {}
        }
    }
    if !named {
        kept.extend([OsString::from("--repo"), root.as_os_str().to_owned()]);
    }
    kept
}

/// Where this launcher keeps its state and config, as a Herdr pane must be told: the pane's shell has
/// Herdr's environment and starts elsewhere, so each location is the one the launcher reads, spelled
/// out in full. State takes a relative location from the launcher's directory `cwd`; settings read
/// only an absolute one, else HOME's, and a pane is told none when the launcher reads none.
fn pane_env(env: &dyn Fn(&str) -> Option<OsString>, cwd: &Path) -> Vec<(&'static str, OsString)> {
    let set = |name: &str| env(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    let state = set("XDG_STATE_HOME").or_else(|| set("HOME").map(|home| home.join(".local/state"))).map(|state| cwd.join(state));
    let config = orq_features::settings_path(env("XDG_CONFIG_HOME").as_deref(), env("HOME").as_deref())
        .and_then(|path| path.parent().and_then(Path::parent).map(Path::to_path_buf));
    [("XDG_STATE_HOME", state), ("XDG_CONFIG_HOME", config)]
        .into_iter()
        .filter_map(|(name, value)| Some((name, value?.into_os_string())))
        .collect()
}

/// Whether Herdr is running for this launcher: its environment names Herdr's socket.
fn herdr_running(env: &dyn Fn(&str) -> Option<String>) -> bool {
    env("HERDR_SOCKET_PATH").is_some_and(|path| !path.is_empty())
}

/// `orq run --detach --in-herdr` while Herdr is running: the run goes in the foreground of a new
/// Herdr pane, so its implementer's session is there to watch and answer, with the worktree's
/// permissions; when no pane opens nothing started, and it runs detached instead. `forwarded` are
/// the `orq run` arguments without the launch flags.
fn launch_in_herdr(repo: &Path, forwarded: &[OsString]) -> ExitCode {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => return fail(format!("cannot find the orq executable: {err}")),
    };
    let Some(root) = pipeline::state_root() else {
        return fail("no state location: set XDG_STATE_HOME or HOME".to_string());
    };
    let run_id = pipeline::new_run_id();
    // The pane starts in the repository, not where this launch was made, so it is named absolutely.
    let mut args = vec![OsString::from("run")];
    args.extend(with_repo(forwarded, repo));
    // The pane's shell is not this process's, so it is given the state and config locations.
    let env = pane_env(&|name| std::env::var_os(name), &std::env::current_dir().unwrap_or_default());
    let env: Vec<(&str, &std::ffi::OsStr)> = env.iter().map(|(name, value)| (*name, value.as_os_str())).collect();
    let command = foreground_command(&exe, &args, &run_id, &env);
    let workspace = std::env::var("HERDR_WORKSPACE_ID").ok().filter(|id| !id.is_empty());
    let detach = |_reason: &str| pipeline::launch_detached(forwarded).map(|(id, _)| id);
    let store = orq_orchestrator::RunStore::new(&root);
    match start_in_pane_or_detached(&orq_herdr::HerdrBinary, &store, workspace.as_deref(), repo, &run_id, &command, REGISTRATION_WAIT, None, detach) {
        Ok(outcome) => {
            let (id, note) = match outcome.split_once(" (") {
                Some((id, note)) => (id, Some(note.strip_suffix(')').unwrap_or(note))),
                None => (outcome.as_str(), None),
            };
            println!("run: {id}");
            println!("log: {}", root.join("logs").join(id).display());
            println!("state: launched");
            if let Some(note) = note {
                eprintln!("orq: {note}");
            }
            ExitCode::SUCCESS
        }
        Err(message) => fail(message),
    }
}

/// How long a launch waits for the detached runner to register its run before giving up on
/// recording the pane.
const REGISTRATION_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Records the opened `pane` on `run_id`, waiting at most `wait` for the run to register; when it
/// never does the error ends with `meanwhile`, what the user can still count on.
fn record_opened_pane(
    store: &orq_orchestrator::RunStore,
    run_id: &str,
    pane: orq_herdr::PaneLocation,
    wait: std::time::Duration,
    meanwhile: &str,
) -> Result<(), String> {
    let pane = orq_orchestrator::PaneRef { workspace_id: pane.workspace_id, tab_id: pane.tab_id, pane_id: pane.pane_id };
    let deadline = std::time::Instant::now() + wait;
    loop {
        match orq_orchestrator::record_pane(store, run_id, &pane) {
            Ok(()) => return Ok(()),
            Err(orq_orchestrator::StoreError::NotFound(_)) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(orq_orchestrator::StoreError::NotFound(_)) if !wait.is_zero() => {
                return Err(format!(
                    "the Herdr tab opened but {run_id} did not register within {}; {meanwhile}",
                    describe_wait(wait)
                ));
            }
            Err(err) => {
                return Err(format!("the Herdr tab opened but the pane is not recorded on the run: {err}"));
            }
        }
    }
}

/// `text` quoted for a POSIX shell.
fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The command a Herdr pane runs to start `run_id` in its foreground: `<exe> <args> --run-id
/// <run_id>` with `env` set, then a prompt that keeps the pane open until Enter so the run's last
/// words stay readable. It runs under `sh`, whatever shell the pane has, and `exec` makes that `sh`
/// replace the pane's shell, so the pane closes once Enter is pressed.
fn foreground_command(exe: &Path, args: &[OsString], run_id: &str, env: &[(&str, &std::ffi::OsStr)]) -> String {
    let mut words: Vec<String> = Vec::new();
    if !env.is_empty() {
        words.push("env".to_string());
        words.extend(env.iter().map(|(name, value)| format!("{name}={}", sh_quote(&value.to_string_lossy()))));
    }
    words.push(sh_quote(&exe.to_string_lossy()));
    words.extend(args.iter().map(|arg| sh_quote(&arg.to_string_lossy())));
    words.push(sh_quote("--run-id"));
    words.push(sh_quote(run_id));
    let script = format!("{}; printf '\\n[orq run ended; press Enter to close the pane]\\n'; read _", words.join(" "));
    format!("exec sh -c {}", sh_quote(&script))
}

/// Opens a Herdr pane (in the shared `grid` when there is one) that runs `command`, and records it
/// on `run_id` once the run registers, waiting at most `wait`. `Err` is a pane that never opened,
/// so nothing was started; `Ok(Some(reason))` is a pane that opened, and so may be running the
/// run, but is not recorded on it. The grid is held only while the pane opens, so the other
/// launches of the batch are not kept waiting on this run's registration.
#[allow(clippy::too_many_arguments)]
fn launch_in_pane(
    herdr: &dyn orq_herdr::HerdrCli,
    store: &orq_orchestrator::RunStore,
    workspace: Option<&str>,
    cwd: &Path,
    run_id: &str,
    command: &str,
    wait: std::time::Duration,
    grid: Option<&SharedGrid>,
) -> Result<Option<String>, String> {
    let label = format!("orq {run_id}");
    let pane = match grid {
        Some(grid) => {
            let mut grid = grid.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            orq_herdr::open_grid_command_pane(herdr, &mut grid, workspace, cwd, &label, command)?
        }
        None => orq_herdr::open_command_pane(herdr, workspace, cwd, &label, command)?,
    };
    Ok(record_opened_pane(store, run_id, pane, wait, "the tab shows how the run went").err())
}

/// Starts `run_id` in the foreground of a Herdr pane ([`launch_in_pane`]) and, only when no pane
/// opened and so nothing started, `detach`es it instead, given why. A pane that opened may be
/// running the run even when it is not recorded on it, so it is never followed by a second run.
#[allow(clippy::too_many_arguments)]
fn start_in_pane_or_detached(
    herdr: &dyn orq_herdr::HerdrCli,
    store: &orq_orchestrator::RunStore,
    workspace: Option<&str>,
    cwd: &Path,
    run_id: &str,
    command: &str,
    wait: std::time::Duration,
    grid: Option<&SharedGrid>,
    detach: impl FnOnce(&str) -> Result<String, String>,
) -> Result<String, String> {
    match launch_in_pane(herdr, store, workspace, cwd, run_id, command, wait, grid) {
        Ok(None) => Ok(run_id.to_string()),
        Ok(Some(reason)) => Ok(format!("{run_id} ({})", printable(&reason))),
        Err(reason) => detached_without_pane(&reason, detach),
    }
}

/// The run `detach` starts when no pane opened, its id followed by why there is no pane.
fn detached_without_pane(reason: &str, detach: impl FnOnce(&str) -> Result<String, String>) -> Result<String, String> {
    let run_id = detach(reason)?;
    Ok(format!("{run_id} (no Herdr pane: {})", printable(reason)))
}

/// A wait bound as the user reads it: `10s`, `1.5s`, `200ms`.
fn describe_wait(wait: std::time::Duration) -> String {
    if wait.as_millis() < 1000 {
        format!("{}ms", wait.as_millis())
    } else if wait.subsec_millis() == 0 {
        format!("{}s", wait.as_secs())
    } else {
        format!("{}.{}s", wait.as_secs(), format!("{:03}", wait.subsec_millis()).trim_end_matches('0'))
    }
}

/// The branch a run's review targets: the remote's default branch when known, else `main`.
fn default_target_branch(repo: &Path) -> String {
    std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .and_then(|text| text.trim().strip_prefix("origin/").map(str::to_string))
        .filter(|branch| !branch.is_empty())
        .unwrap_or_else(|| "main".to_string())
}

/// Only a fresh run branches from the remote's target: a publish delivers the checked-out branch and a
/// resume carries on the run's own.
fn run_branches_from_the_target(publish: bool, resume: bool) -> bool {
    !publish && !resume
}

/// A run branches from the local `target`, so commits its remote lacks go out with the run's review: said
/// when there are any, as last fetched.
fn target_ahead_warning(repo: &Path, remote: &str, target: &str) -> Option<String> {
    match orq_git::local_commits_not_on_remote(repo, remote, target)? {
        0 => None,
        count => {
            let commits = if count == 1 { "commit" } else { "commits" };
            Some(format!("{target} has {count} {commits} {remote}/{target} does not; the run starts from {target} with them, and its review carries them too"))
        }
    }
}

/// The configured base branch (settings file or `ORQ_BASE_BRANCH`), else the remote's default.
fn configured_target_branch(repo: &Path) -> Result<String, String> {
    let settings = orq_orchestrator::load_run_settings(repo, &|name| std::env::var(name).ok()).map_err(|err| format!("run settings: {err}"))?;
    Ok(settings.base_branch.unwrap_or_else(|| default_target_branch(repo)))
}

/// The grid tab the launches of one batch share.
type SharedGrid = std::sync::Arc<std::sync::Mutex<orq_herdr::GridTab>>;

fn path_str(path: &Path) -> Option<&str> {
    path.to_str()
}

#[cfg(test)]
mod launch_tests {
    #[test]
    fn pi_models_table_becomes_provider_slash_model_profiles() {
        let table = "provider  model  context  max-out  thinking  images\n\
                     claude-bridge  claude-fable-5  1M  64k  yes  yes\n\
                     openai  gpt-6-astra  400k  128k  yes  no\n\
                     broken\n";

        assert_eq!(
            super::parse_pi_models(table),
            vec!["claude-bridge/claude-fable-5".to_string(), "openai/gpt-6-astra".to_string()]
        );
    }

    const TABLE: &str = "provider model\nopenai gpt-6-astra\n";

    #[test]
    fn a_hanging_model_listing_is_bounded_and_yields_no_models() {
        let agent = orq_test_support::FakeAgent::builder().stdout(TABLE).hang().build();
        let started = std::time::Instant::now();

        let models = super::list_pi_models(agent.path(), std::time::Duration::from_millis(300));

        assert!(models.is_empty(), "{models:?}");
        assert!(started.elapsed() < std::time::Duration::from_secs(4), "{:?}", started.elapsed());
    }

    #[test]
    fn a_failed_model_listing_offers_no_models() {
        let agent = orq_test_support::FakeAgent::builder().stdout(TABLE).exit_code(2).build();

        let models = super::list_pi_models(agent.path(), std::time::Duration::from_secs(5));

        assert!(models.is_empty(), "{models:?}");
    }

    #[test]
    fn a_read_error_discards_the_partial_listing() {
        struct Broken(bool);
        impl std::io::Read for Broken {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.0 {
                    return Err(std::io::Error::other("pipe broke"));
                }
                self.0 = true;
                let chunk = &TABLE.as_bytes()[..buf.len().min(TABLE.len())];
                buf[..chunk.len()].copy_from_slice(chunk);
                Ok(chunk.len())
            }
        }

        assert_eq!(super::read_capped(Broken(false), 1024), None);
    }

    #[test]
    fn a_successful_model_listing_is_returned() {
        let agent = orq_test_support::FakeAgent::builder().stdout(TABLE).build();

        let models = super::list_pi_models(agent.path(), std::time::Duration::from_secs(5));

        assert_eq!(models, vec!["openai/gpt-6-astra".to_string()]);
    }

    #[test]
    fn agent_options_offer_claudes_three_aliases_and_the_models_pi_lists_for_the_harnesses_found() {
        let agent = orq_test_support::FakeAgent::builder().stdout(TABLE).build();
        let programs = [("claude", agent.path().to_path_buf()), ("pi", agent.path().to_path_buf())];
        let find = |name: &str| programs.iter().find(|(n, _)| *n == name).map(|(_, p)| p.clone());

        let options = super::agent_options(&find);

        // haiku is offered so Draft with orq's claude/haiku default is one this machine offers.
        assert_eq!(options, vec![("claude".to_string(), vec!["opus".to_string(), "sonnet".to_string(), "haiku".to_string()]), ("pi".to_string(), vec!["openai/gpt-6-astra".to_string()])]);
        assert!(super::agent_options(&|_: &str| None).is_empty());
    }

    #[test]
    fn launch_output_gives_the_run_id_or_the_first_reason_line() {
        assert_eq!(crate::launch_outcome(true, "run: run-9\nlog: /x\nstate: launched\n", ""), Ok("run-9".to_string()));
        assert!(crate::launch_outcome(true, "state: launched\n", "").unwrap_err().contains("no run id"));
        assert_eq!(
            crate::launch_outcome(false, "", "\norq: feature a already has an active run: run-1\nmore\n"),
            Err("feature a already has an active run: run-1".to_string())
        );
        assert_eq!(crate::launch_outcome(false, "", "  \n"), Err("orq run failed".to_string()));
    }

    #[test]
    fn the_target_branch_is_the_remotes_default_or_main() {
        let fixture = orq_test_support::GitFixture::new();
        assert_eq!(crate::default_target_branch(fixture.root()), "main");

        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git").arg("-C").arg(fixture.root()).args(args).status().unwrap();
            assert!(ok.success(), "{args:?}");
        };
        git(&["update-ref", "refs/remotes/origin/trunk", "HEAD"]);
        git(&["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/trunk"]);

        assert_eq!(crate::default_target_branch(fixture.root()), "trunk");
    }
    #[test]
    fn a_configured_base_branch_beats_the_remotes_default() {
        let fixture = orq_test_support::GitFixture::new();
        std::fs::create_dir_all(fixture.root().join(".orq")).unwrap();
        std::fs::write(fixture.root().join(".orq/run.toml"), "base_branch = \"develop\"\n").unwrap();
        assert_eq!(crate::configured_target_branch(fixture.root()), Ok("develop".to_string()));

        std::fs::write(fixture.root().join(".orq/run.toml"), "base_branch = \"-x\"\n").unwrap();
        assert!(crate::configured_target_branch(fixture.root()).unwrap_err().contains("base_branch"));
    }

    struct FakeHerdr {
        calls: std::cell::RefCell<Vec<Vec<String>>>,
        fail: bool,
    }

    impl orq_herdr::HerdrCli for FakeHerdr {
        fn run(&self, args: &[String]) -> Result<String, String> {
            self.calls.borrow_mut().push(args.to_vec());
            if self.fail {
                return Err("herdr is not running".to_string());
            }
            Ok(r#"{"result":{"root_pane":{"pane_id":"w1:p5","tab_id":"w1:t2","workspace_id":"w1"}}}"#.to_string())
        }
    }

    /// Herdr is running when the launcher's environment names its socket; the web server started
    /// outside Herdr has none, so its runs stay detached.
    #[test]
    fn herdr_counts_as_running_only_when_its_socket_is_named() {
        let with = |value: Option<&'static str>| move |name: &str| (name == "HERDR_SOCKET_PATH").then_some(value).flatten().map(str::to_string);
        assert!(crate::herdr_running(&with(Some("/run/herdr.sock"))));
        assert!(!crate::herdr_running(&with(Some(""))));
        assert!(!crate::herdr_running(&with(None)));
        let in_herdr: Vec<std::ffi::OsString> = ["--feature", "F", "--detach", "--in-herdr", "--context", "--in-herdr"].iter().map(Into::into).collect();
        let kept: Vec<std::ffi::OsString> = ["--feature", "F", "--context", "--in-herdr"].iter().map(Into::into).collect();
        assert_eq!(crate::without_detach_flag(&in_herdr), kept, "a value spelled like the flag is kept");
    }

    /// A pane starts elsewhere than the launch, so the run it starts names the repository absolutely.
    #[test]
    fn the_run_a_pane_starts_names_the_resolved_repository_in_place_of_the_given_one() {
        let os = |words: &[&str]| words.iter().map(Into::into).collect::<Vec<std::ffi::OsString>>();
        let root = std::path::Path::new("/abs/repo");
        assert_eq!(
            crate::with_repo(&os(&["--context", "--repo", "--repo", "./repo", "--feature", "F"]), root),
            os(&["--context", "--repo", "--repo", "/abs/repo", "--feature", "F"])
        );
        assert_eq!(crate::with_repo(&os(&["--feature", "F"]), root), os(&["--feature", "F", "--repo", "/abs/repo"]));
    }

    /// The pane's shell has Herdr's environment, not the launcher's, so it is always told where the
    /// launcher's state and config are, its HOME-based defaults included.
    #[test]
    fn a_pane_is_told_the_launchers_effective_state_and_config_locations() {
        let env = |pairs: &'static [(&'static str, &'static str)]| move |name: &str| pairs.iter().find(|(n, _)| *n == name).map(|(_, v)| std::ffi::OsString::from(v));
        let os = |text: &str| std::ffi::OsString::from(text);
        assert_eq!(
            crate::pane_env(&env(&[("HOME", "/h"), ("XDG_STATE_HOME", "/s"), ("XDG_CONFIG_HOME", "/c")]), std::path::Path::new("/launch")),
            vec![("XDG_STATE_HOME", os("/s")), ("XDG_CONFIG_HOME", os("/c"))]
        );
        assert_eq!(
            crate::pane_env(&env(&[("HOME", "/h"), ("XDG_STATE_HOME", "")]), std::path::Path::new("/launch")),
            vec![("XDG_STATE_HOME", os("/h/.local/state")), ("XDG_CONFIG_HOME", os("/h/.config"))]
        );
        assert_eq!(crate::pane_env(&env(&[]), std::path::Path::new("/launch")), vec![]);
    }

    #[test]
    fn a_pane_is_told_no_config_location_when_the_launcher_reads_none() {
        let env = |pairs: &'static [(&'static str, &'static str)]| move |name: &str| pairs.iter().find(|(n, _)| *n == name).map(|(_, v)| std::ffi::OsString::from(v));
        let found = crate::pane_env(&env(&[("XDG_CONFIG_HOME", "cf"), ("XDG_STATE_HOME", "/s")]), std::path::Path::new("/launch"));
        assert_eq!(found, vec![("XDG_STATE_HOME", std::ffi::OsString::from("/s"))]);
    }

    #[test]
    fn a_pane_is_told_relative_locations_as_the_launcher_reads_them() {
        let env = |pairs: &'static [(&'static str, &'static str)]| move |name: &str| pairs.iter().find(|(n, _)| *n == name).map(|(_, v)| std::ffi::OsString::from(v));
        let os = |text: &str| std::ffi::OsString::from(text);
        let cwd = std::path::Path::new("/launch");
        // Settings ignore a relative XDG_CONFIG_HOME and read HOME's; state takes it from the launcher's directory.
        assert_eq!(
            crate::pane_env(&env(&[("HOME", "/h"), ("XDG_STATE_HOME", "st"), ("XDG_CONFIG_HOME", "cf")]), cwd),
            vec![("XDG_STATE_HOME", os("/launch/st")), ("XDG_CONFIG_HOME", os("/h/.config"))]
        );
        // A relative HOME gives settings nothing to read, and state a place under the launcher's directory.
        assert_eq!(crate::pane_env(&env(&[("HOME", "h")]), cwd), vec![("XDG_STATE_HOME", os("/launch/h/.local/state"))]);
    }

    #[test]
    fn a_foreground_launch_runs_orq_in_a_herdr_pane_records_the_pane_and_keeps_it_open_after() {
        let args: Vec<std::ffi::OsString> = ["run", "--repo", "/my repo's", "--feature", "COM-01"].iter().map(Into::into).collect();
        let command = crate::foreground_command(
            std::path::Path::new("/bin/o rq"),
            &args,
            "run-5",
            &[("XDG_STATE_HOME", std::ffi::OsStr::new("/st ate"))],
        );
        // Whatever shell the pane runs, the script runs under sh, and sh replaces the pane's shell, so
        // the pane closes when the script ends instead of returning to a prompt.
        assert!(command.starts_with("exec sh -c '"), "{command}");
        let script = std::process::Command::new("sh").args(["-c", &format!("printf %s {}", &command["exec sh -c ".len()..])]).output().unwrap();
        let script = String::from_utf8(script.stdout).unwrap();
        assert!(
            script.starts_with("env XDG_STATE_HOME='/st ate' '/bin/o rq' 'run' '--repo' '/my repo'\\''s' '--feature' 'COM-01' '--run-id' 'run-5'"),
            "{script}"
        );
        assert!(script.contains("press Enter") && script.trim_end().ends_with("read _"), "{script}");

        let root = orq_test_support::process_temp_dir().join(format!("orq-foreground-pane-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = orq_orchestrator::RunStore::new(&root);
        let record = orq_orchestrator::RunRecord {
            delivery: Default::default(),
            run_id: "run-5".into(),
            project_id: "p".into(),
            feature_id: "COM-01".into(),
            remote: "origin".into(),
            provider: "github".into(),
            target_branch: "main".into(),
            base_sha: "abc".into(),
            branch: "fix--COM-01".into(),
            worktree: "/tmp/w".into(),
            repository: String::new(),
            profiles: Default::default(),
        };
        store.create(&record).unwrap();
        let herdr = FakeHerdr { calls: Default::default(), fail: false };

        crate::launch_in_pane(&herdr, &store, Some("w1"), std::path::Path::new("/repo"), "run-5", &command, std::time::Duration::ZERO, None)
            .unwrap();

        let pane = orq_orchestrator::run_pane(&store, "run-5").unwrap().unwrap();
        assert_eq!(pane.pane_id, "w1:p5");
        let calls = herdr.calls.borrow();
        assert!(calls[0].contains(&"orq run-5".to_string()), "{calls:?}");
        assert_eq!(calls[1].last(), Some(&command), "{calls:?}");

        let down = FakeHerdr { calls: Default::default(), fail: true };
        let err = crate::launch_in_pane(&down, &store, Some("w1"), std::path::Path::new("/repo"), "run-5", &command, std::time::Duration::ZERO, None)
            .unwrap_err();
        assert!(err.contains("herdr is not running"), "{err}");
    }

    fn foreground_launch_fix_store(tag: &str) -> orq_orchestrator::RunStore {
        let root = orq_test_support::process_temp_dir().join(format!("orq-foreground-fix-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        orq_orchestrator::RunStore::new(&root)
    }

    fn foreground_launch_fix_record(run_id: &str) -> orq_orchestrator::RunRecord {
        orq_orchestrator::RunRecord {
            delivery: Default::default(),
            run_id: run_id.into(),
            project_id: "p".into(),
            feature_id: "COM-01".into(),
            remote: "origin".into(),
            provider: "github".into(),
            target_branch: "main".into(),
            base_sha: "abc".into(),
            branch: "fix--COM-01".into(),
            worktree: "/tmp/w".into(),
            repository: String::new(),
            profiles: Default::default(),
        }
    }

    #[test]
    fn foreground_launch_fix_run_ids_made_by_one_process_within_a_second_all_differ() {
        let ids: std::collections::BTreeSet<String> = (0..50).map(|_| crate::pipeline::new_run_id()).collect();
        assert_eq!(ids.len(), 50, "{ids:?}");
    }

    #[test]
    fn foreground_launch_fix_a_slow_registration_leaves_the_shared_grid_free_for_other_launches() {
        let root = orq_test_support::process_temp_dir().join(format!("orq-foreground-fix-grid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = orq_orchestrator::RunStore::new(&root);
        let grid = std::sync::Arc::new(std::sync::Mutex::new(orq_herdr::GridTab::new("orq runs")));
        let herdr = FakeHerdr { calls: Default::default(), fail: false };
        // Another launch of the batch takes the grid while this one waits for its run to register,
        // and only then does the run register.
        let other = {
            let (grid, root) = (grid.clone(), root.clone());
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(200));
                let _held = grid.lock().unwrap();
                orq_orchestrator::RunStore::new(&root).create(&foreground_launch_fix_record("run-g")).unwrap();
            })
        };

        let outcome = crate::launch_in_pane(
            &herdr,
            &store,
            Some("w1"),
            std::path::Path::new("/repo"),
            "run-g",
            "true",
            std::time::Duration::from_secs(3),
            Some(&grid),
        );

        other.join().unwrap();
        assert_eq!(outcome, Ok(None));
        assert_eq!(orq_orchestrator::run_pane(&store, "run-g").unwrap().unwrap().pane_id, "w1:p5");
    }

    #[test]
    fn foreground_launch_fix_only_a_pane_that_never_opens_is_followed_by_a_detached_run() {
        let store = foreground_launch_fix_store("detach");
        let repo = std::path::Path::new("/repo");
        let wait = std::time::Duration::from_millis(100);
        let detached = std::cell::RefCell::new(Vec::<String>::new());
        let detach = |reason: &str| {
            detached.borrow_mut().push(reason.to_string());
            Ok("run-d".to_string())
        };

        // The run registers: its pane is recorded and nothing else starts.
        store.create(&foreground_launch_fix_record("run-r")).unwrap();
        let up = FakeHerdr { calls: Default::default(), fail: false };
        assert_eq!(crate::start_in_pane_or_detached(&up, &store, Some("w1"), repo, "run-r", "true", wait, None, detach), Ok("run-r".to_string()));
        assert!(detached.borrow().is_empty());

        // The pane opened but the run never registered: the pane may still be running it, so a
        // detached run would be a second run of the feature.
        let opened = crate::start_in_pane_or_detached(&up, &store, Some("w1"), repo, "run-late", "true", wait, None, detach).unwrap();
        assert!(opened.starts_with("run-late (") && opened.contains("did not register within 100ms"), "{opened}");
        assert!(detached.borrow().is_empty(), "{:?}", detached.borrow());

        // No pane opened, so nothing started: the run goes detached, and says why.
        let down = FakeHerdr { calls: Default::default(), fail: true };
        let fallback = crate::start_in_pane_or_detached(&down, &store, Some("w1"), repo, "run-x", "true", wait, None, detach).unwrap();
        assert_eq!(fallback, "run-d (no Herdr pane: cannot open a Herdr tab: herdr is not running)");
        assert_eq!(detached.borrow().as_slice(), ["cannot open a Herdr tab: herdr is not running"]);
    }

    #[test]
    fn the_pane_waits_for_the_runner_to_register_the_run_and_says_when_it_never_does() {
        let root = orq_test_support::process_temp_dir().join(format!("orq-attach-late-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = orq_orchestrator::RunStore::new(&root);
        let repo = std::path::Path::new("/repo");
        let herdr = FakeHerdr { calls: Default::default(), fail: false };

        let late = std::thread::spawn({
            let root = root.clone();
            move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                let record = orq_orchestrator::RunRecord {
                    delivery: Default::default(),
                    run_id: "run-3".into(),
                    project_id: "p".into(),
                    feature_id: "COM-01".into(),
                    remote: "origin".into(),
                    provider: "github".into(),
                    target_branch: "main".into(),
                    base_sha: "abc".into(),
                    branch: "fix--COM-01".into(),
                    worktree: "/tmp/w".into(),
                    repository: String::new(),
                    profiles: Default::default(),
                };
                orq_orchestrator::RunStore::new(&root).create(&record).unwrap();
            }
        });
        let outcome = crate::launch_in_pane(&herdr, &store, Some("w1"), repo, "run-3", "true", std::time::Duration::from_secs(10), None);
        late.join().unwrap();
        assert_eq!(outcome, Ok(None));
        assert!(orq_orchestrator::run_pane(&store, "run-3").unwrap().is_some());

        let reason = crate::launch_in_pane(&herdr, &store, Some("w1"), repo, "run-never", "true", std::time::Duration::from_millis(200), None)
            .unwrap()
            .expect("an unregistered run's pane is not recorded");
        assert!(reason.contains("opened") && reason.contains("did not register within 200ms"), "{reason}");
    }

    #[test]
    fn a_registration_wait_that_runs_out_tells_the_user_the_bound_and_where_the_run_shows() {
        let root = orq_test_support::process_temp_dir().join(format!("orq-attach-bound-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = orq_orchestrator::RunStore::new(&root);
        let repo = std::path::Path::new("/repo");
        let herdr = FakeHerdr { calls: Default::default(), fail: false };

        let reason = crate::launch_in_pane(&herdr, &store, Some("w1"), repo, "run-x", "true", std::time::Duration::from_millis(200), None)
            .unwrap()
            .expect("an unregistered run's pane is not recorded");

        assert!(reason.contains("within 200ms"), "the bound is named: {reason}");
        assert!(reason.contains("the tab shows how the run went"), "{reason}");
        assert!(reason.contains("run-x"), "{reason}");
        assert_eq!(crate::describe_wait(std::time::Duration::from_secs(10)), "10s");
        assert_eq!(crate::describe_wait(std::time::Duration::from_millis(1500)), "1.5s");
    }
}

#[cfg(test)]
mod target_warning_tests {
    use super::run_branches_from_the_target;

    #[test]
    fn only_a_fresh_run_branches_from_the_target() {
        assert!(run_branches_from_the_target(false, false));
        assert!(!run_branches_from_the_target(true, false), "a publish delivers the checked-out branch");
        assert!(!run_branches_from_the_target(false, true), "a resume carries on the run's own branch");
    }
}

#[cfg(test)]
mod forwarding_tests {
    use std::ffi::OsString;

    fn os(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn every_option_value_survives_forwarding_even_when_spelled_like_the_detach_flag() {
        for flag in ["--repo", "--feature", "--group", "--remote", "--target", "--implementer", "--reviewer", "--context", "--issue", "--mr-assignee", "--mr-reviewer", "--run-id"] {
            let args = os(&["run", flag, "--detach", "--detach"]);
            assert_eq!(super::without_detach_flag(&args), os(&["run", flag, "--detach"]), "{flag}");
        }
    }
}

/// `orq run pause <run>`: ask a running run to stop at its next stage boundary.
fn run_pause(args: &[OsString]) -> ExitCode {
    let [run_id] = args else { return usage_error() };
    let Some(run_id) = run_id.to_str() else { return usage_error() };
    let Some(root) = pipeline::state_root() else {
        return fail("cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set");
    };
    match orq_orchestrator::request_pause(&orq_orchestrator::RunStore::new(&root), run_id) {
        Ok(()) => {
            println!("Pause requested for run {run_id}; it stops at the next stage boundary.");
            ExitCode::SUCCESS
        }
        Err(message) => fail(message),
    }
}

/// `orq run stop <run>`: end a live run's owner process and record the run failed, so it can be resumed.
fn run_stop(args: &[OsString]) -> ExitCode {
    let [run_id] = args else { return usage_error() };
    let Some(run_id) = run_id.to_str() else { return usage_error() };
    let Some(root) = pipeline::state_root() else {
        return fail("cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set");
    };
    let store = orq_orchestrator::RunStore::new(&root);
    match orq_orchestrator::stop_run(&store, run_id, &orq_orchestrator::owner_state, &orq_orchestrator::terminate_process, &std::thread::sleep) {
        Ok(()) => {
            println!("Stopped run {}; resume it with `orq run resume {}`.", printable(run_id), printable(run_id));
            ExitCode::SUCCESS
        }
        Err(message) => fail(printable(&message)),
    }
}

/// `orq run discard <run> --yes [--repo <path>]`: remove a failed, blocked or paused run's feature locks,
/// logs and record, and its worktree and branch unless the worktree holds uncommitted work. Nothing is
/// removed without `--yes`.
fn run_discard(args: &[OsString]) -> ExitCode {
    let (mut run_id, mut yes, mut repo) = (None, false, PathBuf::from("."));
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.to_str() {
            Some("--yes") => yes = true,
            Some("--repo") => match iter.next() {
                Some(value) => repo = PathBuf::from(value),
                None => return usage_error(),
            },
            Some(id) if !id.starts_with('-') && run_id.is_none() => run_id = Some(id),
            _ => return usage_error(),
        }
    }
    let Some(run_id) = run_id else { return usage_error() };
    let Some(root) = pipeline::state_root() else {
        return fail("cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set");
    };
    if !yes {
        let warning = orq_remote::discard::discard_warning(&root, run_id, &repo);
        let warning = if warning.is_empty() { String::new() } else { format!(" ({warning})") };
        return fail(format!(
            "discarding {} deletes its logs, and its worktree and branch unless they hold uncommitted work, for good{warning}; re-run with --yes to confirm",
            printable(run_id)
        ));
    }
    match orq_remote::discard::discard_and_reopen(&root, run_id, &repo) {
        Ok(orq_remote::discard::Discarded { note, .. }) => {
            println!("Discarded run {}.{note}", printable(run_id));
            ExitCode::SUCCESS
        }
        Err(message) => fail(printable(&message)),
    }
}

/// The variable that carries what is asked to the detached sender, out of sight of `ps`.
const NEEDS_INPUT_TEXT: &str = "ORQ_NEEDS_INPUT_TEXT";

/// `orq run needs-input <run> --repo <path>`, the hook of an attended session. It always exits 0 with
/// nothing on stdout: Claude reads an exit code of 2 as refusing the tool and stdout as a decision.
fn run_needs_input(args: &[OsString]) -> ExitCode {
    if let Err(why) = record_and_send_need(args) {
        eprintln!("orq: {}", printable(&why));
    }
    ExitCode::SUCCESS
}

/// Claude waits for its hook before it shows the question, so the need is recorded here and the
/// notifier, which may be slow, is left to a detached process.
fn record_and_send_need(args: &[OsString]) -> Result<(), String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    const MAX_INPUT_BYTES: u64 = 1024 * 1024;

    const USAGE: &str = "usage: orq run needs-input <run> --repo <path> [--marker <path>]";
    let (run_id, flag, repo, marker) = match args {
        [run_id, flag, repo] => (run_id, flag, repo, None),
        [run_id, flag, repo, marker_flag, marker] if marker_flag == "--marker" => (run_id, flag, repo, Some(Path::new(marker))),
        _ => return Err(USAGE.to_string()),
    };
    let (Some(run_id), Some("--repo")) = (run_id.to_str(), flag.to_str()) else { return Err(USAGE.to_string()) };
    let mut input = String::new();
    std::io::stdin().take(MAX_INPUT_BYTES).read_to_string(&mut input).map_err(|err| format!("cannot read the hook's input: {err}"))?;
    let root = pipeline::state_root().ok_or("cannot locate the Orq state directory")?;
    let store = orq_orchestrator::RunStore::new(&root);
    // The session's transcript is where its usage is summed when it ends; a hook that cannot note it is let go.
    let _ = orq_orchestrator::remember_transcript(&store, run_id, &input);
    if orq_orchestrator::question_was_answered(&input) {
        return orq_orchestrator::record_input_given(&store, run_id).map_err(|err| format!("cannot record the answer on {run_id}: {err}"));
    }
    if orq_orchestrator::prompt_was_submitted(&input) {
        return orq_orchestrator::record_prompt_submitted(&store, run_id).map_err(|err| format!("cannot record the answer on {run_id}: {err}"));
    }
    // Only a session with a marker can say it is finished, so only its stopping can be waiting.
    let need = orq_orchestrator::parse_needs_input(&input).or_else(|| orq_orchestrator::parse_waiting(&input, marker?));
    let Some(need) = need else { return Ok(()) };
    let recorded = orq_orchestrator::record_needs_input(&store, run_id, &need).map_err(|err| format!("cannot record that {run_id} needs input: {err}"))?;
    let Some(features) = recorded else { return Ok(()) };
    let exe = std::env::current_exe().map_err(|err| format!("cannot find orq's own path: {err}"))?;
    let mut sender = Command::new(exe);
    sender
        .args(["run", "needs-input-send", "--repo"])
        .arg(repo)
        .args(["--feature", &features, "--ending", need.ending()])
        .env(NEEDS_INPUT_TEXT, need.text())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // In a process group of its own, so closing the session's terminal does not take it down.
    std::os::unix::process::CommandExt::process_group(&mut sender, 0);
    sender.spawn().map_err(|err| format!("cannot start the notification: {err}"))?;
    Ok(())
}

/// The detached half of `run needs-input`: tells the person what the session is asking.
fn run_needs_input_send(args: &[OsString]) -> ExitCode {
    let [flag_repo, repo, flag_feature, feature, flag_ending, ending] = args else { return usage_error() };
    let (Some("--repo"), Some("--feature"), Some(feature), Some("--ending"), Some(ending)) =
        (flag_repo.to_str(), flag_feature.to_str(), feature.to_str(), flag_ending.to_str(), ending.to_str())
    else {
        return usage_error();
    };
    let repo = Path::new(repo);
    let settings = match orq_orchestrator::load_run_settings(repo, &|name| std::env::var(name).ok()) {
        Ok(settings) => settings,
        Err(err) => return fail(format!("run settings: {err}")),
    };
    let text = std::env::var(NEEDS_INPUT_TEXT).unwrap_or_default();
    pipeline::announce(&settings, repo, feature, ending, Some(&text), None);
    ExitCode::SUCCESS
}

/// The detached half of a Claude push: the run or the notification that wanted it has moved on.
fn run_push_send(args: &[OsString]) -> ExitCode {
    let [flag_repo, repo] = args else { return usage_error() };
    if flag_repo.to_str() != Some("--repo") {
        return usage_error();
    }
    let text = std::env::var(pipeline::PUSH_TEXT).unwrap_or_default();
    match pipeline::send_push(Path::new(repo), &text) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => fail(format!("cannot send the Claude push notification: {why}")),
    }
}

/// `orq run switch <run> --role implementer|reviewer --profile <name> [--repo <path>]`: record that a
/// paused run continues its role on another model profile. Nothing is recorded for a run that is not
/// paused, an unknown role or a profile the model configuration does not define.
fn run_switch(args: &[OsString]) -> ExitCode {
    let (mut run_id, mut role, mut profile, mut repo) = (None, None, None, PathBuf::from("."));
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.to_str() {
            Some("--role") => role = iter.next().and_then(|v| v.to_str()),
            Some("--profile") => profile = iter.next().and_then(|v| v.to_str()),
            Some("--repo") => match iter.next() {
                Some(value) => repo = PathBuf::from(value),
                None => return usage_error(),
            },
            Some(id) if !id.starts_with('-') && run_id.is_none() => run_id = Some(id),
            _ => return usage_error(),
        }
    }
    let (Some(run_id), Some(role), Some(profile)) = (run_id, role, profile) else { return usage_error() };
    if !matches!(role, "implementer" | "reviewer") {
        return fail(format!("unknown role {}: use implementer or reviewer", printable(role)));
    }
    let (profiles, _) = match load_model_config(&repo) {
        Ok(config) => config,
        Err(message) => return fail(message),
    };
    if profiles.get(profile).is_none() {
        return fail(format!("the profile {} is not defined in the model profiles", printable(profile)));
    }
    let Some(root) = pipeline::state_root() else {
        return fail("cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set");
    };
    match orq_orchestrator::request_model_switch(&orq_orchestrator::RunStore::new(&root), run_id, role, profile) {
        Ok(()) => {
            println!("Switch requested for run {}: {role} continues on {} when the run resumes.", printable(run_id), printable(profile));
            ExitCode::SUCCESS
        }
        Err(message) => fail(message),
    }
}

/// This project's runs, after recording as failed every run that still reads as running but whose
/// process is gone, with a failed or review-waiting run whose work is on its target branch in
/// `repo` listed as merged. A run that cannot be recorded is reported on stderr and listed as it reads.
fn list_runs_reconciled(store: &orq_orchestrator::RunStore, project_id: &str, repo: &Path) -> Result<orq_orchestrator::RunList, String> {
    let mut list = orq_orchestrator::list_runs_report(store, project_id).map_err(|err| err.to_string())?;
    let mut reconciled = false;
    for run in &list.runs {
        if matches!(run.phase, orq_orchestrator::RunPhase::Running | orq_orchestrator::RunPhase::PauseRequested) {
            match orq_orchestrator::reconcile_interrupted(store, &run.run_id, &orq_orchestrator::process_is_alive) {
                Ok(changed) => reconciled |= changed,
                Err(err) => eprintln!(
                    "orq: {} has no running process, but it could not be recorded as failed: {err:?}",
                    printable(&run.run_id)
                ),
            }
        }
    }
    if reconciled {
        match orq_orchestrator::list_runs_report(store, project_id) {
            Ok(fresh) => list = fresh,
            Err(err) => eprintln!("orq: the listing could not be refreshed after recording failed runs: {err}"),
        }
    }
    orq_orchestrator::mark_merged_runs(store, &mut list, repo);
    Ok(list)
}

/// `orq run resume <run-id> [--yes] [--repo <path>]`: continue a paused run from its checkpoint as a
/// new run on the same branch and worktree. Nothing changes without confirmation, for a run that is
/// not paused, or when the checkpoint no longer matches the checkout. A run blocked on a rebase
/// conflict resumes from the gate once a person finished the rebase; with `--fix-conflicts`, while
/// the rebase is still stopped, a session of its implementer resolves it first. With
/// `--design-issues <file.json>`, a frontend run that ended needing review or failed in its design review
/// step is given a person's issues and one extra correction round for them.
/// `orq run merge <run-id> --set-aside`: resumes a merge-local run blocked by uncommitted changes in
/// the checkout, setting aside the changes that overlap the run's files while it is merged.
fn run_merge(args: &[OsString]) -> ExitCode {
    let mut run_id = None;
    let mut set_aside = false;
    let mut no_ci_check = false;
    let mut detach = false;
    let mut in_herdr = false;
    let mut repo = PathBuf::from(".");
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.to_str() {
            Some("--set-aside") => set_aside = true,
            Some("--no-ci-check") => no_ci_check = true,
            Some("--detach") => detach = true,
            Some("--in-herdr") => in_herdr = true,
            Some("--repo") => match iter.next() {
                Some(value) => repo = PathBuf::from(value),
                None => return usage_error(),
            },
            Some(id) if !id.starts_with('-') && run_id.is_none() => run_id = Some(id.to_string()),
            _ => return usage_error(),
        }
    }
    let (Some(run_id), true) = (run_id, set_aside) else { return usage_error() };
    let Some(root) = pipeline::state_root() else {
        return fail("cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set");
    };
    let store = orq_orchestrator::RunStore::new(&root);
    match store.events(&run_id) {
        Ok(events) if orq_orchestrator::waiting_on_dirty_checkout(&events) => {}
        Ok(_) => return fail(format!("cannot merge {}: this run is not waiting on a dirty checkout", printable(&run_id))),
        Err(_) => return fail(format!("cannot merge {}: no such run", printable(&run_id))),
    }
    let mut resume: Vec<OsString> = vec![run_id.into(), "--yes".into(), "--repo".into(), repo.into_os_string()];
    // The merge carries on as the resume it is, detached or in a Herdr pane when asked, as the web does.
    for (wanted, flag) in [(no_ci_check, "--no-ci-check"), (detach, "--detach"), (in_herdr, "--in-herdr")] {
        if wanted {
            resume.push(flag.into());
        }
    }
    run_resume(&resume, true)
}

/// The longest `--design-issues` file read, in bytes.
const DESIGN_ISSUES_MAX: u64 = 256 * 1024;

/// `--design-issues <file>` of `orq run resume`, checked against run `run_id` without recording
/// anything: the file's text and the run's viewports, or the readable reason it is refused.
fn person_design_issues(
    root: &Path,
    repo: &Path,
    store: &orq_orchestrator::RunStore,
    run_id: &str,
    file: &Path,
) -> Result<(String, Vec<String>), String> {
    use std::io::Read;
    let name = file.display();
    let mut text = String::new();
    std::fs::File::open(file)
        .and_then(|f| f.take(DESIGN_ISSUES_MAX + 1).read_to_string(&mut text))
        .map_err(|e| format!("cannot read the design issues file {name}: {e}"))?;
    if text.len() as u64 > DESIGN_ISSUES_MAX {
        return Err(format!("the design issues file {name} is over {DESIGN_ISSUES_MAX} bytes"));
    }
    let settings = orq_orchestrator::load_run_settings(repo, &|name| std::env::var(name).ok())
        .ok()
        .and_then(|settings| settings.design);
    let viewports = orq_orchestrator::design_run_viewports(&root.join("logs").join(run_id), settings.as_ref());
    orq_orchestrator::check_design_person_issues(store, run_id, &text, &viewports)
        .map_err(|reason| format!("the design issues file {name} is refused: {reason}"))?;
    Ok((text, viewports))
}

fn run_resume(args: &[OsString], set_aside: bool) -> ExitCode {
    let mut run_id = None;
    let mut yes = false;
    let mut no_ci_check = false;
    let mut detach = false;
    let mut in_herdr = false;
    let mut fix_conflicts = false;
    let mut review_again = false;
    let mut answer: Option<OsString> = None;
    let mut design_issues: Option<PathBuf> = None;
    let mut repo = PathBuf::from(".");
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.to_str() {
            Some("--yes") => yes = true,
            Some("--design-issues") => match iter.next() {
                Some(value) => design_issues = Some(PathBuf::from(value)),
                None => return usage_error(),
            },
            Some("--fix-conflicts") => fix_conflicts = true,
            Some("--review-again") => review_again = true,
            Some("--answer") => match iter.next() {
                Some(value) => answer = Some(value.clone()),
                None => return usage_error(),
            },
            Some("--detach") => detach = true,
            Some("--in-herdr") => in_herdr = true,
            Some("--no-ci-check") => no_ci_check = true,
            Some("--repo") => match iter.next() {
                Some(value) => repo = PathBuf::from(value),
                None => return usage_error(),
            },
            Some(id) if !id.starts_with('-') && run_id.is_none() => run_id = Some(id.to_string()),
            _ => return usage_error(),
        }
    }
    let Some(run_id) = run_id else { return usage_error() };
    // A bad answer is refused before the run is read, reconciled or resumed.
    if let Some(answer) = &answer {
        let Some(text) = answer.to_str() else { return usage_error() };
        if let Err(reason) = orq_core::store::run_queue::checked_answer(text) {
            return fail(format!("cannot resume {}: {reason}", printable(&run_id)));
        }
    }
    let Some(root) = pipeline::state_root() else {
        return fail("cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set");
    };
    let store = orq_orchestrator::RunStore::new(&root);
    // A run killed mid-flight never recorded an ending: when its process is gone it is a failed run.
    if let Err(err) = orq_orchestrator::reconcile_interrupted(&store, &run_id, &orq_orchestrator::process_is_alive) {
        // Only a run that does not exist is a reason not to resume; an unreadable store is the operator's problem.
        return fail(match err {
            orq_orchestrator::StoreError::NotFound(_) | orq_orchestrator::StoreError::InvalidRunId(_) => format!("cannot resume {}: no such run", printable(&run_id)),
            other => format!("cannot read run {}: {other:?}", printable(&run_id)),
        });
    }
    // The person's issues are checked before anything starts, and recorded only once every other check passed.
    let design_issues = match &design_issues {
        None => None,
        Some(file) => match person_design_issues(&root, &repo, &store, &run_id, file) {
            Ok(issues) => Some(issues),
            Err(reason) => return fail(format!("cannot resume {}: {}", printable(&run_id), printable(&reason))),
        },
    };
    let stopped = store
        .events(&run_id)
        .map(|events| {
            matches!(
                orq_orchestrator::summarize_run(&events).phase,
                orq_orchestrator::RunPhase::Failed
                    | orq_orchestrator::RunPhase::Blocked
                    | orq_orchestrator::RunPhase::NeedsReview
                    | orq_orchestrator::RunPhase::DesignFilesNeeded
            )
        })
        .unwrap_or(false);
    let next = if stopped {
        // A failed, blocked, review-waiting or design-files-waiting run has no checkpoint; the pipeline picks it up through the group resume below.
        "where it stopped".to_string()
    } else {
        match orq_orchestrator::validate_checkpoint(&store, &repo, &run_id) {
            Ok(checkpoint) => checkpoint.next_stage.unwrap_or_else(|| "the end".to_string()),
            Err(reason) => return fail(format!("cannot resume {}: {}", printable(&run_id), printable(&reason))),
        }
    };
    let next = next.as_str();
    if !yes {
        use std::io::{BufRead, IsTerminal, Write};
        if !std::io::stdin().is_terminal() {
            return fail("resuming needs confirmation: pass --yes");
        }
        eprint!("Resume {} from {}? [y/N] ", printable(&run_id), printable(next));
        let _ = std::io::stderr().flush();
        let mut answer = String::new();
        if std::io::stdin().lock().read_line(&mut answer).is_err() || !matches!(answer.trim(), "y" | "Y" | "yes") {
            eprintln!("orq: not resumed");
            return ExitCode::FAILURE;
        }
    }
    let (record, members) = match (store.load(&run_id), orq_orchestrator::run_members(&store, &run_id)) {
        (Ok(record), Ok(members)) => (record, members),
        (Err(err), _) => return fail(format!("cannot read the run: {err:?}")),
        (_, Err(reason)) => return fail(reason),
    };
    let checked = if review_again {
        orq_orchestrator::check_group_resume_reviewing_again(&store, &repo, &run_id)
    } else if design_issues.is_some() {
        orq_orchestrator::check_group_resume_with_design_issues(&store, &repo, &run_id)
    } else {
        orq_orchestrator::check_group_resume_fixing(&store, &repo, &run_id, fix_conflicts)
    };
    if let Err(reason) = checked {
        return fail(format!("cannot resume {}: {}", printable(&run_id), printable(&reason)));
    }
    // A run waiting for a review decision kept its features; reviewing again starts them anew.
    let waiting = store.events(&run_id).is_ok_and(|events| orq_orchestrator::summarize_run(&events).phase == orq_orchestrator::RunPhase::NeedsReview);
    if waiting {
        let reopened = orq_git::resolve_project(&repo)
            .map_err(|err| format!("cannot resolve project: {err:?}"))
            .and_then(|project| orq_features::reopen_features(&orq_features::ledger_path(&project), &members));
        if let Err(reason) = reopened {
            return fail(format!("cannot resume {}: {}", printable(&run_id), printable(&reason)));
        }
    }
    let repo_root = repo.clone();
    let mut forwarded: Vec<OsString> = vec!["--repo".into(), repo.into_os_string(), "--remote".into(), record.remote.into(), "--target".into(), record.target_branch.into(), "--resume".into()];
    if members.len() > 1 {
        forwarded.extend(["--group".into(), members.join(",").into()]);
    } else {
        forwarded.extend(["--feature".into(), members[0].clone().into()]);
    }
    // A role with a switch request continues on the profile last requested for it; the others keep the
    // paused run's stored profile exactly (the resumed run restores it, whatever the configuration says now).
    let events = match store.events(&run_id) {
        Ok(events) => events,
        Err(err) => return fail(format!("cannot read the events of {}: {err}", printable(&run_id))),
    };
    let (known, _) = match load_model_config(&repo_root) {
        Ok(config) => config,
        Err(message) => return fail(message),
    };
    for role in ["implementer", "reviewer"] {
        let requested = events
            .iter()
            .rev()
            .find(|e| e.kind == "run.model_switch_requested" && e.payload["role"] == role)
            .and_then(|e| e.payload["profile"].as_str().map(str::to_string));
        if let Some(name) = requested {
            if known.get(&name).is_none() {
                return fail(format!("cannot resume {}: the requested profile {} is no longer configured", printable(&run_id), printable(&name)));
            }
            forwarded.extend([format!("--{role}").into(), name.into(), format!("--switch-{role}").into()]);
        }
    }
    if no_ci_check {
        forwarded.push("--no-ci-check".into());
    }
    if detach {
        forwarded.push("--detach".into());
    }
    if in_herdr {
        forwarded.push("--in-herdr".into());
    }
    if set_aside {
        forwarded.push("--set-aside".into());
    }
    if fix_conflicts {
        forwarded.push("--fix-conflicts".into());
    }
    if review_again {
        forwarded.push("--review-again".into());
    }
    if let Some(answer) = answer {
        forwarded.extend(["--answer".into(), answer]);
    }
    // Recorded on the stopped run once every check passed: the resumed run carries it with the rest of the
    // design review step. Should the run still not start, issues given again replace these.
    if let Some((text, viewports)) = &design_issues {
        if let Err(reason) = orq_orchestrator::record_design_person_issues(&store, &run_id, text, viewports) {
            return fail(format!("cannot resume {}: {}", printable(&run_id), printable(&reason)));
        }
    }
    run_as(&forwarded, Some(&run_id))
}
