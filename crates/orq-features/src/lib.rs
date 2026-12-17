use orq_core::FeatureStatus;
use serde::Deserialize;
#[cfg(unix)]
use std::path::Path;

/// One entry of a project's `.tdd-features.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureEntry {
    pub feature_name: String,
    pub description: Option<String>,
    pub depends_on: Vec<String>,
    pub status: LedgerStatus,
    pub test_file: Option<String>,
    pub target_files: Vec<String>,
    pub recorded_at: Option<String>,
    pub cycles_completed: Option<u64>,
    /// Optional scheduling hint; absent (`None`) means exclusive to consumers.
    pub parallelizable: Option<bool>,
    /// The branch of the run an `awaiting_delivery` entry waits on (`heldOn`).
    pub held_on: Option<String>,
    /// The run an `awaiting_delivery` entry waits on (`heldBy`).
    pub held_by: Option<String>,
    /// How the feature's work is done (`kind`); `tdd` when the entry has none.
    pub kind: LedgerKind,
    /// Whether the drafter judged this a quick fix (`quickFix`); false when the entry has none.
    pub quick_fix: bool,
    /// The implementer's thinking level for this feature's runs (`effort`); `None` leaves the profile's.
    pub effort: Option<String>,
    /// The implementer's model for this feature's runs (`model`); `None` leaves the profile's.
    pub model: Option<String>,
}

/// A ledger status: one Orq knows, or the verbatim text of one it does not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerStatus {
    Known(FeatureStatus),
    Unrecognised(String),
}

impl LedgerStatus {
    /// The known status, or `None` for an unrecognised one (never transitionable).
    pub fn known(&self) -> Option<FeatureStatus> {
        match self {
            LedgerStatus::Known(status) => Some(*status),
            LedgerStatus::Unrecognised(_) => None,
        }
    }

    /// The status as written in `.tdd-features.json`.
    pub fn as_str(&self) -> &str {
        match self {
            LedgerStatus::Known(FeatureStatus::Draft) => "draft",
            LedgerStatus::Known(FeatureStatus::Pending) => "pending",
            LedgerStatus::Known(FeatureStatus::InProgress) => "in_progress",
            LedgerStatus::Known(FeatureStatus::AwaitingDelivery) => "awaiting_delivery",
            LedgerStatus::Known(FeatureStatus::Completed) => "completed",
            LedgerStatus::Known(FeatureStatus::Abandoned) => "abandoned",
            LedgerStatus::Unrecognised(text) => text,
        }
    }

    fn from_text(text: String) -> Self {
        match text.as_str() {
            "draft" => LedgerStatus::Known(FeatureStatus::Draft),
            "pending" => LedgerStatus::Known(FeatureStatus::Pending),
            "in_progress" => LedgerStatus::Known(FeatureStatus::InProgress),
            "awaiting_delivery" => LedgerStatus::Known(FeatureStatus::AwaitingDelivery),
            "completed" => LedgerStatus::Known(FeatureStatus::Completed),
            "abandoned" => LedgerStatus::Known(FeatureStatus::Abandoned),
            _ => LedgerStatus::Unrecognised(text),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawEntry {
    feature_name: String,
    description: Option<String>,
    #[serde(default)]
    depends_on: Vec<String>,
    status: String,
    test_file: Option<String>,
    #[serde(default)]
    target_files: Vec<String>,
    recorded_at: Option<String>,
    cycles_completed: Option<u64>,
    /// Kept as a raw value so `null` and wrong types can be told from absence.
    #[serde(default, deserialize_with = "present_value")]
    parallelizable: Option<serde_json::Value>,
    /// Read only when it is a string: a ledger edited by hand is not refused for it.
    #[serde(default, deserialize_with = "present_value")]
    held_on: Option<serde_json::Value>,
    #[serde(default, deserialize_with = "present_value")]
    held_by: Option<serde_json::Value>,
    #[serde(default, deserialize_with = "present_value")]
    kind: Option<serde_json::Value>,
    /// Read only when it is `true`, as `heldOn` is read only as a string.
    #[serde(default, deserialize_with = "present_value")]
    quick_fix: Option<serde_json::Value>,
    /// Read only when it is a string, as `heldOn` is.
    #[serde(default, deserialize_with = "present_value")]
    effort: Option<serde_json::Value>,
    #[serde(default, deserialize_with = "present_value")]
    model: Option<serde_json::Value>,
}

fn present_value<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<serde_json::Value>, D::Error> {
    serde_json::Value::deserialize(d).map(Some)
}

/// A `RawEntry` that only accepts a JSON object: serde's derived struct
/// deserialiser would also take a positional array.
struct ObjectEntry(RawEntry);

impl<'de> Deserialize<'de> for ObjectEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = ObjectEntry;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a feature entry object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<ObjectEntry, A::Error> {
                RawEntry::deserialize(serde::de::value::MapAccessDeserializer::new(map))
                    .map(ObjectEntry)
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

impl RawEntry {
    /// The checked entry; the error names the feature and the offending field.
    fn into_entry(self) -> Result<FeatureEntry, String> {
        let parallelizable = match &self.parallelizable {
            None => None,
            Some(serde_json::Value::Bool(flag)) => Some(*flag),
            Some(_) => {
                return Err(format!(
                    "feature \"{}\": parallelizable must be true or false when present",
                    self.feature_name
                ));
            }
        };
        let kind = match &self.kind {
            None => LedgerKind::Tdd,
            Some(value) => match value.as_str().and_then(LedgerKind::parse) {
                Some(kind) => kind,
                None => {
                    return Err(format!(
                        "feature \"{}\": kind must be {LEDGER_KINDS} when present",
                        self.feature_name
                    ))
                }
            },
        };
        let mut entry = FeatureEntry::from(self);
        entry.parallelizable = parallelizable;
        entry.kind = kind;
        Ok(entry)
    }
}

impl From<RawEntry> for FeatureEntry {
    fn from(raw: RawEntry) -> Self {
        FeatureEntry {
            parallelizable: None,
            feature_name: raw.feature_name,
            description: raw.description,
            depends_on: raw.depends_on,
            status: LedgerStatus::from_text(raw.status),
            test_file: raw.test_file,
            target_files: raw.target_files,
            recorded_at: raw.recorded_at,
            cycles_completed: raw.cycles_completed,
            held_on: raw
                .held_on
                .and_then(|value| value.as_str().map(str::to_string)),
            held_by: raw
                .held_by
                .and_then(|value| value.as_str().map(str::to_string)),
            kind: LedgerKind::Tdd,
            quick_fix: raw.quick_fix == Some(serde_json::Value::Bool(true)),
            effort: raw
                .effort
                .and_then(|value| value.as_str().map(str::to_string)),
            model: raw
                .model
                .and_then(|value| value.as_str().map(str::to_string)),
        }
    }
}

/// Parses the text of a `.tdd-features.json`, keeping entry order.
pub fn parse_ledger(text: &str) -> Result<Vec<FeatureEntry>, serde_json::Error> {
    let raw: Vec<RawEntry> = serde_json::from_str(text)?;
    raw.into_iter()
        .map(|entry| {
            entry
                .into_entry()
                .map_err(<serde_json::Error as serde::de::Error>::custom)
        })
        .collect()
}

/// Why a ledger could not be loaded.
#[derive(Debug)]
pub enum LedgerError {
    /// The project has no ledger at the path that was looked for.
    Missing { path: std::path::PathBuf },
    /// The ledger exists but could not be read.
    Unreadable {
        path: std::path::PathBuf,
        source: std::io::Error,
    },
    /// The ledger was read but is not a valid feature list.
    Malformed {
        path: std::path::PathBuf,
        reason: String,
        /// 1-based (line, column), for syntax errors only.
        position: Option<(usize, usize)>,
    },
}

/// Loads and validates the ledger at `path`; never writes it.
pub fn load_ledger(path: &std::path::Path) -> Result<Vec<FeatureEntry>, LedgerError> {
    let bytes = std::fs::read(path).map_err(|source| match source.kind() {
        std::io::ErrorKind::NotFound => LedgerError::Missing {
            path: path.to_path_buf(),
        },
        _ => LedgerError::Unreadable {
            path: path.to_path_buf(),
            source,
        },
    })?;
    parse_ledger_bytes(path, &bytes)
}

/// Validates ledger `bytes` that were read from `path`.
fn parse_ledger_bytes(
    path: &std::path::Path,
    bytes: &[u8],
) -> Result<Vec<FeatureEntry>, LedgerError> {
    let malformed = |reason: String, position| LedgerError::Malformed {
        path: path.to_path_buf(),
        reason,
        position,
    };
    // Deserialise straight into `RawEntry`: going through `Value` first would
    // silently keep the last of any repeated key.
    let raw: Vec<ObjectEntry> = match serde_json::from_slice(bytes) {
        Ok(raw) => raw,
        Err(e) if e.classify() != serde_json::error::Category::Data => {
            return Err(malformed(e.to_string(), Some((e.line(), e.column()))));
        }
        Err(e) => {
            return Err(malformed(
                describe_shape_error(bytes).unwrap_or_else(|| e.to_string()),
                None,
            ))
        }
    };
    let mut seen = std::collections::HashSet::new();
    for ObjectEntry(entry) in &raw {
        if !seen.insert(entry.feature_name.as_str()) {
            return Err(malformed(
                format!("featureName \"{}\" is repeated", entry.feature_name),
                None,
            ));
        }
    }
    raw.into_iter()
        .map(|ObjectEntry(entry)| entry.into_entry().map_err(|reason| malformed(reason, None)))
        .collect()
}

/// Names what is wrong when the text is valid JSON but not a feature list:
/// not an array, or an entry without a string `featureName`.
fn describe_shape_error(bytes: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let Some(items) = value.as_array() else {
        return Some("expected a JSON array of features".to_string());
    };
    let index = items.iter().position(|item| {
        item.get("featureName")
            .and_then(serde_json::Value::as_str)
            .is_none()
    })?;
    Some(format!("entry {index} has no string featureName"))
}

const LEDGER_FILE: &str = ".tdd-features.json";

/// The ledger file for a resolved project: the worktree's own when it has
/// one, otherwise the main checkout's. Derived only from `project`, so an
/// inherited `TDD_FEATURES_PATH` is never consulted. Only a confirmed absence
/// falls back: a local ledger that cannot be inspected stays the answer, so
/// loading it reports the real error.
///
/// Known limitation: a repository whose Git directory is kept outside the
/// checkout *and* is itself named `.git` looks to Git exactly like a normal
/// checkout, so a linked worktree of it resolves to that directory's parent.
pub fn ledger_path(project: &orq_git::Project) -> std::path::PathBuf {
    let own = project.root.join(LEDGER_FILE);
    if !project.is_linked_worktree || own.try_exists().unwrap_or(true) {
        return own;
    }
    match orq_git::main_checkout_root(project) {
        Some(main_root) => main_root.join(LEDGER_FILE),
        None => own,
    }
}

mod edit;
pub use edit::{set_entry_status, set_entry_statuses, EditError};

mod write;
pub use write::write_ledger_atomic;

pub mod archive;

mod save;
pub use save::{AppendError, Appended, EditFieldsError, FieldEdits, LoadedLedger, SaveError};

/// Copies the ledger at `path`, whose current `bytes` are about to be replaced, into Orq's snapshot
/// folder for its project. A failure is logged and never stops the write it precedes.
#[cfg(unix)]
pub(crate) fn snapshot_before_write(path: &Path, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    let attempt = || -> Result<(), String> {
        let dir = path
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let project = orq_git::resolve_project(dir).map_err(|e| format!("{e:?}"))?;
        let roots = orq_core::storage::StorageRoots::resolve(&|name| std::env::var(name).ok())
            .map_err(|e| e.to_string())?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_secs();
        orq_core::storage::snapshot_ledger(&roots.data, &orq_git::project_id(&project), bytes, now)
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    if let Err(message) = attempt() {
        eprintln!(
            "orq: could not snapshot the ledger {}: {message}",
            path.display()
        );
    }
}

mod settings;
pub use settings::{settings_path, MachineRunLimits, Settings, SettingsError};

mod profiles;
pub use profiles::{AgentProfile, AgentRole, ProfileError};

mod reviewer_config;
pub use reviewer_config::{
    load_reviewer_config, resolve_reviewer, EffectiveReviewer, ReviewerConfigError,
    ReviewerResolution, TddReviewerConfig,
};

mod draft;
pub use draft::{FeatureDraft, LedgerKind, LEDGER_KINDS};

mod promote;
pub use promote::{
    implementing_run, in_implement_step, promote_feature, promote_feature_waiting,
    reopen_completed_feature, reopen_open_findings, PromoteError, ReopenedFinding, RunEvents,
    FINDING_REOPENED,
};

mod reopen;
pub use reopen::{
    await_delivery, close_features, complete_run_features, deliver_run_features,
    reopen_discarded_features, reopen_features, reopen_features_before_save,
    reopen_unfinished_features, restore_completed_features,
};

mod validate;
pub use validate::{
    archived_dependency_notes, drop_archived_dependencies, feature_name_problem,
    validate_changed_entries, validate_entries, validate_entries_with_archive, ExistingProblem,
    ValidationError,
};

mod spec_file;
pub use spec_file::{resolve_spec_file, spec_file_candidates, spec_file_choices, SpecFileError};

mod diagnostics;
pub use diagnostics::{
    generation_log_dir, redact_secrets, write_generation_report, GenerationReport,
};

mod generation;
pub use generation::{
    generation_artifact_dir, run_generation, run_generation_cancellable, run_generation_diagnosed,
    GenerationError, GenerationRequest, RunDiagnostics, DIAGNOSTIC_BYTES,
};

mod extract;
pub use extract::{extract_candidates, Candidate, ExtractError};

mod candidates;
pub use candidates::{review_candidates, CandidateProblem, ReviewedCandidate, Verdict};

mod model_profiles;
pub use model_profiles::{
    load_model_profiles, FieldProblem, ModelProfile, ModelProfiles, ModelProfilesError,
};

mod eligibility;
pub use eligibility::{
    check_resume_eligibility, check_resume_eligibility_with_archive, check_run_eligibility,
    check_run_eligibility_with_archive, order_resume_group, order_resume_group_with_archive,
    order_run_group, order_run_group_with_archive, GroupRefusal, Ineligible, UnmetDependency,
};

mod launch_request;
pub use launch_request::LaunchRequest;
mod run_models;
pub use run_models::{
    default_role_profiles, resolve_project_run_models, resolve_run_models, role_fallback,
    FallbackSource, ProjectAgents, ResolvedModel, ResolvedModels, RunModelsError, RunSelection,
};
