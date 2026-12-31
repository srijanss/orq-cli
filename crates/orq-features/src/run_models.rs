//! Which models a run uses. The implementer comes from the `--implementer`
//! flag, then the project's own implementer (orq.db), then `[roles].implementer`,
//! then this machine's `[implementer]`, then a built-in; the reviewer from the
//! `--reviewer` flag, then the project's own reviewer, then `.tdd-config.json`
//! `reviewers.default`, then `[roles].reviewer`, then this machine's
//! `[reviewer]`, then a built-in. `reviewers.allowedModels` overrides
//! every source, and the implementer must run on an agent orq builds with.

use crate::model_profiles::{ModelProfile, ModelProfiles, ModelProfilesError};
use crate::profiles::{AgentProfile, AgentRole};
use crate::reviewer_config::TddReviewerConfig;

const BUILT_IN_IMPLEMENTER: (&str, &str) = ("claude", "opus");
const BUILT_IN_REVIEWER: (&str, &str) = ("pi", "openai/gpt-6-astra");

/// Profile names picked on the command line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunSelection<'a> {
    pub implementer: Option<&'a str>,
    pub reviewer: Option<&'a str>,
}

/// One role's resolved harness, model and thinking level, for the run record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedModel {
    pub harness: String,
    pub model: String,
    pub thinking: Option<String>,
}

/// The agents a project chose for itself; an unset role falls back to the configured sources.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectAgents {
    pub implementer: Option<ResolvedModel>,
    pub reviewer: Option<ResolvedModel>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedModels {
    pub implementer: ResolvedModel,
    pub reviewer: ResolvedModel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunModelsError {
    UnknownProfile {
        role: &'static str,
        name: String,
    },
    /// The implementer's profile names a harness no adapter exists for.
    ImplementerHarnessUnknown {
        harness: String,
        model: String,
    },
    /// The implementer's agent does not build with this model, such as `agy` with one that is not Google's.
    ImplementerModelRefused {
        reason: String,
    },
    /// The reviewer's profile names an agent that only builds.
    ReviewerOnlyBuilds {
        harness: String,
        model: String,
    },
    ReviewerNotAllowed {
        model: String,
        allowed: Vec<String>,
    },
    /// The run falls back to this machine's default agent, and its table cannot be used.
    MachineDefault(ModelProfilesError),
}

impl std::fmt::Display for RunModelsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunModelsError::UnknownProfile { role, name } => {
                write!(f, "the {role} profile {name:?} is not defined in the model profiles")
            }
            RunModelsError::ImplementerHarnessUnknown { harness, model } => write!(
                f,
                "the implementer model {model} uses the unknown harness {harness:?}; use claude or pi"
            ),
            RunModelsError::ImplementerModelRefused { reason } => {
                write!(f, "{reason}; pick another implementer")
            }
            RunModelsError::ReviewerOnlyBuilds { harness, model } => write!(
                f,
                "the reviewer model {model} runs on {harness}, which only builds; pick another reviewer"
            ),
            RunModelsError::ReviewerNotAllowed { model, allowed } => write!(
                f,
                "reviewer model {model} is not in reviewers.allowedModels ({})",
                allowed.join(", ")
            ),
            RunModelsError::MachineDefault(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for RunModelsError {}

fn from_profile(profile: &ModelProfile) -> ResolvedModel {
    ResolvedModel {
        harness: profile.harness.clone(),
        model: profile.model.clone(),
        thinking: profile.thinking.clone(),
    }
}

fn named(
    profiles: &ModelProfiles,
    role: &'static str,
    name: &str,
) -> Result<ResolvedModel, RunModelsError> {
    profiles
        .find(name)
        .map(|profile| from_profile(&profile))
        .ok_or_else(|| RunModelsError::UnknownProfile {
            role,
            name: name.to_string(),
        })
}

/// Where a role's agent comes from when neither the run nor the project names one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackSource {
    /// `.tdd-config.json` `reviewers.default` (the reviewer only).
    TddConfig,
    /// `[roles]` in `.orq.toml` or `config.toml`.
    Roles,
    /// This machine's `[implementer]` / `[reviewer]` in `config.toml`.
    MachineDefault,
    BuiltIn,
}

impl FallbackSource {
    pub fn as_str(self) -> &'static str {
        match self {
            FallbackSource::TddConfig => "tdd_config",
            FallbackSource::Roles => "roles",
            FallbackSource::MachineDefault => "machine_default",
            FallbackSource::BuiltIn => "built_in",
        }
    }
}

/// The agent a run uses for `role` when neither the command line nor the project names one, and
/// where it comes from. `reviewers.allowedModels` is not applied here.
pub fn role_fallback(
    profiles: &ModelProfiles,
    reviewer_config: &TddReviewerConfig,
    role: AgentRole,
) -> Result<(ResolvedModel, FallbackSource), RunModelsError> {
    let (name, built) = match role {
        AgentRole::Implementer => ("implementer", BUILT_IN_IMPLEMENTER),
        AgentRole::Reviewer => ("reviewer", BUILT_IN_REVIEWER),
    };
    if role == AgentRole::Reviewer {
        if let Some(default) = &reviewer_config.default_reviewer {
            let model = ResolvedModel {
                harness: default.harness.clone(),
                model: default.model.clone(),
                thinking: None,
            };
            return Ok((model, FallbackSource::TddConfig));
        }
    }
    if let Some(profile) = profiles.role_profile_name(role) {
        return Ok((named(profiles, name, profile)?, FallbackSource::Roles));
    }
    match profiles.machine_default(role) {
        Some(Ok(profile)) => Ok((from_profile(profile), FallbackSource::MachineDefault)),
        Some(Err(error)) => Err(RunModelsError::MachineDefault(error.clone())),
        None => Ok((built_in(built), FallbackSource::BuiltIn)),
    }
}

fn built_in((harness, model): (&str, &str)) -> ResolvedModel {
    ResolvedModel {
        harness: harness.to_string(),
        model: model.to_string(),
        thinking: None,
    }
}

/// Who gives a run its advice and its second look: the run's `implementer`, else the `project`'s own, else the
/// run's `reviewer`, the first that orq can run read-only. When none can, the implementer: its refusal says why.
pub fn agent_for_advice(
    implementer: &ResolvedModel,
    project: impl FnOnce() -> Option<ResolvedModel>,
    reviewer: Option<&ResolvedModel>,
) -> ResolvedModel {
    let can = |agent: &ResolvedModel| {
        orq_core::project_settings::READ_ONLY_HARNESSES.contains(&agent.harness.as_str())
    };
    if can(implementer) {
        return implementer.clone();
    }
    project()
        .filter(can)
        .or_else(|| reviewer.cloned().filter(can))
        .unwrap_or_else(|| implementer.clone())
}

/// Resolve both roles for a run of a project with no agents of its own.
pub fn resolve_run_models(
    profiles: &ModelProfiles,
    reviewer_config: &TddReviewerConfig,
    selection: &RunSelection<'_>,
) -> Result<ResolvedModels, RunModelsError> {
    resolve_project_run_models(
        profiles,
        reviewer_config,
        selection,
        &ProjectAgents::default(),
    )
}

/// Resolve both roles for a run, or say which policy refused them.
pub fn resolve_project_run_models(
    profiles: &ModelProfiles,
    reviewer_config: &TddReviewerConfig,
    selection: &RunSelection<'_>,
    project: &ProjectAgents,
) -> Result<ResolvedModels, RunModelsError> {
    let implementer = match (selection.implementer, &project.implementer) {
        (Some(name), _) => named(profiles, "implementer", name)?,
        (None, Some(chosen)) => chosen.clone(),
        (None, None) => role_fallback(profiles, reviewer_config, AgentRole::Implementer)?.0,
    };
    if orq_agents::adapter_for(&implementer.harness).is_err() {
        return Err(RunModelsError::ImplementerHarnessUnknown {
            harness: implementer.harness,
            model: implementer.model,
        });
    }
    if let Some(reason) = orq_agents::plugin_model_refusal(&implementer.harness, &implementer.model)
    {
        return Err(RunModelsError::ImplementerModelRefused { reason });
    }

    let reviewer = if let Some(name) = selection.reviewer {
        named(profiles, "reviewer", name)?
    } else if let Some(chosen) = &project.reviewer {
        chosen.clone()
    } else {
        role_fallback(profiles, reviewer_config, AgentRole::Reviewer)?.0
    };
    if orq_agents::only_builds(&reviewer.harness) {
        return Err(RunModelsError::ReviewerOnlyBuilds {
            harness: reviewer.harness,
            model: reviewer.model,
        });
    }
    if let Some(allowed) = &reviewer_config.allowed_models {
        if !allowed.contains(&reviewer.model) {
            return Err(RunModelsError::ReviewerNotAllowed {
                model: reviewer.model,
                allowed: allowed.clone(),
            });
        }
    }

    Ok(ResolvedModels {
        implementer,
        reviewer,
    })
}

/// The profile each role is offered first when launching, `(implementer, reviewer)`: what a run
/// with no choice would use, as far as a profile expresses it, then the first profile with the
/// harness and model of `implementer` / `reviewer` (the `[implementer]` and `[reviewer]` tables).
/// A source no profile matches is passed over.
pub fn default_role_profiles(
    profiles: &ModelProfiles,
    reviewer_config: &TddReviewerConfig,
    implementer: Option<&AgentProfile>,
    reviewer: Option<&AgentProfile>,
) -> (Option<String>, Option<String>) {
    let matching = |agent: Option<&AgentProfile>| {
        let agent = agent?;
        let found = profiles
            .profiles()
            .iter()
            .find(|p| p.harness == agent.harness && p.model == agent.model)?;
        Some(found.name.clone())
    };
    let by_role = |role| profiles.role(role).map(|p| p.name.clone());
    (
        by_role(AgentRole::Implementer).or_else(|| matching(implementer)),
        matching(reviewer_config.default_reviewer.as_ref())
            .or_else(|| by_role(AgentRole::Reviewer))
            .or_else(|| matching(reviewer)),
    )
}
