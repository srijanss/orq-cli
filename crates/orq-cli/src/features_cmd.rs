//! The ledger commands: `orq project inspect`, `orq features [archive]` and
//! `orq feature add|edit|set-status|kind`.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::{fail, launch_cwd, path_str, pipeline, printable, review, storage, usage_error};

pub(crate) fn project_inspect(args: &[OsString]) -> ExitCode {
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

    let (Some(root), Some(common)) = (path_str(&project.root), path_str(&project.git_common_dir))
    else {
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
pub(crate) fn features(args: &[OsString]) -> ExitCode {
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
    let frontend = match orq_core::storage::StorageRoots::resolve(&|name| std::env::var(name).ok())
    {
        Ok(roots) => match orq_remote::projects::frontend_features_at(
            &roots.database(),
            &kind_root(&project),
        ) {
            Ok(frontend) => frontend,
            Err(err) => return fail(err),
        },
        Err(_) => Default::default(),
    };
    let list: Vec<serde_json::Value> = entries
        .iter()
        .map(|entry| {
            let mut json = entry_json(entry);
            json["kind"] = if frontend.contains(&entry.feature_name) {
                "frontend"
            } else {
                "standard"
            }
            .into();
            json
        })
        .collect();
    println!("{}", serde_json::Value::Array(list));
    ExitCode::SUCCESS
}

/// The checkout a project's feature kinds are kept under: its main checkout, so a linked worktree shares them.
pub(crate) fn kind_root(project: &orq_git::Project) -> PathBuf {
    orq_git::main_checkout_root(project).unwrap_or_else(|| project.root.clone())
}

/// `orq feature kind --repo <path> --id <name> frontend|standard`: sets a feature's kind in orq.db, never in the
/// ledger. An unknown kind or a feature not in the ledger is refused with the reason.
pub(crate) fn feature_kind(args: &[OsString]) -> ExitCode {
    let (repo, id, kind) = match args {
        [r, repo, i, id, kind] if r == "--repo" && i == "--id" => {
            match (id.to_str(), kind.to_str()) {
                (Some(id), Some(kind)) => (PathBuf::from(repo), id, kind),
                _ => return usage_error(),
            }
        }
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
    match orq_remote::projects::set_feature_kind_at(
        &roots.database(),
        &project,
        &kind_root(&project),
        id,
        kind,
    ) {
        Ok(Ok(kind)) => {
            println!(
                "{}",
                serde_json::json!({ "name": id, "kind": kind.as_str() })
            );
            ExitCode::SUCCESS
        }
        Ok(Err(why)) => fail(format!("cannot set the kind of {id}: {why}")),
        Err(err) => fail(err),
    }
}

/// `orq features archive --repo <path> [--keep <N>] [--dry-run]`: moves completed features except the
/// newest N (default 100) to the project's archive under the data directory.
pub(crate) fn features_archive(args: &[OsString]) -> ExitCode {
    let (mut repo, mut keep, mut dry_run) = (None, 100usize, false);
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.to_str() {
            Some("--repo") => repo = rest.next().map(PathBuf::from),
            Some("--keep") => match rest
                .next()
                .and_then(|v| v.to_str())
                .and_then(|v| v.parse().ok())
            {
                Some(n) => keep = n,
                None => return usage_error(),
            },
            Some("--dry-run") => dry_run = true,
            _ => return usage_error(),
        }
    }
    let Some(repo) = repo else {
        return usage_error();
    };
    let project = match orq_git::resolve_project(&repo) {
        Ok(project) => project,
        Err(err) => return fail(format!("cannot resolve project: {err:?}")),
    };
    let roots = match orq_core::storage::StorageRoots::resolve(&|name| std::env::var(name).ok()) {
        Ok(roots) => roots,
        Err(err) => return fail(format!("cannot locate the Orq data directory: {err}")),
    };
    let project_id = pipeline::project_id(&project);
    let active =
        match orq_orchestrator::RunStore::new(&roots.state).active_project_runs(&project_id) {
            Ok(active) => active.len(),
            Err(err) => return fail(format!("cannot read the runs: {err:?}")),
        };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let stamp = orq_core::storage::readable_utc(now);
    let plan = match orq_features::archive::archive_ledger(
        &orq_features::ledger_path(&project),
        &roots.data,
        &project_id,
        keep,
        dry_run,
        active,
        &stamp,
    ) {
        Ok(plan) => plan,
        Err(err) => return fail(err),
    };
    let verb = if dry_run { "would archive" } else { "archived" };
    println!(
        "{verb} {} completed or abandoned feature(s), keeping the newest {keep} completed",
        plan.archived.len()
    );
    for (feature, names) in &plan.stripped {
        println!(
            "{} dependsOn drops: {}",
            printable(feature),
            names
                .iter()
                .map(|n| printable(n))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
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
    kind: Option<orq_features::LedgerKind>,
    /// Whether the feature is a quick fix; `no` clears it on edit.
    quick_fix: Option<bool>,
    /// The implementer's thinking level; empty clears it on edit.
    effort: Option<String>,
    /// The implementer's model; empty clears it on edit.
    model: Option<String>,
}

/// Parses `--flag value` pairs.
/// Errors are the message to show.
fn parse_field_flags(args: &[OsString]) -> Result<FieldFlags, String> {
    let mut flags = FieldFlags::default();
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let flag = flag.to_str().ok_or("arguments must be valid UTF-8")?;
        let value = iter.next().ok_or(format!("{flag} needs a value"))?;
        let text = || {
            value
                .to_str()
                .map(str::to_string)
                .ok_or("arguments must be valid UTF-8".to_string())
        };
        match flag {
            "--repo" => flags.repo = Some(PathBuf::from(value)),
            "--name" => flags.name = Some(text()?),
            "--description" => flags.description = Some(text()?),
            "--depends-on" => flags.depends_on.get_or_insert_with(Vec::new).push(text()?),
            "--test-file" => flags.test_file = Some(text()?),
            "--effort" => flags.effort = Some(text()?),
            "--model" => flags.model = Some(text()?),
            "--target-file" => flags
                .target_files
                .get_or_insert_with(Vec::new)
                .push(text()?),
            "--kind" => {
                let kind = text()?;
                flags.kind = Some(orq_features::LedgerKind::parse(&kind).ok_or(format!(
                    "--kind must be {}, not {kind:?}",
                    orq_features::LEDGER_KINDS
                ))?)
            }
            "--quick-fix" => {
                flags.quick_fix = Some(match text()?.as_str() {
                    "yes" => true,
                    "no" => false,
                    other => return Err(format!("--quick-fix must be yes or no, not {other:?}")),
                })
            }
            "--parallelizable" => {
                flags.parallelizable = Some(match text()?.as_str() {
                    "yes" => true,
                    "no" => false,
                    other => {
                        return Err(format!("--parallelizable must be yes or no, not {other:?}"))
                    }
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
    map.insert("kind".into(), entry.kind.as_str().into());
    if entry.quick_fix {
        map.insert("quickFix".into(), true.into());
    }
    if let Some(effort) = &entry.effort {
        map.insert("effort".into(), effort.clone().into());
    }
    if let Some(model) = &entry.model {
        map.insert("model".into(), model.clone().into());
    }
    json
}

/// The output of `pi --list-models` from the pi on PATH; `None` when it cannot be listed.
pub(crate) fn pi_models_on_path() -> Option<String> {
    crate::find_program("pi")
        .and_then(|program| crate::pi_model_listing(&program, crate::PI_LISTING_WAIT))
}

/// Why the effort and model given for `project` are refused: checked against the harness of the implementer a
/// run started now would use.
fn feature_choice_refusal(
    project: &orq_git::Project,
    effort: Option<&str>,
    model: Option<&str>,
) -> Option<String> {
    if effort.is_none_or(str::is_empty) && model.is_none_or(str::is_empty) {
        return None;
    }
    let harness = crate::load_model_config(&project.root)
        .and_then(|(profiles, reviewers)| {
            let agents = crate::project_agents(project)?;
            orq_features::resolve_project_run_models(
                &profiles,
                &reviewers,
                &orq_features::RunSelection::default(),
                &agents,
            )
            .map_err(|err| err.to_string())
        })
        .map(|models| models.implementer.harness);
    match harness {
        Ok(harness) => {
            let pi_models =
                || pi_models_on_path().map(|listing| orq_agents::pi_model_names(&listing));
            orq_agents::implementer_choice_refusal(&harness, effort, model, &pi_models)
        }
        Err(why) => Some(format!(
            "the implementer's harness cannot be worked out: {why}"
        )),
    }
}

/// The names of the project's archived completed features; none when the data directory cannot be located.
fn project_archived_names(project: &orq_git::Project) -> std::collections::HashSet<String> {
    match orq_core::storage::StorageRoots::resolve(&|name| std::env::var(name).ok()) {
        Ok(roots) => orq_features::archive::archived_completed_names(
            &roots.data,
            &pipeline::project_id(project),
        ),
        Err(_) => Default::default(),
    }
}

/// `orq feature add --repo <path> --name <name> [...]`: appends a draft and
/// prints it. Never starts an agent, worktree or run.
pub(crate) fn feature_add(args: &[OsString]) -> ExitCode {
    let flags = match parse_field_flags(args) {
        Ok(flags) => flags,
        Err(message) => return fail(message),
    };
    let Some(repo) = flags.repo else {
        return fail("--repo is required");
    };
    let Some(name) = flags.name else {
        return fail("--name is required");
    };
    // The rule the web and the popup apply, in the same words: it says which character is refused and where.
    if let Some(problem) = orq_features::feature_name_problem(&name) {
        return fail(problem);
    }
    let project = match orq_git::resolve_project(&repo) {
        Ok(project) => project,
        Err(err) => return fail(format!("cannot resolve project: {err:?}")),
    };
    if let Some(why) =
        feature_choice_refusal(&project, flags.effort.as_deref(), flags.model.as_deref())
    {
        return fail(why);
    }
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
        kind: flags.kind,
        quick_fix: flags.quick_fix.unwrap_or(false),
        // A new draft has nothing to clear, so an empty value is left out.
        effort: flags.effort.filter(|effort| !effort.is_empty()),
        model: flags.model.filter(|model| !model.is_empty()),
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
pub(crate) fn feature_edit(args: &[OsString]) -> ExitCode {
    let flags = match parse_field_flags(args) {
        Ok(flags) => flags,
        Err(message) => return fail(message),
    };
    let Some(repo) = flags.repo else {
        return fail("--repo is required");
    };
    let Some(name) = flags.name else {
        return fail("--name is required");
    };
    let project = match orq_git::resolve_project(&repo) {
        Ok(project) => project,
        Err(err) => return fail(format!("cannot resolve project: {err:?}")),
    };
    if let Some(why) =
        feature_choice_refusal(&project, flags.effort.as_deref(), flags.model.as_deref())
    {
        return fail(why);
    }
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
        kind: flags.kind,
        quick_fix: flags.quick_fix,
        effort: flags.effort,
        model: flags.model,
    };
    match loaded.edit_fields(&name, &edits) {
        Ok(entry) => {
            println!("{}", saved_entry_json(&entry));
            ExitCode::SUCCESS
        }
        Err(orq_features::EditFieldsError::UnknownFeature) if loaded.is_archived(&name) => {
            fail(format!("{name} is archived and completed: it is read-only"))
        }
        Err(orq_features::EditFieldsError::UnknownFeature) => {
            fail(format!("no feature named {name:?}"))
        }
        Err(err) => fail(err),
    }
}

/// `orq feature set-status --repo <path> --id <name> --status pending`:
/// promotes a draft and prints the updated entry. Every refusal exits
/// non-zero with a specific message and leaves the ledger untouched.
pub(crate) fn feature_set_status(args: &[OsString]) -> ExitCode {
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
        return fail(format!(
            "cannot set status {status:?}: only --status pending or completed is supported"
        ));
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
            return fail(
                "cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set",
            );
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
            if entry.quick_fix {
                if let Err(why) = queue_quick_fix(&project, &entry) {
                    eprintln!(
                        "orq: the quick fix {id} was approved but could not be queued: {}\n\
                         orq: queue it with `orq queue add {id} --repo <path>`",
                        orq_core::redact::redact(&why)
                    );
                }
            }
            println!("{}", entry_json(&entry));
            ExitCode::SUCCESS
        }
        Err(err) => fail(promote_error_text(&err, id)),
    }
}

/// A quick fix is approved once: it joins its project's queue as it becomes pending.
fn queue_quick_fix(
    project: &orq_git::Project,
    entry: &orq_features::FeatureEntry,
) -> Result<bool, String> {
    let root = orq_git::main_checkout_root(project).unwrap_or_else(|| project.root.clone());
    let (_, store, _) = crate::storage::open()?;
    orq_remote::projects::queue_approved_quick_fix(&store, &root, entry, "cli")
}

/// `orq feature set-status ... --status completed`: allowed only for a feature a session of a run of
/// this project recorded completing (`ledger.session_completed`), whose ledger entry lost that, so a
/// person can repair the ledger without a fake TDD cycle. Prints the updated entry.
fn feature_set_completed(project: &orq_git::Project, path: &std::path::Path, id: &str) -> ExitCode {
    let Some(root) = pipeline::state_root() else {
        return fail(
            "cannot locate the Orq state directory: neither XDG_STATE_HOME nor HOME is set",
        );
    };
    match completed_by_a_session(
        &orq_orchestrator::RunStore::new(&root),
        &pipeline::project_id(project),
        id,
    ) {
        Ok(true) => {}
        Ok(false) => {
            return fail(format!(
            "cannot set {id} completed: no run of this project recorded a session completing it"
        ))
        }
        Err(err) => {
            return fail(format!(
            "cannot set {id} completed: cannot tell whether a run's session completed it: {err}"
        ))
        }
    }
    let entries = match orq_features::load_ledger(path) {
        Ok(entries) => entries,
        Err(err) => return fail(ledger_error_text(&err)),
    };
    let Some(entry) = entries.iter().find(|e| e.feature_name == id) else {
        return fail(format!("unknown feature: {id}"));
    };
    if entry.status != orq_features::LedgerStatus::Known(orq_core::FeatureStatus::Completed) {
        if let Err(err) =
            orq_features::restore_completed_features(path, &[id.to_string()], &review::utc_now())
        {
            return fail(err);
        }
    }
    match orq_features::load_ledger(path)
        .map(|entries| entries.into_iter().find(|e| e.feature_name == id))
    {
        Ok(Some(entry))
            if entry.status
                == orq_features::LedgerStatus::Known(orq_core::FeatureStatus::Completed) =>
        {
            println!("{}", entry_json(&entry));
            ExitCode::SUCCESS
        }
        Ok(Some(entry)) => fail(format!(
            "feature {id} is {} and is left alone",
            status_text(&entry.status)
        )),
        Ok(None) => fail(format!("unknown feature: {id}")),
        Err(err) => fail(ledger_error_text(&err)),
    }
}

/// Whether a session of a run of `project_id` recorded completing `feature` (its run's
/// `ledger.session_completed` events). A run that cannot be read vouches for nothing and is skipped;
/// only a run store that cannot be listed is an error.
fn completed_by_a_session(
    store: &orq_orchestrator::RunStore,
    project_id: &str,
    feature: &str,
) -> Result<bool, String> {
    for run_id in store.run_ids().map_err(|err| format!("{err:?}"))? {
        let Ok(record) = store.load(&run_id) else {
            continue;
        };
        if record.project_id != project_id {
            continue;
        }
        let Ok(events) = store.events(&run_id) else {
            continue;
        };
        let names = events
            .iter()
            .filter(|e| e.kind == pipeline::SESSION_COMPLETED)
            .flat_map(|e| {
                e.payload
                    .get("features")
                    .and_then(|f| f.as_array())
                    .cloned()
                    .unwrap_or_default()
            });
        if names.into_iter().any(|name| name.as_str() == Some(feature)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The first run of `project_id` that is in its implement step, as its events tell. A run whose record,
/// or whose events, cannot be read cannot be told idle: that is an error naming it, as is a run store
/// that cannot be listed.
fn implementing_run(
    store: &orq_orchestrator::RunStore,
    project_id: &str,
) -> Result<Option<String>, String> {
    // Each run's history is read only when the runs before it did not decide, and one at a time.
    let runs = store
        .run_ids()
        .map_err(|err| format!("{err:?}"))?
        .into_iter()
        .filter_map(|run_id| {
            let events = match store.load(&run_id) {
                Ok(record) if record.project_id != project_id => return None,
                Ok(_) => store.events(&run_id).map_err(|err| format!("{err:?}")),
                Err(err) => Err(format!("its record cannot be read: {err:?}")),
            };
            Some((
                run_id,
                events.map(|events| events.into_iter().map(|e| (e.kind, e.stage)).collect()),
            ))
        });
    orq_features::implementing_run(runs)
}

fn promote_error_text(err: &orq_features::PromoteError, id: &str) -> String {
    use orq_features::PromoteError::*;
    match err {
        Implementing => {
            format!("cannot reopen {id}: a run of this project is in its implement step")
        }
        Ledger(err) => ledger_error_text(err),
        UnknownFeature(_) => format!("unknown feature: {id}"),
        UnrecognisedStatus(text) => {
            format!("feature {id} has unrecognised status {text:?} and is left alone")
        }
        IllegalTransition(t) => format!("feature {id}: {:?} to {:?} is not allowed", t.from, t.to),
        Conflict => {
            "ledger changed while it was being edited; nothing was written, try again".to_string()
        }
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

pub(crate) fn ledger_error_text(err: &orq_features::LedgerError) -> String {
    use orq_features::LedgerError::*;
    match err {
        Missing { path } => format!("ledger missing: {}", path.display()),
        Unreadable { path, source } => format!("ledger unreadable: {}: {source}", path.display()),
        Malformed { path, reason, .. } => format!("ledger malformed: {}: {reason}", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::{ledger_error_text, status_text};

    #[test]
    fn features_cmd_the_ledger_status_words_live_in_the_feature_commands_module() {
        let status = orq_features::LedgerStatus::Known(orq_core::FeatureStatus::AwaitingDelivery);
        assert_eq!(status_text(&status), "awaiting_delivery");
    }

    #[test]
    fn features_cmd_a_missing_ledger_is_named_by_the_feature_commands_module() {
        let err = orq_features::LedgerError::Missing {
            path: "/p/.tdd-features.json".into(),
        };
        assert_eq!(
            ledger_error_text(&err),
            "ledger missing: /p/.tdd-features.json"
        );
    }
}
