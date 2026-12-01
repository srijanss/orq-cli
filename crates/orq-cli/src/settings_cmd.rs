//! Project and model settings: the agents and settings a project saved in this machine's orq.db,
//! the machine's run limits, the model profiles and reviewer policy, and `orq models`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::{fail, usage_error};

/// The agents the project chose for itself in this machine's orq.db, keyed by its main checkout,
/// so a linked worktree reads its project's record. Without a database there are none.
pub(crate) fn project_agents(
    project: &orq_git::Project,
) -> Result<orq_features::ProjectAgents, String> {
    project_settings(project).map(agents_of)
}

/// The settings the project saved in this machine's orq.db, keyed by its main checkout, so a
/// linked worktree reads its project's record. Without a database or a record they are the defaults.
pub(crate) fn project_settings(
    project: &orq_git::Project,
) -> Result<orq_core::project_settings::ProjectSettings, String> {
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
    Ok(
        orq_core::store::Store::read_project_settings(&database, &root)
            .map_err(|err| format!("cannot read the project's settings: {err}"))?
            .settings,
    )
}

pub(crate) fn agents_of(
    settings: orq_core::project_settings::ProjectSettings,
) -> orq_features::ProjectAgents {
    let resolved = |agent: Option<orq_core::project_settings::ProjectAgent>| {
        agent.map(|agent| orq_features::ResolvedModel {
            harness: agent.harness,
            model: agent.model,
            thinking: agent.effort,
        })
    };
    orq_features::ProjectAgents {
        implementer: resolved(settings.implementer),
        reviewer: resolved(settings.reviewer),
    }
}

/// The machine's run limits, `[runs]` in the user's settings; none when there is no settings file.
pub(crate) fn load_machine_run_limits() -> Result<orq_features::MachineRunLimits, String> {
    let Some(path) = orq_features::settings_path(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    ) else {
        return Ok(orq_features::MachineRunLimits::default());
    };
    orq_features::Settings::load(&path)
        .map_err(|err| err.to_string())?
        .machine_run_limits()
}

/// The model profiles and the reviewer policy a project is configured with.
pub(crate) fn load_model_config(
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
    let reviewers = orq_features::load_reviewer_config(&root.join(".tdd-config.json"))
        .map_err(|err| err.to_string())?;
    Ok((profiles, reviewers))
}

/// `orq models --repo <path>`: the model profiles, which roles each can fill,
/// and the defaults a run would use. Unusable defaults are reported in the
/// output; configuration that cannot be read fails the command.
pub(crate) fn models(args: &[OsString]) -> ExitCode {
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
    let reviewers = match orq_features::load_reviewer_config(&project.root.join(".tdd-config.json"))
    {
        Ok(config) => config,
        Err(err) => return fail(err),
    };

    let list: Vec<serde_json::Value> = profiles
        .profiles()
        .iter()
        .map(|profile| {
            let reviewer = reviewers
                .allowed_models
                .as_ref()
                .is_none_or(|allowed| allowed.contains(&profile.model));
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
    match orq_features::resolve_project_run_models(
        &profiles,
        &reviewers,
        &orq_features::RunSelection::default(),
        &project_agents,
    ) {
        Ok(resolved) => {
            let role = |m: &orq_features::ResolvedModel| serde_json::json!({"harness": m.harness, "model": m.model, "thinking": m.thinking});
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
