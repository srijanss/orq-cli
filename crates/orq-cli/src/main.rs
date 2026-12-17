use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod doctor;
mod features_cmd;
mod pipeline;
mod process_group;
mod progress;
mod project_cmd;
mod push;
mod queue;
mod remote_launch;
mod remote_passkey;
mod remote_serve;
mod review;
mod run_cmd;
mod run_evidence;
mod settings_cmd;
mod snapshots;
mod storage;
mod worktree;

use doctor::{doctor_herdr, herdr_version};
use features_cmd::{
    feature_add, feature_edit, feature_kind, feature_set_status, features, features_archive,
    kind_root, ledger_error_text, project_inspect,
};
use run_cmd::{
    checked_design_agents, run, run_discard, run_merge, run_needs_input, run_needs_input_send,
    run_pause, run_push_send, run_resume, run_stop, run_switch, runs, without_detach_flag,
    RUN_VALUE_FLAGS,
};
use settings_cmd::{
    agents_of, load_machine_run_limits, load_model_config, models, project_agents, project_settings,
};

const USAGE: &str = "usage: orq --version | orq project inspect [--cwd <path>] | orq project setup --repo <path> [--language rust|python|js] [--yes] [--no-check] | orq project new <name> [--dir <parent>] [--language rust|python|js] [--yes] [--no-check] | orq features --repo <path> | orq features archive --repo <path> [--keep <N>] [--dry-run] | orq feature set-status --repo <path> --id <name> --status pending [--reopen] | orq feature add --repo <path> --name <name> [--description <text>] [--depends-on <name>]... [--parallelizable yes|no] [--quick-fix yes|no] [--test-file <path>] [--target-file <path>]... | orq feature edit --repo <path> --name <name> [same field flags as add] | orq feature kind --repo <path> --id <name> frontend|standard | orq models --repo <path> | orq runs --repo <path> [--json] | orq review build <run-id> --repo <path> --feature <id> --base <rev> [--head <rev>] [--review-input <file>] | orq review show <run-id> [--json] | orq review backfill | orq storage status|list|prune [--dry-run]|maintain | orq snapshots list [--project <path>] | orq snapshots diff <snapshot> [--repo <path>] | orq snapshots restore <snapshot> [--repo <path>] [--yes] | orq queue list [--json]|add <feature>...|remove <feature>|pause|resume --repo <path> | orq worktree list|remove --repo <path> [<branch>] [--yes] [--force] | orq push --repo <path> [--branch <target>] [--yes] |orq run merge <run-id> --set-aside [--no-ci-check] [--detach [--in-herdr]] [--repo <path>] | orq run --repo <path> (--feature <id> | --group <id,id,...>) --remote <name> --target <branch> [--delivery review|merge-local] [--detach [--in-herdr] | --check] | orq serve [--repo <path>] [--listen <addr:port>] [--passkey-host <name> [--no-loopback-token]] [--upgrade-now] | orq serve restart (--when-idle | --now [--force]) | orq serve install [--repo <path>] [--listen <addr:port>] [--passkey-host <name> [--no-loopback-token]] | orq serve status | orq serve uninstall | orq remote passkey list | orq remote passkey remove <label> | orq doctor herdr [--cwd <path>] | orq design review --repo <path> --feature <name> | orq design benchmark --repo <path> --cases <dir> [--agent <harness>/<model>[:effort]] [--repeat <1-5>]";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let word = |index: usize| args.get(index).and_then(|arg| arg.to_str());

    match (word(0), word(1)) {
        (Some("--version"), None) => {
            println!("orq {}", remote_serve::BUILD);
            ExitCode::SUCCESS
        }
        (Some("project"), Some("inspect")) => project_inspect(&args[2..]),
        (Some("project"), Some("setup")) => project_cmd::project_setup(&args[2..]),
        (Some("project"), Some("new")) => project_cmd::project_new(&args[2..]),
        (Some("features"), Some("archive")) => features_archive(&args[2..]),
        (Some("features"), _) => features(&args[1..]),
        (Some("models"), _) => models(&args[1..]),
        (Some("runs"), _) => runs(&args[1..]),
        (Some("review"), _) => review::review(&args[1..]),
        (Some("remote"), Some("serve")) => {
            group_error(remote_serve::REMOTE_SERVE_REMOVED.to_string())
        }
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
        (Some("run"), Some("resume"))
            if args
                .get(2)
                .is_some_and(|a| !a.to_string_lossy().starts_with("-")) =>
        {
            run_resume(&args[2..], false)
        }
        (Some("run"), Some("merge")) => run_merge(&args[2..]),
        (Some("run"), _) => run(&args[1..]),
        (Some("doctor"), Some("herdr")) => doctor_herdr(&args[2..]),
        (Some("design"), Some("review")) => design_review(&args[2..]),
        (Some("design"), Some("benchmark")) => design_benchmark(&args[2..]),
        // Hidden: the hook orq gives an implement session, never typed by a person.
        (Some("hook"), Some("tdd-edit-guard")) => hook_tdd_edit_guard(&args[2..]),
        // Hidden: the MCP server an Ask orq turn is given, never typed by a person.
        (Some("ask-tools"), _) => ask_tools(&args[1..]),
        _ => usage_error(),
    }
}

/// The projects `orq ask-tools` reads under `roots` and `scan_root`, with the server as its files show it and the
/// installed orq at `installed`, for server_status; this process never restarts the server.
fn ask_tools_projects(
    roots: orq_core::storage::StorageRoots,
    scan_root: PathBuf,
    installed: PathBuf,
) -> orq_remote::projects::StoreProjects {
    let server = remote_serve::ServeFiles::new(roots.clone(), installed);
    orq_remote::projects::StoreProjects::new(roots, scan_root)
        .with_server(std::sync::Arc::new(server))
}

/// `orq ask-tools --chat <id>`: the stdio MCP server named `orq` whose tools an Ask orq turn of chat `<id>` has,
/// reading the projects the server reads, with its folders and its projects root.
fn ask_tools(args: &[OsString]) -> ExitCode {
    let chat = match args {
        [flag, chat] if flag == "--chat" => match chat.to_str() {
            Some(chat) if !chat.is_empty() => chat.to_string(),
            _ => return usage_error(),
        },
        _ => return usage_error(),
    };
    let roots = match orq_core::storage::StorageRoots::resolve(&|name| std::env::var(name).ok()) {
        Ok(roots) => roots,
        Err(err) => return fail(format!("cannot locate the Orq directories: {err}")),
    };
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute());
    let override_root = std::env::var_os("ORQ_REMOTE_PROJECTS_ROOT")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute());
    let scan_root = orq_remote::projects::default_root(home.as_deref(), override_root.as_deref());
    let projects = ask_tools_projects(roots.clone(), scan_root, remote_serve::installed_binary());
    match orq_core::ask_orq_tools::serve(
        &roots,
        &projects,
        &chat,
        std::io::stdin().lock(),
        std::io::stdout().lock(),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => fail(format!("ask-tools: {err}")),
    }
}

/// `orq hook tdd-edit-guard <run> --log <path>`, the PreToolUse hook on an implement session's file
/// edits. It always exits 0; a refusal is a deny decision on stdout, and the session carries on.
fn hook_tdd_edit_guard(args: &[OsString]) -> ExitCode {
    // Only the implement session is guarded; any other session that reads the same settings is not.
    if std::env::var_os("ORQ_TDD_EDIT_GUARD").is_none_or(|on| on != "1") {
        return ExitCode::SUCCESS;
    }
    let Some(run_id) = args.first().and_then(|arg| arg.to_str()) else {
        return ExitCode::SUCCESS;
    };
    let Some(root) = pipeline::state_root() else {
        return ExitCode::SUCCESS;
    };
    let store = orq_orchestrator::RunStore::new(&root);
    let Ok(record) = store.load(run_id) else {
        return ExitCode::SUCCESS;
    };
    // The hook input holds the edit's whole content: it is streamed, never cut short or kept.
    match orq_orchestrator::decide_edit(&record.worktree, std::io::stdin().lock()) {
        orq_orchestrator::EditDecision::Allow => {}
        orq_orchestrator::EditDecision::Unchecked => {
            let log = match args.get(1..) {
                Some([flag, log]) if flag == "--log" => Path::new(log),
                _ => return ExitCode::SUCCESS,
            };
            if let Err(why) = orq_orchestrator::note_edits_unchecked(&store, &record, log) {
                eprintln!("orq: {}", printable(&why));
            }
        }
        orq_orchestrator::EditDecision::Refuse {
            phase,
            path,
            reason,
        } => {
            // The refusal stands even when the run's events cannot take it; stderr says so.
            if let Err(err) = orq_orchestrator::record_edit_refused(&store, &record, &path, &phase)
            {
                eprintln!("orq: cannot record the refused edit on {run_id}: {err:?}");
            }
            println!("{}", orq_orchestrator::deny_output(&reason));
        }
    }
    ExitCode::SUCCESS
}

fn usage_error() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

/// Diagnostics can carry repository-controlled text (paths, ledger names), so
/// control characters are shown escaped and never reach the terminal raw.
fn printable(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            if c.is_control() {
                c.escape_default().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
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
            Err(err) => {
                return Err(fail(format!(
                    "cannot determine the working directory: {err}"
                )))
            }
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
            format!(
                "invalid working directory: {} names {}, which is not a directory",
                source(s),
                path.display()
            )
        }
    }
}

pub(crate) fn group_error(message: String) -> ExitCode {
    eprintln!("orq: {message}");
    ExitCode::from(2)
}

/// `provider/model` names from `pi --list-models` output: a header row, then
/// whitespace-separated rows whose first two columns are provider and model.
fn parse_pi_models(table: &str) -> Vec<String> {
    orq_agents::pi_model_names(table)
}

/// Reads at most `cap + 1` bytes; `None` when the read fails, so partial
/// output is never mistaken for a whole listing.
fn read_capped(reader: impl std::io::Read, cap: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    reader.take(cap + 1).read_to_end(&mut out).ok()?;
    Some(out)
}

/// How long `pi --list-models` may take wherever orq asks for it.
pub(crate) const PI_LISTING_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
// A command that has to ask `pi` is refused or answered while a person is still waiting for it.
const _: () = assert!(PI_LISTING_WAIT.as_secs() < 20);

/// Runs `pi --list-models` (argv only). One deadline covers the output and the
/// process's end; whatever is still running then is killed. Empty when it
/// cannot be listed, in which case the picker falls back to free text.
fn list_pi_models(program: &Path, timeout: std::time::Duration) -> Vec<String> {
    pi_model_listing(program, timeout)
        .map(|listing| parse_pi_models(&listing))
        .unwrap_or_default()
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
    let timeout = orq_core::test_timing::shortened("ORQ_TEST_PI_LISTING_MS", timeout);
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
    let design =
        match orq_orchestrator::load_run_settings(&project.root, &env) {
            Ok(settings) => match settings.design {
                Some(design) => design,
                None => return refuse(
                    "this project has no design settings: add a [design] table to .orq/run.toml"
                        .to_string(),
                ),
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
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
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
    println!(
        "report: {}",
        printable(&outcome.report.display().to_string())
    );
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
        let Some(value) = rest.next() else {
            return usage_error();
        };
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
                None => {
                    return refuse(format!(
                        "--repeat must be a number, not {:?}",
                        value.to_string_lossy()
                    ))
                }
            },
            _ => return usage_error(),
        }
    }
    let (Some(repo), Some(cases)) = (repo, cases) else {
        return usage_error();
    };
    let project = match orq_git::resolve_project(&repo) {
        Ok(project) => project,
        Err(err) => return refuse(format!("cannot resolve project: {err:?}")),
    };
    let chosen = match agent_flag {
        Some(flag) => match parse_agent_flag(&flag) {
            Some(agent) => agent,
            None => {
                return refuse(format!(
                    "--agent must be <harness>/<model>[:effort], not {flag:?}"
                ))
            }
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
        find_program("pi").and_then(|program| pi_model_listing(&program, PI_LISTING_WAIT))
    } else {
        None
    };
    let levels = orq_agents::effort_levels(&chosen.harness);
    if let Some(refusal) = orq_core::project_settings::design_agent_refusal(
        "design reviewer",
        &chosen,
        levels,
        listing.as_deref(),
    ) {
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
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let benchmarks = roots.state.join("design-benchmarks");
    // The process id keeps two benchmarks started in the same second apart; the benchmark makes the
    // folder itself and refuses one that exists.
    let output = benchmarks.join(format!(
        "{}-{}",
        orq_core::storage::utc_stamp(since),
        std::process::id()
    ));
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
            println!(
                "report: {}",
                printable(&outcome.report.display().to_string())
            );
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
        options.push((
            "claude".to_string(),
            vec![
                "opus".to_string(),
                "sonnet".to_string(),
                "haiku".to_string(),
            ],
        ));
    }
    if let Some(program) = find("pi") {
        options.push(("pi".to_string(), list_pi_models(&program, PI_LISTING_WAIT)));
    }
    options
}

fn find_program(harness: &str) -> Option<PathBuf> {
    if harness.is_empty() || harness.contains('/') {
        return None;
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(harness))
        .find(|candidate| {
            use std::os::unix::fs::PermissionsExt;
            candidate
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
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
    let reason = stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("orq run failed");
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
    let set = |name: &str| {
        env(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let state = set("XDG_STATE_HOME")
        .or_else(|| set("HOME").map(|home| home.join(".local/state")))
        .map(|state| cwd.join(state));
    let config =
        orq_features::settings_path(env("XDG_CONFIG_HOME").as_deref(), env("HOME").as_deref())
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
    let env = pane_env(
        &|name| std::env::var_os(name),
        &std::env::current_dir().unwrap_or_default(),
    );
    let env: Vec<(&str, &std::ffi::OsStr)> = env
        .iter()
        .map(|(name, value)| (*name, value.as_os_str()))
        .collect();
    let command = foreground_command(&exe, &args, &run_id, &env);
    let workspace = std::env::var("HERDR_WORKSPACE_ID")
        .ok()
        .filter(|id| !id.is_empty());
    let detach = |_reason: &str| pipeline::launch_detached(forwarded).map(|(id, _)| id);
    let store = orq_orchestrator::RunStore::new(&root);
    match start_in_pane_or_detached(
        &orq_herdr::HerdrBinary,
        &store,
        workspace.as_deref(),
        repo,
        &run_id,
        &command,
        orq_core::test_timing::shortened("ORQ_TEST_REGISTRATION_WAIT_MS", REGISTRATION_WAIT),
        None,
        detach,
    ) {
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
    let pane = orq_orchestrator::PaneRef {
        workspace_id: pane.workspace_id,
        tab_id: pane.tab_id,
        pane_id: pane.pane_id,
    };
    let deadline = std::time::Instant::now() + wait;
    loop {
        match orq_orchestrator::record_pane(store, run_id, &pane) {
            Ok(()) => return Ok(()),
            Err(orq_orchestrator::StoreError::NotFound(_))
                if std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(orq_orchestrator::StoreError::NotFound(_)) if !wait.is_zero() => {
                return Err(format!(
                    "the Herdr tab opened but {run_id} did not register within {}; {meanwhile}",
                    describe_wait(wait)
                ));
            }
            Err(err) => {
                return Err(format!(
                    "the Herdr tab opened but the pane is not recorded on the run: {err}"
                ));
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
fn foreground_command(
    exe: &Path,
    args: &[OsString],
    run_id: &str,
    env: &[(&str, &std::ffi::OsStr)],
) -> String {
    let mut words: Vec<String> = Vec::new();
    if !env.is_empty() {
        words.push("env".to_string());
        words.extend(
            env.iter()
                .map(|(name, value)| format!("{name}={}", sh_quote(&value.to_string_lossy()))),
        );
    }
    words.push(sh_quote(&exe.to_string_lossy()));
    words.extend(args.iter().map(|arg| sh_quote(&arg.to_string_lossy())));
    words.push(sh_quote("--run-id"));
    words.push(sh_quote(run_id));
    let script = format!(
        "{}; printf '\\n[orq run ended; press Enter to close the pane]\\n'; read _",
        words.join(" ")
    );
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
fn detached_without_pane(
    reason: &str,
    detach: impl FnOnce(&str) -> Result<String, String>,
) -> Result<String, String> {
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
        format!(
            "{}.{}s",
            wait.as_secs(),
            format!("{:03}", wait.subsec_millis()).trim_end_matches('0')
        )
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
    let settings = orq_orchestrator::load_run_settings(repo, &|name| std::env::var(name).ok())
        .map_err(|err| format!("run settings: {err}"))?;
    Ok(settings
        .base_branch
        .unwrap_or_else(|| default_target_branch(repo)))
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
            vec![
                "claude-bridge/claude-fable-5".to_string(),
                "openai/gpt-6-astra".to_string()
            ]
        );
    }

    const TABLE: &str = "provider model\nopenai gpt-6-astra\n";

    #[test]
    fn a_hanging_model_listing_is_bounded_and_yields_no_models() {
        let agent = orq_test_support::FakeAgent::builder()
            .stdout(TABLE)
            .hang()
            .build();
        let started = std::time::Instant::now();

        let models = super::list_pi_models(agent.path(), std::time::Duration::from_millis(300));

        assert!(models.is_empty(), "{models:?}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(4),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_failed_model_listing_offers_no_models() {
        let agent = orq_test_support::FakeAgent::builder()
            .stdout(TABLE)
            .exit_code(2)
            .build();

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
        let programs = [
            ("claude", agent.path().to_path_buf()),
            ("pi", agent.path().to_path_buf()),
        ];
        let find = |name: &str| {
            programs
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, p)| p.clone())
        };

        let options = super::agent_options(&find);

        // haiku is offered so Draft with orq's claude/haiku default is one this machine offers.
        assert_eq!(
            options,
            vec![
                (
                    "claude".to_string(),
                    vec![
                        "opus".to_string(),
                        "sonnet".to_string(),
                        "haiku".to_string()
                    ]
                ),
                ("pi".to_string(), vec!["openai/gpt-6-astra".to_string()])
            ]
        );
        assert!(super::agent_options(&|_: &str| None).is_empty());
    }

    #[test]
    fn launch_output_gives_the_run_id_or_the_first_reason_line() {
        assert_eq!(
            crate::launch_outcome(true, "run: run-9\nlog: /x\nstate: launched\n", ""),
            Ok("run-9".to_string())
        );
        assert!(crate::launch_outcome(true, "state: launched\n", "")
            .unwrap_err()
            .contains("no run id"));
        assert_eq!(
            crate::launch_outcome(
                false,
                "",
                "\norq: feature a already has an active run: run-1\nmore\n"
            ),
            Err("feature a already has an active run: run-1".to_string())
        );
        assert_eq!(
            crate::launch_outcome(false, "", "  \n"),
            Err("orq run failed".to_string())
        );
    }

    #[test]
    fn the_target_branch_is_the_remotes_default_or_main() {
        let fixture = orq_test_support::GitFixture::new();
        assert_eq!(crate::default_target_branch(fixture.root()), "main");

        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .arg("-C")
                .arg(fixture.root())
                .args(args)
                .status()
                .unwrap();
            assert!(ok.success(), "{args:?}");
        };
        git(&["update-ref", "refs/remotes/origin/trunk", "HEAD"]);
        git(&[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ]);

        assert_eq!(crate::default_target_branch(fixture.root()), "trunk");
    }
    #[test]
    fn a_configured_base_branch_beats_the_remotes_default() {
        let fixture = orq_test_support::GitFixture::new();
        std::fs::create_dir_all(fixture.root().join(".orq")).unwrap();
        std::fs::write(
            fixture.root().join(".orq/run.toml"),
            "base_branch = \"develop\"\n",
        )
        .unwrap();
        assert_eq!(
            crate::configured_target_branch(fixture.root()),
            Ok("develop".to_string())
        );

        std::fs::write(
            fixture.root().join(".orq/run.toml"),
            "base_branch = \"-x\"\n",
        )
        .unwrap();
        assert!(crate::configured_target_branch(fixture.root())
            .unwrap_err()
            .contains("base_branch"));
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
        let with = |value: Option<&'static str>| {
            move |name: &str| {
                (name == "HERDR_SOCKET_PATH")
                    .then_some(value)
                    .flatten()
                    .map(str::to_string)
            }
        };
        assert!(crate::herdr_running(&with(Some("/run/herdr.sock"))));
        assert!(!crate::herdr_running(&with(Some(""))));
        assert!(!crate::herdr_running(&with(None)));
        let in_herdr: Vec<std::ffi::OsString> = [
            "--feature",
            "F",
            "--detach",
            "--in-herdr",
            "--context",
            "--in-herdr",
        ]
        .iter()
        .map(Into::into)
        .collect();
        let kept: Vec<std::ffi::OsString> = ["--feature", "F", "--context", "--in-herdr"]
            .iter()
            .map(Into::into)
            .collect();
        assert_eq!(
            crate::without_detach_flag(&in_herdr),
            kept,
            "a value spelled like the flag is kept"
        );
    }

    /// A pane starts elsewhere than the launch, so the run it starts names the repository absolutely.
    #[test]
    fn the_run_a_pane_starts_names_the_resolved_repository_in_place_of_the_given_one() {
        let os = |words: &[&str]| {
            words
                .iter()
                .map(Into::into)
                .collect::<Vec<std::ffi::OsString>>()
        };
        let root = std::path::Path::new("/abs/repo");
        assert_eq!(
            crate::with_repo(
                &os(&["--context", "--repo", "--repo", "./repo", "--feature", "F"]),
                root
            ),
            os(&[
                "--context",
                "--repo",
                "--repo",
                "/abs/repo",
                "--feature",
                "F"
            ])
        );
        assert_eq!(
            crate::with_repo(&os(&["--feature", "F"]), root),
            os(&["--feature", "F", "--repo", "/abs/repo"])
        );
    }

    /// The pane's shell has Herdr's environment, not the launcher's, so it is always told where the
    /// launcher's state and config are, its HOME-based defaults included.
    #[test]
    fn a_pane_is_told_the_launchers_effective_state_and_config_locations() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, v)| std::ffi::OsString::from(v))
            }
        };
        let os = |text: &str| std::ffi::OsString::from(text);
        assert_eq!(
            crate::pane_env(
                &env(&[
                    ("HOME", "/h"),
                    ("XDG_STATE_HOME", "/s"),
                    ("XDG_CONFIG_HOME", "/c")
                ]),
                std::path::Path::new("/launch")
            ),
            vec![("XDG_STATE_HOME", os("/s")), ("XDG_CONFIG_HOME", os("/c"))]
        );
        assert_eq!(
            crate::pane_env(
                &env(&[("HOME", "/h"), ("XDG_STATE_HOME", "")]),
                std::path::Path::new("/launch")
            ),
            vec![
                ("XDG_STATE_HOME", os("/h/.local/state")),
                ("XDG_CONFIG_HOME", os("/h/.config"))
            ]
        );
        assert_eq!(
            crate::pane_env(&env(&[]), std::path::Path::new("/launch")),
            vec![]
        );
    }

    #[test]
    fn a_pane_is_told_no_config_location_when_the_launcher_reads_none() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, v)| std::ffi::OsString::from(v))
            }
        };
        let found = crate::pane_env(
            &env(&[("XDG_CONFIG_HOME", "cf"), ("XDG_STATE_HOME", "/s")]),
            std::path::Path::new("/launch"),
        );
        assert_eq!(
            found,
            vec![("XDG_STATE_HOME", std::ffi::OsString::from("/s"))]
        );
    }

    #[test]
    fn a_pane_is_told_relative_locations_as_the_launcher_reads_them() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, v)| std::ffi::OsString::from(v))
            }
        };
        let os = |text: &str| std::ffi::OsString::from(text);
        let cwd = std::path::Path::new("/launch");
        // Settings ignore a relative XDG_CONFIG_HOME and read HOME's; state takes it from the launcher's directory.
        assert_eq!(
            crate::pane_env(
                &env(&[
                    ("HOME", "/h"),
                    ("XDG_STATE_HOME", "st"),
                    ("XDG_CONFIG_HOME", "cf")
                ]),
                cwd
            ),
            vec![
                ("XDG_STATE_HOME", os("/launch/st")),
                ("XDG_CONFIG_HOME", os("/h/.config"))
            ]
        );
        // A relative HOME gives settings nothing to read, and state a place under the launcher's directory.
        assert_eq!(
            crate::pane_env(&env(&[("HOME", "h")]), cwd),
            vec![("XDG_STATE_HOME", os("/launch/h/.local/state"))]
        );
    }

    #[test]
    fn a_foreground_launch_runs_orq_in_a_herdr_pane_records_the_pane_and_keeps_it_open_after() {
        let args: Vec<std::ffi::OsString> = ["run", "--repo", "/my repo's", "--feature", "COM-01"]
            .iter()
            .map(Into::into)
            .collect();
        let command = crate::foreground_command(
            std::path::Path::new("/bin/o rq"),
            &args,
            "run-5",
            &[("XDG_STATE_HOME", std::ffi::OsStr::new("/st ate"))],
        );
        // Whatever shell the pane runs, the script runs under sh, and sh replaces the pane's shell, so
        // the pane closes when the script ends instead of returning to a prompt.
        assert!(command.starts_with("exec sh -c '"), "{command}");
        let script = std::process::Command::new("sh")
            .args([
                "-c",
                &format!("printf %s {}", &command["exec sh -c ".len()..]),
            ])
            .output()
            .unwrap();
        let script = String::from_utf8(script.stdout).unwrap();
        assert!(
            script.starts_with("env XDG_STATE_HOME='/st ate' '/bin/o rq' 'run' '--repo' '/my repo'\\''s' '--feature' 'COM-01' '--run-id' 'run-5'"),
            "{script}"
        );
        assert!(
            script.contains("press Enter") && script.trim_end().ends_with("read _"),
            "{script}"
        );

        let root = orq_test_support::process_temp_dir()
            .join(format!("orq-foreground-pane-{}", std::process::id()));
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
        let herdr = FakeHerdr {
            calls: Default::default(),
            fail: false,
        };

        crate::launch_in_pane(
            &herdr,
            &store,
            Some("w1"),
            std::path::Path::new("/repo"),
            "run-5",
            &command,
            std::time::Duration::ZERO,
            None,
        )
        .unwrap();

        let pane = orq_orchestrator::run_pane(&store, "run-5")
            .unwrap()
            .unwrap();
        assert_eq!(pane.pane_id, "w1:p5");
        let calls = herdr.calls.borrow();
        assert!(calls[0].contains(&"orq run-5".to_string()), "{calls:?}");
        assert_eq!(calls[1].last(), Some(&command), "{calls:?}");

        let down = FakeHerdr {
            calls: Default::default(),
            fail: true,
        };
        let err = crate::launch_in_pane(
            &down,
            &store,
            Some("w1"),
            std::path::Path::new("/repo"),
            "run-5",
            &command,
            std::time::Duration::ZERO,
            None,
        )
        .unwrap_err();
        assert!(err.contains("herdr is not running"), "{err}");
    }

    fn foreground_launch_fix_store(tag: &str) -> orq_orchestrator::RunStore {
        let root = orq_test_support::process_temp_dir()
            .join(format!("orq-foreground-fix-{tag}-{}", std::process::id()));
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
        let ids: std::collections::BTreeSet<String> =
            (0..50).map(|_| crate::pipeline::new_run_id()).collect();
        assert_eq!(ids.len(), 50, "{ids:?}");
    }

    #[test]
    fn foreground_launch_fix_a_slow_registration_leaves_the_shared_grid_free_for_other_launches() {
        let root = orq_test_support::process_temp_dir()
            .join(format!("orq-foreground-fix-grid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = orq_orchestrator::RunStore::new(&root);
        let grid = std::sync::Arc::new(std::sync::Mutex::new(orq_herdr::GridTab::new("orq runs")));
        let herdr = FakeHerdr {
            calls: Default::default(),
            fail: false,
        };
        // Another launch of the batch takes the grid while this one waits for its run to register,
        // and only then does the run register.
        let other = {
            let (grid, root) = (grid.clone(), root.clone());
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(200));
                let _held = grid.lock().unwrap();
                orq_orchestrator::RunStore::new(&root)
                    .create(&foreground_launch_fix_record("run-g"))
                    .unwrap();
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
        assert_eq!(
            orq_orchestrator::run_pane(&store, "run-g")
                .unwrap()
                .unwrap()
                .pane_id,
            "w1:p5"
        );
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
        store
            .create(&foreground_launch_fix_record("run-r"))
            .unwrap();
        let up = FakeHerdr {
            calls: Default::default(),
            fail: false,
        };
        assert_eq!(
            crate::start_in_pane_or_detached(
                &up,
                &store,
                Some("w1"),
                repo,
                "run-r",
                "true",
                wait,
                None,
                detach
            ),
            Ok("run-r".to_string())
        );
        assert!(detached.borrow().is_empty());

        // The pane opened but the run never registered: the pane may still be running it, so a
        // detached run would be a second run of the feature.
        let opened = crate::start_in_pane_or_detached(
            &up,
            &store,
            Some("w1"),
            repo,
            "run-late",
            "true",
            wait,
            None,
            detach,
        )
        .unwrap();
        assert!(
            opened.starts_with("run-late (") && opened.contains("did not register within 100ms"),
            "{opened}"
        );
        assert!(detached.borrow().is_empty(), "{:?}", detached.borrow());

        // No pane opened, so nothing started: the run goes detached, and says why.
        let down = FakeHerdr {
            calls: Default::default(),
            fail: true,
        };
        let fallback = crate::start_in_pane_or_detached(
            &down,
            &store,
            Some("w1"),
            repo,
            "run-x",
            "true",
            wait,
            None,
            detach,
        )
        .unwrap();
        assert_eq!(
            fallback,
            "run-d (no Herdr pane: cannot open a Herdr tab: herdr is not running)"
        );
        assert_eq!(
            detached.borrow().as_slice(),
            ["cannot open a Herdr tab: herdr is not running"]
        );
    }

    #[test]
    fn the_pane_waits_for_the_runner_to_register_the_run_and_says_when_it_never_does() {
        let root = orq_test_support::process_temp_dir()
            .join(format!("orq-attach-late-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = orq_orchestrator::RunStore::new(&root);
        let repo = std::path::Path::new("/repo");
        let herdr = FakeHerdr {
            calls: Default::default(),
            fail: false,
        };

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
                orq_orchestrator::RunStore::new(&root)
                    .create(&record)
                    .unwrap();
            }
        });
        let outcome = crate::launch_in_pane(
            &herdr,
            &store,
            Some("w1"),
            repo,
            "run-3",
            "true",
            std::time::Duration::from_secs(10),
            None,
        );
        late.join().unwrap();
        assert_eq!(outcome, Ok(None));
        assert!(orq_orchestrator::run_pane(&store, "run-3")
            .unwrap()
            .is_some());

        let reason = crate::launch_in_pane(
            &herdr,
            &store,
            Some("w1"),
            repo,
            "run-never",
            "true",
            std::time::Duration::from_millis(200),
            None,
        )
        .unwrap()
        .expect("an unregistered run's pane is not recorded");
        assert!(
            reason.contains("opened") && reason.contains("did not register within 200ms"),
            "{reason}"
        );
    }

    #[test]
    fn a_registration_wait_that_runs_out_tells_the_user_the_bound_and_where_the_run_shows() {
        let root = orq_test_support::process_temp_dir()
            .join(format!("orq-attach-bound-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = orq_orchestrator::RunStore::new(&root);
        let repo = std::path::Path::new("/repo");
        let herdr = FakeHerdr {
            calls: Default::default(),
            fail: false,
        };

        let reason = crate::launch_in_pane(
            &herdr,
            &store,
            Some("w1"),
            repo,
            "run-x",
            "true",
            std::time::Duration::from_millis(200),
            None,
        )
        .unwrap()
        .expect("an unregistered run's pane is not recorded");

        assert!(
            reason.contains("within 200ms"),
            "the bound is named: {reason}"
        );
        assert!(
            reason.contains("the tab shows how the run went"),
            "{reason}"
        );
        assert!(reason.contains("run-x"), "{reason}");
        assert_eq!(
            crate::describe_wait(std::time::Duration::from_secs(10)),
            "10s"
        );
        assert_eq!(
            crate::describe_wait(std::time::Duration::from_millis(1500)),
            "1.5s"
        );
    }
}

#[cfg(test)]
mod ask_tools_tests {
    use orq_core::remote_inbox::ProjectsProvider;

    #[test]
    fn the_ask_tools_projects_show_the_server_as_its_files_and_the_installed_orq_say() {
        use std::os::unix::fs::PermissionsExt;
        let base = orq_test_support::process_temp_dir()
            .join(format!("orq-ask-tools-server-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let roots = orq_core::storage::StorageRoots {
            data: base.join("data"),
            config: base.join("config"),
            state: base.join("state"),
            cache: base.join("cache"),
        };
        let installed = base.join("orq");
        std::fs::write(
            &installed,
            "#!/bin/sh\necho 'orq 9.9.9 (ccccccc 2026-03-01T00:00:00Z)'\n",
        )
        .unwrap();
        std::fs::set_permissions(&installed, std::fs::Permissions::from_mode(0o755)).unwrap();

        let projects = super::ask_tools_projects(roots, base.join("code"), installed);

        let server = projects.server().expect("server_status can see the server");
        let status = server.status();
        assert_eq!(
            status["installed"], "orq 9.9.9 (ccccccc 2026-03-01T00:00:00Z)",
            "{status}"
        );
        assert_eq!(status["restart_pending"], false, "{status}");
        assert!(server.restart_when_idle().is_err(), "a read never restarts");
    }
}

#[cfg(test)]
mod target_warning_tests {
    use super::run_branches_from_the_target;

    #[test]
    fn only_a_fresh_run_branches_from_the_target() {
        assert!(run_branches_from_the_target(false, false));
        assert!(
            !run_branches_from_the_target(true, false),
            "a publish delivers the checked-out branch"
        );
        assert!(
            !run_branches_from_the_target(false, true),
            "a resume carries on the run's own branch"
        );
    }
}
