//! The run commands: `orq run`, `orq runs [reap]` and `orq run pause|stop|discard|switch|needs-input|
//! needs-input-send|push-send|merge|resume`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::{
    agents_of, fail, find_program, group_error, herdr_running, kind_root, launch_in_herdr,
    ledger_error_text, load_machine_run_limits, load_model_config, pi_model_listing, pipeline,
    printable, project_settings, run_branches_from_the_target, storage, target_ahead_warning,
    usage_error, PI_LISTING_WAIT,
};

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
pub(crate) const RUN_VALUE_FLAGS: [&str; 15] = [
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
            && id.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '@' | '+')
            });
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

/// The `orq run` arguments without the `--detach` and `--in-herdr` flags, which say how the run is
/// launched, not what it does. An option value spelled like either is kept: values are skipped as
/// the parser reads them.
pub(crate) fn without_detach_flag(args: &[OsString]) -> Vec<OsString> {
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
fn resumable_features(
    project: &orq_git::Project,
    members: &[String],
) -> Result<Vec<String>, String> {
    let root = pipeline::state_root()
        .ok_or("cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set")?;
    let store = orq_orchestrator::RunStore::new(&root);
    orq_orchestrator::resumable_members(&store, &pipeline::project_id(project), members)
}

/// The project's run limit for a start of `features` under its `max_active` runs. A quick fix runs on
/// top of the limit, one at a time: the limit is one higher for a quick fix's start and while a quick
/// fix runs (its run takes no normal slot), and a second quick fix is held at the runs active now.
fn quick_fix_run_limit(
    project: &orq_git::Project,
    ledger: &[orq_features::FeatureEntry],
    features: &[String],
    max_active: Option<u8>,
) -> Result<Option<u8>, String> {
    let Some(max_active) = max_active else {
        return Ok(None);
    };
    if !ledger.iter().any(|entry| entry.quick_fix) {
        return Ok(Some(max_active));
    }
    let quick = |feature: &str| {
        let feature = pipeline::slug(feature);
        ledger
            .iter()
            .any(|entry| entry.quick_fix && pipeline::slug(&entry.feature_name) == feature)
    };
    let root = pipeline::state_root()
        .ok_or("cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set")?;
    let active = orq_orchestrator::RunStore::new(&root)
        .active_project_runs(&pipeline::project_id(project))
        .map_err(|err| format!("cannot read the project's active runs: {err:?}"))?;
    let starting = matches!(features, [only] if quick(only));
    let running = active.iter().any(|(_, feature)| quick(feature));
    Ok(Some(match (starting, running) {
        (true, true) => u8::try_from(active.len()).unwrap_or(u8::MAX),
        (true, false) | (false, true) => max_active.saturating_add(1),
        (false, false) => max_active,
    }))
}

/// `orq run --repo <path> --feature <id> --remote <name> --target <branch>`: check that the
/// feature may start and which models it would use, before anything is created.
pub(crate) fn run(args: &[OsString]) -> ExitCode {
    run_as(args, None)
}

/// A refusal the run makes before it starts anything, worded as a refusal to resume `resuming` when
/// the run continues one, with the same exit code either way.
/// Whether the project's `.mcpctl.lock` pins outside-in-tdd-mcp below 0.5.0, the first version that
/// counts a dependency `awaiting_delivery` on the session's branch as met. No lock, no pin, or a version
/// that cannot be read is not refused for.
fn tdd_server_below_awaiting_delivery(root: &std::path::Path) -> bool {
    let Ok(text) = std::fs::read_to_string(root.join(".mcpctl.lock")) else {
        return false;
    };
    let Ok(lock) = text.parse::<toml_edit::DocumentMut>() else {
        return false;
    };
    let Some(servers) = lock.get("mcp").and_then(|mcp| mcp.as_array_of_tables()) else {
        return false;
    };
    let version = servers
        .iter()
        .find(|server| server.get("name").and_then(|n| n.as_str()) == Some("outside-in-tdd-mcp"))
        .and_then(|server| server.get("version").and_then(|v| v.as_str()));
    let Some(version) = version else { return false };
    // Build metadata (`+...`) does not order; a prerelease (`-...`) is below its release.
    let version = version
        .trim()
        .trim_start_matches('v')
        .split('+')
        .next()
        .unwrap_or("");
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
fn frontend_design_refusal(
    project: &orq_git::Project,
    features: &[String],
    has_design_table: bool,
    needs_design_agents: bool,
) -> Result<Option<String>, String> {
    let Ok(roots) = orq_core::storage::StorageRoots::resolve(&|name| std::env::var(name).ok())
    else {
        return Ok(None);
    };
    let frontend =
        orq_remote::projects::frontend_features_at(&roots.database(), &kind_root(project))?;
    let Some(feature) = features
        .iter()
        .find(|feature| frontend.contains(feature.as_str()))
    else {
        return Ok(None);
    };
    let reason = if !has_design_table {
        Some("this frontend feature's project has no design settings: add a [design] table to .orq/run.toml".to_string())
    } else if needs_design_agents {
        checked_design_agents(&project_settings(project)?).err()
    } else {
        None
    };
    Ok(reason.map(|reason| {
        format!(
            "feature {} may not start a run: {}",
            printable(feature),
            printable(&reason)
        )
    }))
}

/// The design agents a project with `settings` uses, checked as `orq_core::project_settings::design_agents`
/// does; pi's models are listed only when a design role uses pi.
pub(crate) fn checked_design_agents(
    settings: &orq_core::project_settings::ProjectSettings,
) -> Result<orq_core::project_settings::DesignAgents, String> {
    let uses_pi = [
        &settings.design_reviewer,
        &settings.design_verifier,
        &settings.design_preparer,
    ]
    .iter()
    .any(|agent| agent.as_ref().is_some_and(|agent| agent.harness == "pi"));
    let listing = if uses_pi {
        find_program("pi").and_then(|program| pi_model_listing(&program, PI_LISTING_WAIT))
    } else {
        None
    };
    orq_core::project_settings::design_agents(
        settings,
        orq_agents::effort_levels,
        listing.as_deref(),
    )
}

/// The implementer effort and model the features of a run ask for.
#[derive(Debug, Default)]
struct FeatureChoice {
    effort: Option<String>,
    model: Option<String>,
}

/// What the run's `features` ask of an implementer on `harness`: the highest effort any of them names (in the
/// order of the harness's levels), and, when `with_model`, the model they name. Members naming different models
/// are refused then; without `with_model` the run names its own model and theirs are not looked at.
///
/// Each effort, and the model used, is checked against `harness` again: the ledger can be edited by hand, and the
/// implementer's harness can change after a feature was saved. An empty field is no choice.
fn feature_choice(
    ledger: &[orq_features::FeatureEntry],
    features: &[String],
    harness: &str,
    with_model: bool,
) -> Result<FeatureChoice, String> {
    let members: Vec<&orq_features::FeatureEntry> = features
        .iter()
        .filter_map(|name| ledger.iter().find(|entry| &entry.feature_name == name))
        .collect();
    let given = |field: &Option<String>| field.clone().filter(|text| !text.is_empty());
    let refused =
        |feature: &str, why: String| format!("feature {}: {}", printable(feature), printable(&why));
    let no_listing = || None;
    let mut efforts = Vec::new();
    for entry in &members {
        let Some(level) = given(&entry.effort) else {
            continue;
        };
        if let Some(why) =
            orq_agents::implementer_choice_refusal(harness, Some(&level), None, &no_listing)
        {
            return Err(refused(&entry.feature_name, why));
        }
        efforts.push(level);
    }
    let levels = orq_agents::effort_levels(harness);
    let rank = |level: &String| levels.iter().position(|known| known == level);
    let effort = efforts.into_iter().max_by_key(rank);
    let named: Vec<(&str, String)> = members
        .iter()
        .filter(|_| with_model)
        .filter_map(|entry| Some((entry.feature_name.as_str(), given(&entry.model)?)))
        .collect();
    if named.iter().any(|(_, model)| *model != named[0].1) {
        let list: Vec<String> = named
            .iter()
            .map(|(feature, model)| format!("{} names {}", printable(feature), printable(model)))
            .collect();
        return Err(format!(
            "the group's features name different implementer models: {}",
            list.join(", ")
        ));
    }
    if let Some((feature, model)) = named.first() {
        let pi_models = || {
            find_program("pi")
                .and_then(|program| pi_model_listing(&program, PI_LISTING_WAIT))
                .map(|listing| orq_agents::pi_model_names(&listing))
        };
        if let Some(why) =
            orq_agents::implementer_choice_refusal(harness, None, Some(model), &pi_models)
        {
            return Err(refused(feature, why));
        }
    }
    Ok(FeatureChoice {
        effort,
        model: named.into_iter().next().map(|(_, model)| model),
    })
}

/// [`run`], for the run that resumes `resuming` when given.
fn run_as(args: &[OsString], resuming: Option<&str>) -> ExitCode {
    let Some(parsed) = parse_run_args(args) else {
        return usage_error();
    };
    if let Some(Err(reason)) = parsed
        .answer
        .as_deref()
        .map(orq_core::store::run_queue::checked_answer)
    {
        return fail(format!("cannot resume: {reason}"));
    }
    // A group of one is the feature itself; several features run as one session on one branch.
    let group = match (parsed.group.as_deref(), parsed.feature.as_deref()) {
        (Some(_), Some(_)) => {
            return group_error("--group and --feature cannot be given together".to_string())
        }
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
    let feature = group
        .as_ref()
        .and_then(|ids| ids.first().map(String::as_str))
        .or(parsed.feature.as_deref());
    let (Some(repo), Some(feature), Some(remote), Some(target)) = (
        parsed.repo.as_deref(),
        feature,
        parsed.remote.as_deref(),
        parsed.target.as_deref(),
    ) else {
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
    let archived = match orq_core::storage::StorageRoots::resolve(&|name| std::env::var(name).ok())
    {
        Ok(roots) => orq_features::archive::archived_completed_names(
            &roots.data,
            &pipeline::project_id(&project),
        ),
        Err(_) => Default::default(),
    };
    // The features of the run, in the order to do them: dependencies first for a group.
    let features: Vec<String> = match &group {
        Some(ids) => match free.as_ref().map_or_else(
            || orq_features::order_run_group_with_archive(&ledger, ids, &archived),
            |free| orq_features::order_resume_group_with_archive(&ledger, ids, free, &archived),
        ) {
            Ok(ordered) => ordered
                .into_iter()
                .map(|entry| entry.feature_name.clone())
                .collect(),
            Err(err) => {
                return refuse(
                    resuming,
                    &format!(
                        "the group may not start a run: {}",
                        printable(&err.to_string())
                    ),
                    EXIT_INELIGIBLE,
                )
            }
        },
        None => {
            let eligible = match &free {
                Some(free) => orq_features::check_resume_eligibility_with_archive(
                    &ledger, feature, free, &archived,
                ),
                None => {
                    orq_features::check_run_eligibility_with_archive(&ledger, feature, &archived)
                }
            };
            if let Err(err) = eligible {
                return refuse(
                    resuming,
                    &format!(
                        "feature {} may not start a run: {}",
                        printable(feature),
                        printable(&err.to_string())
                    ),
                    EXIT_INELIGIBLE,
                );
            }
            vec![feature.to_string()]
        }
    };
    // Only the kinds a session can do start a run; an investigate feature's session answers one question, so
    // it runs on its own, never in a group.
    for name in &features {
        let kind = ledger
            .iter()
            .find(|entry| &entry.feature_name == name)
            .map(|entry| entry.kind);
        let why = kind
            .and_then(orq_features::LedgerKind::not_runnable_yet)
            .or_else(|| {
                (features.len() > 1 && kind == Some(orq_features::LedgerKind::Investigate))
                    .then(|| "an investigate feature runs on its own, never in a group".to_string())
            });
        if let Some(why) = why {
            return refuse(
                resuming,
                &format!("feature {} may not start a run: {why}", printable(name)),
                EXIT_INELIGIBLE,
            );
        }
    }
    // A group member's session needs a TDD server that counts an earlier member awaiting delivery on the
    // run's branch as a met dependency.
    if features.len() > 1 && tdd_server_below_awaiting_delivery(&project.root) {
        return refuse(
            resuming,
            "update outside-in-tdd-mcp to 0.5.0 (mcpctl) for group runs",
            EXIT_INELIGIBLE,
        );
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
    let max_active_runs = match quick_fix_run_limit(
        &project,
        &ledger,
        &features,
        project_settings.max_active_runs,
    ) {
        Ok(max_active_runs) => max_active_runs,
        Err(message) => return fail(message),
    };
    let project_limits = (max_active_runs, project_settings.min_free_disk_gb);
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
    let mut models = match orq_features::resolve_project_run_models(
        &profiles,
        &reviewers,
        &selection,
        &project_agents,
    ) {
        Ok(models) => models,
        Err(err) => return refuse(resuming, &printable(&err.to_string()), EXIT_MODEL_SELECTION),
    };
    // Checked before a detached launch spawns anything, so a bad settings file is an error the
    // caller sees, not a runner that exits unseen.
    let context = match parsed
        .context
        .as_deref()
        .map(orq_agents::checked_context)
        .transpose()
    {
        Ok(text) => text.flatten().map(str::to_string),
        Err(err) => return fail(format!("{err}")),
    };
    let issue = match parsed
        .issue
        .as_deref()
        .map(orq_orchestrator::issue_number)
        .transpose()
    {
        Ok(number) => number,
        Err(err) => return fail(format!("--issue: {err}")),
    };
    if let Err(err) = orq_orchestrator::ReviewPeople::checked(
        parsed.mr_assignee.as_deref(),
        parsed.mr_reviewer.as_deref(),
    ) {
        return fail(format!("--mr-assignee/--mr-reviewer: {err}"));
    }
    if let Some(Err(reason)) = parsed.model.as_deref().map(orq_orchestrator::checked_model) {
        return fail(format!("--model: {reason}"));
    }
    let run_settings = match orq_orchestrator::load_run_settings(&project.root, &|name| {
        std::env::var(name).ok()
    }) {
        Ok(settings) => settings,
        Err(err) => return fail(format!("run settings: {err}")),
    };
    // A profile named on the command line is the run's own choice, and a resumed run restores its stored one:
    // the features' fields are not used then. A model the run names (`--model` or the `model` setting)
    // replaces the features' models, so those are neither used nor compared.
    let choice = if parsed.implementer.is_some() || parsed.resume {
        FeatureChoice::default()
    } else {
        let model_named = parsed.model.is_some() || run_settings.model.is_some();
        match feature_choice(
            &ledger,
            &features,
            &models.implementer.harness,
            !model_named,
        ) {
            Ok(choice) => choice,
            Err(message) => return refuse(resuming, &message, EXIT_MODEL_SELECTION),
        }
    };
    let source = |from_feature: bool| {
        let source = match (parsed.implementer.is_some(), from_feature) {
            (true, _) => "flag",
            (false, true) => "feature",
            (false, false) => "profile",
        };
        Some(source.to_string())
    };
    let implementer_sources = pipeline::ImplementerSources {
        thinking: source(choice.effort.is_some()),
        model: source(choice.model.is_some()),
    };
    if let Some(effort) = choice.effort {
        models.implementer.thinking = Some(effort);
    }
    if let Some(model) = choice.model {
        models.implementer.model = model;
    }
    // A frontend run whose design steps cannot run is refused before it is recorded; a resume (run again once
    // the agents are set) and a publish keep what the run itself does.
    if !parsed.resume && !parsed.publish {
        // An attended run reviewed in the session needs no design reviewer; an unattended one keeps the rounds.
        let in_session = !parsed.unattended
            && run_settings
                .design
                .as_ref()
                .is_some_and(|design| design.review == orq_orchestrator::DesignReviewBy::Session);
        match frontend_design_refusal(
            &project,
            &features,
            run_settings.design.is_some(),
            !in_session,
        ) {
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
                return refuse(
                    resuming,
                    &format!(
                        "feature {} already has an active run: {}",
                        printable(&busy),
                        printable(&active)
                    ),
                    EXIT_BUSY,
                );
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
        implementer_sources,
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
            format!(
                "a feature of the group {} already has an active run: {}",
                printable(&features.join(",")),
                printable(active)
            )
        } else {
            format!(
                "feature {} already has an active run: {}",
                printable(feature),
                printable(active)
            )
        };
        refuse(resuming, &message, EXIT_BUSY)
    };
    // A detached resume the run would refuse is refused here, worded as a resume, before anything is
    // launched. Run in the foreground, the run's own checks refuse it the same way.
    if resuming.is_some() && parsed.detach {
        match pipeline::check(&options) {
            Ok(()) => {}
            Err(pipeline::StartError::Busy(active)) => return busy(&active),
            Err(pipeline::StartError::Limit(message)) => {
                return refuse(resuming, &printable(&message), EXIT_LIMIT)
            }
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
            Err(pipeline::StartError::Limit(message)) => {
                return refuse(resuming, &printable(&message), EXIT_LIMIT)
            }
            Err(pipeline::StartError::Busy(active)) => return busy(&active),
            Err(pipeline::StartError::Refused(message) | pipeline::StartError::Other(message)) => {
                return fail(message)
            }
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
                if let Some(warning) = fresh
                    .then(|| target_ahead_warning(&project.root, remote, target))
                    .flatten()
                {
                    eprintln!("orq: warning: {}", printable(&warning));
                }
                println!("state: ready");
                ExitCode::SUCCESS
            }
            Err(pipeline::StartError::Busy(active)) => busy(&active),
            Err(pipeline::StartError::Limit(message)) => {
                refuse(resuming, &printable(&message), EXIT_LIMIT)
            }
            Err(pipeline::StartError::Refused(message)) => {
                refuse(resuming, &printable(&message), 1)
            }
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
            if let Some(refused) = edits_refused(&report.run_id) {
                eprintln!("orq: {refused}");
            }
            ExitCode::from(match report.ending {
                pipeline::Ending::ReviewReady
                | pipeline::Ending::Paused
                | pipeline::Ending::Merged
                | pipeline::Ending::Completed => 0,
                pipeline::Ending::Blocked
                | pipeline::Ending::NeedsReview
                | pipeline::Ending::DesignFilesNeeded => EXIT_BLOCKED,
                pipeline::Ending::Failed => EXIT_FAILED,
            })
        }
        Err(pipeline::StartError::Busy(active)) => busy(&active),
        Err(pipeline::StartError::Limit(message)) => {
            refuse(resuming, &printable(&message), EXIT_LIMIT)
        }
        Err(pipeline::StartError::Refused(message)) => refuse(resuming, &printable(&message), 1),
        Err(pipeline::StartError::Other(message)) => fail(message),
    }
}

/// How many of the run's edits the TDD phase guard refused, in words; `None` when it refused none or
/// the run's events cannot be read.
fn edits_refused(run_id: &str) -> Option<String> {
    let root = pipeline::state_root()?;
    let events = orq_orchestrator::RunStore::new(&root).events(run_id).ok()?;
    orq_orchestrator::edits_refused_summary(&events)
}

/// A `--delivery` value, spelled as on the command line.
fn delivery_flag(text: &str) -> Result<orq_core::project_settings::Delivery, String> {
    use orq_core::project_settings::Delivery;
    match text {
        "review" => Ok(Delivery::Review),
        "merge-local" => Ok(Delivery::MergeLocal),
        "push" => Err(orq_core::project_settings::PUSH_REMOVED.to_string()),
        _ => Err(format!(
            "--delivery: {} is not one of review, merge-local",
            printable(text)
        )),
    }
}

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
    let Some(repo) = repo else {
        return usage_error();
    };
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
    let program_for =
        |provider: &str| pipeline::find_program(if provider == "gitlab" { "glab" } else { "gh" });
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
            orq_orchestrator::ReapVerdict::Keep(reason) => {
                println!("keep\t{}\t{}\t{reason}", item.run_id, item.feature_id)
            }
            orq_orchestrator::ReapVerdict::Reap if !yes => println!(
                "would remove\t{}\t{}\t{}",
                item.run_id, item.feature_id, item.branch
            ),
            orq_orchestrator::ReapVerdict::Reap => match orq_orchestrator::reap_run(&repo, item) {
                Ok(()) => {
                    println!(
                        "removed\t{}\t{}\t{}",
                        item.run_id, item.feature_id, item.branch
                    );
                    match orq_orchestrator::load_run_settings(&repo, &|name| {
                        std::env::var(name).ok()
                    }) {
                        Ok(settings) => {
                            for note in
                                orq_orchestrator::reap_run_databases(&repo, &item.branch, &settings)
                            {
                                eprintln!("orq: {}: {note}", item.run_id);
                            }
                        }
                        Err(err) => eprintln!(
                            "orq: {}: test databases not dropped, run settings: {err}",
                            item.run_id
                        ),
                    }
                }
                Err(err) => {
                    failed = true;
                    eprintln!("orq: {}: {err}", item.run_id);
                }
            },
        }
    }
    let orphans =
        match orq_orchestrator::plan_orphans(&store, &repo, &pipeline::project_id(&project)) {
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
                Err(err) => {
                    eprintln!("orq: {run_id}: test databases not dropped, run settings: {err}")
                }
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

pub(crate) fn runs(args: &[OsString]) -> ExitCode {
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
        return fail(
            "cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set",
        );
    };
    let store = orq_orchestrator::RunStore::new(&root);
    let project_id = pipeline::project_id(&project);
    let (listings, unreadable) = match list_runs_reconciled(&store, &project_id, &repo) {
        Ok(list) => (list.runs, list.unreadable),
        Err(err) => return fail(err),
    };
    // A run a resume took over ended as completed, but it is shown as what happened to it.
    let phase = |run: &orq_orchestrator::RunListing| {
        if run.resumed_as.is_some() {
            "resumed"
        } else {
            run.phase.as_str()
        }
    };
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
        println!(
            "{}",
            serde_json::json!({ "runs": list, "unreadable": unreadable })
        );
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
            eprintln!(
                "{unreadable} {} could not be read",
                if unreadable == 1 { "run" } else { "runs" }
            );
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod forwarding_tests {
    use std::ffi::OsString;

    fn os(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn every_option_value_survives_forwarding_even_when_spelled_like_the_detach_flag() {
        for flag in [
            "--repo",
            "--feature",
            "--group",
            "--remote",
            "--target",
            "--implementer",
            "--reviewer",
            "--context",
            "--issue",
            "--mr-assignee",
            "--mr-reviewer",
            "--run-id",
        ] {
            let args = os(&["run", flag, "--detach", "--detach"]);
            assert_eq!(
                super::without_detach_flag(&args),
                os(&["run", flag, "--detach"]),
                "{flag}"
            );
        }
    }
}

/// `orq run pause <run>`: ask a running run to stop at its next stage boundary.
pub(crate) fn run_pause(args: &[OsString]) -> ExitCode {
    let [run_id] = args else { return usage_error() };
    let Some(run_id) = run_id.to_str() else {
        return usage_error();
    };
    let Some(root) = pipeline::state_root() else {
        return fail(
            "cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set",
        );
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
pub(crate) fn run_stop(args: &[OsString]) -> ExitCode {
    let [run_id] = args else { return usage_error() };
    let Some(run_id) = run_id.to_str() else {
        return usage_error();
    };
    let Some(root) = pipeline::state_root() else {
        return fail(
            "cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set",
        );
    };
    let store = orq_orchestrator::RunStore::new(&root);
    match orq_orchestrator::stop_run(
        &store,
        run_id,
        &orq_orchestrator::owner_state,
        &orq_orchestrator::terminate_process,
        &std::thread::sleep,
    ) {
        Ok(()) => {
            println!(
                "Stopped run {}; resume it with `orq run resume {}`.",
                printable(run_id),
                printable(run_id)
            );
            ExitCode::SUCCESS
        }
        Err(message) => fail(printable(&message)),
    }
}

/// `orq run discard <run> --yes [--repo <path>]`: remove a failed, blocked or paused run's feature locks,
/// logs and record, and its worktree and branch unless the worktree holds uncommitted work. Nothing is
/// removed without `--yes`.
pub(crate) fn run_discard(args: &[OsString]) -> ExitCode {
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
    let Some(run_id) = run_id else {
        return usage_error();
    };
    let Some(root) = pipeline::state_root() else {
        return fail(
            "cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set",
        );
    };
    if !yes {
        let warning = orq_remote::discard::discard_warning(&root, run_id, &repo);
        let warning = if warning.is_empty() {
            String::new()
        } else {
            format!(" ({warning})")
        };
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
pub(crate) fn run_needs_input(args: &[OsString]) -> ExitCode {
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
        [run_id, flag, repo, marker_flag, marker] if marker_flag == "--marker" => {
            (run_id, flag, repo, Some(Path::new(marker)))
        }
        _ => return Err(USAGE.to_string()),
    };
    let (Some(run_id), Some("--repo")) = (run_id.to_str(), flag.to_str()) else {
        return Err(USAGE.to_string());
    };
    let mut input = String::new();
    std::io::stdin()
        .take(MAX_INPUT_BYTES)
        .read_to_string(&mut input)
        .map_err(|err| format!("cannot read the hook's input: {err}"))?;
    let root = pipeline::state_root().ok_or("cannot locate the Orq state directory")?;
    let store = orq_orchestrator::RunStore::new(&root);
    // The session's transcript is where its usage is summed when it ends; a hook that cannot note it is let go.
    let _ = orq_orchestrator::remember_transcript(&store, run_id, &input);
    if orq_orchestrator::question_was_answered(&input) {
        return orq_orchestrator::record_input_given(&store, run_id)
            .map_err(|err| format!("cannot record the answer on {run_id}: {err}"));
    }
    if orq_orchestrator::prompt_was_submitted(&input) {
        return orq_orchestrator::record_prompt_submitted(&store, run_id)
            .map_err(|err| format!("cannot record the answer on {run_id}: {err}"));
    }
    // Only a session with a marker can say it is finished, so only its stopping can be waiting.
    let need = orq_orchestrator::parse_needs_input(&input)
        .or_else(|| orq_orchestrator::parse_waiting(&input, marker?));
    let Some(need) = need else { return Ok(()) };
    let recorded = orq_orchestrator::record_needs_input(&store, run_id, &need)
        .map_err(|err| format!("cannot record that {run_id} needs input: {err}"))?;
    let Some(features) = recorded else {
        return Ok(());
    };
    let exe =
        std::env::current_exe().map_err(|err| format!("cannot find orq's own path: {err}"))?;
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
    sender
        .spawn()
        .map_err(|err| format!("cannot start the notification: {err}"))?;
    Ok(())
}

/// The detached half of `run needs-input`: tells the person what the session is asking.
pub(crate) fn run_needs_input_send(args: &[OsString]) -> ExitCode {
    let [flag_repo, repo, flag_feature, feature, flag_ending, ending] = args else {
        return usage_error();
    };
    let (Some("--repo"), Some("--feature"), Some(feature), Some("--ending"), Some(ending)) = (
        flag_repo.to_str(),
        flag_feature.to_str(),
        feature.to_str(),
        flag_ending.to_str(),
        ending.to_str(),
    ) else {
        return usage_error();
    };
    let repo = Path::new(repo);
    let settings = match orq_orchestrator::load_run_settings(repo, &|name| std::env::var(name).ok())
    {
        Ok(settings) => settings,
        Err(err) => return fail(format!("run settings: {err}")),
    };
    let text = std::env::var(NEEDS_INPUT_TEXT).unwrap_or_default();
    pipeline::announce(&settings, repo, feature, ending, Some(&text), None);
    ExitCode::SUCCESS
}

/// The detached half of a Claude push: the run or the notification that wanted it has moved on.
pub(crate) fn run_push_send(args: &[OsString]) -> ExitCode {
    let [flag_repo, repo] = args else {
        return usage_error();
    };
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
pub(crate) fn run_switch(args: &[OsString]) -> ExitCode {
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
    let (Some(run_id), Some(role), Some(profile)) = (run_id, role, profile) else {
        return usage_error();
    };
    if !matches!(role, "implementer" | "reviewer") {
        return fail(format!(
            "unknown role {}: use implementer or reviewer",
            printable(role)
        ));
    }
    let (profiles, _) = match load_model_config(&repo) {
        Ok(config) => config,
        Err(message) => return fail(message),
    };
    if profiles.get(profile).is_none() {
        return fail(format!(
            "the profile {} is not defined in the model profiles",
            printable(profile)
        ));
    }
    let Some(root) = pipeline::state_root() else {
        return fail(
            "cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set",
        );
    };
    match orq_orchestrator::request_model_switch(
        &orq_orchestrator::RunStore::new(&root),
        run_id,
        role,
        profile,
    ) {
        Ok(()) => {
            println!(
                "Switch requested for run {}: {role} continues on {} when the run resumes.",
                printable(run_id),
                printable(profile)
            );
            ExitCode::SUCCESS
        }
        Err(message) => fail(message),
    }
}

/// This project's runs, after recording as failed every run that still reads as running but whose
/// process is gone, with a failed or review-waiting run whose work is on its target branch in
/// `repo` listed as merged. A run that cannot be recorded is reported on stderr and listed as it reads.
fn list_runs_reconciled(
    store: &orq_orchestrator::RunStore,
    project_id: &str,
    repo: &Path,
) -> Result<orq_orchestrator::RunList, String> {
    let mut list =
        orq_orchestrator::list_runs_report(store, project_id).map_err(|err| err.to_string())?;
    let mut reconciled = false;
    for run in &list.runs {
        if matches!(
            run.phase,
            orq_orchestrator::RunPhase::Running | orq_orchestrator::RunPhase::PauseRequested
        ) {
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
            Err(err) => eprintln!(
                "orq: the listing could not be refreshed after recording failed runs: {err}"
            ),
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
pub(crate) fn run_merge(args: &[OsString]) -> ExitCode {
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
    let (Some(run_id), true) = (run_id, set_aside) else {
        return usage_error();
    };
    let Some(root) = pipeline::state_root() else {
        return fail(
            "cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set",
        );
    };
    let store = orq_orchestrator::RunStore::new(&root);
    match store.events(&run_id) {
        Ok(events) if orq_orchestrator::waiting_on_dirty_checkout(&events) => {}
        Ok(_) => {
            return fail(format!(
                "cannot merge {}: this run is not waiting on a dirty checkout",
                printable(&run_id)
            ))
        }
        Err(_) => return fail(format!("cannot merge {}: no such run", printable(&run_id))),
    }
    let mut resume: Vec<OsString> = vec![
        run_id.into(),
        "--yes".into(),
        "--repo".into(),
        repo.into_os_string(),
    ];
    // The merge carries on as the resume it is, detached or in a Herdr pane when asked, as the web does.
    for (wanted, flag) in [
        (no_ci_check, "--no-ci-check"),
        (detach, "--detach"),
        (in_herdr, "--in-herdr"),
    ] {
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
        return Err(format!(
            "the design issues file {name} is over {DESIGN_ISSUES_MAX} bytes"
        ));
    }
    let settings = orq_orchestrator::load_run_settings(repo, &|name| std::env::var(name).ok())
        .ok()
        .and_then(|settings| settings.design);
    let viewports =
        orq_orchestrator::design_run_viewports(&root.join("logs").join(run_id), settings.as_ref());
    orq_orchestrator::check_design_person_issues(store, run_id, &text, &viewports)
        .map_err(|reason| format!("the design issues file {name} is refused: {reason}"))?;
    Ok((text, viewports))
}

pub(crate) fn run_resume(args: &[OsString], set_aside: bool) -> ExitCode {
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
    let Some(run_id) = run_id else {
        return usage_error();
    };
    // A bad answer is refused before the run is read, reconciled or resumed.
    if let Some(answer) = &answer {
        let Some(text) = answer.to_str() else {
            return usage_error();
        };
        if let Err(reason) = orq_core::store::run_queue::checked_answer(text) {
            return fail(format!("cannot resume {}: {reason}", printable(&run_id)));
        }
    }
    let Some(root) = pipeline::state_root() else {
        return fail(
            "cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set",
        );
    };
    let store = orq_orchestrator::RunStore::new(&root);
    // A run killed mid-flight never recorded an ending: when its process is gone it is a failed run.
    if let Err(err) = orq_orchestrator::reconcile_interrupted(
        &store,
        &run_id,
        &orq_orchestrator::process_is_alive,
    ) {
        // Only a run that does not exist is a reason not to resume; an unreadable store is the operator's problem.
        return fail(match err {
            orq_orchestrator::StoreError::NotFound(_)
            | orq_orchestrator::StoreError::InvalidRunId(_) => {
                format!("cannot resume {}: no such run", printable(&run_id))
            }
            other => format!("cannot read run {}: {other:?}", printable(&run_id)),
        });
    }
    // The person's issues are checked before anything starts, and recorded only once every other check passed.
    let design_issues = match &design_issues {
        None => None,
        Some(file) => match person_design_issues(&root, &repo, &store, &run_id, file) {
            Ok(issues) => Some(issues),
            Err(reason) => {
                return fail(format!(
                    "cannot resume {}: {}",
                    printable(&run_id),
                    printable(&reason)
                ))
            }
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
            Ok(checkpoint) => checkpoint
                .next_stage
                .unwrap_or_else(|| "the end".to_string()),
            Err(reason) => {
                return fail(format!(
                    "cannot resume {}: {}",
                    printable(&run_id),
                    printable(&reason)
                ))
            }
        }
    };
    let next = next.as_str();
    if !yes {
        use std::io::{BufRead, IsTerminal, Write};
        if !std::io::stdin().is_terminal() {
            return fail("resuming needs confirmation: pass --yes");
        }
        eprint!(
            "Resume {} from {}? [y/N] ",
            printable(&run_id),
            printable(next)
        );
        let _ = std::io::stderr().flush();
        let mut answer = String::new();
        if std::io::stdin().lock().read_line(&mut answer).is_err()
            || !matches!(answer.trim(), "y" | "Y" | "yes")
        {
            eprintln!("orq: not resumed");
            return ExitCode::FAILURE;
        }
    }
    let (record, members) = match (
        store.load(&run_id),
        orq_orchestrator::run_members(&store, &run_id),
    ) {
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
        return fail(format!(
            "cannot resume {}: {}",
            printable(&run_id),
            printable(&reason)
        ));
    }
    // A run waiting for a review decision kept its features; reviewing again starts them anew.
    let waiting = store.events(&run_id).is_ok_and(|events| {
        orq_orchestrator::summarize_run(&events).phase == orq_orchestrator::RunPhase::NeedsReview
    });
    if waiting {
        let reopened = orq_git::resolve_project(&repo)
            .map_err(|err| format!("cannot resolve project: {err:?}"))
            .and_then(|project| {
                orq_features::reopen_features(&orq_features::ledger_path(&project), &members)
            });
        if let Err(reason) = reopened {
            return fail(format!(
                "cannot resume {}: {}",
                printable(&run_id),
                printable(&reason)
            ));
        }
    }
    let repo_root = repo.clone();
    let mut forwarded: Vec<OsString> = vec![
        "--repo".into(),
        repo.into_os_string(),
        "--remote".into(),
        record.remote.into(),
        "--target".into(),
        record.target_branch.into(),
        "--resume".into(),
    ];
    if members.len() > 1 {
        forwarded.extend(["--group".into(), members.join(",").into()]);
    } else {
        forwarded.extend(["--feature".into(), members[0].clone().into()]);
    }
    // A role with a switch request continues on the profile last requested for it; the others keep the
    // paused run's stored profile exactly (the resumed run restores it, whatever the configuration says now).
    let events = match store.events(&run_id) {
        Ok(events) => events,
        Err(err) => {
            return fail(format!(
                "cannot read the events of {}: {err}",
                printable(&run_id)
            ))
        }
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
                return fail(format!(
                    "cannot resume {}: the requested profile {} is no longer configured",
                    printable(&run_id),
                    printable(&name)
                ));
            }
            forwarded.extend([
                format!("--{role}").into(),
                name.into(),
                format!("--switch-{role}").into(),
            ]);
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
        if let Err(reason) =
            orq_orchestrator::record_design_person_issues(&store, &run_id, text, viewports)
        {
            return fail(format!(
                "cannot resume {}: {}",
                printable(&run_id),
                printable(&reason)
            ));
        }
    }
    run_as(&forwarded, Some(&run_id))
}
