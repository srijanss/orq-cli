//! Named model profiles and per-role defaults: `[models.<name>]` and
//! `[roles]` in the user-level `config.toml`, overridden by an optional
//! per-repo `.orq.toml`. Read-only: Orq never rewrites either file here.
//!
//! The `[implementer]` / `[reviewer]` tables of the user-level `config.toml`
//! (what Settings saves: harness, model, effort) are this machine's default
//! agents, which a run falls back to after `[roles]`. The same tables in
//! `.orq.toml` are not read.

use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item, TableLike};

use crate::AgentRole;

/// A named harness + model (+ optional thinking level and provider).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelProfile {
    /// The key after `models.`; a label for pickers and `--implementer` /
    /// `--reviewer`, not the model ID the harness receives.
    pub name: String,
    pub harness: String,
    pub model: String,
    pub thinking: Option<String>,
    pub provider: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldProblem {
    Missing,
    Blank,
    NotASingleLineString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelProfilesError {
    /// The file exists but could not be read (a missing file is not an error).
    Io {
        path: PathBuf,
        message: String,
    },
    Malformed {
        path: PathBuf,
        message: String,
    },
    /// A `[models]` entry (or `models` itself) is not a table.
    NotAProfile {
        path: PathBuf,
        profile: String,
    },
    InvalidField {
        path: PathBuf,
        profile: String,
        field: &'static str,
        problem: FieldProblem,
    },
    /// A profile name that `[roles]` (which trims its values) could never
    /// reference: empty, padded with whitespace, or containing a control character.
    InvalidProfileName {
        path: PathBuf,
        profile: String,
    },
    /// `roles` is not a table.
    InvalidRolesSection {
        path: PathBuf,
    },
    /// A `[roles]` value is not a non-empty single-line string.
    InvalidRole {
        path: PathBuf,
        role: AgentRole,
    },
    /// A role names a profile no file defines.
    UnknownRoleProfile {
        role: AgentRole,
        profile: String,
    },
    /// A machine default (`[implementer]` / `[reviewer]`) is not a table or
    /// has a missing, blank or wrongly typed field.
    InvalidMachineAgent {
        path: PathBuf,
        role: AgentRole,
        field: &'static str,
        problem: FieldProblem,
    },
}

impl std::fmt::Display for ModelProfilesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ModelProfilesError::Io { path, message } => write!(f, "{}: {message}", path.display()),
            ModelProfilesError::Malformed { path, message } => {
                write!(
                    f,
                    "{} is not valid TOML and was left untouched: {message}",
                    path.display()
                )
            }
            ModelProfilesError::NotAProfile { path, profile } => {
                write!(
                    f,
                    "{}: models entry {profile:?} is not a table",
                    path.display()
                )
            }
            ModelProfilesError::InvalidField {
                path,
                profile,
                field,
                problem,
            } => {
                write!(
                    f,
                    "{}: models.{profile} {field} {}",
                    path.display(),
                    problem_text(*problem)
                )
            }
            ModelProfilesError::InvalidProfileName { path, profile } => {
                write!(
                    f,
                    "{}: models name {profile:?} is empty, padded or has control characters",
                    path.display()
                )
            }
            ModelProfilesError::InvalidRolesSection { path } => {
                write!(f, "{}: roles is not a table", path.display())
            }
            ModelProfilesError::InvalidRole { path, role } => {
                write!(
                    f,
                    "{}: roles.{} is not a profile name",
                    path.display(),
                    role_key(*role)
                )
            }
            ModelProfilesError::UnknownRoleProfile { role, profile } => {
                write!(
                    f,
                    "roles.{} names unknown profile {profile:?}",
                    role_key(*role)
                )
            }
            ModelProfilesError::InvalidMachineAgent {
                path,
                role,
                field,
                problem,
            } => {
                write!(
                    f,
                    "{}: {} {field} {}",
                    path.display(),
                    role_key(*role),
                    problem_text(*problem)
                )
            }
        }
    }
}

impl std::error::Error for ModelProfilesError {}

fn problem_text(problem: FieldProblem) -> &'static str {
    match problem {
        FieldProblem::Missing => "is missing",
        FieldProblem::Blank => "is empty",
        FieldProblem::NotASingleLineString => "is not a single-line string",
    }
}

fn role_key(role: AgentRole) -> &'static str {
    match role {
        AgentRole::Implementer => "implementer",
        AgentRole::Reviewer => "reviewer",
    }
}

/// The merged profiles and role defaults, profiles in first-seen order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModelProfiles {
    profiles: Vec<ModelProfile>,
    implementer: Option<String>,
    reviewer: Option<String>,
    // A table that cannot be read is kept as its error: it fails only a run that falls back to it.
    machine_implementer: Option<Result<ModelProfile, ModelProfilesError>>,
    machine_reviewer: Option<Result<ModelProfile, ModelProfilesError>>,
}

impl ModelProfiles {
    pub fn profiles(&self) -> &[ModelProfile] {
        &self.profiles
    }

    pub fn get(&self, name: &str) -> Option<&ModelProfile> {
        self.profiles.iter().find(|p| p.name == name)
    }

    /// The profile a person may pick by `name`: a file's, else one of [`review_only_profiles`].
    pub fn find(&self, name: &str) -> Option<ModelProfile> {
        self.get(name)
            .cloned()
            .or_else(|| parse_review_only_name(name))
    }

    /// Why `name` cannot be picked for `role`, as far as its profile alone tells; `None` when it can.
    pub fn role_refusal(&self, role: AgentRole, name: &str) -> Option<String> {
        let Some(profile) = self.find(name) else {
            return Some(format!(
                "the profile {name} is not defined in the model profiles"
            ));
        };
        let harness = &profile.harness;
        match role {
            AgentRole::Implementer => orq_agents::only_reviews(harness).then(|| {
                format!(
                    "the profile {name} runs on {harness}, which only reviews; pick another for the implementer"
                )
            }),
            AgentRole::Reviewer => orq_agents::only_builds(harness).then(|| {
                format!(
                    "the profile {name} runs on {harness}, which only builds; pick another for the reviewer"
                )
            }),
        }
    }

    /// The profile name `[roles]` assigns to the role, if any.
    pub fn role_profile_name(&self, role: AgentRole) -> Option<&str> {
        match role {
            AgentRole::Implementer => self.implementer.as_deref(),
            AgentRole::Reviewer => self.reviewer.as_deref(),
        }
    }

    /// The profile `[roles]` assigns to the role, if any.
    pub fn role(&self, role: AgentRole) -> Option<&ModelProfile> {
        self.get(self.role_profile_name(role)?)
    }

    /// This machine's default agent for the role: the `[implementer]` /
    /// `[reviewer]` table of `config.toml`, its effort as the thinking level,
    /// or why that table cannot be used.
    pub fn machine_default(
        &self,
        role: AgentRole,
    ) -> Option<Result<&ModelProfile, &ModelProfilesError>> {
        let entry = match role {
            AgentRole::Implementer => &self.machine_implementer,
            AgentRole::Reviewer => &self.machine_reviewer,
        };
        entry.as_ref().map(Result::as_ref)
    }
}

/// The profiles a harness that only reviews has without any file: `<harness>/<model>/<level>`, one for each
/// model and thinking level. None for any other harness.
pub fn review_only_profiles(harness: &str, models: &[String]) -> Vec<ModelProfile> {
    if !orq_agents::only_reviews(harness) {
        return Vec::new();
    }
    models
        .iter()
        .flat_map(|model| {
            orq_agents::effort_levels(harness)
                .iter()
                .map(move |level| review_only_profile(harness, model, level))
        })
        .collect()
}

fn review_only_profile(harness: &str, model: &str, level: &str) -> ModelProfile {
    ModelProfile {
        name: format!("{harness}/{model}/{level}"),
        harness: harness.to_string(),
        model: model.to_string(),
        thinking: Some(level.to_string()),
        provider: None,
    }
}

/// Reads a name [`review_only_profiles`] gives. The model is not looked up: the run finds out.
fn parse_review_only_name(name: &str) -> Option<ModelProfile> {
    let (harness, rest) = name.split_once('/')?;
    let (model, level) = rest.rsplit_once('/')?;
    let known = orq_agents::only_reviews(harness)
        && orq_agents::effort_levels(harness).contains(&level)
        && !model.is_empty()
        && model.trim() == model
        && !model.chars().any(char::is_control);
    known.then(|| review_only_profile(harness, model, level))
}

/// One file's contribution before merging.
struct Layer {
    profiles: Vec<ModelProfile>,
    implementer: Option<String>,
    reviewer: Option<String>,
}

/// Loads `user_config` (`config.toml`) then lays `repo_config` (`.orq.toml`)
/// over it: a profile of the same name is replaced whole, new ones are
/// appended, and each `[roles]` key overrides on its own. Absent files
/// contribute nothing.
pub fn load_model_profiles(
    user_config: &Path,
    repo_config: &Path,
) -> Result<ModelProfiles, ModelProfilesError> {
    let mut merged = ModelProfiles::default();
    if let Some(doc) = read_document(user_config)? {
        merged.machine_implementer =
            read_machine_agent(user_config, &doc, AgentRole::Implementer).transpose();
        merged.machine_reviewer =
            read_machine_agent(user_config, &doc, AgentRole::Reviewer).transpose();
    }
    for path in [user_config, repo_config] {
        let Some(layer) = read_layer(path)? else {
            continue;
        };
        for profile in layer.profiles {
            match merged.profiles.iter_mut().find(|p| p.name == profile.name) {
                Some(existing) => *existing = profile,
                None => merged.profiles.push(profile),
            }
        }
        if layer.implementer.is_some() {
            merged.implementer = layer.implementer;
        }
        if layer.reviewer.is_some() {
            merged.reviewer = layer.reviewer;
        }
    }
    for role in [AgentRole::Implementer, AgentRole::Reviewer] {
        if let Some(name) = merged.role_profile_name(role) {
            if merged.get(name).is_none() {
                return Err(ModelProfilesError::UnknownRoleProfile {
                    role,
                    profile: name.to_string(),
                });
            }
        }
    }
    Ok(merged)
}

/// The parsed file, `None` when it does not exist.
fn read_document(path: &Path) -> Result<Option<DocumentMut>, ModelProfilesError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(ModelProfilesError::Io {
                path: path.to_path_buf(),
                message: error.to_string(),
            })
        }
    };
    text.parse::<DocumentMut>()
        .map(Some)
        .map_err(|error| ModelProfilesError::Malformed {
            path: path.to_path_buf(),
            message: error.to_string(),
        })
}

/// The `[implementer]` / `[reviewer]` table as a profile named after the role.
/// The model may still be under `profile`, its name before the rename.
fn read_machine_agent(
    path: &Path,
    doc: &DocumentMut,
    role: AgentRole,
) -> Result<Option<ModelProfile>, ModelProfilesError> {
    let Some(item) = doc.get(role_key(role)) else {
        return Ok(None);
    };
    let invalid = |field, problem| ModelProfilesError::InvalidMachineAgent {
        path: path.to_path_buf(),
        role,
        field,
        problem,
    };
    let table = item
        .as_table_like()
        .ok_or_else(|| invalid("harness", FieldProblem::NotASingleLineString))?;
    let field =
        |field: &'static str, required: bool| -> Result<Option<String>, ModelProfilesError> {
            let found = table.get(field).or_else(|| {
                if field == "model" {
                    table.get("profile")
                } else {
                    None
                }
            });
            match found {
                None if required => Err(invalid(field, FieldProblem::Missing)),
                None => Ok(None),
                Some(item) => match clean(item) {
                    Ok(Some(text)) => Ok(Some(text)),
                    Ok(None) => Err(invalid(field, FieldProblem::Blank)),
                    Err(()) => Err(invalid(field, FieldProblem::NotASingleLineString)),
                },
            }
        };
    Ok(Some(ModelProfile {
        name: role_key(role).to_string(),
        harness: field("harness", true)?.unwrap_or_default(),
        model: field("model", true)?.unwrap_or_default(),
        thinking: field("effort", false)?,
        provider: None,
    }))
}

fn read_layer(path: &Path) -> Result<Option<Layer>, ModelProfilesError> {
    let Some(doc) = read_document(path)? else {
        return Ok(None);
    };
    let not_a_profile = |profile: &str| ModelProfilesError::NotAProfile {
        path: path.to_path_buf(),
        profile: profile.to_string(),
    };

    let mut profiles = Vec::new();
    if let Some(models) = doc.get("models") {
        let models = models
            .as_table_like()
            .ok_or_else(|| not_a_profile("models"))?;
        for (name, item) in models.iter() {
            // Role values are trimmed on read, so only a trimmed name is referenceable.
            if name.is_empty() || name.trim() != name || name.chars().any(char::is_control) {
                return Err(ModelProfilesError::InvalidProfileName {
                    path: path.to_path_buf(),
                    profile: name.to_string(),
                });
            }
            let table = item.as_table_like().ok_or_else(|| not_a_profile(name))?;
            profiles.push(read_profile(path, name, table)?);
        }
    }

    let (mut implementer, mut reviewer) = (None, None);
    if let Some(roles) = doc.get("roles") {
        let roles =
            roles
                .as_table_like()
                .ok_or_else(|| ModelProfilesError::InvalidRolesSection {
                    path: path.to_path_buf(),
                })?;
        implementer = read_role(path, roles, AgentRole::Implementer)?;
        reviewer = read_role(path, roles, AgentRole::Reviewer)?;
    }
    Ok(Some(Layer {
        profiles,
        implementer,
        reviewer,
    }))
}

fn read_role(
    path: &Path,
    roles: &dyn TableLike,
    role: AgentRole,
) -> Result<Option<String>, ModelProfilesError> {
    let Some(item) = roles.get(role_key(role)) else {
        return Ok(None);
    };
    clean(item)
        .ok()
        .flatten()
        .map(Some)
        .ok_or_else(|| ModelProfilesError::InvalidRole {
            path: path.to_path_buf(),
            role,
        })
}

fn read_profile(
    path: &Path,
    name: &str,
    table: &dyn TableLike,
) -> Result<ModelProfile, ModelProfilesError> {
    let field =
        |field: &'static str, required: bool| -> Result<Option<String>, ModelProfilesError> {
            let problem = |problem| ModelProfilesError::InvalidField {
                path: path.to_path_buf(),
                profile: name.to_string(),
                field,
                problem,
            };
            match table.get(field) {
                None if required => Err(problem(FieldProblem::Missing)),
                None => Ok(None),
                Some(item) => match clean(item) {
                    Ok(Some(text)) => Ok(Some(text)),
                    Ok(None) => Err(problem(FieldProblem::Blank)),
                    Err(()) => Err(problem(FieldProblem::NotASingleLineString)),
                },
            }
        };
    Ok(ModelProfile {
        name: name.to_string(),
        harness: field("harness", true)?.unwrap_or_default(),
        model: field("model", true)?.unwrap_or_default(),
        thinking: field("thinking", false)?,
        provider: field("provider", false)?,
    })
}

/// `Ok(Some(text))` for a trimmed non-empty single-line string, `Ok(None)` for
/// a blank one, `Err` for any other value.
fn clean(item: &Item) -> Result<Option<String>, ()> {
    let text = item.as_str().ok_or(())?;
    if text.chars().any(char::is_control) {
        return Err(());
    }
    let text = text.trim();
    Ok((!text.is_empty()).then(|| text.to_string()))
}
