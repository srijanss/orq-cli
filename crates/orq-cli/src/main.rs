use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod desktop;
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
use orq_tui::{PopupModel, PopupView};

const USAGE: &str = "usage: orq --version | orq project inspect [--cwd <path>] | orq features --repo <path> | orq features archive --repo <path> [--keep <N>] [--dry-run] | orq feature set-status --repo <path> --id <name> --status pending [--reopen] | orq feature add --repo <path> --name <name> [--description <text>] [--depends-on <name>]... [--parallelizable yes|no] [--test-file <path>] [--target-file <path>]... | orq feature edit --repo <path> --name <name> [same field flags as add] | orq feature kind --repo <path> --id <name> frontend|standard | orq models --repo <path> | orq runs --repo <path> [--json] | orq review build <run-id> --repo <path> --feature <id> --base <rev> [--head <rev>] [--review-input <file>] | orq review show <run-id> [--json] | orq review backfill | orq storage status|list|prune [--dry-run]|maintain | orq snapshots list [--project <path>] | orq snapshots diff <snapshot> [--repo <path>] | orq snapshots restore <snapshot> [--repo <path>] [--yes] | orq queue list [--json]|add <feature>...|remove <feature>|pause|resume --repo <path> | orq worktree list|remove --repo <path> [<branch>] [--yes] [--force] | orq push --repo <path> [--branch <target>] [--yes] |orq run merge <run-id> --set-aside [--no-ci-check] [--detach [--in-herdr]] [--repo <path>] | orq run --repo <path> (--feature <id> | --group <id,id,...>) --remote <name> --target <branch> [--delivery review|merge-local] [--detach [--in-herdr] | --check] | orq serve [--repo <path>] [--listen <addr:port>] [--passkey-host <name> [--no-loopback-token]] [--upgrade-now] | orq serve restart (--when-idle | --now [--force]) | orq serve install [--repo <path>] [--listen <addr:port>] [--passkey-host <name> [--no-loopback-token]] | orq serve status | orq serve uninstall | orq remote passkey list | orq remote passkey remove <label> | orq ui [--snapshot] | orq doctor herdr [--cwd <path>] | orq design review --repo <path> --feature <name> | orq design benchmark --repo <path> --cases <dir> [--agent <harness>/<model>[:effort]] [--repeat <1-5>]";

/// Width and height of the frame printed by `orq ui --snapshot`.
const SNAPSHOT_SIZE: (u16, u16) = (100, 3);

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
        (Some("ui"), _) => ui(&args[1..]),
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

fn ui(args: &[OsString]) -> ExitCode {
    let snapshot = match args {
        [] => false,
        [flag] if flag == "--snapshot" => true,
        _ => return usage_error(),
    };

    let cwd = match launch_cwd(None) {
        Ok(cwd) => cwd,
        Err(code) => return code,
    };
    let view = match view_for(&cwd) {
        Ok(view) => view,
        Err(code) => return code,
    };
    if !snapshot {
        let model = match view {
            PopupView::Project(model) => model,
            PopupView::NotARepository { path } => PopupModel {
                project_name: "not a Git repository".to_string(),
                repo_path: path,
            },
        };
        let result = match orq_git::resolve_project(&cwd) {
            Ok(project) => {
                let mut backend = LedgerBackend::new(orq_features::ledger_path(&project));
                backend.repo_root = Some(project.root.clone());
                orq_tui::run_browser_on_terminal(&model, &mut backend)
            }
            Err(_) => orq_tui::run_on_terminal(&model).map(|_| ()),
        };
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => fail(err),
        };
    }
    let (width, height) = SNAPSHOT_SIZE;
    println!("{}", orq_tui::render_snapshot(&view, width, height));
    ExitCode::SUCCESS
}

/// The popup's data source: the project's own ledger, loaded when the popup
/// opens (and on reload) and promoted against exactly those loaded bytes, so a
/// file changed behind the popup's back is a conflict rather than overwritten.
struct LedgerBackend {
    path: PathBuf,
    /// The working tree specs are read from; the ledger may live in another
    /// checkout, so this is not always the ledger's directory.
    repo_root: Option<PathBuf>,
    loaded: Option<orq_features::LoadedLedger>,
    /// The last load failed only because the file does not exist yet.
    absent: bool,
    /// The user-level settings file, when `XDG_CONFIG_HOME` or `HOME` give one.
    settings_path: Option<PathBuf>,
    /// The settings as last loaded for the tab: saves are checked against
    /// this snapshot, so an outside edit is a conflict, not an overwrite.
    settings_snapshot: Option<orq_features::Settings>,
    /// The cleanup plan last shown for confirmation; confirming runs exactly this.
    previewed_cleanup: Option<orq_core::retention::PrunePlan>,
    /// The last generated proposal, kept so accepting names what was reviewed.
    staged: std::sync::Arc<std::sync::Mutex<Vec<orq_features::ReviewedCandidate>>>,
    /// Replaces the PATH lookup of the harness program (tests).
    program_override: Option<PathBuf>,
    /// Replaces the XDG state lookup of the generation report directory (tests).
    log_dir_override: Option<PathBuf>,
    /// Replaces the XDG state lookup of the run store root (tests).
    state_root_override: Option<PathBuf>,
    /// Runs the last `load_runs` left out because their files could not be read.
    unreadable_runs: usize,
    /// Harness name and program pairs replacing the PATH lookup of the
    /// picker's discovery (tests).
    harness_programs: Option<Vec<(String, PathBuf)>>,
    /// What discovery found, kept for the rest of the session.
    harness_cache: Option<Vec<orq_tui::HarnessOption>>,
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

/// What a generation attempt knew, for the failure report.
#[derive(Default)]
struct ReportContext {
    harness: String,
    model: String,
    spec: String,
    focus: String,
    program: String,
    cwd: String,
    diagnostics: orq_features::RunDiagnostics,
}

fn generate_reviewed(
    ledger_path: &Path,
    repo_root: Option<PathBuf>,
    settings_file: Result<PathBuf, String>,
    program_override: Option<PathBuf>,
    log_dir: Option<PathBuf>,
    cancel: &std::sync::atomic::AtomicBool,
    choice: Option<(&str, &str)>,
) -> Result<Vec<orq_features::ReviewedCandidate>, String> {
    let mut context = ReportContext::default();
    let outcome = generate_inner(ledger_path, repo_root, settings_file, program_override, cancel, choice, &mut context);
    let message = match outcome {
        Ok(candidates) if !candidates.is_empty() => return Ok(candidates),
        Ok(_) => "the agent returned 0 features".to_string(),
        Err(message) => message,
    };
    // A cancel is the user's own doing; there is nothing to debug.
    if cancel.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(message);
    }
    let Some(dir) = log_dir else {
        return Err(format!("{message} (no report location: set XDG_STATE_HOME or HOME)"));
    };
    let report = orq_features::GenerationReport {
        harness: context.harness,
        model: context.model,
        spec: context.spec,
        focus: context.focus,
        program: context.program,
        argv: context.diagnostics.argv,
        cwd: context.cwd,
        exit: context.diagnostics.exit,
        duration: context.diagnostics.duration,
        stderr_tail: context.diagnostics.stderr_tail,
        stdout_head: context.diagnostics.stdout_head,
        error: message.clone(),
    };
    match orq_features::write_generation_report(&dir, &report) {
        Ok(path) => Err(format!("{message} (details: {})", path.display())),
        Err(err) => Err(format!("{message} (could not write a report: {err})")),
    }
}

fn generate_inner(
    ledger_path: &Path,
    repo_root: Option<PathBuf>,
    settings_file: Result<PathBuf, String>,
    program_override: Option<PathBuf>,
    cancel: &std::sync::atomic::AtomicBool,
    choice: Option<(&str, &str)>,
    context: &mut ReportContext,
) -> Result<Vec<orq_features::ReviewedCandidate>, String> {
    let repo_root = match repo_root.or_else(|| ledger_path.parent().map(Path::to_path_buf)) {
        Some(root) => root,
        None => return Err("the feature file has no directory".to_string()),
    };
    context.cwd = repo_root.display().to_string();
    if let Some((spec, focus)) = choice {
        context.spec = spec.to_string();
        context.focus = focus.to_string();
    }
    let (spec, focus) = match choice {
        Some((spec, focus)) => (
            orq_features::resolve_spec_file(&repo_root, spec).map_err(|e| e.to_string())?,
            Some(focus).filter(|f| !f.trim().is_empty()),
        ),
        None => (
            orq_features::spec_file_candidates(&repo_root)
                .into_iter()
                .next()
                .ok_or("no Markdown spec file was found at the repository root")?,
            None,
        ),
    };
    context.spec = spec.display().to_string();
    let settings = orq_features::Settings::load(&settings_file?).map_err(|e| e.to_string())?;
    let model = settings
        .generation_agent()
        .map_err(|e| e.to_string())?
        .ok_or(orq_features::GenerationError::NotConfigured.to_string())?;
    context.harness = model.harness.clone();
    context.model = model.model.clone();
    let program = match &program_override {
        Some(program) => program.clone(),
        None => find_program(&model.harness).ok_or_else(|| {
            orq_features::GenerationError::AgentNotFound { harness: model.harness.clone() }.to_string()
        })?,
    };
    context.program = program.display().to_string();
    let artifact_dir = orq_features::generation_artifact_dir(
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
    .ok_or("no cache location: set XDG_CACHE_HOME or HOME")?;
    let request = orq_features::GenerationRequest {
        program: &program,
        model: &model,
        repo_root: &repo_root,
        spec: &spec,
        artifact_dir: &artifact_dir,
        timeout: std::time::Duration::from_secs(600),
        focus,
    };
    let (result, diagnostics) = orq_features::run_generation_diagnosed(&request, cancel);
    context.diagnostics = diagnostics;
    let artifact = result.map_err(|e| e.to_string())?;
    let text = std::fs::read_to_string(&artifact)
        .map_err(|e| format!("could not read the agent output {}: {e}", artifact.display()))?;
    let candidates = orq_features::extract_candidates(&text)
        .map_err(|e| format!("{e} (agent output kept at {})", artifact.display()))?;
    let existing = match orq_features::LoadedLedger::load_or_new(ledger_path) {
        Ok(loaded) => loaded.entries().to_vec(),
        Err(err) => return Err(ledger_error_text(&err)),
    };
    Ok(orq_features::review_candidates(&existing, candidates))
}

        fn candidate_views(reviewed: &[orq_features::ReviewedCandidate]) -> Vec<orq_tui::CandidateView> {
    use orq_features::{CandidateProblem, Verdict};
    use orq_tui::{CandidateKind, CandidateView};
    reviewed
            .iter()
            .map(|r| {
                let draft = &r.candidate.draft;
                let kind = match &r.verdict {
                    Verdict::New => CandidateKind::New,
                    Verdict::DuplicateOfExisting => CandidateKind::Duplicate("already in the feature file".into()),
                    Verdict::DuplicateInBatch => CandidateKind::Duplicate("repeated in this output".into()),
                    Verdict::Invalid(problems) => CandidateKind::Invalid(
                        problems
                            .iter()
                            .map(|p| match p {
                                CandidateProblem::UnknownDependency(dep) => format!("depends on unknown \"{dep}\""),
                                CandidateProblem::Cycle => "dependency cycle".to_string(),
                            })
                            .collect::<Vec<_>>()
                            .join("; "),
                    ),
                };
                CandidateView {
                    name: draft.feature_name.clone(),
                    description: draft.description.clone(),
                    depends_on: draft.depends_on.clone().unwrap_or_default(),
                    kind,
                    suggests_parallel: r.suggests_parallel,
                    ignored_fields: r.candidate.ignored_fields.clone(),
                }
            })
            .collect()
}

/// Generation running on its own thread; staging the result on completion
/// keeps `accept_candidates` working exactly as for a synchronous run.
struct WorkerJob {
    receiver: std::sync::mpsc::Receiver<Result<Vec<orq_features::ReviewedCandidate>, String>>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    staged: std::sync::Arc<std::sync::Mutex<Vec<orq_features::ReviewedCandidate>>>,
    /// Joined on drop so the agent's process group is gone before Orq exits.
    handle: Option<std::thread::JoinHandle<()>>,
    /// A terminal result was already delivered; later polls yield nothing.
    done: bool,
}

impl orq_tui::GenerationJob for WorkerJob {
    fn poll(&mut self) -> Option<Result<Vec<orq_tui::CandidateView>, String>> {
        use std::sync::mpsc::TryRecvError;
        if self.done {
            return None;
        }
        let result = match self.receiver.try_recv() {
            Ok(Ok(reviewed)) => {
                let views = candidate_views(&reviewed);
                *self.staged.lock().unwrap() = reviewed;
                Ok(views)
            }
            Ok(Err(reason)) => Err(reason),
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("the generation worker stopped unexpectedly".into()),
        };
        self.done = true;
        Some(result)
    }

    fn cancel(&mut self) {
        self.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Drop for WorkerJob {
    fn drop(&mut self) {
        // Cancelling makes the worker stop the agent promptly, so the join is short.
        self.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Orq's storage roots, resolved the same way `orq review` does; nothing is created.
/// The Reviews tab rows. A review has a link when a run of this project with the
/// same id recorded a review URL; reviews of other projects never do. When the
/// runs could not be listed (`None`) every review is still shown, without a link.
fn reviews_with_links(rows: Vec<orq_core::review_inbox::InboxRow>, runs: Option<&[orq_orchestrator::RunListing]>) -> Vec<orq_tui::ReviewRow> {
    let runs = runs.unwrap_or_default();
    rows.into_iter()
        .map(|r| {
            let has_link = r.current && runs.iter().any(|run| run.run_id == r.run_id && run.review_url.is_some());
            orq_tui::ReviewRow { run_id: r.run_id, feature: r.feature, project: r.project, status: r.status, risk: r.risk, current: r.current, stale: r.stale, has_link }
        })
        .collect()
}

fn review_roots() -> Result<orq_core::storage::StorageRoots, String> {
    orq_core::storage::StorageRoots::resolve(&|name| std::env::var(name).ok())
        .map_err(|err| format!("cannot locate the Orq data directory: {err}"))
}

impl LedgerBackend {
    /// Runs `act` on the review link of one of this project's runs.
    fn review_link(&self, run_id: &str, act: &dyn Fn(&str) -> Result<String, String>) -> Result<String, String> {
        let repo = self.repo_root.as_deref().ok_or("the project is not known")?;
        let project = orq_git::resolve_project(repo).map_err(|err| format!("cannot resolve project: {err:?}"))?;
        let root = self
            .state_root_override
            .clone()
            .or_else(pipeline::state_root)
            .ok_or("cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set")?;
        with_review_link(&orq_orchestrator::RunStore::new(&root), &pipeline::project_id(&project), run_id, act)
    }

    fn new(path: PathBuf) -> Self {
        let settings_path = orq_features::settings_path(
            std::env::var_os("XDG_CONFIG_HOME").as_deref(),
            std::env::var_os("HOME").as_deref(),
        );
        Self {
            path,
            repo_root: None,
            loaded: None,
            absent: false,
            settings_path,
            settings_snapshot: None,
            previewed_cleanup: None,
            staged: Default::default(),
            program_override: None,
            log_dir_override: None,
            state_root_override: None,
            unreadable_runs: 0,
            harness_programs: None,
            harness_cache: None,
        }
    }

    fn spec_root(&self) -> Option<PathBuf> {
        self.repo_root.clone().or_else(|| self.path.parent().map(Path::to_path_buf))
    }

    /// Where failure reports go: the XDG state directory unless overridden.
    fn log_dir(&self) -> Option<PathBuf> {
        self.log_dir_override.clone().or_else(|| {
            orq_features::generation_log_dir(
                std::env::var_os("XDG_STATE_HOME").map(PathBuf::from),
                std::env::var_os("HOME").map(PathBuf::from),
            )
        })
    }

    fn settings_file(&self) -> Result<&Path, String> {
        self.settings_path
            .as_deref()
            .ok_or_else(|| "no settings location: set XDG_CONFIG_HOME or HOME to an absolute path".to_string())
    }

    fn spawn_generation(&mut self, choice: Option<(String, String)>) -> Result<Box<dyn orq_tui::GenerationJob>, String> {
        use std::sync::atomic::AtomicBool;
        use std::sync::{mpsc, Arc};
        self.staged.lock().unwrap().clear();
        let path = self.path.clone();
        let repo_root = self.spec_root();
        let settings_file = self.settings_file().map(Path::to_path_buf);
        let program_override = self.program_override.clone();
        let log_dir = self.log_dir();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let (sender, receiver) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            let _ = sender.send(generate_reviewed(
                &path,
                repo_root,
                settings_file,
                program_override,
                log_dir,
                &flag,
                choice.as_ref().map(|(spec, focus)| (spec.as_str(), focus.as_str())),
            ));
        });
        Ok(Box::new(WorkerJob {
            receiver,
            cancel,
            staged: Arc::clone(&self.staged),
            handle: Some(handle),
            done: false,
        }))
    }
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

/// Opens a Herdr tab that follows the run's log and records where it is on the run. The detached
/// runner creates its run record some time after the launch returns, so recording waits for it,
/// for at most `wait`. When it never appears the tab stays open and the error says so.
fn attach_pane(
    herdr: &dyn orq_herdr::HerdrCli,
    store: &orq_orchestrator::RunStore,
    workspace: Option<&str>,
    cwd: &Path,
    run_id: &str,
    log: &Path,
    wait: std::time::Duration,
) -> Result<(), String> {
    attach_pane_in(herdr, store, workspace, cwd, run_id, log, wait, None)
}

/// `attach_pane`, placing the log in the shared `grid` tab when there is one.
#[allow(clippy::too_many_arguments)]
fn attach_pane_in(
    herdr: &dyn orq_herdr::HerdrCli,
    store: &orq_orchestrator::RunStore,
    workspace: Option<&str>,
    cwd: &Path,
    run_id: &str,
    log: &Path,
    wait: std::time::Duration,
    grid: Option<&mut orq_herdr::GridTab>,
) -> Result<(), String> {
    let label = format!("orq {run_id}");
    let pane = match grid {
        Some(grid) => orq_herdr::open_grid_pane(herdr, grid, workspace, cwd, &label, log)?,
        None => orq_herdr::open_run_pane(herdr, workspace, cwd, &label, log)?,
    };
    record_opened_pane(store, run_id, pane, wait, "the run continues and the tab keeps following its log")
}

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

/// Brings the Herdr pane recorded for `run_id` to the front. A run with no recorded pane, or whose
/// pane Herdr no longer has, is `Missing`; anything else that goes wrong is `Failed`.
fn focus_run(herdr: &dyn orq_herdr::HerdrCli, store: &orq_orchestrator::RunStore, run_id: &str) -> orq_tui::PaneFocus {
    let pane = match orq_orchestrator::run_pane(store, run_id) {
        Ok(Some(pane)) => pane,
        Ok(None) => return orq_tui::PaneFocus::Missing(format!("{run_id} has no Herdr pane")),
        Err(err) => return orq_tui::PaneFocus::Failed(format!("cannot read the run: {err}")),
    };
    let location = orq_herdr::PaneLocation { workspace_id: pane.workspace_id, tab_id: pane.tab_id, pane_id: pane.pane_id };
    match orq_herdr::focus_pane(herdr, &location) {
        orq_herdr::FocusOutcome::Focused => orq_tui::PaneFocus::Focused,
        orq_herdr::FocusOutcome::Gone(reason) => {
            orq_tui::PaneFocus::Missing(format!("the pane of {run_id} no longer exists ({})", printable(&reason)))
        }
        orq_herdr::FocusOutcome::Failed(reason) => orq_tui::PaneFocus::Failed(printable(&reason)),
    }
}

/// The most recently written `*.log` file directly in `dir`.
fn newest_log(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "log") && path.is_file())
        .filter_map(|path| Some((path.metadata().ok()?.modified().ok()?, path)))
        .max()
        .map(|(_, path)| path)
}

/// Opens a fresh Herdr pane following the run's runner log and records it, replacing a missing one.
/// The run is already registered, so no waiting is needed.
fn reopen_run(
    herdr: &dyn orq_herdr::HerdrCli,
    store: &orq_orchestrator::RunStore,
    workspace: Option<&str>,
    cwd: &Path,
    state_root: &Path,
    run_id: &str,
) -> orq_tui::PaneFocus {
    let log = state_root.join("logs").join(run_id).join("runner.log");
    // A run started in a terminal has stage logs but no runner log: follow the one written last.
    let log = if log.is_file() { log } else { newest_log(&state_root.join("logs").join(run_id)).unwrap_or(log) };
    if !log.is_file() {
        return orq_tui::PaneFocus::Failed(format!("{run_id} has no log to follow ({})", printable(&log.display().to_string())));
    }
    match attach_pane(herdr, store, workspace, cwd, run_id, &log, std::time::Duration::ZERO) {
        Ok(()) => orq_tui::PaneFocus::Focused,
        Err(reason) => orq_tui::PaneFocus::Failed(printable(&reason)),
    }
}

/// Hands the review link of `run_id` (a run of `project_id`) to `act`. A run with no review
/// request yet, or of another project, says so instead.
fn with_review_link(
    store: &orq_orchestrator::RunStore,
    project_id: &str,
    run_id: &str,
    act: &dyn Fn(&str) -> Result<String, String>,
) -> Result<String, String> {
    let runs = orq_orchestrator::list_runs(store, project_id).map_err(|err| err.to_string())?;
    let run = runs.into_iter().find(|run| run.run_id == run_id).ok_or_else(|| format!("{run_id} is not a run of this project"))?;
    match run.review_url {
        Some(url) => with_checked_url(&url, act),
        None => Err(format!("{run_id} has no review request yet")),
    }
}

/// Hands `url` to `act` only when it is an absolute http(s) link with a host, so a tampered event
/// cannot make the desktop open a file, another scheme or an option.
fn with_checked_url(url: &str, act: &dyn Fn(&str) -> Result<String, String>) -> Result<String, String> {
    let ok = !url.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\') && has_web_host(url);
    if ok {
        act(url)
    } else {
        Err(format!("the review link is not a web link: {}", printable(url)))
    }
}

/// Whether `url` is `http(s)://[userinfo@]host[:port][/...]` with a plausible host.
fn has_web_host(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else { return false };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or("");
    let (host, port) = match host_port.strip_prefix('[') {
        Some(v6) => match v6.split_once(']') {
            Some((addr, tail)) => (addr, tail.strip_prefix(':').or(if tail.is_empty() { Some("") } else { None })),
            None => return false,
        },
        None => match host_port.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (host_port, Some("")),
        },
    };
    let host_ok = if host_port.starts_with('[') {
        !host.is_empty() && host.parse::<std::net::Ipv6Addr>().is_ok()
    } else {
        !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    };
    host_ok && port.is_some_and(|port| port.chars().all(|c| c.is_ascii_digit()))
}

/// Opens `url` with the desktop's opener.
fn open_url(url: &str) -> Result<String, String> {
    desktop::open_url_with(url, &find_program)
}

/// Puts `text` on the clipboard with the first clipboard tool that works, else through the
/// terminal the TUI is drawn on.
fn copy_text(text: &str) -> Result<String, String> {
    use std::io::IsTerminal;
    let mut stdout = std::io::stdout();
    let terminal: Option<&mut dyn std::io::Write> = if stdout.is_terminal() { Some(&mut stdout) } else { None };
    desktop::copy_text_with(text, &find_program, terminal)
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

fn agent_setting(model: Option<orq_features::AgentProfile>) -> orq_tui::AgentSetting {
    model
        .map(|p| orq_tui::AgentSetting { harness: p.harness, model: p.model })
        .unwrap_or_default()
}

/// The MCP names in the output of `mcpctl catalog list`: one `name@version (…)` line each, with
/// indented detail lines under it.
fn parse_mcp_catalog(text: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for line in text.lines().filter(|line| !line.starts_with(char::is_whitespace)) {
        let name = line.split(['@', ' ']).next().unwrap_or("");
        if !name.is_empty() && !names.iter().any(|seen| seen == name) {
            names.push(name.to_string());
        }
    }
    names
}

/// How long the picker waits for `mcpctl catalog list` before it goes without a catalog.
const MCPCTL_LIST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// The servers of the `mcpctl` catalog; none when `mcpctl` is not installed.
fn mcpctl_catalog() -> Result<Vec<String>, String> {
    match pipeline::find_program("mcpctl") {
        Some(program) => mcpctl_catalog_with(&program, MCPCTL_LIST_TIMEOUT),
        None => Ok(Vec::new()),
    }
}

/// Runs `program catalog list` for at most `timeout`; a listing that has not finished by then is killed
/// and reaped, and the catalog is taken to be empty so the popup is never held up by it.
fn mcpctl_catalog_with(program: &Path, timeout: std::time::Duration) -> Result<Vec<String>, String> {
    use std::io::Read;
    let mut child = std::process::Command::new(program)
        .args(["catalog", "list"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|err| format!("cannot run mcpctl: {:?}", err.kind()))?;
    let mut stdout = child.stdout.take().ok_or("cannot read mcpctl output")?;
    let (sender, received) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        let _ = sender.send(text);
    });
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(10)),
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let Some(status) = status else { return Ok(Vec::new()) };
    // The output is awaited only for what is left of the deadline: a process the listing started may hold
    // the pipe open long after the listing itself ended.
    let left = deadline.saturating_duration_since(std::time::Instant::now());
    let Ok(text) = received.recv_timeout(left) else { return Ok(Vec::new()) };
    if !status.success() {
        return Err("mcpctl catalog list failed".to_string());
    }
    Ok(parse_mcp_catalog(&text))
}

/// Starts a run of `feature` in the foreground of a new Herdr pane, or detached when no pane opens.
fn launch_run(
repo_root: Option<PathBuf>,
state_root_override: Option<PathBuf>,
feature: String,
implementer: String,
reviewer: String,
    grid: Option<SharedGrid>,
) -> Result<String, String> {
    let repo = repo_root.as_deref().ok_or("the project is not known")?;
    let project = orq_git::resolve_project(repo).map_err(|err| format!("cannot resolve project: {err:?}"))?;
    let (profiles, reviewers) = load_model_config(&project.root)?;
    let request = orq_features::LaunchRequest {
        repo: project.root.clone(),
        feature: feature.clone(),
        remote: "origin".to_string(),
        target: configured_target_branch(&project.root)?,
        implementer: Some(implementer.clone()),
        reviewer: Some(reviewer.clone()),
        context: None,
        issue: None,
    };
    request.validate(&profiles, &reviewers).map_err(|err| err.to_string())?;
    let exe = std::env::current_exe().map_err(|err| format!("cannot find the orq executable: {err}"))?;
    let args = without_detach_flag(&request.args());
    // What the run itself would refuse before it starts, asked with nothing started, so a refusal
    // is the launch's error and not a pane that only says why.
    let mut check = args.clone();
    check.push("--check".into());
    let checked = std::process::Command::new(&exe)
        .args(&check)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|err| format!("cannot start orq run: {err}"))?;
    if !checked.status.success() {
        return launch_outcome(false, "", &String::from_utf8_lossy(&checked.stderr));
    }
    // No pane opened, so nothing started: run detached instead, in a session of its own, so
    // closing the popup never stops it.
    let detach = |_reason: &str| {
        let mut detached = args.clone();
        detached.push("--detach".into());
        let output = std::process::Command::new(&exe)
            .args(&detached)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|err| format!("cannot start orq run: {err}"))?;
        launch_outcome(output.status.success(), &String::from_utf8_lossy(&output.stdout), &String::from_utf8_lossy(&output.stderr))
    };
    // The run goes in the foreground of a Herdr pane, as an interactive session in its worktree
    // that the user can watch and answer; the pane's shell is not the popup's, so it is given the
    // state and config locations explicitly.
    let Some(root) = state_root_override.clone().or_else(pipeline::state_root) else {
        return detached_without_pane("no state location: set XDG_STATE_HOME or HOME", detach);
    };
    let run_id = pipeline::new_run_id();
    let env = pane_env(&|name| std::env::var_os(name), &std::env::current_dir().unwrap_or_default());
    let env: Vec<(&str, &std::ffi::OsStr)> = env.iter().map(|(name, value)| (*name, value.as_os_str())).collect();
    let command = foreground_command(&exe, &args, &run_id, &env);
    let workspace = std::env::var("HERDR_WORKSPACE_ID").ok().filter(|id| !id.is_empty());
    start_in_pane_or_detached(
        &orq_herdr::HerdrBinary,
        &orq_orchestrator::RunStore::new(&root),
        workspace.as_deref(),
        &project.root,
        &run_id,
        &command,
        REGISTRATION_WAIT,
        grid.as_ref(),
        detach,
    )
}

/// The grid tab the launches of one popup batch share.
type SharedGrid = std::sync::Arc<std::sync::Mutex<orq_herdr::GridTab>>;

/// A launch running on a thread of its own; `poll` reports once it has finished.
struct ThreadLaunch {
    result: std::sync::mpsc::Receiver<Result<String, String>>,
}

impl ThreadLaunch {
    fn spawn(work: impl FnOnce() -> Result<String, String> + Send + 'static) -> Self {
        let (sender, result) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(work());
        });
        ThreadLaunch { result }
    }

    /// Runs `works` one after another on a single thread, each reporting through its own job, so
    /// a failing launch does not stop the ones after it and they never race one another.
    fn spawn_in_sequence(works: Vec<Box<dyn FnOnce() -> Result<String, String> + Send>>) -> Vec<ThreadLaunch> {
        let mut senders = Vec::new();
        let mut jobs = Vec::new();
        for _ in &works {
            let (sender, result) = std::sync::mpsc::channel();
            senders.push(sender);
            jobs.push(ThreadLaunch { result });
        }
        std::thread::spawn(move || {
            for (work, sender) in works.into_iter().zip(senders) {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
                    .unwrap_or_else(|_| Err("the launch stopped unexpectedly".to_string()));
                let _ = sender.send(result);
            }
        });
        jobs
    }
}

impl orq_tui::LaunchJob for ThreadLaunch {
    fn poll(&mut self) -> Option<Result<String, String>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err("the launch stopped unexpectedly".to_string())),
        }
    }
}

impl LedgerBackend {
    fn sequenced_launches(
        &self,
        features: &[String],
        implementer: &str,
        reviewer: &str,
        grid: Option<SharedGrid>,
    ) -> Vec<Box<dyn orq_tui::LaunchJob>> {
        let works = features
            .iter()
            .map(|feature| {
                let repo_root = self.repo_root.clone();
                let state_root = self.state_root_override.clone();
                let grid = grid.clone();
                let (feature, implementer, reviewer) = (feature.clone(), implementer.to_string(), reviewer.to_string());
                Box::new(move || launch_run(repo_root, state_root, feature, implementer, reviewer, grid))
                    as Box<dyn FnOnce() -> Result<String, String> + Send>
            })
            .collect();
        ThreadLaunch::spawn_in_sequence(works)
            .into_iter()
            .map(|job| Box::new(job) as Box<dyn orq_tui::LaunchJob>)
            .collect()
    }

    /// This project's runs in run-id order, noting how many could not be read.
    fn listed_runs(&mut self) -> Result<Vec<orq_orchestrator::RunListing>, String> {
        let repo = self.repo_root.as_deref().ok_or("the project is not known")?;
        let project = orq_git::resolve_project(repo).map_err(|err| format!("cannot resolve project: {err:?}"))?;
        let root = self
            .state_root_override
            .clone()
            .or_else(pipeline::state_root)
            .ok_or("cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set")?;
        let store = orq_orchestrator::RunStore::new(&root);
        let list = list_runs_reconciled(&store, &pipeline::project_id(&project), repo)?;
        self.unreadable_runs = list.unreadable;
        Ok(list.runs)
    }
}

fn run_row(run: &orq_orchestrator::RunListing) -> orq_tui::RunRow {
    orq_tui::RunRow {
        run_id: run.run_id.clone(),
        feature: run.feature_id.clone(),
        status: run.phase.as_str().to_string(),
        stage: run.stage.clone(),
        implementer_model: run.implementer_model.clone(),
        reviewer_model: run.reviewer_model.clone(),
        has_review_link: run.review_url.is_some(),
        reason: run.reason.clone(),
    }
}

/// Accept the run `run_id` from the browser, with `tests` run in its worktree. A merge-local run the accept
/// merges has its features completed in the ledger at `ledger`.
fn accept_completing_ledger(
    store: &orq_orchestrator::RunStore,
    run_id: &str,
    ledger: &Path,
    tests: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<String, String> {
    let complete = |_: &str, features: &[String], at: &str| orq_features::complete_run_features(ledger, features, at);
    orq_orchestrator::accept_run_delivering(store, run_id, "cli", tests, &complete)
}

impl orq_tui::BrowserBackend for LedgerBackend {
    fn mcp_catalog(&mut self) -> Result<Vec<String>, String> {
        mcpctl_catalog()
    }

    fn save_mcp_servers(&mut self, servers: &[String]) -> Result<(), String> {
        let repo = self.repo_root.as_deref().ok_or("the project is not known")?;
        let project = orq_git::resolve_project(repo).map_err(|err| format!("cannot resolve project: {err:?}"))?;
        orq_orchestrator::save_mcp_servers_setting(&project.root, servers)
    }

    fn launch_profiles(&mut self) -> Result<Vec<String>, String> {
        let repo = self.repo_root.as_deref().ok_or("the project is not known")?;
        let project = orq_git::resolve_project(repo).map_err(|err| format!("cannot resolve project: {err:?}"))?;
        let (profiles, _) = load_model_config(&project.root)?;
        Ok(profiles.profiles().iter().map(|profile| profile.name.clone()).collect())
    }

    /// Whatever cannot be read gives no default for what depended on it: the picker still opens.
    fn launch_defaults(&mut self) -> orq_tui::LaunchDefaults {
        let Some(project) = self.repo_root.as_deref().and_then(|repo| orq_git::resolve_project(repo).ok()) else {
            return orq_tui::LaunchDefaults::default();
        };
        let user_config = self.settings_path.as_deref().unwrap_or(Path::new(""));
        let Ok(profiles) = orq_features::load_model_profiles(user_config, &project.root.join(".orq.toml")) else {
            return orq_tui::LaunchDefaults::default();
        };
        let reviewers = orq_features::load_reviewer_config(&project.root.join(".tdd-config.json")).unwrap_or_default();
        let settings = orq_features::Settings::load(user_config).ok();
        let agent = |role| settings.as_ref().and_then(|settings| settings.agent(role).ok().flatten());
        let (implementer, reviewer) = orq_features::default_role_profiles(
            &profiles,
            &reviewers,
            agent(orq_features::AgentRole::Implementer).as_ref(),
            agent(orq_features::AgentRole::Reviewer).as_ref(),
        );
        orq_tui::LaunchDefaults { implementer, reviewer }
    }

    fn launch(&mut self, feature: &str, implementer: &str, reviewer: &str) -> Result<String, String> {
        launch_run(
            self.repo_root.clone(),
            self.state_root_override.clone(),
            feature.to_string(),
            implementer.to_string(),
            reviewer.to_string(),
            None,
        )
    }

    /// One job per feature, run one after another so the popup never races its own launches.
    fn start_launches(
        &mut self,
        features: &[String],
        implementer: &str,
        reviewer: &str,
    ) -> Vec<Box<dyn orq_tui::LaunchJob>> {
        self.sequenced_launches(features, implementer, reviewer, None)
    }

    /// As `start_launches`, with every run's log pane in one tab tiled as a golden spiral.
    fn start_grid_launches(
        &mut self,
        features: &[String],
        implementer: &str,
        reviewer: &str,
    ) -> Vec<Box<dyn orq_tui::LaunchJob>> {
        let grid = std::sync::Arc::new(std::sync::Mutex::new(orq_herdr::GridTab::new(&format!(
            "feats: {}",
            features.join(", ")
        ))));
        self.sequenced_launches(features, implementer, reviewer, Some(grid))
    }

    /// The launch waits for the run to register its Herdr pane, so it runs on a thread and the
    /// popup keeps taking keys until it reports.
    fn start_launch(&mut self, feature: &str, implementer: &str, reviewer: &str) -> Box<dyn orq_tui::LaunchJob> {
        let repo_root = self.repo_root.clone();
        let state_root = self.state_root_override.clone();
        let (feature, implementer, reviewer) = (feature.to_string(), implementer.to_string(), reviewer.to_string());
        Box::new(ThreadLaunch::spawn(move || launch_run(repo_root, state_root, feature, implementer, reviewer, None)))
    }

    fn focus_run_pane(&mut self, run_id: &str) -> orq_tui::PaneFocus {
        match self.state_root_override.clone().or_else(pipeline::state_root) {
            Some(root) => focus_run(&orq_herdr::HerdrBinary, &orq_orchestrator::RunStore::new(&root), run_id),
            None => orq_tui::PaneFocus::Failed(
                "cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set".to_string(),
            ),
        }
    }

    fn pause_run(&mut self, run_id: &str) -> Result<String, String> {
        let root = self.state_root_override.clone().or_else(pipeline::state_root).ok_or("cannot locate the Orq state directory")?;
        orq_orchestrator::request_pause(&orq_orchestrator::RunStore::new(&root), run_id)?;
        Ok(format!("Pause requested for {run_id}; it stops at the next stage boundary"))
    }

    fn stop_run(&mut self, run_id: &str) -> Result<String, String> {
        let root = self.state_root_override.clone().or_else(pipeline::state_root).ok_or("cannot locate the Orq state directory")?;
        let store = orq_orchestrator::RunStore::new(&root);
        orq_orchestrator::stop_run(&store, run_id, &orq_orchestrator::owner_state, &orq_orchestrator::terminate_process, &std::thread::sleep)
            .map_err(|message| printable(&message))?;
        Ok(format!("Stopped {}; c resumes it", printable(run_id)))
    }

    fn feature_runs(&mut self) -> Vec<orq_tui::RunRow> {
        let Ok(runs) = self.listed_runs() else { return Vec::new() };
        runs.iter()
            .flat_map(|run| {
                let row = run_row(run);
                run.members.iter().map(move |member| orq_tui::RunRow { feature: member.clone(), ..row.clone() })
            })
            .collect()
    }

    fn discard_run(&mut self, run_id: &str) -> Result<String, String> {
        let root = self.state_root_override.clone().or_else(pipeline::state_root).ok_or("cannot locate the Orq state directory")?;
        let repo = self.repo_root.as_deref().ok_or("the project is not known")?;
        let reopened = orq_remote::discard::discard_and_reopen(&root, run_id, repo).map_err(|message| printable(&message))?.note;
        Ok(format!("Discarded {}{}", printable(run_id), reopened.strip_suffix('.').map(|note| format!(".{note}")).unwrap_or_default()))
    }

    fn discard_warning(&mut self, run_id: &str) -> Option<String> {
        let root = self.state_root_override.clone().or_else(pipeline::state_root)?;
        let warning = orq_remote::discard::discard_warning(&root, run_id, self.repo_root.as_deref()?);
        (!warning.is_empty()).then_some(warning)
    }

    fn accept_run(&mut self, run_id: &str) -> Result<String, String> {
        let root = self.state_root_override.clone().or_else(pipeline::state_root).ok_or("cannot locate the Orq state directory")?;
        let store = orq_orchestrator::RunStore::new(&root);
        accept_completing_ledger(&store, run_id, &self.path, &|worktree| orq_orchestrator::run_worktree_tests(worktree, None))
            .map_err(|message| printable(&message))
    }

    fn resume_check(&mut self, run_id: &str) -> Result<String, String> {
        let root = self.state_root_override.clone().or_else(pipeline::state_root).ok_or("cannot locate the Orq state directory")?;
        let repo = self.repo_root.as_deref().ok_or("the project is not known")?;
        let store = orq_orchestrator::RunStore::new(&root);
        orq_orchestrator::resume_check(&store, repo, run_id).map(|next| printable(&next))
    }

    fn switch_model(&mut self, run_id: &str, role: &str, profile: &str) -> Result<String, String> {
        let repo = self.repo_root.as_deref().ok_or("the project is not known")?;
        // The command checks the profile exists and that the run is paused.
        let exe = std::env::current_exe().map_err(|err| format!("cannot find the orq executable: {err}"))?;
        let output = std::process::Command::new(exe)
            .args(["run", "switch", run_id, "--role", role, "--profile", profile, "--repo"])
            .arg(repo)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|err| format!("cannot start orq run switch: {err}"))?;
        if output.status.success() {
            Ok(format!("Switch of {role} to {profile} recorded for {run_id}; resume to apply it"))
        } else {
            Err(printable(String::from_utf8_lossy(&output.stderr).trim()))
        }
    }

    fn resume_run(&mut self, run_id: &str) -> Result<String, String> {
        let repo = self.repo_root.as_deref().ok_or("the project is not known")?;
        // The command validates again, so a checkpoint that went stale since the check is refused.
        let exe = std::env::current_exe().map_err(|err| format!("cannot find the orq executable: {err}"))?;
        let output = std::process::Command::new(exe)
            .args(["run", "resume", run_id, "--yes", "--detach", "--repo"])
            .arg(repo)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|err| format!("cannot start orq run resume: {err}"))?;
        if output.status.success() {
            Ok(format!("Resumed {run_id}"))
        } else {
            Err(printable(String::from_utf8_lossy(&output.stderr).trim()))
        }
    }

    fn open_review_link(&mut self, run_id: &str) -> Result<String, String> {
        self.review_link(run_id, &open_url)
    }

    fn copy_review_link(&mut self, run_id: &str) -> Result<String, String> {
        self.review_link(run_id, &copy_text)
    }

    fn reopen_run_pane(&mut self, run_id: &str) -> orq_tui::PaneFocus {
        let Some(repo) = self.repo_root.as_deref() else {
            return orq_tui::PaneFocus::Failed("the project is not known".to_string());
        };
        let project = match orq_git::resolve_project(repo) {
            Ok(project) => project,
            Err(err) => return orq_tui::PaneFocus::Failed(format!("cannot resolve project: {err:?}")),
        };
        let Some(root) = self.state_root_override.clone().or_else(pipeline::state_root) else {
            return orq_tui::PaneFocus::Failed(
                "cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set".to_string(),
            );
        };
        let workspace = std::env::var("HERDR_WORKSPACE_ID").ok().filter(|id| !id.is_empty());
        reopen_run(
            &orq_herdr::HerdrBinary,
            &orq_orchestrator::RunStore::new(&root),
            workspace.as_deref(),
            &project.root,
            &root,
            run_id,
        )
    }

    fn load_reviews(&mut self) -> Result<Vec<orq_tui::ReviewRow>, String> {
        let repo = self.repo_root.as_deref().ok_or("the project is not known")?;
        let project = orq_git::resolve_project(repo).map_err(|err| format!("cannot resolve project: {err:?}"))?;
        let roots = review_roots()?;
        let rows = orq_core::review_inbox::inbox(&roots, &pipeline::project_id(&project), &project.name)?;
        let runs = self.listed_runs().ok();
        Ok(reviews_with_links(rows, runs.as_deref()))
    }

    fn load_review_detail(&mut self, run_id: &str) -> Result<orq_tui::ReviewDetail, String> {
        let d = orq_core::review_inbox::detail(&review_roots()?, run_id)?;
        Ok(orq_tui::ReviewDetail { summary: d.summary, risks: d.risks, files: d.files, tests: d.tests, rounds: d.rounds })
    }

    fn load_review_detail_with_links(&mut self, run_id: &str) -> Result<(orq_tui::ReviewDetail, Vec<Option<String>>), String> {
        let (d, links) = orq_core::review_inbox::detail_with_links(&review_roots()?, run_id)?;
        Ok((orq_tui::ReviewDetail { summary: d.summary, risks: d.risks, files: d.files, tests: d.tests, rounds: d.rounds }, links))
    }

    fn open_url(&mut self, url: &str) -> Result<String, String> {
        open_url(url)
    }

    fn copy_url(&mut self, url: &str) -> Result<String, String> {
        copy_text(url)
    }

    fn unreadable_runs(&mut self) -> usize {
        self.unreadable_runs
    }

    fn load_runs(&mut self) -> Result<Vec<orq_tui::RunRow>, String> {
        Ok(self.listed_runs()?.iter().map(run_row).collect())
    }

    fn load(&mut self) -> Result<Vec<orq_tui::BrowserEntry>, orq_tui::LedgerErrorView> {
        match orq_features::LoadedLedger::load(&self.path) {
            Ok(loaded) => {
                let entries = loaded
                    .entries()
                    .iter()
                    .map(|entry| orq_tui::BrowserEntry {
                        name: entry.feature_name.clone(),
                        description: entry.description.clone(),
                        status: status_text(&entry.status).to_string(),
                        depends_on: entry.depends_on.clone(),
                        test_file: entry.test_file.clone(),
                    })
                    .collect();
                self.loaded = Some(loaded);
                self.absent = false;
                Ok(entries)
            }
            Err(err) => {
                self.absent = matches!(err, orq_features::LedgerError::Missing { .. });
                // An absent file is snapshotted as "absent", so a file that
                // appears before the first add is a conflict, not an append.
                self.loaded = self.absent.then(|| orq_features::LoadedLedger::absent(&self.path));
                Err(orq_tui::LedgerErrorView {
                    path: self.path.to_string_lossy().into_owned(),
                    reason: ledger_error_text(&err),
                })
            }
        }
    }

    fn ledger_absent(&self) -> bool {
        self.absent
    }

    fn promote(&mut self, feature: &str) -> orq_tui::PromoteOutcome {
        let Some(loaded) = &self.loaded else {
            return orq_tui::PromoteOutcome::Failed { reason: "ledger is not loaded".to_string() };
        };
        match loaded.promote(feature, None) {
            Ok(_) => {
                // Our own write made the snapshot stale; re-snapshot so the next
                // promote in a bulk run is not a conflict with ourselves.
                self.loaded = orq_features::LoadedLedger::load(&self.path).ok();
                orq_tui::PromoteOutcome::Saved
            }
            Err(err) => orq_tui::PromoteOutcome::Failed { reason: promote_error_text(&err, feature) },
        }
    }

    fn feature_fields(&mut self, name: &str) -> Option<orq_tui::FeatureFields> {
        let entry = self.loaded.as_ref()?.entries().iter().find(|e| e.feature_name == name)?;
        Some(orq_tui::FeatureFields {
            name: entry.feature_name.clone(),
            description: entry.description.clone(),
            depends_on: entry.depends_on.clone(),
            parallelizable: entry.parallelizable,
            test_file: entry.test_file.clone(),
            target_files: entry.target_files.clone(),
        })
    }

    fn edit_feature(&mut self, fields: &orq_tui::FeatureFields) -> orq_tui::FormSaveOutcome {
        use orq_features::{EditFieldsError, SaveError};
        use orq_tui::FormSaveOutcome;
        let Some(loaded) = self.loaded.take() else {
            return FormSaveOutcome::Failed { reason: "ledger is not loaded".to_string() };
        };
        let Some(current) = loaded.entries().iter().find(|e| e.feature_name == fields.name).cloned() else {
            self.loaded = Some(loaded);
            return FormSaveOutcome::Failed { reason: format!("no feature named {}", fields.name) };
        };
        // Only what differs is sent; blank text leaves a field as it is.
        let changed_text = |new: &Option<String>, old: &Option<String>| match new {
            Some(value) if new != old => Some(value.clone()),
            _ => None,
        };
        let edits = orq_features::FieldEdits {
            description: changed_text(&fields.description, &current.description),
            depends_on: (fields.depends_on != current.depends_on).then(|| fields.depends_on.clone()),
            parallelizable: match fields.parallelizable {
                Some(value) if Some(value) != current.parallelizable => Some(value),
                _ => None,
            },
            test_file: changed_text(&fields.test_file, &current.test_file),
            target_files: (!fields.target_files.is_empty() && fields.target_files != current.target_files)
                .then(|| fields.target_files.clone()),
        };
        let outcome = match loaded.edit_fields(&fields.name, &edits) {
            Ok(_) => FormSaveOutcome::Saved,
            Err(err @ EditFieldsError::Invalid(_)) => FormSaveOutcome::Invalid { reason: err.to_string() },
            Err(err @ EditFieldsError::Save(SaveError::Conflict)) => {
                FormSaveOutcome::Conflict { reason: err.to_string() }
            }
            Err(err) => FormSaveOutcome::Failed { reason: err.to_string() },
        };
        // As for add: a refused save keeps its snapshot, anything else
        // reloads against the file as it now is.
        self.loaded = match outcome {
            FormSaveOutcome::Invalid { .. } | FormSaveOutcome::Failed { .. } => Some(loaded),
            _ => orq_features::LoadedLedger::load(&self.path).ok(),
        };
        outcome
    }

    fn add_feature(&mut self, fields: &orq_tui::FeatureFields) -> orq_tui::FormSaveOutcome {
        use orq_features::{AppendError, SaveError};
        use orq_tui::FormSaveOutcome;
        // The rule the web and `orq feature add` apply, in the same words.
        if let Some(reason) = orq_features::feature_name_problem(&fields.name) {
            return FormSaveOutcome::Invalid { reason };
        }
        // Appended against the snapshot the popup showed, so a file changed
        // behind its back is a conflict; an absent file is created.
        let loaded = match self.loaded.take() {
            Some(loaded) => loaded,
            None => match orq_features::LoadedLedger::load_or_new(&self.path) {
                Ok(loaded) => loaded,
                Err(err) => return FormSaveOutcome::Failed { reason: ledger_error_text(&err) },
            },
        };
        let draft = orq_features::FeatureDraft {
            feature_name: fields.name.clone(),
            description: fields.description.clone(),
            depends_on: (!fields.depends_on.is_empty()).then(|| fields.depends_on.clone()),
            parallelizable: fields.parallelizable,
            test_file: fields.test_file.clone(),
            target_files: (!fields.target_files.is_empty()).then(|| fields.target_files.clone()),
        };
        let outcome = match loaded.append(&draft) {
            Ok(_) => FormSaveOutcome::Saved,
            Err(err @ AppendError::Invalid(_)) => FormSaveOutcome::Invalid { reason: err.to_string() },
            Err(err @ AppendError::Save(SaveError::Conflict)) => {
                FormSaveOutcome::Conflict { reason: err.to_string() }
            }
            Err(err) => FormSaveOutcome::Failed { reason: err.to_string() },
        };
        // A refused save wrote nothing, so the snapshot still stands and a
        // retry is checked against it; after a write or a conflict the
        // browser reloads, so take a fresh snapshot of the file as it is.
        self.loaded = match outcome {
            FormSaveOutcome::Invalid { .. } | FormSaveOutcome::Failed { .. } => Some(loaded),
            _ => orq_features::LoadedLedger::load(&self.path).ok(),
        };
        outcome
    }

    fn generate_candidates(&mut self) -> Result<Vec<orq_tui::CandidateView>, String> {
        self.staged.lock().unwrap().clear();
        let reviewed = generate_reviewed(
            &self.path,
            self.spec_root(),
            self.settings_file().map(Path::to_path_buf),
            self.program_override.clone(),
            self.log_dir(),
            &std::sync::atomic::AtomicBool::new(false),
            None,
        )?;
        let views = candidate_views(&reviewed);
        *self.staged.lock().unwrap() = reviewed;
        Ok(views)
    }

    fn spec_files(&mut self) -> Vec<String> {
        match self.spec_root() {
            Some(root) => orq_features::spec_file_choices(&root),
            None => Vec::new(),
        }
    }

    fn start_generation_for(&mut self, spec: &str, focus: &str) -> Result<Box<dyn orq_tui::GenerationJob>, String> {
        self.spawn_generation(Some((spec.to_string(), focus.to_string())))
    }

    fn start_generation(&mut self) -> Result<Box<dyn orq_tui::GenerationJob>, String> {
        self.spawn_generation(None)
    }

    fn accept_candidates(&mut self, accepted: &[orq_tui::AcceptedCandidate]) -> orq_tui::FormSaveOutcome {
        use orq_features::{AppendError, SaveError, Verdict};
        use orq_tui::FormSaveOutcome;
        let mut drafts = Vec::new();
        for pick in accepted {
            let staged_all = self.staged.lock().unwrap();
            let staged = staged_all
                .iter()
                .find(|r| r.verdict == Verdict::New && r.candidate.draft.feature_name == pick.name);
            let Some(staged) = staged else {
                return FormSaveOutcome::Failed { reason: format!("{} is not a new generated candidate", pick.name) };
            };
            let mut draft = staged.candidate.draft.clone();
            let suggests = staged.suggests_parallel;
            drop(staged_all);
            // Only a kept suggestion is written; anything else stays absent.
            draft.parallelizable = pick.parallelizable.filter(|_| suggests);
            drafts.push(draft);
        }
        let loaded = match self.loaded.take() {
            Some(loaded) => loaded,
            None => match orq_features::LoadedLedger::load_or_new(&self.path) {
                Ok(loaded) => loaded,
                Err(err) => return FormSaveOutcome::Failed { reason: ledger_error_text(&err) },
            },
        };
        let outcome = match loaded.append_many(&drafts) {
            Ok(_) => FormSaveOutcome::Saved,
            Err(err @ AppendError::Invalid(_)) => FormSaveOutcome::Invalid { reason: err.to_string() },
            Err(err @ AppendError::Save(SaveError::Conflict)) => {
                FormSaveOutcome::Conflict { reason: err.to_string() }
            }
            Err(err) => FormSaveOutcome::Failed { reason: err.to_string() },
        };
        self.loaded = match outcome {
            FormSaveOutcome::Invalid { .. } | FormSaveOutcome::Failed { .. } => Some(loaded),
            _ => {
                self.staged.lock().unwrap().clear();
                orq_features::LoadedLedger::load(&self.path).ok()
            }
        };
        outcome
    }

    fn harness_options(&mut self) -> Vec<orq_tui::HarnessOption> {
        // Discovery can start a process, so it runs once per backend.
        if let Some(cached) = &self.harness_cache {
            return cached.clone();
        }
        let find = |name: &str| match &self.harness_programs {
            Some(programs) => programs.iter().find(|(n, _)| n == name).map(|(_, p)| p.clone()),
            None => find_program(name),
        };
        let options: Vec<orq_tui::HarnessOption> = agent_options(&find).into_iter().map(|(harness, models)| orq_tui::HarnessOption { harness, models }).collect();
        self.harness_cache = Some(options.clone());
        options
    }

    fn load_storage(&mut self) -> orq_tui::StorageView {
        match storage::open_ctx() {
            Ok(ctx) => storage::ui_view(&ctx),
            Err(error) => orq_tui::StorageView { error: Some(error), ..Default::default() },
        }
    }

    fn preview_storage(&mut self) -> Result<Vec<String>, String> {
        let (lines, plan) = storage::ui_preview(&storage::open_ctx()?)?;
        self.previewed_cleanup = Some(plan);
        Ok(lines)
    }

    fn prune_storage(&mut self) -> Result<Vec<String>, String> {
        // Only what was previewed may be removed; a new preview is needed to add anything.
        let plan = self.previewed_cleanup.take().ok_or_else(|| "preview the cleanup first".to_string())?;
        storage::ui_prune(&storage::open_ctx()?, &plan)
    }

    fn load_settings(&mut self) -> orq_tui::SettingsView {
        let failed = |error: String| orq_tui::SettingsView { error: Some(error), ..Default::default() };
        let path = match self.settings_file() {
            Ok(path) => path,
            Err(error) => return failed(error),
        };
        let settings = match orq_features::Settings::load(path) {
            Ok(settings) => settings,
            Err(error) => {
                self.settings_snapshot = None;
                return failed(error.to_string());
            }
        };
        let roles = (
            settings.agent(orq_features::AgentRole::Implementer),
            settings.agent(orq_features::AgentRole::Reviewer),
        );
        self.settings_snapshot = Some(settings);
        let (implementer, reviewer) = match roles {
            (Ok(implementer), Ok(reviewer)) => (implementer, reviewer),
            (Err(error), _) | (_, Err(error)) => return failed(error.to_string()),
        };
        let mut view = orq_tui::SettingsView {
            implementer: agent_setting(implementer),
            reviewer: agent_setting(reviewer.clone()),
            ..Default::default()
        };
        // .tdd-config.json stays authoritative for the reviewer; it is only read.
        let config_path = self.path.with_file_name(".tdd-config.json");
        match orq_features::load_reviewer_config(&config_path) {
            Ok(config) => {
                let resolved = orq_features::resolve_reviewer(reviewer.as_ref(), &config);
                if let (true, orq_features::EffectiveReviewer::Config(p)) =
                    (resolved.overrides_settings, &resolved.effective)
                {
                    view.reviewer_override = Some(format!("{} / {}", p.harness, p.model));
                }
                view.error = resolved.invalid;
            }
            Err(error) => view.error = Some(error.to_string()),
        }
        view
    }

    fn save_settings(
        &mut self,
        implementer: &orq_tui::AgentSetting,
        reviewer: &orq_tui::AgentSetting,
    ) -> Result<(), String> {
        // Work on the stored snapshot in place so no error path drops it: the
        // baseline it was loaded against stays, and an outside edit is still
        // a conflict on the next save.
        if self.settings_snapshot.is_none() {
            let path = self.settings_file()?;
            self.settings_snapshot = Some(orq_features::Settings::load(path).map_err(|e| e.to_string())?);
        }
        let settings = self.settings_snapshot.as_mut().expect("snapshot was just ensured");
        let roles = [
            (orq_features::AgentRole::Implementer, implementer),
            (orq_features::AgentRole::Reviewer, reviewer),
        ];
        for (role, value) in roles {
            // A role left empty stays unset rather than being written blank.
            if value.harness.trim().is_empty() && value.model.trim().is_empty() {
                continue;
            }
            settings.set_agent(role, &value.harness, &value.model).map_err(|e| e.to_string())?;
        }
        // The snapshot is kept even after a conflict: it stays stale until the
        // tab reloads, so the same stale values are never written later.
        settings.save().map_err(|error| match error {
            orq_features::SettingsError::Conflict { .. } => {
                "config.toml changed since the Settings tab was loaded; nothing was written, reopen the tab to reload"
                    .to_string()
            }
            other => other.to_string(),
        })
    }
}

/// What the popup should show for `cwd`: its project, or why there is none.
fn view_for(cwd: &Path) -> Result<PopupView, ExitCode> {
    match orq_git::resolve_project(cwd) {
        Ok(project) => Ok(PopupView::Project(PopupModel {
            project_name: project.name,
            repo_path: project.root.to_string_lossy().into_owned(),
        })),
        Err(ResolveError::NotARepository { path }) => Ok(PopupView::NotARepository {
            path: path.to_string_lossy().into_owned(),
        }),
        Err(err) => Err(fail(format!("cannot resolve project: {err:?}"))),
    }
}

fn path_str(path: &Path) -> Option<&str> {
    path.to_str()
}

#[cfg(test)]
mod ledger_backend_tests {
    use orq_tui::{BrowserBackend, PromoteOutcome};

    use super::LedgerBackend;

    fn ledger(names: &[&str]) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = orq_test_support::process_temp_dir().join(format!("orq-backend-{}-{}", std::process::id(), names.join("-")));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(".tdd-features.json");
        let entries: Vec<String> =
            names.iter().map(|n| format!(r#"{{"featureName":"{n}","status":"draft"}}"#)).collect();
        std::fs::write(&path, format!("[{}]", entries.join(","))).unwrap();
        (dir, path)
    }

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
    fn harness_options_are_discovered_once_per_backend() {
        let (_dir, path) = ledger(&["discovery"]);
        let agent = orq_test_support::FakeAgent::builder().stdout(TABLE).build();
        let mut backend = LedgerBackend::new(path);
        backend.harness_programs = Some(vec![("pi".into(), agent.path().to_path_buf())]);
        let first = backend.harness_options();

        backend.harness_programs = Some(vec![]);
        let second = backend.harness_options();

        assert_eq!(first.len(), 1);
        assert_eq!(first, second);
    }

    #[test]
    fn generated_candidates_are_reviewed_and_accepted_in_one_save() {
        use orq_tui::{AcceptedCandidate, CandidateKind, FormSaveOutcome};
        let (dir, path) = ledger(&["base"]);
        std::fs::write(dir.join("SPEC.md"), "# spec\n").unwrap();
        let output = r#"[{"featureName":"base"},{"featureName":"a","parallelizable":true},{"featureName":"b","dependsOn":["a"]},{"featureName":"c","dependsOn":["ghost"]}]"#;
        let agent = orq_test_support::FakeAgent::builder().stdout(output).build();
        let mut backend = LedgerBackend::new(path.clone());
        backend.settings_path = Some(dir.join("cfg").join("orq").join("config.toml"));
        backend.program_override = Some(agent.path().to_path_buf());
        let none = orq_tui::AgentSetting::default();
        let writer = orq_tui::AgentSetting { harness: "claude".into(), model: "writer".into() };
        backend.save_settings(&writer, &none).unwrap();
        // The cache is chosen from XDG_CACHE_HOME or HOME; the test only
        // needs the agent to run, so it relies on whichever is set.
        let views = match backend.generate_candidates() {
            Ok(views) => views,
            Err(reason) => panic!("generation failed: {reason}"),
        };
        assert_eq!(views.len(), 4);
        assert!(matches!(views[0].kind, CandidateKind::Duplicate(_)));
        assert_eq!(views[1].kind, CandidateKind::New);
        assert!(views[1].suggests_parallel);
        assert!(matches!(views[3].kind, CandidateKind::Invalid(_)));
        let before = std::fs::read_to_string(&path).unwrap();

        let refused = backend.accept_candidates(&[AcceptedCandidate { name: "c".into(), parallelizable: None }]);
        assert!(matches!(refused, FormSaveOutcome::Failed { .. }));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

        let saved = backend.accept_candidates(&[
            AcceptedCandidate { name: "a".into(), parallelizable: Some(true) },
            AcceptedCandidate { name: "b".into(), parallelizable: None },
        ]);
        assert!(matches!(saved, FormSaveOutcome::Saved));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(r#""featureName":"a""#) && text.contains(r#""parallelizable":true"#));
        assert_eq!(orq_features::load_ledger(&path).unwrap().len(), 3);
    }

    #[test]
    fn a_chosen_spec_and_section_reach_the_agent_and_outside_paths_are_refused() {
        let (dir, path) = ledger(&["spec-choice"]);
        std::fs::write(dir.join("SPEC.md"), "# spec\n").unwrap();
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(dir.join("docs/mvp2.md"), "# mvp2\n").unwrap();
        let agent = orq_test_support::FakeAgent::builder().stdout(r#"[{"featureName":"one"}]"#).build();
        let mut backend = LedgerBackend::new(path.clone());
        backend.settings_path = Some(dir.join("cfg").join("orq").join("config.toml"));
        backend.program_override = Some(agent.path().to_path_buf());
        backend.log_dir_override = Some(dir.join("logs"));
        let none = orq_tui::AgentSetting::default();
        let writer = orq_tui::AgentSetting { harness: "claude".into(), model: "writer".into() };
        backend.save_settings(&writer, &none).unwrap();

        assert_eq!(backend.spec_files(), ["SPEC.md", "docs/mvp2.md"]);
        let mut job = backend.start_generation_for("docs/mvp2.md", "MVP2").unwrap();
        let result = loop {
            if let Some(result) = job.poll() {
                break result;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert!(result.is_ok(), "{result:?}");
        let run = agent.last_run().unwrap();
        assert!(run.args.iter().any(|a| a.contains("docs/mvp2.md") && a.contains("\"MVP2\"")), "{:?}", run.args);

        let mut refused = backend.start_generation_for("../outside.md", "").unwrap();
        let result = loop {
            if let Some(result) = refused.poll() {
                break result;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert!(result.is_err());
    }

    #[test]
    fn specs_come_from_the_working_tree_when_the_ledger_lives_elsewhere() {
        let (dir, path) = ledger(&["elsewhere"]);
        let work = dir.join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("SPEC.md"), "# spec\n").unwrap();
        let agent = orq_test_support::FakeAgent::builder().stdout(r#"[{"featureName":"one"}]"#).build();
        let mut backend = LedgerBackend::new(path);
        backend.repo_root = Some(work.clone());
        backend.settings_path = Some(dir.join("cfg").join("orq").join("config.toml"));
        backend.program_override = Some(agent.path().to_path_buf());
        backend.log_dir_override = Some(dir.join("logs"));
        let none = orq_tui::AgentSetting::default();
        let writer = orq_tui::AgentSetting { harness: "claude".into(), model: "writer".into() };
        backend.save_settings(&writer, &none).unwrap();

        assert_eq!(backend.spec_files(), ["SPEC.md"]);
        let mut job = backend.start_generation_for("SPEC.md", "").unwrap();
        let result = loop {
            if let Some(result) = job.poll() {
                break result;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(agent.last_run().unwrap().cwd, work.canonicalize().unwrap_or(work));
    }

    fn run_to_end(backend: &mut LedgerBackend) -> Result<Vec<orq_tui::CandidateView>, String> {
        let mut job = backend.start_generation_for("SPEC.md", "MVP2").unwrap();
        loop {
            if let Some(result) = job.poll() {
                return result;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn report_backend(
        label: &str,
        agent: &orq_test_support::FakeAgent,
    ) -> (LedgerBackend, std::path::PathBuf) {
        let (dir, path) = ledger(&[label]);
        std::fs::write(dir.join("SPEC.md"), "# spec\n").unwrap();
        let logs = dir.join("logs");
        let mut backend = LedgerBackend::new(path);
        backend.settings_path = Some(dir.join("cfg").join("orq").join("config.toml"));
        backend.program_override = Some(agent.path().to_path_buf());
        backend.log_dir_override = Some(logs.clone());
        let none = orq_tui::AgentSetting::default();
        let writer = orq_tui::AgentSetting { harness: "claude".into(), model: "writer".into() };
        backend.save_settings(&writer, &none).unwrap();
        (backend, logs)
    }

    fn reported_path(message: &str) -> std::path::PathBuf {
        let (_, tail) = message.split_once("details: ").unwrap_or_else(|| panic!("no details in {message}"));
        std::path::PathBuf::from(tail.trim_end_matches(')').trim())
    }

    #[test]
    fn generation_report_is_written_and_named_when_the_agent_fails() {
        let agent = orq_test_support::FakeAgent::builder()
            .stderr("Not logged in\nANTHROPIC_API_KEY=sk-ant-abc123def456ghi789\n")
            .exit_code(1)
            .build();
        let (mut backend, logs) = report_backend("report-fail", &agent);

        let message = run_to_end(&mut backend).unwrap_err();

        assert!(message.contains("the agent exited with status 1"), "{message}");
        let path = reported_path(&message);
        assert!(path.starts_with(&logs), "{path:?}");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("Not logged in"), "{text}");
        assert!(text.contains("MVP2"), "{text}");
        assert!(!text.contains("sk-ant-abc123def456ghi789"), "{text}");
    }

    #[test]
    fn generation_report_explains_zero_features() {
        let agent = orq_test_support::FakeAgent::builder().stdout("[]").stderr("model said nothing\n").build();
        let (mut backend, _logs) = report_backend("report-zero", &agent);

        let message = run_to_end(&mut backend).unwrap_err();

        assert!(message.contains("the agent returned 0 features"), "{message}");
        let text = std::fs::read_to_string(reported_path(&message)).unwrap();
        assert!(text.contains("model said nothing"), "{text}");
    }

    #[test]
    fn generation_report_is_written_when_the_output_is_not_json() {
        let agent = orq_test_support::FakeAgent::builder().stdout("I could not read the file").build();
        let (mut backend, _logs) = report_backend("report-garbled", &agent);

        let message = run_to_end(&mut backend).unwrap_err();

        let text = std::fs::read_to_string(reported_path(&message)).unwrap();
        assert!(text.contains("I could not read the file"), "{text}");
    }

    fn failing_settings(
        label: &str,
        log_dir: Option<std::path::PathBuf>,
        cancelled: bool,
    ) -> Result<Vec<orq_features::ReviewedCandidate>, String> {
        let (_dir, path) = ledger(&[label]);
        let cancel = std::sync::atomic::AtomicBool::new(cancelled);
        super::generate_reviewed(
            &path,
            None,
            Err("settings are unreadable".to_string()),
            None,
            log_dir,
            &cancel,
            Some(("SPEC.md", "")),
        )
    }

    #[test]
    fn a_failure_without_a_log_location_keeps_the_error_and_says_so() {
        let message = failing_settings("report-no-dir", None, false).unwrap_err();

        assert!(message.contains("no report location"), "{message}");
        assert!(!message.starts_with(" ("), "the original error must lead: {message}");
        assert!(!message.contains("details:"), "{message}");
    }

    #[test]
    fn an_unwritable_report_location_keeps_the_original_error() {
        let (dir, _) = ledger(&["report-occupied"]);
        let occupied = dir.join("logs");
        std::fs::write(&occupied, "a regular file, not a directory").unwrap();

        let message = failing_settings("report-occupied-run", Some(occupied.clone()), false).unwrap_err();

        let original = failing_settings("report-original", None, false).unwrap_err();
        let original = original.split(" (no report location").next().unwrap();
        assert!(message.starts_with(original), "{message} vs {original}");
        assert!(message.contains("could not write a report"), "{message}");
        assert!(occupied.is_file());
    }

    #[test]
    fn a_cancelled_generation_writes_no_report() {
        let (dir, _) = ledger(&["report-cancelled"]);
        let logs = dir.join("logs");

        let message = failing_settings("report-cancelled-run", Some(logs.clone()), true).unwrap_err();

        assert!(!message.contains("details:"), "{message}");
        assert!(!logs.exists(), "a cancelled run must not create the report directory");
    }

    fn worker(
        receiver: std::sync::mpsc::Receiver<Result<Vec<orq_features::ReviewedCandidate>, String>>,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    ) -> super::WorkerJob {
        super::WorkerJob { receiver, cancel, staged: Default::default(), handle, done: false }
    }

    #[test]
    fn a_finished_worker_job_yields_its_result_once() {
        use orq_tui::GenerationJob;
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut job = worker(receiver, Default::default(), None);
        sender.send(Err("agent failed".to_string())).unwrap();
        drop(sender);

        assert!(matches!(job.poll(), Some(Err(reason)) if reason == "agent failed"));
        assert!(job.poll().is_none());
    }

    #[test]
    fn dropping_a_worker_job_cancels_and_waits_for_the_worker() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        let cancel = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let (flag, done) = (Arc::clone(&cancel), Arc::clone(&finished));
        let handle = std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            // Stands in for the agent's process group being killed.
            std::thread::sleep(std::time::Duration::from_millis(50));
            done.store(true, Ordering::SeqCst);
        });
        let (_sender, receiver) = std::sync::mpsc::channel();

        drop(worker(receiver, cancel, Some(handle)));

        assert!(finished.load(Ordering::SeqCst), "the worker was still running after the job was dropped");
    }

    #[test]
    fn settings_round_trip_through_the_backend_and_a_half_filled_role_is_refused() {
        let (dir, path) = ledger(&["s"]);
        let mut backend = LedgerBackend::new(path);
        backend.settings_path = Some(dir.join("cfg").join("orq").join("config.toml"));
        let implementer = orq_tui::AgentSetting { harness: "claude".into(), model: "opus".into() };
        let none = orq_tui::AgentSetting::default();

        backend.save_settings(&implementer, &none).unwrap();
        let view = backend.load_settings();
        assert_eq!(view.implementer, implementer);
        assert_eq!(view.reviewer, none);
        assert_eq!(view.error, None);

        let half = orq_tui::AgentSetting { harness: "pi".into(), model: String::new() };
        assert!(backend.save_settings(&implementer, &half).is_err());
    }

    #[test]
    fn tdd_config_overrides_the_settings_reviewer_and_is_never_written() {
        let (dir, path) = ledger(&["override"]);
        let config = dir.join(".tdd-config.json");
        let text = r#"{"reviewers":{"default":{"reviewer":"pi","model":"gpt-6"},"allowedModels":["gpt-6"]}}"#;
        std::fs::write(&config, text).unwrap();
        let mut backend = LedgerBackend::new(path);
        backend.settings_path = Some(dir.join("cfg").join("orq").join("config.toml"));
        let none = orq_tui::AgentSetting::default();
        let reviewer = orq_tui::AgentSetting { harness: "claude".into(), model: "opus".into() };
        backend.save_settings(&none, &reviewer).unwrap();

        let view = backend.load_settings();

        assert_eq!(view.reviewer_override.as_deref(), Some("pi / gpt-6"));
        assert_eq!(view.error, None);
        assert_eq!(std::fs::read_to_string(&config).unwrap(), text);
    }

    #[test]
    fn saving_after_an_outside_edit_is_a_conflict_not_an_overwrite() {
        let (dir, path) = ledger(&["stale"]);
        let mut backend = LedgerBackend::new(path);
        let settings = dir.join("cfg").join("orq").join("config.toml");
        backend.settings_path = Some(settings.clone());
        let none = orq_tui::AgentSetting::default();
        let opus = orq_tui::AgentSetting { harness: "claude".into(), model: "opus".into() };
        backend.save_settings(&opus, &none).unwrap();
        backend.load_settings();
        let outside = "[implementer]\nharness = \"claude\"\nprofile = \"opus\"\n[reviewer]\nharness = \"pi\"\nprofile = \"gpt\"\n";
        std::fs::write(&settings, outside).unwrap();

        let sonnet = orq_tui::AgentSetting { harness: "claude".into(), model: "sonnet".into() };
        let result = backend.save_settings(&sonnet, &none);

        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), outside);
    }

    #[test]
    fn a_rejected_value_does_not_let_a_later_save_overwrite_an_outside_edit() {
        let (dir, path) = ledger(&["rejected-then-stale"]);
        let mut backend = LedgerBackend::new(path);
        let settings = dir.join("cfg").join("orq").join("config.toml");
        backend.settings_path = Some(settings.clone());
        let none = orq_tui::AgentSetting::default();
        let opus = orq_tui::AgentSetting { harness: "claude".into(), model: "opus".into() };
        backend.save_settings(&opus, &none).unwrap();
        backend.load_settings();
        let bad = orq_tui::AgentSetting { harness: "bad\nname".into(), model: "x".into() };
        assert!(backend.save_settings(&bad, &none).is_err());
        let outside = "[implementer]\nharness = \"pi\"\nprofile = \"gpt\"\n";
        std::fs::write(&settings, outside).unwrap();

        let sonnet = orq_tui::AgentSetting { harness: "claude".into(), model: "sonnet".into() };
        let result = backend.save_settings(&sonnet, &none);

        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), outside);
    }

    #[test]
    fn promoting_several_features_in_a_row_saves_each_one() {
        let (dir, path) = ledger(&["a", "b", "c"]);
        let mut backend = LedgerBackend::new(path.clone());
        backend.load().unwrap();

        let outcomes: Vec<bool> =
            ["a", "b", "c"].iter().map(|n| matches!(backend.promote(n), PromoteOutcome::Saved)).collect();

        assert_eq!(outcomes, vec![true, true, true]);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches(r#""status":"pending""#).count(), 3, "{text}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_external_edit_after_the_last_load_is_still_a_conflict() {
        let (dir, path) = ledger(&["a", "b"]);
        let mut backend = LedgerBackend::new(path.clone());
        backend.load().unwrap();
        std::fs::write(&path, r#"[{"featureName":"a","status":"draft"},{"featureName":"b","status":"draft"} ]"#).unwrap();

        let outcome = backend.promote("a");

        assert!(matches!(outcome, PromoteOutcome::Failed { .. }));
        let _ = std::fs::remove_dir_all(dir);
    }

    fn fields(name: &str) -> orq_tui::FeatureFields {
        orq_tui::FeatureFields { name: name.into(), ..Default::default() }
    }

    #[test]
    fn a_file_created_after_an_absent_load_is_a_conflict_not_an_append() {
        let (dir, path) = ledger(&["x"]);
        std::fs::remove_file(&path).unwrap();
        let mut backend = LedgerBackend::new(path.clone());
        assert!(backend.load().is_err());
        let outside = r#"[{"featureName":"theirs","status":"draft"}]"#;
        std::fs::write(&path, outside).unwrap();

        let outcome = backend.add_feature(&fields("mine"));

        assert!(matches!(outcome, orq_tui::FormSaveOutcome::Conflict { .. }), "{outcome:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), outside);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_write_leaves_the_bytes_alone_and_a_retry_succeeds() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, path) = ledger(&["a"]);
        let mut backend = LedgerBackend::new(path.clone());
        backend.load().unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        // Root and DAC-override environments can still write into a 0555
        // directory; the permission fault cannot be injected there.
        let probe = dir.join(".probe");
        if std::fs::File::create(&probe).is_ok() {
            let _ = std::fs::remove_file(&probe);
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
            let _ = std::fs::remove_dir_all(dir);
            return;
        }

        let first = backend.add_feature(&fields("b"));

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(first, orq_tui::FormSaveOutcome::Failed { .. }), "{first:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        let retry = backend.add_feature(&fields("b"));
        assert!(matches!(retry, orq_tui::FormSaveOutcome::Saved), "{retry:?}");
        assert!(std::fs::read_to_string(&path).unwrap().contains(r#""b""#));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn feature_runs_names_a_run_of_several_features_once_for_each_of_them() {
        let fixture = orq_test_support::GitFixture::new();
        let root = orq_test_support::process_temp_dir().join(format!("orq-backend-group-runs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = orq_orchestrator::RunStore::new(&root);
        let project = orq_git::resolve_project(fixture.root()).unwrap();
        let record = orq_orchestrator::RunRecord {
            delivery: Default::default(),
            run_id: "run-1".into(),
            project_id: crate::pipeline::project_id(&project),
            feature_id: "COM-01".into(),
            remote: "origin".into(),
            provider: "github".into(),
            target_branch: "main".into(),
            base_sha: "abc".into(),
            branch: "orq/run-1".into(),
            worktree: std::path::PathBuf::from("/tmp/w"),
            repository: String::new(),
            profiles: std::collections::BTreeMap::new(),
        };
        store.create(&record).unwrap();
        orq_orchestrator::record_group(&store, &record, &["COM-01".to_string(), "COM-02".to_string()]).unwrap();
        let (dir, path) = ledger(&["a"]);
        let mut backend = LedgerBackend::new(path);
        backend.repo_root = Some(fixture.root().to_path_buf());
        backend.state_root_override = Some(root.clone());

        let rows = orq_tui::BrowserBackend::feature_runs(&mut backend);
        let listed = orq_tui::BrowserBackend::load_runs(&mut backend).unwrap();

        let named: Vec<(&str, &str)> = rows.iter().map(|row| (row.run_id.as_str(), row.feature.as_str())).collect();
        assert_eq!(named, [("run-1", "COM-01"), ("run-1", "COM-02")]);
        assert_eq!(listed.len(), 1, "the Orchestrations tab still lists the run once: {listed:?}");
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn accepting_a_run_that_has_not_failed_is_refused_by_the_ledger_backend() {
        let root = orq_test_support::process_temp_dir().join(format!("orq-backend-accept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = orq_orchestrator::RunStore::new(&root);
        let record = orq_orchestrator::RunRecord {
            delivery: Default::default(),
            run_id: "run-1".into(),
            project_id: "p".into(),
            feature_id: "COM-01".into(),
            remote: "origin".into(),
            provider: "github".into(),
            target_branch: "main".into(),
            base_sha: "abc".into(),
            branch: "orq/run-1".into(),
            worktree: std::path::PathBuf::from("/tmp/w"),
            repository: String::new(),
            profiles: std::collections::BTreeMap::new(),
        };
        store.create(&record).unwrap();
        let (dir, path) = ledger(&["a"]);
        let mut backend = LedgerBackend::new(path);
        backend.state_root_override = Some(root.clone());

        let err = orq_tui::BrowserBackend::accept_run(&mut backend, "run-1").unwrap_err();

        assert!(err.contains("only a failed run can be accepted"), "{err}");
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn accepting_a_merge_local_run_from_the_browser_completes_its_feature_in_the_ledger() {
        let root = orq_test_support::process_temp_dir().join(format!("orq-backend-accept-merge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let git = |dir: &std::path::Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "-C"])
                .arg(dir)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "base"]);
        let base = git(&repo, &["rev-parse", "HEAD"]);
        let worktree = root.join("worktree");
        git(&repo, &["worktree", "add", "-q", "-b", "fix--COM-02", worktree.to_str().unwrap()]);
        std::fs::write(worktree.join("mine.txt"), "mine\n").unwrap();
        git(&worktree, &["add", "."]);
        git(&worktree, &["commit", "-q", "-m", "mine"]);
        let store = orq_orchestrator::RunStore::new(&root.join("state"));
        let record = orq_orchestrator::RunRecord {
            delivery: orq_core::project_settings::Delivery::MergeLocal,
            run_id: "run-1".into(),
            project_id: "p".into(),
            feature_id: "COM-02".into(),
            remote: "origin".into(),
            provider: "github".into(),
            target_branch: "main".into(),
            base_sha: base,
            branch: "fix--COM-02".into(),
            worktree: worktree.clone(),
            repository: String::new(),
            profiles: std::collections::BTreeMap::new(),
        };
        store.start_run(&record).unwrap();
        store
            .append_event(&orq_orchestrator::Event {
                schema_version: 1,
                event_id: "e-completed".into(),
                run_id: "run-1".into(),
                project_id: "p".into(),
                feature_id: "COM-02".into(),
                kind: "run.completed".into(),
                stage: None,
                attempt: 1,
                occurred_at: "2026-11-19T10:00:00Z".into(),
                payload: serde_json::json!({ "ending": "needs_review", "reason": "the review escalated" }),
            })
            .unwrap();
        let ledger = root.join(".tdd-features.json");
        std::fs::write(&ledger, r#"[{"featureName":"COM-02","status":"in_progress"}]"#).unwrap();

        let said = crate::accept_completing_ledger(&store, "run-1", &ledger, &|_| Ok(())).unwrap();

        assert!(said.contains("merged into main"), "{said}");
        let entries: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&ledger).unwrap()).unwrap();
        assert_eq!(entries[0]["status"], "completed", "{entries}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn load_runs_lists_this_projects_runs_only() {
        use std::collections::BTreeMap;
        let fixture = orq_test_support::GitFixture::new();
        let root = orq_test_support::process_temp_dir().join(format!("orq-backend-runs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = orq_orchestrator::RunStore::new(&root);
        let project = orq_git::resolve_project(fixture.root()).unwrap();
        let mine = crate::pipeline::project_id(&project);
        let seed = |project_id: &str, run_id: &str, feature: &str| {
            let profile = |model: &str| orq_orchestrator::RoleProfile {
                harness: "claude".into(),
                model: model.into(),
                thinking: None,
            };
            let mut profiles = BTreeMap::new();
            profiles.insert("implementer".to_string(), profile("opus"));
            profiles.insert("reviewer".to_string(), profile("kimi-k3"));
            store
                .create(&orq_orchestrator::RunRecord {
                    delivery: Default::default(),
                    run_id: run_id.into(),
                    project_id: project_id.into(),
                    feature_id: feature.into(),
                    remote: "origin".into(),
                    provider: "github".into(),
                    target_branch: "main".into(),
                    base_sha: "abc".into(),
                    branch: format!("orq/{run_id}"),
                    worktree: std::path::PathBuf::from("/tmp/w"),
                    repository: String::new(),
                    profiles,
                })
                .unwrap();
        };
        seed(&mine, "run-1", "COM-01");
        seed("other-project", "run-2", "COM-02");
        let (dir, path) = ledger(&["a"]);
        let mut backend = LedgerBackend::new(path);
        backend.repo_root = Some(fixture.root().to_path_buf());
        backend.state_root_override = Some(root.clone());

        let rows = orq_tui::BrowserBackend::load_runs(&mut backend).unwrap();

        assert_eq!(
            rows,
            vec![orq_tui::RunRow {
                run_id: "run-1".into(),
                feature: "COM-01".into(),
                status: "running".into(),
                stage: None,
                implementer_model: Some("opus".into()),
                reviewer_model: Some("kimi-k3".into()),
                has_review_link: false,
                reason: None,
            }]
        );
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A run in `root` for the fixture's project whose recorded process is long gone.
    fn seed_run_with_dead_process(root: &std::path::Path, repo: &std::path::Path, run_id: &str) {
        seed_run_with_process(root, repo, run_id, 4_294_967_294);
    }

    /// A run in `root` for the fixture's project that was launched by process `pid`.
    fn seed_run_with_process(root: &std::path::Path, repo: &std::path::Path, run_id: &str, pid: u64) {
        let store = orq_orchestrator::RunStore::new(root);
        let project = orq_git::resolve_project(repo).unwrap();
        let project_id = crate::pipeline::project_id(&project);
        store
            .create(&orq_orchestrator::RunRecord {
                delivery: Default::default(),
                run_id: run_id.into(),
                project_id: project_id.clone(),
                feature_id: "COM-01".into(),
                remote: "origin".into(),
                provider: "github".into(),
                target_branch: "main".into(),
                base_sha: "abc".into(),
                branch: format!("orq/{run_id}"),
                worktree: std::path::PathBuf::from("/tmp/w"),
                repository: String::new(),
                profiles: std::collections::BTreeMap::new(),
            })
            .unwrap();
        store
            .append_event(&orq_orchestrator::Event {
                schema_version: 1,
                event_id: "e-launched".into(),
                run_id: run_id.into(),
                project_id,
                feature_id: "COM-01".into(),
                kind: "run.launched".into(),
                stage: None,
                attempt: 1,
                occurred_at: "2026-11-02T00:00:00Z".into(),
                payload: serde_json::json!({"pid": pid}),
            })
            .unwrap();
    }

    #[test]
    fn load_runs_shows_a_run_whose_process_is_gone_as_failed() {
        let fixture = orq_test_support::GitFixture::new();
        let root = orq_test_support::process_temp_dir().join(format!("orq-backend-dead-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        seed_run_with_dead_process(&root, fixture.root(), "run-dead");
        let (dir, path) = ledger(&["a"]);
        let mut backend = LedgerBackend::new(path);
        backend.repo_root = Some(fixture.root().to_path_buf());
        backend.state_root_override = Some(root.clone());

        let rows = orq_tui::BrowserBackend::load_runs(&mut backend).unwrap();

        assert_eq!(rows.iter().map(|r| r.status.as_str()).collect::<Vec<_>>(), ["failed"]);
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Load the runs of a backend whose state lives in `root`, for the fixture's repository.
    fn load_rows(root: &std::path::Path, repo: &std::path::Path) -> Vec<String> {
        let (dir, path) = ledger(&["a"]);
        let mut backend = LedgerBackend::new(path);
        backend.repo_root = Some(repo.to_path_buf());
        backend.state_root_override = Some(root.to_path_buf());
        let rows = orq_tui::BrowserBackend::load_runs(&mut backend).unwrap();
        let _ = std::fs::remove_dir_all(dir);
        rows.into_iter().map(|r| r.status).collect()
    }

    #[test]
    fn load_runs_leaves_a_run_with_a_live_process_running_and_records_nothing() {
        let fixture = orq_test_support::GitFixture::new();
        let root = orq_test_support::process_temp_dir().join(format!("orq-backend-live-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        seed_run_with_process(&root, fixture.root(), "run-live", u64::from(std::process::id()));

        assert_eq!(load_rows(&root, fixture.root()), ["running"]);

        let events = orq_orchestrator::RunStore::new(&root).events("run-live").unwrap();
        assert!(events.iter().all(|e| e.kind != "run.failed"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn load_runs_shows_a_pause_requested_run_by_liveness_of_its_process() {
        let fixture = orq_test_support::GitFixture::new();
        let root = orq_test_support::process_temp_dir().join(format!("orq-backend-pause-requested-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        seed_run_with_process(&root, fixture.root(), "run-live", u64::from(std::process::id()));
        seed_run_with_dead_process(&root, fixture.root(), "run-dead");
        let store = orq_orchestrator::RunStore::new(&root);
        orq_orchestrator::request_pause(&store, "run-live").unwrap();
        orq_orchestrator::request_pause(&store, "run-dead").unwrap();

        let mut rows = load_rows(&root, fixture.root());
        rows.sort();

        assert_eq!(rows, ["failed", "pause_requested"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn load_runs_still_lists_a_dead_run_when_recording_its_failure_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = orq_test_support::GitFixture::new();
        let root = orq_test_support::process_temp_dir().join(format!("orq-backend-unwritable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        seed_run_with_dead_process(&root, fixture.root(), "run-dead");
        let log = root.join("runs").join("run-dead").join("events.jsonl");
        std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o444)).unwrap();
        if std::fs::OpenOptions::new().append(true).open(&log).is_ok() {
            eprintln!("skipped: the event log is still writable (running with write privileges)");
            let _ = std::fs::remove_dir_all(root);
            return;
        }

        // The row is kept (as the run is on record) rather than dropped or failing the listing.
        assert_eq!(load_rows(&root, fixture.root()).len(), 1);

        let _ = std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o644));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn resume_check_treats_a_run_whose_process_died_as_stopped() {
        let fixture = orq_test_support::GitFixture::new();
        let root = orq_test_support::process_temp_dir().join(format!("orq-backend-resume-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        seed_run_with_dead_process(&root, fixture.root(), "run-dead");
        let (dir, path) = ledger(&["a"]);
        let mut backend = LedgerBackend::new(path);
        backend.repo_root = Some(fixture.root().to_path_buf());
        backend.state_root_override = Some(root.clone());

        let checked = orq_tui::BrowserBackend::resume_check(&mut backend, "run-dead");

        // Not "did not stop": the dead process was recorded as a failure first.
        assert!(!checked.unwrap_err().contains("may still be running"));
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn resume_check_refuses_a_failed_run_the_group_resume_would_refuse() {
        let fixture = orq_test_support::GitFixture::new();
        let root = orq_test_support::process_temp_dir().join(format!("orq-backend-resume-refuse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // The seeded run's worktree (/tmp/w) is not on disk.
        seed_run_with_dead_process(&root, fixture.root(), "run-dead");
        let (dir, path) = ledger(&["a"]);
        let mut backend = LedgerBackend::new(path);
        backend.repo_root = Some(fixture.root().to_path_buf());
        backend.state_root_override = Some(root.clone());

        let checked = orq_tui::BrowserBackend::resume_check(&mut backend, "run-dead");

        let message = checked.unwrap_err();
        assert!(message.contains("no longer exists"), "{message}");
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_mcp_catalog_names_are_read_from_the_list_output() {
        let text = "outside-in-tdd-mcp@0.2.3 (python, scaffold)\n  source: /a\nproject-mcp@1.2.1 (python, scaffold)\n  source: /b\n\nproject-mcp@1.3.0 (python)\n";
        assert_eq!(super::parse_mcp_catalog(text), vec!["outside-in-tdd-mcp".to_string(), "project-mcp".to_string()]);
        assert!(super::parse_mcp_catalog("").is_empty());
    }

    /// How many times [`catalog_once_runnable`] tries a listing script that is still busy.
    const CATALOG_BUSY_ATTEMPTS: usize = 200;

    /// Runs the listing as `mcpctl_catalog_with` does, but a script that cannot be run yet because a
    /// process forked by another test still holds it open for writing ("text file busy": nothing was
    /// started) is tried again. Returns the listing's result and how long the call that ran took.
    fn catalog_once_runnable(shim: &std::path::Path,timeout: std::time::Duration) -> (Result<Vec<String>, String>, std::time::Duration) {
        catalog_once_runnable_within(shim, timeout, CATALOG_BUSY_ATTEMPTS)
    }

    fn catalog_once_runnable_within(
        shim: &std::path::Path,
        timeout: std::time::Duration,
        attempts: usize,
    ) -> (Result<Vec<String>, String>, std::time::Duration) {
        for _ in 0..attempts {
            let started = std::time::Instant::now();
            let result = super::mcpctl_catalog_with(shim, timeout);
            match &result {
                Err(message) if message.contains("ExecutableFileBusy") => std::thread::sleep(std::time::Duration::from_millis(5)),
                _ => return (result, started.elapsed()),
            }
        }
        panic!("{} was still busy (text file busy) after {attempts} attempts", shim.display());
    }

    #[test]
    fn a_catalog_listing_that_hangs_is_given_up_on_and_its_process_is_stopped() {
        use std::os::unix::fs::PermissionsExt;
        let dir = orq_test_support::process_temp_dir().join(format!("orq-mcpctl-hang-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("still-running");
        let shim = dir.join("mcpctl");
        std::fs::write(&shim, format!("#!/bin/sh\nsleep 2\ntouch {}\n", marker.display())).unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();

        let (result, took) = catalog_once_runnable(&shim, std::time::Duration::from_millis(200));

        assert!(took < std::time::Duration::from_secs(1), "took {took:?}");
        assert_eq!(result, Ok(Vec::new()));
        std::thread::sleep(std::time::Duration::from_millis(2300));
        assert!(!marker.exists(), "the listing process kept running");
    }

    #[test]
    fn a_catalog_listing_whose_child_keeps_the_output_open_is_still_given_up_on() {
        use std::os::unix::fs::PermissionsExt;
        let dir = orq_test_support::process_temp_dir().join(format!("orq-mcpctl-orphan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shim = dir.join("mcpctl");
        // The listing itself ends at once, but a background process keeps its output open.
        std::fs::write(&shim, "#!/bin/sh\nsleep 2 &\necho 'one@1.0 (x)'\n").unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();

        let (result, took) = catalog_once_runnable(&shim, std::time::Duration::from_millis(300));

        assert!(took < std::time::Duration::from_secs(1), "took {took:?}");
        assert_eq!(result, Ok(Vec::new()));
    }

    #[test]
    fn a_catalog_listing_that_answers_in_time_is_parsed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = orq_test_support::process_temp_dir().join(format!("orq-mcpctl-ok-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shim = dir.join("mcpctl");
        std::fs::write(&shim, "#!/bin/sh\necho 'one@1.0 (x)'\necho '  source: /s'\n").unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(catalog_once_runnable(&shim, std::time::Duration::from_secs(5)).0, Ok(vec!["one".to_string()]));
    }

    /// Writes an executable listing script and returns it still open for writing, so running it fails with
    /// "text file busy" until the returned file is dropped.
    fn busy_listing_script(tag: &str) -> (std::path::PathBuf, std::fs::File) {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let dir = orq_test_support::process_temp_dir().join(format!("orq-mcpctl-busy-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shim = dir.join("mcpctl");
        let mut file = std::fs::File::create(&shim).unwrap();
        file.write_all(b"#!/bin/sh\necho 'one@1.0 (x)'\n").unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        (shim, file)
    }

    #[test]
    fn a_catalog_listing_whose_script_is_busy_at_first_is_tried_again_once_it_is_released() {
        let (shim, writer) = busy_listing_script("released");
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            drop(writer);
        });

        let (result, _) = catalog_once_runnable(&shim, std::time::Duration::from_secs(5));

        releaser.join().unwrap();
        assert_eq!(result, Ok(vec!["one".to_string()]));
    }

    #[test]
    fn a_catalog_listing_whose_script_stays_busy_gives_up_naming_the_script() {
        let (shim, writer) = busy_listing_script("stuck");

        let outcome = std::panic::catch_unwind(|| catalog_once_runnable_within(&shim, std::time::Duration::from_secs(5), 3));

        drop(writer);
        let payload = outcome.expect_err("a script that never stops being busy must not be waited on for ever");
        let message = payload.downcast_ref::<String>().cloned().unwrap_or_default();
        assert!(message.contains(&shim.display().to_string()), "{message}");
    }

    #[test]
    fn launch_profiles_lists_the_repos_profiles_and_an_unknown_one_is_refused_before_spawning() {
        let fixture = orq_test_support::GitFixture::new();
        std::fs::write(
            fixture.root().join(".orq.toml"),
            "[models.zz-launch-a]\nharness = \"claude\"\nmodel = \"opus\"\n\n[models.zz-launch-b]\nharness = \"claude\"\nmodel = \"sonnet\"\n",
        )
        .unwrap();
        let (dir, path) = ledger(&["a"]);
        let mut backend = LedgerBackend::new(path);
        backend.repo_root = Some(fixture.root().to_path_buf());

        let names = orq_tui::BrowserBackend::launch_profiles(&mut backend).unwrap();
        let refused = orq_tui::BrowserBackend::launch(&mut backend, "a", "no-such-profile", "zz-launch-b");

        assert!(names.contains(&"zz-launch-a".to_string()) && names.contains(&"zz-launch-b".to_string()), "{names:?}");
        let reason = refused.unwrap_err();
        assert!(reason.contains("no-such-profile"), "{reason}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A backend on a fresh repository whose user config holds two profiles for each role and `extra`;
    /// `name` keeps its directory apart from other tests'.
    fn launch_defaults_backend(fixture: &orq_test_support::GitFixture, name: &str, extra: &str) -> (LedgerBackend, std::path::PathBuf) {
        let (dir, path) = ledger(&[name]);
        let config = dir.join("cfg").join("orq").join("config.toml");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(
            &config,
            format!("[models.first]\nharness = \"claude\"\nmodel = \"sonnet\"\n\n[models.opus]\nharness = \"claude\"\nmodel = \"opus\"\n\n[models.kimi]\nharness = \"pi\"\nmodel = \"kimi\"\n\n[models.astra]\nharness = \"pi\"\nmodel = \"openai/astra\"\n\n{extra}"),
        )
        .unwrap();
        let mut backend = LedgerBackend::new(path);
        backend.repo_root = Some(fixture.root().to_path_buf());
        backend.settings_path = Some(config);
        (backend, dir)
    }

    #[test]
    fn launch_defaults_come_from_the_implementer_and_reviewer_tables_of_the_user_config() {
        let fixture = orq_test_support::GitFixture::new();
        let (mut backend, dir) = launch_defaults_backend(
            &fixture,
            "launch-defaults-tables",
            "[implementer]\nharness = \"claude\"\nmodel = \"opus\"\n\n[reviewer]\nharness = \"pi\"\nmodel = \"openai/astra\"\n",
        );

        let defaults = orq_tui::BrowserBackend::launch_defaults(&mut backend);

        assert_eq!(defaults.implementer.as_deref(), Some("opus"));
        assert_eq!(defaults.reviewer.as_deref(), Some("astra"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn launch_defaults_prefer_the_reviewer_a_run_would_use_from_the_repos_tdd_config() {
        let fixture = orq_test_support::GitFixture::new();
        std::fs::write(
            fixture.root().join(".tdd-config.json"),
            r#"{"reviewers":{"default":{"reviewer":"pi","model":"kimi"}}}"#,
        )
        .unwrap();
        let (mut backend, dir) =
            launch_defaults_backend(&fixture, "launch-defaults-tdd", "[reviewer]\nharness = \"pi\"\nmodel = \"openai/astra\"\n");

        let defaults = orq_tui::BrowserBackend::launch_defaults(&mut backend);

        assert_eq!(defaults.reviewer.as_deref(), Some("kimi"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn launch_defaults_keep_the_other_sources_when_one_cannot_be_read() {
        let fixture = orq_test_support::GitFixture::new();
        std::fs::write(fixture.root().join(".tdd-config.json"), "not json").unwrap();
        let (mut backend, dir) = launch_defaults_backend(
            &fixture,
            "launch-defaults-unreadable",
            "[implementer]\nharness = 1\n\n[reviewer]\nharness = \"pi\"\nmodel = \"openai/astra\"\n",
        );

        let defaults = orq_tui::BrowserBackend::launch_defaults(&mut backend);

        assert_eq!(defaults.implementer, None);
        assert_eq!(defaults.reviewer.as_deref(), Some("astra"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn launch_defaults_are_empty_when_the_repository_cannot_be_resolved() {
        let fixture = orq_test_support::GitFixture::new();
        let (mut backend, dir) = launch_defaults_backend(
            &fixture,
            "launch-defaults-no-repo",
            "[implementer]\nharness = \"claude\"\nmodel = \"opus\"\n",
        );
        backend.repo_root = Some(dir.join("no-such-repository"));

        assert_eq!(orq_tui::BrowserBackend::launch_defaults(&mut backend), orq_tui::LaunchDefaults::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn launch_defaults_are_empty_when_the_model_profiles_cannot_be_read() {
        let fixture = orq_test_support::GitFixture::new();
        std::fs::write(fixture.root().join(".orq.toml"), "not [ toml").unwrap();
        let (mut backend, dir) = launch_defaults_backend(
            &fixture,
            "launch-defaults-bad-profiles",
            "[implementer]\nharness = \"claude\"\nmodel = \"opus\"\n",
        );

        assert_eq!(orq_tui::BrowserBackend::launch_defaults(&mut backend), orq_tui::LaunchDefaults::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn launch_defaults_from_the_repos_roles_survive_a_missing_user_config() {
        let fixture = orq_test_support::GitFixture::new();
        std::fs::write(
            fixture.root().join(".orq.toml"),
            "[models.zz-a]\nharness = \"claude\"\nmodel = \"opus\"\n\n[models.zz-b]\nharness = \"pi\"\nmodel = \"kimi\"\n\n[roles]\nimplementer = \"zz-a\"\nreviewer = \"zz-b\"\n",
        )
        .unwrap();
        let (mut backend, dir) = launch_defaults_backend(&fixture, "launch-defaults-no-user-config", "");
        backend.settings_path = Some(dir.join("no-such-config.toml"));

        let defaults = orq_tui::BrowserBackend::launch_defaults(&mut backend);

        assert_eq!(defaults.implementer.as_deref(), Some("zz-a"));
        assert_eq!(defaults.reviewer.as_deref(), Some("zz-b"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn launch_defaults_are_empty_when_the_project_is_not_known() {
        let (dir, path) = ledger(&["launch-defaults-unknown"]);
        let mut backend = LedgerBackend::new(path);
        backend.repo_root = None;

        assert_eq!(orq_tui::BrowserBackend::launch_defaults(&mut backend), orq_tui::LaunchDefaults::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_review_has_a_link_when_a_run_of_this_project_recorded_a_review_url() {
        let inbox = |run_id: &str| orq_core::review_inbox::InboxRow {
            run_id: run_id.into(),
            feature: "COM-01".into(),
            project: "orq-cli".into(),
            current: true,
            status: "ready".into(),
            risk: "low".into(),
            fixed_risk: None,
            stale: false,
            generated_at: None,
        };
        let run = |run_id: &str, url: Option<&str>| orq_orchestrator::RunListing {
            run_id: run_id.into(),
            feature_id: "COM-01".into(),
            members: vec!["COM-01".into()],
            phase: orq_orchestrator::RunPhase::Failed,
            stage: None,
            reason: None,
            implementer_model: None,
            reviewer_model: None,
            review_url: url.map(str::to_string),
            mcp_notes: Vec::new(),
            resumed_as: None,
            unattended: false,
        };
        let runs = [run("run-1", Some("https://example.test/mr/1")), run("run-2", None)];

        let rows = crate::reviews_with_links(vec![inbox("run-1"), inbox("run-2"), inbox("run-other")], Some(&runs));

        let linked: Vec<(&str, bool)> = rows.iter().map(|row| (row.run_id.as_str(), row.has_link)).collect();
        assert_eq!(linked, vec![("run-1", true), ("run-2", false), ("run-other", false)]);
    }

    #[test]
    fn a_review_of_another_project_has_no_link_even_when_its_run_id_matches_a_local_run() {
        let inbox = |current: bool| orq_core::review_inbox::InboxRow {
            run_id: "run-1".into(),
            feature: "COM-01".into(),
            project: "orq-cli".into(),
            current,
            status: "ready".into(),
            risk: "low".into(),
            fixed_risk: None,
            stale: false,
            generated_at: None,
        };
        let runs = [orq_orchestrator::RunListing {
            run_id: "run-1".into(),
            feature_id: "COM-01".into(),
            members: vec!["COM-01".into()],
            phase: orq_orchestrator::RunPhase::Failed,
            stage: None,
            reason: None,
            implementer_model: None,
            reviewer_model: None,
            review_url: Some("https://example.test/mr/1".into()),
            mcp_notes: Vec::new(),
            resumed_as: None,
            unattended: false,
        }];

        let rows = crate::reviews_with_links(vec![inbox(true), inbox(false)], Some(&runs));

        assert_eq!(rows.iter().map(|row| row.has_link).collect::<Vec<_>>(), vec![true, false]);
    }

    #[test]
    fn reviews_are_still_listed_without_links_when_the_runs_could_not_be_listed() {
        let inbox = |run_id: &str| orq_core::review_inbox::InboxRow {
            run_id: run_id.into(),
            feature: "COM-01".into(),
            project: "orq-cli".into(),
            current: true,
            status: "ready".into(),
            risk: "low".into(),
            fixed_risk: None,
            stale: false,
            generated_at: None,
        };

        let rows = crate::reviews_with_links(vec![inbox("run-1"), inbox("run-2")], None);

        assert_eq!(rows.iter().map(|row| (row.run_id.as_str(), row.has_link)).collect::<Vec<_>>(), vec![("run-1", false), ("run-2", false)]);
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
    fn a_launched_run_gets_a_pane_that_is_recorded_and_a_herdr_failure_leaves_the_run_alone() {
        let root = orq_test_support::process_temp_dir().join(format!("orq-attach-pane-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = orq_orchestrator::RunStore::new(&root);
        let record = orq_orchestrator::RunRecord {
            delivery: Default::default(),
            run_id: "run-9".into(),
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
        let repo = std::path::Path::new("/repo");
        let log = std::path::Path::new("/state/logs/run-9/runner.log");

        let herdr = FakeHerdr { calls: Default::default(), fail: false };
        crate::attach_pane(&herdr, &store, Some("w1"), repo, "run-9", log, std::time::Duration::ZERO).unwrap();
        let pane = orq_orchestrator::run_pane(&store, "run-9").unwrap().unwrap();
        assert_eq!((pane.workspace_id.as_str(), pane.tab_id.as_str(), pane.pane_id.as_str()), ("w1", "w1:t2", "w1:p5"));
        assert!(herdr.calls.borrow()[0].contains(&"orq run-9".to_string()));

        let down = FakeHerdr { calls: Default::default(), fail: true };
        let err = crate::attach_pane(&down, &store, Some("w1"), repo, "run-9", log, std::time::Duration::ZERO).unwrap_err();
        assert!(err.contains("herdr is not running"), "{err}");

    }

    #[test]
    fn the_pane_waits_for_the_runner_to_register_the_run_and_says_when_it_never_does() {
        let root = orq_test_support::process_temp_dir().join(format!("orq-attach-late-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = orq_orchestrator::RunStore::new(&root);
        let repo = std::path::Path::new("/repo");
        let log = std::path::Path::new("/state/logs/run-3/runner.log");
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
        crate::attach_pane(&herdr, &store, Some("w1"), repo, "run-3", log, std::time::Duration::from_secs(10)).unwrap();
        late.join().unwrap();
        assert!(orq_orchestrator::run_pane(&store, "run-3").unwrap().is_some());

        let err = crate::attach_pane(&herdr, &store, Some("w1"), repo, "run-never", log, std::time::Duration::from_millis(200))
            .unwrap_err();
        assert!(err.contains("opened") && err.contains("did not register within 200ms"), "{err}");
    }

    #[test]
    fn a_registration_wait_that_runs_out_tells_the_user_the_bound_and_that_the_run_continues() {
        let root = orq_test_support::process_temp_dir().join(format!("orq-attach-bound-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = orq_orchestrator::RunStore::new(&root);
        let repo = std::path::Path::new("/repo");
        let log = std::path::Path::new("/state/logs/run-x/runner.log");
        let herdr = FakeHerdr { calls: Default::default(), fail: false };

        let err = crate::attach_pane(&herdr, &store, Some("w1"), repo, "run-x", log, std::time::Duration::from_millis(200))
            .unwrap_err();

        assert!(err.contains("within 200ms"), "the bound is named: {err}");
        assert!(err.contains("run continues"), "{err}");
        assert!(err.contains("run-x"), "{err}");
        assert_eq!(crate::describe_wait(std::time::Duration::from_secs(10)), "10s");
        assert_eq!(crate::describe_wait(std::time::Duration::from_millis(1500)), "1.5s");
    }

    #[test]
    fn a_thread_launch_reports_nothing_while_it_works_and_its_result_once_it_is_done() {
        use super::ThreadLaunch;
        use orq_tui::LaunchJob;
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let mut job = ThreadLaunch::spawn(move || {
            gate.recv().unwrap();
            Ok("run-1".to_string())
        });
        assert_eq!(job.poll(), None, "still working");
        release.send(()).unwrap();
        let mut result = None;
        for _ in 0..200 {
            result = job.poll();
            if result.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(result, Some(Ok("run-1".to_string())));
    }

    #[test]
    fn a_thread_launch_that_panics_reports_a_failure_instead_of_hanging() {
        use super::ThreadLaunch;
        use orq_tui::LaunchJob;
        let mut job = ThreadLaunch::spawn(|| panic!("boom"));
        let mut result = None;
        for _ in 0..200 {
            result = job.poll();
            if result.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(matches!(result, Some(Err(_))), "{result:?}");
    }

    #[test]
    fn launches_in_sequence_run_one_after_another_and_a_failure_does_not_stop_the_rest() {
        use super::ThreadLaunch;
        use orq_tui::LaunchJob;
        use std::sync::{Arc, Mutex};
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        let first = {
            let log = Arc::clone(&log);
            move || {
                log.lock().unwrap().push("1 start".into());
                std::thread::sleep(std::time::Duration::from_millis(60));
                log.lock().unwrap().push("1 end".into());
                Err("cannot start".to_string())
            }
        };
        let second = {
            let log = Arc::clone(&log);
            move || {
                log.lock().unwrap().push("2 start".into());
                Ok("run-2".to_string())
            }
        };
        let works: Vec<Box<dyn FnOnce() -> Result<String, String> + Send>> = vec![Box::new(first), Box::new(second)];

        let mut jobs = ThreadLaunch::spawn_in_sequence(works);

        let mut results = vec![None, None];
        for _ in 0..300 {
            for (slot, job) in results.iter_mut().zip(jobs.iter_mut()) {
                if slot.is_none() {
                    *slot = job.poll();
                }
            }
            if results.iter().all(Option::is_some) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(*log.lock().unwrap(), ["1 start", "1 end", "2 start"]);
        assert_eq!(results, vec![Some(Err("cannot start".to_string())), Some(Ok("run-2".to_string()))]);
    }

    struct ScriptHerdr(std::cell::RefCell<Vec<Result<String, String>>>);

    impl orq_herdr::HerdrCli for ScriptHerdr {
        fn run(&self, _args: &[String]) -> Result<String, String> {
            self.0.borrow_mut().remove(0)
        }
    }

    #[test]
    fn focusing_a_run_needs_a_recorded_pane_and_tells_a_gone_pane_from_a_broken_herdr() {
        let root = orq_test_support::process_temp_dir().join(format!("orq-focus-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = orq_orchestrator::RunStore::new(&root);
        let record = orq_orchestrator::RunRecord {
            delivery: Default::default(),
            run_id: "run-1".into(),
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
        let herdr = |replies: Vec<Result<String, String>>| ScriptHerdr(std::cell::RefCell::new(replies));

        let none = crate::focus_run(&herdr(vec![]), &store, "run-1");
        assert!(matches!(none, orq_tui::PaneFocus::Missing(reason) if reason.contains("no Herdr pane")));

        let pane = orq_orchestrator::PaneRef { workspace_id: "w1".into(), tab_id: "w1:t2".into(), pane_id: "w1:p5".into() };
        orq_orchestrator::record_pane(&store, "run-1", &pane).unwrap();

        assert_eq!(crate::focus_run(&herdr(vec![Ok("{}".into()), Ok("{}".into())]), &store, "run-1"), orq_tui::PaneFocus::Focused);
        let gone = crate::focus_run(&herdr(vec![Err("tab_not_found: tab w1:t2 not found".into())]), &store, "run-1");
        assert!(matches!(gone, orq_tui::PaneFocus::Missing(reason) if reason.contains("no longer exists")));
        let down = crate::focus_run(&herdr(vec![Err("server_not_running: no herdr server".into())]), &store, "run-1");
        assert!(matches!(down, orq_tui::PaneFocus::Failed(reason) if reason.contains("no herdr server")));
        let unknown = crate::focus_run(&herdr(vec![]), &store, "no-such-run");
        assert!(matches!(unknown, orq_tui::PaneFocus::Failed(_)));
    }

    #[test]
    fn reopening_a_run_pane_follows_its_runner_log_and_records_the_new_pane() {
        let root = orq_test_support::process_temp_dir().join(format!("orq-reopen-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = orq_orchestrator::RunStore::new(&root);
        let record = orq_orchestrator::RunRecord {
            delivery: Default::default(),
            run_id: "run-1".into(),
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
        std::fs::create_dir_all(root.join("logs/run-1")).unwrap();
        std::fs::write(root.join("logs/run-1/runner.log"), "log\n").unwrap();
        let created = r#"{"result":{"root_pane":{"pane_id":"w1:p9","tab_id":"w1:t8","workspace_id":"w1"}}}"#;
        let herdr = ScriptHerdr(std::cell::RefCell::new(vec![Ok(created.into()), Ok("{}".into())]));

        let outcome = crate::reopen_run(&herdr, &store, None, std::path::Path::new("/repo"), &root, "run-1");

        assert_eq!(outcome, orq_tui::PaneFocus::Focused);
        let pane = orq_orchestrator::run_pane(&store, "run-1").unwrap().unwrap();
        assert_eq!(pane.pane_id, "w1:p9");

        let down = ScriptHerdr(std::cell::RefCell::new(vec![Err("server_not_running: no herdr server".into())]));
        let failed = crate::reopen_run(&down, &store, None, std::path::Path::new("/repo"), &root, "run-1");
        assert!(matches!(failed, orq_tui::PaneFocus::Failed(reason) if reason.contains("no herdr server")));
    }

    #[test]
    fn reopening_a_run_without_a_runner_log_opens_nothing_and_says_why() {
        let root = orq_test_support::process_temp_dir().join(format!("orq-reopen-nolog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = orq_orchestrator::RunStore::new(&root);
        let herdr = ScriptHerdr(std::cell::RefCell::new(vec![]));

        let outcome = crate::reopen_run(&herdr, &store, None, std::path::Path::new("/repo"), &root, "run-1");

        assert!(matches!(outcome, orq_tui::PaneFocus::Failed(reason) if reason.contains("no log")));
    }

    #[test]
    fn reopening_a_foreground_run_without_a_runner_log_follows_its_newest_stage_log() {
        let root = orq_test_support::process_temp_dir().join(format!("orq-reopen-foreground-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let logs = root.join("logs/run-1");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join("implement.log"), "a\n").unwrap();
        std::fs::write(logs.join("gate.log"), "b\n").unwrap();
        std::fs::write(logs.join("implement.done"), "").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        std::fs::File::options().write(true).open(logs.join("implement.log")).unwrap().set_modified(old).unwrap();
        let store = orq_orchestrator::RunStore::new(&root);
        let record = orq_orchestrator::RunRecord {
            delivery: Default::default(),
            run_id: "run-1".into(),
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
        let herdr = RecordHerdr(std::cell::RefCell::new(vec![]));

        let outcome = crate::reopen_run(&herdr, &store, None, std::path::Path::new("/repo"), &root, "run-1");

        assert_eq!(outcome, orq_tui::PaneFocus::Focused);
        let pane = orq_orchestrator::run_pane(&store, "run-1").unwrap().unwrap();
        assert_eq!(pane.pane_id, "w1:p9");
        let calls = herdr.0.borrow().iter().flatten().cloned().collect::<Vec<_>>().join(" ");
        assert!(calls.contains("gate.log"), "{calls}");
        assert!(!calls.contains("implement.log"), "{calls}");
    }

    struct RecordHerdr(std::cell::RefCell<Vec<Vec<String>>>);

    impl orq_herdr::HerdrCli for RecordHerdr {
        fn run(&self, args: &[String]) -> Result<String, String> {
            let mut calls = self.0.borrow_mut();
            calls.push(args.to_vec());
            if calls.len() == 1 {
                Ok(r#"{"result":{"root_pane":{"pane_id":"w1:p9","tab_id":"w1:t8","workspace_id":"w1"}}}"#.into())
            } else {
                Ok("{}".into())
            }
        }
    }

    #[test]
    fn reopening_opens_a_tab_on_the_project_that_tails_the_runner_log_and_reports_an_unrecorded_pane() {
        let root = orq_test_support::process_temp_dir().join(format!("orq-reopen-cmds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("logs/run-1")).unwrap();
        std::fs::write(root.join("logs/run-1/runner.log"), "log\n").unwrap();
        let store = orq_orchestrator::RunStore::new(&root);
        let herdr = RecordHerdr(Default::default());

        // The run was never registered, so the new pane cannot be recorded.
        let outcome = crate::reopen_run(&herdr, &store, Some("w1"), std::path::Path::new("/repo"), &root, "run-1");

        assert!(matches!(outcome, orq_tui::PaneFocus::Failed(reason) if reason.contains("not recorded")));
        let calls = herdr.0.borrow();
        assert_eq!(calls[0][..2], ["tab".to_string(), "create".to_string()]);
        assert!(calls[0].iter().any(|a| a == "/repo") && calls[0].iter().any(|a| a == "orq run-1"), "{calls:?}");
        assert_eq!(calls[1][..3], ["pane".to_string(), "run".to_string(), "w1:p9".to_string()]);
        let log = root.join("logs/run-1/runner.log").display().to_string();
        assert!(calls[1][3].contains(&log), "{calls:?}");
    }

    #[test]
    fn a_runs_review_link_goes_to_the_action_and_an_absent_link_says_why() {
        let root = orq_test_support::process_temp_dir().join(format!("orq-review-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = orq_orchestrator::RunStore::new(&root);
        let record = orq_orchestrator::RunRecord {
            delivery: Default::default(),
            run_id: "run-1".into(),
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
        let act = |url: &str| -> Result<String, String> { Ok(format!("did {url}")) };

        let none = crate::with_review_link(&store, "p", "run-1", &act);
        assert!(matches!(none, Err(reason) if reason.contains("no review request yet")));
        let other_project = crate::with_review_link(&store, "q", "run-1", &act);
        assert!(other_project.is_err());

        store
            .append_event(&orq_orchestrator::Event {
                schema_version: 1,
                event_id: "e-review".into(),
                run_id: "run-1".into(),
                project_id: "p".into(),
                feature_id: "COM-01".into(),
                kind: "review.created".into(),
                stage: None,
                attempt: 1,
                occurred_at: "2026-11-02T00:00:00Z".into(),
                payload: serde_json::json!({"url": "https://example.test/pr/7"}),
            })
            .unwrap();

        assert_eq!(crate::with_review_link(&store, "p", "run-1", &act), Ok("did https://example.test/pr/7".to_string()));
        let failing = |_: &str| -> Result<String, String> { Err("no clipboard tool found".into()) };
        assert_eq!(crate::with_review_link(&store, "p", "run-1", &failing), Err("no clipboard tool found".to_string()));
    }

    #[test]
    fn only_an_absolute_http_or_https_url_with_a_host_is_acted_on() {
        let act = |url: &str| -> Result<String, String> { Ok(format!("did {url}")) };
        for good in ["https://example.test/pr/7", "http://host/x", "HTTPS://Host:8443/x?y#z", "https://user@host/x", "https://[::1]:80/x"] {
            assert_eq!(crate::with_checked_url(good, &act), Ok(format!("did {good}")));
        }
        for bad in ["", "/etc/passwd", "file:///etc/passwd", "--help", "-x", "javascript:alert(1)", "https://", "https:///nohost", "ssh://host/x", "https://a b/c", "https://host/\nx", "https://user@/x", "https://:443/x", "https://[invalid]/x", "https://host:port/x", "https://@/x"] {
            let got = crate::with_checked_url(bad, &act);
            assert!(matches!(&got, Err(reason) if reason.contains("not a web link")), "{bad:?} gave {got:?}");
        }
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
