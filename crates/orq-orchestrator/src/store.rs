//! The file-based run store: one directory per run under the Orq state dir,
//! `runs/<run-id>/run.json`, holding the run's immutable inputs. It lives
//! outside the project tree. SQLite replaces it in a later milestone.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use orq_core::project_settings::Delivery;
use serde::{Deserialize, Serialize};

/// The model profile resolved for one role at run start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleProfile {
    pub harness: String,
    pub model: String,
    pub thinking: Option<String>,
    /// Where `thinking` came from (`flag`, `feature` or `profile`); left out when not recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_source: Option<String>,
    /// Where `model` came from (`flag`, `setting`, `feature` or `profile`); left out when not recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_source: Option<String>,
}

/// The inputs a run is created with. Never rewritten afterwards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecord {
    pub run_id: String,
    pub project_id: String,
    pub feature_id: String,
    pub remote: String,
    pub provider: String,
    pub target_branch: String,
    pub base_sha: String,
    pub branch: String,
    pub worktree: PathBuf,
    /// The credential-free repository url the run was started against. Provider calls and the
    /// push are refused when the remote no longer resolves to it. Empty on records that predate it.
    #[serde(default)]
    pub repository: String,
    pub profiles: BTreeMap<String, RoleProfile>,
    /// What the run does once its work is ready, fixed when it starts. Records that predate it
    /// open a review, which is all a run did then.
    #[serde(default, with = "delivery_text")]
    pub delivery: Delivery,
}

/// The project's and the machine's settings a run goes by, written once beside its record when it
/// starts (`settings.json`): the rest of the run reads this copy, never the settings as they are
/// later. A resumed run is a run of its own, and writes the settings as they are when it resumes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrozenSettings {
    /// Whether the run's work gets a delivery review before it is delivered.
    pub delivery_review: bool,
    /// Whether a fresh start of a review project pulls its target first.
    pub pull_target_before_runs: bool,
    /// The project's limits: at most this many of its runs active at once, and this much free
    /// disk, in GB, to start or resume one.
    pub max_active_runs: Option<u8>,
    pub min_free_disk_gb: Option<u32>,
    /// The machine's limits, across every project.
    pub machine_max_active: Option<usize>,
    pub machine_min_free_disk_gb: Option<u32>,
}

/// The file in a run's directory that holds its [`FrozenSettings`].
const FROZEN_SETTINGS_FILE: &str = "settings.json";

/// A delivery is stored as the text the project's settings use for it, so an unknown one is an
/// error rather than read as another.
mod delivery_text {
    use orq_core::project_settings::Delivery;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(delivery: &Delivery, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(delivery.as_str())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Delivery, D::Error> {
        let text = String::deserialize(deserializer)?;
        Delivery::parse(&text)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown delivery {text:?}")))
    }
}

/// What [`RunStore::claim_lock`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    /// The lock was free and is now the run's.
    Taken,
    /// The run already held it.
    AlreadyHeld,
    /// Another run holds it; it was left alone.
    HeldByAnother,
}

/// One line of `events.jsonl`: the spec's event envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub schema_version: u32,
    pub event_id: String,
    pub run_id: String,
    pub project_id: String,
    pub feature_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub stage: Option<String>,
    pub attempt: u32,
    pub occurred_at: String,
    pub payload: serde_json::Value,
}

#[derive(Debug)]
pub enum StoreError {
    /// The run id is empty, hidden or contains anything but `[A-Za-z0-9._-]`.
    InvalidRunId(String),
    AlreadyExists(String),
    /// Another run of the same project and feature is still active.
    FeatureBusy {
        active_run_id: String,
    },
    /// The project already has as many active runs as it allows: each as (run id, feature id).
    ProjectAtLimit {
        active: Vec<(String, String)>,
    },
    /// The machine already has as many active runs as it allows, across every project: each as
    /// (project id, run id).
    MachineAtLimit {
        active: Vec<(String, String)>,
    },
    /// A quick fix's start while another quick fix of the project runs: one runs at a time.
    QuickFixRunning {
        run_id: String,
        feature_id: String,
    },
    NotFound(String),
    Io(std::io::Error),
    Corrupt(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::InvalidRunId(id) => write!(f, "invalid run id {id:?}"),
            StoreError::AlreadyExists(id) => write!(f, "run {id} already exists"),
            StoreError::FeatureBusy { active_run_id } => {
                write!(f, "the feature already has an active run: {active_run_id}")
            }
            StoreError::ProjectAtLimit { active } => {
                write!(f, "the project already has {} active runs", active.len())
            }
            StoreError::MachineAtLimit { active } => {
                write!(f, "the machine already has {} active runs", active.len())
            }
            StoreError::QuickFixRunning { run_id, feature_id } => write!(
                f,
                "the quick fix {feature_id} is running ({run_id}): one quick fix runs at a time"
            ),
            StoreError::NotFound(id) => write!(f, "run {id} not found"),
            StoreError::Io(err) => write!(f, "run store I/O error: {err}"),
            StoreError::Corrupt(why) => write!(f, "run record is corrupt: {why}"),
        }
    }
}

impl std::error::Error for StoreError {}

/// The id runs and locks file a feature named `name` in the ledger under: every character that is
/// not an ASCII letter, digit, `.`, `_` or `-` becomes `_`. Ledger names and run ids are compared
/// through it, on every side.
pub fn feature_id(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// The quick fixes of a ledger whose entries are `(name, quick fix)`, as (feature id, name). An id
/// two entries' names share is left out: a run filed under it cannot be told for either, so
/// neither runs as a quick fix.
pub fn quick_fix_ids<'a>(
    entries: impl IntoIterator<Item = (&'a str, bool)>,
) -> Vec<(String, String)> {
    let mut named: std::collections::HashMap<String, (usize, &'a str, bool)> =
        std::collections::HashMap::new();
    let mut order = Vec::new();
    for (name, quick_fix) in entries {
        let id = feature_id(name);
        let seen = named.entry(id.clone()).or_insert_with(|| {
            order.push(id);
            (0, name, quick_fix)
        });
        seen.0 += 1;
    }
    order
        .into_iter()
        .filter_map(|id| match named.get(&id) {
            Some(&(1, name, true)) => Some((id, name.to_string())),
            _ => None,
        })
        .collect()
}

/// Whether a run of `members` (feature ids, the first naming it) is a quick fix in a project whose
/// quick fixes are `quick_fixes` (feature ids): a run of one quick-fix feature alone. A group is
/// never a quick fix, whichever feature leads it.
pub fn is_quick_fix_run(members: &[String], quick_fixes: &[String]) -> bool {
    matches!(members, [only] if quick_fixes.contains(only))
}

/// An active run of a project, as the quick-fix lane counts it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneRun {
    pub run_id: String,
    pub feature_id: String,
    /// A run of one quick-fix feature alone (see [`is_quick_fix_run`]).
    pub quick_fix: bool,
}

/// The project's `active` runs a start is counted against, as (run id, feature id): every one of
/// them, a running quick fix as well, since a quick fix counts as one active run like any other. A
/// quick fix's start (`starting_quick`) is refused while another quick fix runs (`Err` names that
/// run): one quick fix runs at a time.
pub fn quick_fix_lane(
    starting_quick: bool,
    active: Vec<LaneRun>,
) -> Result<Vec<(String, String)>, (String, String)> {
    if let Some(going) = active.iter().find(|run| starting_quick && run.quick_fix) {
        return Err((going.run_id.clone(), going.feature_id.clone()));
    }
    Ok(active
        .into_iter()
        .map(|run| (run.run_id, run.feature_id))
        .collect())
}

/// The limits on active runs a start is held to; `None` is no limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunLimits {
    /// At most this many of the project's runs active at once.
    pub project: Option<usize>,
    /// At most this many runs active at once on the machine, across every project.
    pub machine: Option<usize>,
}

impl From<std::io::Error> for StoreError {
    fn from(err: std::io::Error) -> Self {
        StoreError::Io(err)
    }
}

pub struct RunStore {
    root: PathBuf,
}

impl RunStore {
    pub fn new(root: &Path) -> Self {
        RunStore {
            root: root.to_path_buf(),
        }
    }

    pub(crate) fn run_dir(&self, run_id: &str) -> Result<PathBuf, StoreError> {
        let valid = !run_id.is_empty()
            && !run_id.starts_with('.')
            && run_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !valid {
            return Err(StoreError::InvalidRunId(run_id.to_string()));
        }
        Ok(self.root.join("runs").join(run_id))
    }

    /// The folder of a run's logs (`runs/<run_id>/logs`, or `logs/<run_id>` for a run that wrote them
    /// there before), where its gate and accept logs are written.
    pub(crate) fn log_dir(&self, run_id: &str) -> Result<PathBuf, StoreError> {
        self.run_dir(run_id)?;
        Ok(orq_core::storage::run_log_dir(&self.root, run_id))
    }

    /// The ids of the directories under `runs/`, sorted; none when the store has no runs yet.
    pub fn run_ids(&self) -> Result<Vec<String>, StoreError> {
        let entries = match fs::read_dir(self.root.join("runs")) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };
        let mut ids = Vec::new();
        for entry in entries {
            let entry = entry?;
            // Only real directories are runs (a symlink is not followed); a name that is not
            // valid UTF-8 cannot be a run id.
            if !entry.file_type()?.is_dir() {
                continue;
            }
            if let Ok(name) = entry.file_name().into_string() {
                ids.push(name);
            }
        }
        ids.sort();
        Ok(ids)
    }

    /// Create a run and take its project+feature lock.
    pub fn start_run(&self, record: &RunRecord) -> Result<(), StoreError> {
        self.start_group_run(record, std::slice::from_ref(&record.feature_id))
    }

    /// Create a run of several features and take the lock of each, `members` in order. The
    /// record's own feature must be among them, and none may repeat. If a start fails nothing
    /// is kept: the locks already taken are released (each only if this run still owns it) and
    /// no run is recorded.
    pub fn start_group_run(
        &self,
        record: &RunRecord,
        members: &[String],
    ) -> Result<(), StoreError> {
        self.run_dir(&record.run_id)?;
        if !members.contains(&record.feature_id) {
            return Err(StoreError::Corrupt(format!(
                "the group does not include {}",
                record.feature_id
            )));
        }
        if let Some(repeated) = members
            .iter()
            .enumerate()
            .find(|(i, id)| members[..*i].contains(id))
            .map(|(_, id)| id)
        {
            return Err(StoreError::Corrupt(format!(
                "{repeated} is in the group twice"
            )));
        }
        let mut taken: Vec<&String> = Vec::new();
        let undo = |store: &RunStore, taken: &[&String]| {
            for id in taken {
                let _ = store.finish_run(&record.project_id, id, &record.run_id);
            }
        };
        for id in members {
            if let Err(err) = self.take_lock(&record.project_id, id, &record.run_id) {
                undo(self, &taken);
                return Err(err);
            }
            taken.push(id);
        }
        if let Err(err) = self.create(record) {
            undo(self, &taken);
            return Err(err);
        }
        Ok(())
    }

    /// [`RunStore::start_group_run`], refused when the project already has `max_active` active
    /// runs. The count and the start are made under the project's lock, so of two starts at
    /// once only as many pass as the limit leaves room for. No limit starts as before.
    pub fn start_group_run_limited(
        &self,
        record: &RunRecord,
        members: &[String],
        max_active: Option<usize>,
    ) -> Result<(), StoreError> {
        self.start_group_run_within(
            record,
            members,
            RunLimits {
                project: max_active,
                machine: None,
            },
        )
    }

    /// [`RunStore::start_group_run`], refused when the machine already has `limits.machine` active
    /// runs across every project, or the project `limits.project` of its own. Each count and the
    /// start are made under its lock, the machine's taken before the project's, so of two starts
    /// at once only as many pass as the limits leave room for. No limit starts as before.
    pub fn start_group_run_within(
        &self,
        record: &RunRecord,
        members: &[String],
        limits: RunLimits,
    ) -> Result<(), StoreError> {
        self.start_group_run_in_lane(record, members, limits, &[])
    }

    /// [`RunStore::start_group_run_within`] in a project whose quick fixes are `quick_fixes` (feature
    /// ids): every start counts all the project's active runs against its limit, a running quick fix
    /// as one like any other, and a quick fix's start (one feature) is refused while another quick
    /// fix runs, as [`quick_fix_lane`] counts them. The check and the start are made under the
    /// project's lock, with no project limit as well.
    pub fn start_group_run_in_lane(
        &self,
        record: &RunRecord,
        members: &[String],
        limits: RunLimits,
        quick_fixes: &[String],
    ) -> Result<(), StoreError> {
        let _machine = match limits.machine {
            Some(max_active) => {
                let guard = self.machine_guard()?;
                let active = self.active_machine_runs()?;
                if active.len() >= max_active {
                    return Err(StoreError::MachineAtLimit { active });
                }
                Some(guard)
            }
            None => None,
        };
        if limits.project.is_none() && quick_fixes.is_empty() {
            return self.start_group_run(record, members);
        }
        let _project = self.project_guard(&record.project_id)?;
        let active = quick_fix_lane(
            is_quick_fix_run(members, quick_fixes),
            self.active_lane_runs(&record.project_id, quick_fixes)?,
        )
        .map_err(|(run_id, feature_id)| StoreError::QuickFixRunning { run_id, feature_id })?;
        if limits
            .project
            .is_some_and(|max_active| active.len() >= max_active)
        {
            return Err(StoreError::ProjectAtLimit { active });
        }
        self.start_group_run(record, members)
    }

    /// The machine's active runs, across every project, as (project id, run id) in run id order;
    /// active as [`RunStore::active_project_runs`] counts it.
    pub fn active_machine_runs(&self) -> Result<Vec<(String, String)>, StoreError> {
        let runs = self.runs_where(|_| true)?;
        let projects: std::collections::HashMap<&str, &str> = runs
            .iter()
            .map(|(run_id, record, _)| (run_id.as_str(), record.project_id.as_str()))
            .collect();
        Ok(crate::resume::active_runs(&runs)
            .into_iter()
            .map(|(run_id, _)| (projects[run_id.as_str()].to_string(), run_id))
            .collect())
    }

    /// Every recorded run whose record `keep` accepts, with its events, in run id order.
    fn runs_where(
        &self,
        keep: impl Fn(&RunRecord) -> bool,
    ) -> Result<Vec<(String, RunRecord, Vec<Event>)>, StoreError> {
        let mut runs = Vec::new();
        for run_id in self.run_ids()? {
            let record = match self.load(&run_id) {
                Ok(record) => record,
                // Removed since it was listed.
                Err(StoreError::NotFound(_)) => continue,
                Err(err) => return Err(err),
            };
            if !keep(&record) {
                continue;
            }
            let events = self.events(&run_id)?;
            runs.push((run_id, record, events));
        }
        Ok(runs)
    }

    /// An exclusive advisory lock on starts across the whole machine, released when the handle is
    /// dropped. Its name starts with a dot, which no project id may, so it is never a project's.
    fn machine_guard(&self) -> Result<fs::File, StoreError> {
        let dir = self.root.join("guards");
        fs::create_dir_all(&dir)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(dir.join(".machine"))?;
        file.lock()?;
        Ok(file)
    }

    /// The project's active runs, as (run id, feature id) in run id order: running, pausing or
    /// paused, and not continued by a later run (see [`crate::active_runs`]). A run recorded with
    /// no events yet has just started.
    pub fn active_project_runs(
        &self,
        project_id: &str,
    ) -> Result<Vec<(String, String)>, StoreError> {
        let runs = self.runs_where(|record| record.project_id == project_id)?;
        Ok(crate::resume::active_runs(&runs))
    }

    /// [`RunStore::active_project_runs`], each told a quick fix or not in a project whose quick fixes
    /// are `quick_fixes` (feature ids): a run of one quick-fix feature alone, by the group it
    /// recorded. A run that holds the lock of another feature too is a group that has not recorded
    /// itself yet.
    pub fn active_lane_runs(
        &self,
        project_id: &str,
        quick_fixes: &[String],
    ) -> Result<Vec<LaneRun>, StoreError> {
        let runs = self.runs_where(|record| record.project_id == project_id)?;
        let active = crate::resume::active_runs(&runs);
        // With no quick fixes no run is one, and no run's group is read.
        let by_id: std::collections::HashMap<&str, _> = if quick_fixes.is_empty() {
            std::collections::HashMap::new()
        } else {
            runs.iter()
                .map(|(id, record, events)| (id.as_str(), (record, events)))
                .collect()
        };
        let mut lane = Vec::with_capacity(active.len());
        for (run_id, feature_id) in active {
            let quick_fix = match by_id.get(run_id.as_str()) {
                Some((record, events)) => {
                    is_quick_fix_run(&crate::resume::members_of(record, events), quick_fixes)
                        && !self.holds_another_lock(project_id, &feature_id, &run_id)?
                }
                None => false,
            };
            lane.push(LaneRun {
                run_id,
                feature_id,
                quick_fix,
            });
        }
        Ok(lane)
    }

    /// Whether `run_id` holds the lock of a feature of the project other than `feature_id`.
    fn holds_another_lock(
        &self,
        project_id: &str,
        feature_id: &str,
        run_id: &str,
    ) -> Result<bool, StoreError> {
        // A feature id no lock can be filed under holds none.
        let Ok(own) = self.lock_path(project_id, feature_id) else {
            return Ok(false);
        };
        let Some(locks) = own.parent() else {
            return Ok(false);
        };
        let entries = match fs::read_dir(locks) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(err.into()),
        };
        for entry in entries {
            let path = entry?.path();
            if path == own || path.extension().is_none_or(|ext| ext != "lock") {
                continue;
            }
            // A lock released while it is read is gone; one that cannot be read leaves it untold.
            match fs::read_to_string(&path) {
                Ok(owner) if owner.trim() == run_id => return Ok(true),
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
        }
        Ok(false)
    }

    /// An exclusive advisory lock on the project's start, released when the handle is dropped.
    /// Its name starts with a dot, which no feature id may, so it never shares a feature's guard.
    fn project_guard(&self, project_id: &str) -> Result<fs::File, StoreError> {
        self.lock_path(project_id, "project")?;
        self.locked_guard(project_id, std::ffi::OsStr::new(".project"))
    }

    /// Release the lock of every member that `run_id` owns. Every member is tried; the first
    /// failure is returned afterwards.
    pub fn finish_group_run(
        &self,
        project_id: &str,
        members: &[String],
        run_id: &str,
    ) -> Result<(), StoreError> {
        let mut first = None;
        for id in members {
            if let Err(err) = self.finish_run(project_id, id, run_id) {
                first.get_or_insert(err);
            }
        }
        first.map_or(Ok(()), Err)
    }

    /// Make sure `run_id` holds the lock of `feature_id`: take it if it is free. Another run's
    /// lock is left alone.
    pub fn claim_lock(
        &self,
        project_id: &str,
        feature_id: &str,
        run_id: &str,
    ) -> Result<Claim, StoreError> {
        match self.take_lock(project_id, feature_id, run_id) {
            Ok(()) => Ok(Claim::Taken),
            Err(StoreError::FeatureBusy { active_run_id }) if active_run_id == run_id => {
                Ok(Claim::AlreadyHeld)
            }
            Err(StoreError::FeatureBusy { .. }) => Ok(Claim::HeldByAnother),
            Err(err) => Err(err),
        }
    }

    fn take_lock(
        &self,
        project_id: &str,
        feature_id: &str,
        run_id: &str,
    ) -> Result<(), StoreError> {
        let lock = self.lock_path(project_id, feature_id)?;
        let _guard = self.guard(project_id, feature_id)?;
        let locks = lock.parent().expect("lock path has a parent");
        fs::create_dir_all(locks)?;
        // The lock appears already holding the run id: write a private file,
        // then hard-link it into place, which fails if a lock exists.
        // The name is unique per call and created exclusively, so a planted
        // file or symlink is never opened, let alone written through.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        // A name already taken (a stale file after a crash, or a planted one)
        // is left alone and the next candidate is tried.
        let mut attempts = 0;
        let (private, mut file) = loop {
            let private = locks.join(format!(
                ".{}.{}.{}.tmp",
                run_id,
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&private)
            {
                Ok(file) => break (private, file),
                Err(err)
                    if err.kind() == std::io::ErrorKind::AlreadyExists && attempts < 100_000 =>
                {
                    attempts += 1
                }
                Err(err) => return Err(err.into()),
            }
        };
        file.write_all(run_id.as_bytes())?;
        drop(file);
        let linked = fs::hard_link(&private, &lock);
        let _ = fs::remove_file(&private);
        match linked {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                let active_run_id = fs::read_to_string(&lock)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                return Err(StoreError::FeatureBusy { active_run_id });
            }
            Err(err) => return Err(err.into()),
        }
        Ok(())
    }

    /// The run that currently holds the project+feature lock, if any.
    pub fn active_run(
        &self,
        project_id: &str,
        feature_id: &str,
    ) -> Result<Option<String>, StoreError> {
        let lock = self.lock_path(project_id, feature_id)?;
        match fs::read_to_string(&lock) {
            Ok(owner) => Ok(Some(owner.trim().to_string())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    /// Release the feature lock when the run ends; only its owner may.
    pub fn finish_run(
        &self,
        project_id: &str,
        feature_id: &str,
        run_id: &str,
    ) -> Result<(), StoreError> {
        let lock = self.lock_path(project_id, feature_id)?;
        // Held across the ownership check and the removal, and by every start,
        // so a duplicate release cannot remove a newer owner's lock.
        let _guard = self.guard(project_id, feature_id)?;
        let owner = match fs::read_to_string(&lock) {
            Ok(text) => text.trim().to_string(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(StoreError::NotFound(run_id.to_string()))
            }
            Err(err) => return Err(err.into()),
        };
        if owner != run_id {
            return Err(StoreError::FeatureBusy {
                active_run_id: owner,
            });
        }
        fs::remove_file(&lock)?;
        Ok(())
    }

    /// An exclusive advisory lock on a stable per-feature file, released when
    /// the returned handle is dropped. The file itself is never removed.
    fn guard(&self, project_id: &str, feature_id: &str) -> Result<fs::File, StoreError> {
        let path = self.lock_path(project_id, feature_id)?;
        let name = path.file_stem().expect("lock path has a name").to_owned();
        self.locked_guard(project_id, &name)
    }

    /// Open `guards/<project_id>/<name>` and take an exclusive advisory lock on it.
    fn locked_guard(
        &self,
        project_id: &str,
        name: &std::ffi::OsStr,
    ) -> Result<fs::File, StoreError> {
        let dir = self.root.join("guards").join(project_id);
        fs::create_dir_all(&dir)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(dir.join(name))?;
        file.lock()?;
        Ok(file)
    }

    fn lock_path(&self, project_id: &str, feature_id: &str) -> Result<PathBuf, StoreError> {
        for part in [project_id, feature_id] {
            let valid = !part.is_empty()
                && !part.starts_with('.')
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
            if !valid {
                return Err(StoreError::InvalidRunId(part.to_string()));
            }
        }
        Ok(self
            .root
            .join("locks")
            .join(project_id)
            .join(format!("{feature_id}.lock")))
    }

    /// Write `run.json` for a new run, atomically; refuse to replace one. The run's folder may be
    /// there already, holding only its logs: a detached run's launcher writes its runner log first.
    pub fn create(&self, record: &RunRecord) -> Result<(), StoreError> {
        let dir = self.run_dir(&record.run_id)?;
        // Serialize first: a record that cannot be written must not claim the id.
        let json = serde_json::to_vec_pretty(record)
            .map_err(|err| StoreError::Corrupt(err.to_string()))?;
        fs::create_dir_all(dir.parent().expect("run dir has a parent"))?;
        let made = match fs::create_dir(&dir) {
            Ok(()) => true,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(err) => return Err(err.into()),
        };
        // A record, or another create of the same id under way, claims the id.
        let temp = dir.join("run.json.tmp");
        let taken = || StoreError::AlreadyExists(record.run_id.clone());
        // Only a real folder is a run's: a link in its place could lead the record anywhere.
        let real = || dir.symlink_metadata().is_ok_and(|meta| meta.is_dir());
        if !made && (!real() || dir.join("run.json").symlink_metadata().is_ok()) {
            return Err(taken());
        }
        let mut file = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
        {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => return Err(taken()),
            Err(err) => return Err(err.into()),
        };
        // Linked, not renamed, into place: a link never replaces a record that is there.
        let written = file
            .write_all(&json)
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::hard_link(&temp, dir.join("run.json")));
        drop(file);
        let _ = fs::remove_file(&temp);
        match written {
            Ok(()) => Ok(()),
            Err(err) => {
                // Only an empty folder this create made goes: another create of the same id, or the
                // run's logs, may have put files in it since, and those stay.
                if made {
                    let _ = fs::remove_dir(&dir);
                }
                if err.kind() == std::io::ErrorKind::AlreadyExists {
                    return Err(taken());
                }
                Err(err.into())
            }
        }
    }

    /// Write `name` (a plain file name) in the run's directory, readable by its owner only. The bytes
    /// go to a temporary file that is renamed over `name`, so a reader never sees half a file.
    pub fn write_run_file(
        &self,
        run_id: &str,
        name: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, StoreError> {
        let dir = self.run_dir(run_id)?;
        let plain = !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\']);
        if !plain {
            return Err(StoreError::Corrupt(format!(
                "{name:?} is not a plain file name"
            )));
        }
        if !dir.join("run.json").is_file() {
            return Err(StoreError::NotFound(run_id.to_string()));
        }
        let target = dir.join(name);
        // A name of its own per write, created exclusively: never a path another writer or a symlink holds.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temp = dir.join(format!(".{name}.{}.{unique}.tmp", std::process::id()));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&temp)?;
        let written = file.write_all(bytes).and_then(|_| file.sync_all());
        drop(file);
        if let Err(err) = written.and_then(|_| fs::rename(&temp, &target)) {
            let _ = fs::remove_file(&temp);
            return Err(err.into());
        }
        Ok(target)
    }

    /// The bytes of `name` in the run's directory, or none when the run has no such file. A file longer
    /// than `max` bytes is an error, and is never read in full.
    pub fn read_run_file(
        &self,
        run_id: &str,
        name: &str,
        max: u64,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        let dir = self.run_dir(run_id)?;
        let plain = !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\']);
        if !plain {
            return Err(StoreError::Corrupt(format!(
                "{name:?} is not a plain file name"
            )));
        }
        let file = match fs::File::open(dir.join(name)) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(
            &mut std::io::Read::take(file, max.saturating_add(1)),
            &mut bytes,
        )?;
        if bytes.len() as u64 > max {
            return Err(StoreError::Corrupt(format!(
                "{name} is larger than {max} bytes"
            )));
        }
        Ok(Some(bytes))
    }

    /// Write the settings the run goes by beside its record. The run must already exist.
    pub fn write_frozen_settings(
        &self,
        run_id: &str,
        settings: &FrozenSettings,
    ) -> Result<(), StoreError> {
        let json = serde_json::to_vec_pretty(settings)
            .map_err(|err| StoreError::Corrupt(err.to_string()))?;
        self.write_run_file(run_id, FROZEN_SETTINGS_FILE, &json)
            .map(|_| ())
    }

    /// The settings the run wrote when it started; none for a run that wrote none.
    pub fn frozen_settings(&self, run_id: &str) -> Result<Option<FrozenSettings>, StoreError> {
        self.read_run_file(run_id, FROZEN_SETTINGS_FILE, 64 * 1024)?
            .map(|bytes| {
                serde_json::from_slice(&bytes)
                    .map_err(|err| StoreError::Corrupt(format!("{FROZEN_SETTINGS_FILE}: {err}")))
            })
            .transpose()
    }

    /// The settings the run wrote when it started; `started_with` when it wrote none or they cannot
    /// be read, so a copy that is missing never changes what the run does.
    pub fn frozen_settings_or(
        &self,
        run_id: &str,
        started_with: impl FnOnce() -> FrozenSettings,
    ) -> FrozenSettings {
        self.frozen_settings(run_id)
            .ok()
            .flatten()
            .unwrap_or_else(started_with)
    }

    /// Append one event to the run's `events.jsonl` as a single line. The
    /// run must already exist.
    pub fn append_event(&self, event: &Event) -> Result<(), StoreError> {
        let dir = self.run_dir(&event.run_id)?;
        if !dir.join("run.json").is_file() {
            return Err(StoreError::NotFound(event.run_id.clone()));
        }
        let mut line =
            serde_json::to_vec(event).map_err(|err| StoreError::Corrupt(err.to_string()))?;
        line.push(b'\n');
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("events.jsonl"))?;
        // One write call so concurrent appenders cannot interleave a line.
        file.write_all(&line)?;
        file.sync_data()?;
        Ok(())
    }

    /// Whether `run_id` has an event log, whether or not its record is there: a run whose record is
    /// gone may still have events, while one just being created has neither.
    pub fn has_event_log(&self, run_id: &str) -> Result<bool, StoreError> {
        Ok(self.run_dir(run_id)?.join("events.jsonl").try_exists()?)
    }

    /// Every event of the run, in the order written. A line that is not an
    /// event is an error, never silently skipped.
    pub fn events(&self, run_id: &str) -> Result<Vec<Event>, StoreError> {
        let dir = self.run_dir(run_id)?;
        if !dir.join("run.json").is_file() {
            return Err(StoreError::NotFound(run_id.to_string()));
        }
        let text = match fs::read_to_string(dir.join("events.jsonl")) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };
        text.lines()
            .enumerate()
            .map(|(index, line)| {
                serde_json::from_str(line).map_err(|err| {
                    StoreError::Corrupt(format!("events.jsonl line {}: {err}", index + 1))
                })
            })
            .collect()
    }

    pub fn load(&self, run_id: &str) -> Result<RunRecord, StoreError> {
        let path = self.run_dir(run_id)?.join("run.json");
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(StoreError::NotFound(run_id.to_string()))
            }
            Err(err) => return Err(err.into()),
        };
        serde_json::from_str(&text).map_err(|err| StoreError::Corrupt(err.to_string()))
    }

    /// Delete everything the store keeps for a run: its folder, logs included, and the logs folder a
    /// run written before logs moved into its folder has. Feature locks are not touched.
    pub fn remove_run(&self, run_id: &str) -> Result<(), StoreError> {
        let dir = self.run_dir(run_id)?;
        for path in [orq_core::storage::old_run_log_dir(&self.root, run_id), dir] {
            match fs::remove_dir_all(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
        }
        Ok(())
    }
}
