use std::fs::TryLockError;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::{
    parse_ledger, parse_ledger_bytes, validate_changed_entries, write_ledger_atomic,
    ExistingProblem, FeatureDraft, FeatureEntry, LedgerError, ValidationError,
};

/// What [`LoadedLedger::append_many_noting`] saved, and the problems of existing entries it went past.
#[derive(Debug)]
pub struct Appended {
    /// The entries as saved, in order.
    pub entries: Vec<FeatureEntry>,
    /// Problems in entries that were already in the ledger; none of them refused the append.
    pub existing_problems: Vec<ExistingProblem>,
}

impl Appended {
    /// "existing ledger problems: <each problem>; ...", or `None` when the append went past none.
    pub fn warning(&self) -> Option<String> {
        if self.existing_problems.is_empty() {
            return None;
        }
        let problems: Vec<String> = self
            .existing_problems
            .iter()
            .map(ToString::to_string)
            .collect();
        Some(format!("existing ledger problems: {}", problems.join("; ")))
    }
}

/// A ledger together with the exact bytes it was read from, so a later save can
/// tell whether anyone else changed the file in between.
#[derive(Debug)]
pub struct LoadedLedger {
    path: PathBuf,
    bytes: Vec<u8>,
    entries: Vec<FeatureEntry>,
    /// The file did not exist when loaded, so a save must find it still absent.
    is_new: bool,
    /// Completed features moved to the archive: a `dependsOn` naming one is dropped on save.
    archived: std::collections::HashSet<String>,
}

/// Why a feature could not be appended.
#[derive(Debug)]
pub enum AppendError {
    /// The resulting array would be invalid; nothing was written.
    Invalid(ValidationError),
    /// The write did not happen.
    Save(SaveError),
}

impl std::fmt::Display for AppendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AppendError::Invalid(e) => write!(f, "{e}"),
            AppendError::Save(SaveError::Conflict) => {
                write!(
                    f,
                    "the ledger changed since it was loaded; reload and review before saving"
                )
            }
            AppendError::Save(SaveError::Locked) => {
                write!(f, "the ledger is locked by another process")
            }
            AppendError::Save(SaveError::Io(e)) => write!(f, "could not write the ledger: {e}"),
        }
    }
}

impl std::error::Error for AppendError {}

/// The fields `edit_fields` may change; `None` leaves a field as it is.
/// `featureName` and `status` are deliberately not here.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FieldEdits {
    pub description: Option<String>,
    pub depends_on: Option<Vec<String>>,
    pub parallelizable: Option<bool>,
    pub test_file: Option<String>,
    pub target_files: Option<Vec<String>>,
    pub kind: Option<crate::LedgerKind>,
    /// Whether the feature is a quick fix; `false` removes the field.
    pub quick_fix: Option<bool>,
    /// The implementer's thinking level; an empty one removes the field.
    pub effort: Option<String>,
    /// The implementer's model; an empty one removes the field.
    pub model: Option<String>,
}

/// Why fields could not be edited.
#[derive(Debug)]
pub enum EditFieldsError {
    /// No entry carries that featureName.
    UnknownFeature,
    /// The ledger text could not be edited safely.
    Malformed,
    /// The resulting array would be invalid; nothing was written.
    Invalid(ValidationError),
    /// The write did not happen.
    Save(SaveError),
    /// A new kind for a feature a run has already started (or delivered): the kind says how a run works the
    /// feature, so it changes only while the feature is a draft or pending. Nothing was written.
    KindLocked { feature: String, status: String },
    /// A changed quick-fix flag on a feature a run has already started (or delivered), as for the kind.
    QuickFixLocked { feature: String, status: String },
}

impl std::fmt::Display for EditFieldsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EditFieldsError::UnknownFeature => write!(f, "no feature with that name"),
            EditFieldsError::Malformed => write!(f, "the ledger could not be edited safely"),
            EditFieldsError::Invalid(e) => write!(f, "{e}"),
            EditFieldsError::Save(SaveError::Conflict) => {
                write!(
                    f,
                    "the ledger changed since it was loaded; reload and review before saving"
                )
            }
            EditFieldsError::Save(SaveError::Locked) => {
                write!(f, "the ledger is locked by another process")
            }
            EditFieldsError::Save(SaveError::Io(e)) => write!(f, "could not write the ledger: {e}"),
            EditFieldsError::KindLocked { feature, status } => {
                write!(f, "the kind of {feature} can be changed only while it is a draft or pending, not {status}")
            }
            EditFieldsError::QuickFixLocked { feature, status } => {
                write!(f, "the quick-fix flag of {feature} can be changed only while it is a draft or pending, not {status}")
            }
        }
    }
}

impl std::error::Error for EditFieldsError {}

/// Why a save did not happen.
#[derive(Debug)]
pub enum SaveError {
    /// The file changed or disappeared since it was loaded; nothing was written.
    Conflict,
    /// Another process held the ledger's lock for the whole wait; nothing was
    /// written.
    Locked,
    /// The file could not be inspected or written.
    Io(std::io::Error),
}

/// How long a save waits for the ledger's lock before giving up.
const LOCK_WAIT: Duration = Duration::from_secs(5);
const LOCK_POLL: Duration = Duration::from_millis(10);

impl LoadedLedger {
    /// Reads and validates the ledger at `path`, remembering its bytes.
    pub fn load(path: &Path) -> Result<Self, LedgerError> {
        let bytes = std::fs::read(path).map_err(|source| match source.kind() {
            std::io::ErrorKind::NotFound => LedgerError::Missing {
                path: path.to_path_buf(),
            },
            _ => LedgerError::Unreadable {
                path: path.to_path_buf(),
                source,
            },
        })?;
        Self::from_bytes(path, bytes)
    }

    /// The ledger at `path` as `bytes` the caller already read from it. A later save goes ahead only while
    /// the file still holds exactly these bytes, so a caller that checked them saves against what it checked.
    pub fn from_bytes(path: &Path, bytes: Vec<u8>) -> Result<Self, LedgerError> {
        let entries = parse_ledger_bytes(path, &bytes)?;
        Ok(Self {
            path: path.to_path_buf(),
            bytes,
            entries,
            is_new: false,
            archived: Default::default(),
        })
    }

    /// This ledger with the names of the project's archived completed features: a save accepts a `dependsOn`
    /// naming one, and drops it from what it writes.
    pub fn with_archive(mut self, archived: std::collections::HashSet<String>) -> Self {
        self.archived = archived;
        self
    }

    /// The notes a save of `depends_on` would give: each name that is archived (and not a feature of the
    /// ledger) is "<name> is archived and completed: not needed".
    pub fn archived_dependency_notes(&self, depends_on: &[String]) -> Vec<String> {
        depends_on
            .iter()
            .filter(|name| self.is_archived_dependency(name))
            .map(|name| format!("{name} is archived and completed: not needed"))
            .collect()
    }

    /// Whether `name` is an archived completed feature that the ledger no longer holds.
    pub fn is_archived(&self, name: &str) -> bool {
        self.is_archived_dependency(name)
    }

    fn is_archived_dependency(&self, name: &str) -> bool {
        self.archived.contains(name) && !self.entries.iter().any(|entry| entry.feature_name == name)
    }

    fn without_archived(&self, depends_on: &[String]) -> Vec<String> {
        depends_on
            .iter()
            .filter(|name| !self.is_archived_dependency(name))
            .cloned()
            .collect()
    }

    /// Like [`load`](Self::load), but a missing file is a valid empty ledger
    /// that a later save creates. Any other failure (unreadable, not an array,
    /// malformed) is returned as is and nothing is written.
    pub fn load_or_new(path: &Path) -> Result<Self, LedgerError> {
        match Self::load(path) {
            Err(LedgerError::Missing { .. }) => Ok(Self::absent(path)),
            other => other,
        }
    }

    /// The snapshot of a ledger observed as missing, without reading the path
    /// again: a file that exists by the time of a save is a conflict.
    pub fn absent(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            bytes: Vec::new(),
            entries: Vec::new(),
            is_new: true,
            archived: Default::default(),
        }
    }

    /// Whether the file was absent when loaded.
    pub fn is_new(&self) -> bool {
        self.is_new
    }

    /// Appends `draft` as a new last entry, after validating the whole
    /// resulting array. Only the new entry's text is added: every byte of the
    /// existing entries is kept, and an absent file is created as a one-entry
    /// array. Returns the entry as saved.
    pub fn append(&self, draft: &FeatureDraft) -> Result<FeatureEntry, AppendError> {
        let mut saved = self.append_many(std::slice::from_ref(draft))?;
        Ok(saved.pop().expect("one draft appended"))
    }

    /// Appends every draft, in order, in a single atomic save. The resulting
    /// array is validated first; one invalid draft (or a name repeated within
    /// the batch) rejects the batch and writes nothing, as does a ledger changed
    /// since it was loaded. A problem only in an existing entry does not refuse
    /// it. Returns the entries as saved.
    pub fn append_many(&self, drafts: &[FeatureDraft]) -> Result<Vec<FeatureEntry>, AppendError> {
        self.append_many_noting(drafts)
            .map(|appended| appended.entries)
    }

    /// As [`append_many`](Self::append_many), also returning the problems of existing entries the save went
    /// past (see [`validate_changed_entries`]).
    pub fn append_many_noting(&self, drafts: &[FeatureDraft]) -> Result<Appended, AppendError> {
        let mut candidate = self.entries.clone();
        let mut new_entries = Vec::with_capacity(drafts.len());
        let mut entry_jsons = Vec::with_capacity(drafts.len());
        // A name the batch itself adds is live, so a draft depending on it keeps that dependency.
        let batch: std::collections::HashSet<&str> = drafts
            .iter()
            .map(|draft| draft.feature_name.as_str())
            .collect();
        for draft in drafts {
            let mut draft = draft.clone();
            draft.depends_on = draft.depends_on.as_ref().map(|deps| {
                deps.iter()
                    .filter(|name| {
                        batch.contains(name.as_str()) || !self.is_archived_dependency(name)
                    })
                    .cloned()
                    .collect()
            });
            let entry_json = draft.to_json();
            let entry = parse_ledger(&format!("[{entry_json}]"))
                .ok()
                .and_then(|mut v| v.pop())
                .expect("a FeatureDraft always serialises to a valid entry");
            candidate.push(entry.clone());
            new_entries.push(entry);
            entry_jsons.push(entry_json);
        }
        if new_entries.is_empty() {
            return Ok(Appended {
                entries: new_entries,
                existing_problems: Vec::new(),
            });
        }
        let existing = self.entries.len();
        // A dependency on a live name is checked against the ledger first, so the whole archive can be passed.
        let existing_problems =
            validate_changed_entries(&candidate, &self.archived, &|index| index >= existing)
                .map_err(AppendError::Invalid)?;

        let text = std::str::from_utf8(&self.bytes).expect("a parsed ledger is UTF-8");
        let contents = if self.is_new {
            format!("[\n  {}\n]\n", entry_jsons.join(",\n  "))
        } else {
            let close = text.rfind(']').expect("a parsed ledger ends with ]");
            let last = text[..close]
                .trim_end_matches(|c: char| c.is_whitespace())
                .len();
            let separator = if text[..last].ends_with('[') {
                "\n  "
            } else {
                ",\n  "
            };
            let tail = &text[last..];
            let added = entry_jsons.join(",\n  ");
            // A one-line array keeps `]` where it was; a multi-line one keeps its own layout.
            let tail = if tail.starts_with('\n') || tail.starts_with('\r') {
                tail
            } else {
                "\n]\n"
            };
            format!("{}{separator}{added}{tail}", &text[..last])
        };
        self.save(&contents).map_err(AppendError::Save)?;
        Ok(Appended {
            entries: new_entries,
            existing_problems,
        })
    }

    /// Changes the given fields of the feature named `feature_name`, keeping
    /// every other byte of the ledger (unknown fields, status, other entries).
    /// The whole resulting array is validated before the atomic save; a file
    /// changed since load is a conflict. Returns the entry as saved.
    pub fn edit_fields(
        &self,
        feature_name: &str,
        edits: &FieldEdits,
    ) -> Result<FeatureEntry, EditFieldsError> {
        let edited = self.edited_fields(feature_name, edits)?;
        let entries = parse_ledger_bytes(&self.path, edited.as_bytes())
            .map_err(|_| EditFieldsError::Malformed)?;
        let saved = entries
            .into_iter()
            .find(|e| e.feature_name == feature_name)
            .ok_or(EditFieldsError::Malformed)?;
        let nothing = edits.description.is_none()
            && edits.depends_on.is_none()
            && edits.test_file.is_none()
            && edits.target_files.is_none()
            && edits.parallelizable.is_none()
            && edits.kind.is_none()
            && edits.quick_fix.is_none()
            && edits.effort.is_none()
            && edits.model.is_none();
        if !nothing {
            self.save(&edited).map_err(EditFieldsError::Save)?;
        }
        Ok(saved)
    }

    /// The ledger text [`edit_fields`](Self::edit_fields) would save, validated but not saved; the text it was
    /// loaded from when there is nothing to change. Saving it with [`save`](Self::save), and later saving the
    /// loaded text over a ledger loaded from it, undoes the edit only if nothing else changed the file between.
    pub fn edited_fields(
        &self,
        feature_name: &str,
        edits: &FieldEdits,
    ) -> Result<String, EditFieldsError> {
        let Some(current) = self.entries.iter().find(|e| e.feature_name == feature_name) else {
            return Err(EditFieldsError::UnknownFeature);
        };
        let before_a_run = matches!(
            current.status.known(),
            Some(orq_core::FeatureStatus::Draft | orq_core::FeatureStatus::Pending)
        );
        if edits.kind.is_some_and(|kind| kind != current.kind) && !before_a_run {
            return Err(EditFieldsError::KindLocked {
                feature: feature_name.to_string(),
                status: current.status.as_str().to_string(),
            });
        }
        if edits
            .quick_fix
            .is_some_and(|flag| flag != current.quick_fix)
            && !before_a_run
        {
            return Err(EditFieldsError::QuickFixLocked {
                feature: feature_name.to_string(),
                status: current.status.as_str().to_string(),
            });
        }
        let json = |value: serde_json::Value| value.to_string();
        let mut members: Vec<(&str, String)> = Vec::new();
        if let Some(v) = &edits.description {
            members.push(("description", json(v.as_str().into())));
        }
        if let Some(v) = &edits.depends_on {
            members.push((
                "dependsOn",
                json(serde_json::json!(self.without_archived(v))),
            ));
        }
        if let Some(v) = &edits.test_file {
            members.push(("testFile", json(v.as_str().into())));
        }
        if let Some(v) = &edits.target_files {
            members.push(("targetFiles", json(serde_json::json!(v))));
        }
        if let Some(v) = edits.parallelizable {
            members.push(("parallelizable", json(v.into())));
        }
        if let Some(v) = edits.kind {
            members.push(("kind", json(v.as_str().into())));
        }
        // A flag that is not changing is no edit; clearing one removes the member (an empty value, below).
        if let Some(flag) = edits.quick_fix.filter(|flag| *flag != current.quick_fix) {
            members.push((
                "quickFix",
                if flag {
                    "true".to_string()
                } else {
                    String::new()
                },
            ));
        }
        // An empty value is no JSON, which `set_entry_fields` takes as removing the member.
        for (key, value) in [("effort", &edits.effort), ("model", &edits.model)] {
            if let Some(v) = value {
                let value = if v.is_empty() {
                    String::new()
                } else {
                    json(v.as_str().into())
                };
                members.push((key, value));
            }
        }
        let text = std::str::from_utf8(&self.bytes).map_err(|_| EditFieldsError::Malformed)?;
        if members.is_empty() {
            return Ok(text.to_string());
        }
        let edited =
            crate::edit::set_entry_fields(text, feature_name, &members).map_err(|e| match e {
                crate::EditError::UnknownFeature => EditFieldsError::UnknownFeature,
                crate::EditError::Malformed => EditFieldsError::Malformed,
            })?;
        let entries = parse_ledger_bytes(&self.path, edited.as_bytes())
            .map_err(|_| EditFieldsError::Malformed)?;
        // Only a problem in the edited entry refuses the edit; one only in another entry was already there.
        validate_changed_entries(&entries, &self.archived, &|index| {
            entries[index].feature_name == feature_name
        })
        .map_err(EditFieldsError::Invalid)?;
        Ok(edited)
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub fn entries(&self) -> &[FeatureEntry] {
        &self.entries
    }

    /// Writes `contents` atomically, but only if the file still holds exactly
    /// the bytes this ledger was loaded from; otherwise returns
    /// [`SaveError::Conflict`] and leaves the file alone.
    ///
    /// The comparison and the write happen under the ledger's advisory lock
    /// (an exclusive `flock` on the sibling `<ledger>.lock` file, the same one
    /// the TDD MCP takes), so cooperating writers cannot interleave between
    /// them. A writer that ignores the lock is not excluded. If another
    /// process holds the lock for the whole wait, returns [`SaveError::Locked`].
    ///
    /// Saving is supported on Unix only; elsewhere it returns an
    /// [`SaveError::Io`] of kind `Unsupported`.
    pub fn save(&self, contents: &str) -> Result<(), SaveError> {
        self.save_waiting(contents, LOCK_WAIT)
    }

    /// Like [`save`](Self::save), waiting at most `wait` for the lock.
    pub fn save_waiting(&self, contents: &str, wait: Duration) -> Result<(), SaveError> {
        self.save_with(contents, wait, &write_ledger_atomic)
    }

    /// Like [`save`](Self::save), but `prelude` runs under the same lock, after the file is found unchanged
    /// and before the ledger is replaced; a failing prelude leaves the ledger as it was.
    pub(crate) fn save_after(
        &self,
        contents: &str,
        prelude: &dyn Fn() -> std::io::Result<()>,
    ) -> Result<(), SaveError> {
        let wait = orq_core::test_timing::shortened("ORQ_TEST_LEDGER_LOCK_WAIT_MS", LOCK_WAIT);
        self.save_with(contents, wait, &|path, text| {
            prelude()?;
            write_ledger_atomic(path, text)
        })
    }

    fn save_with(
        &self,
        contents: &str,
        wait: Duration,
        write: &dyn Fn(&Path, &str) -> std::io::Result<()>,
    ) -> Result<(), SaveError> {
        // Dropping the handle releases the lock, so every return below does.
        let _lock = self.lock(wait)?;
        match std::fs::read(&self.path) {
            Ok(current) if !self.is_new && current == self.bytes => {}
            Ok(_) => return Err(SaveError::Conflict),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if !self.is_new {
                    return Err(SaveError::Conflict);
                }
            }
            Err(e) => return Err(SaveError::Io(e)),
        }
        #[cfg(unix)]
        if !self.is_new {
            crate::snapshot_before_write(&self.path, &self.bytes);
        }
        write(&self.path, contents).map_err(SaveError::Io)
    }

    fn lock(&self, wait: Duration) -> Result<std::fs::File, SaveError> {
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(".lock");
        let lock_path = self.path.with_file_name(name);
        let file = open_lock_file(&lock_path).map_err(SaveError::Io)?;
        poll_lock(
            &mut || file.try_lock(),
            &Instant::now,
            &std::thread::sleep,
            wait,
        )?;
        Ok(file)
    }
}

/// Opens the lock file without ever blocking or following a symlink: a FIFO
/// planted at the path would otherwise stall the open (`O_NONBLOCK` makes it
/// fail instead), and the descriptor itself is checked to be a regular file,
/// so there is no window between a path check and the open.
#[cfg(unix)]
fn open_lock_file(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "ledger lock path is not a regular file",
        ));
    }
    Ok(file)
}

#[cfg(not(unix))]
fn open_lock_file(_path: &Path) -> std::io::Result<std::fs::File> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "ledger locking is only supported on Unix",
    ))
}

/// Retries `try_lock` until it succeeds or `wait` has elapsed. The clock and
/// the sleeper are injected so the deadline behaviour can be tested exactly.
fn poll_lock(
    try_lock: &mut dyn FnMut() -> Result<(), TryLockError>,
    now: &dyn Fn() -> Instant,
    sleep: &dyn Fn(Duration),
    wait: Duration,
) -> Result<(), SaveError> {
    let deadline = now() + wait;
    loop {
        match try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::WouldBlock) => {
                let remaining = deadline.saturating_duration_since(now());
                if remaining.is_zero() {
                    return Err(SaveError::Locked);
                }
                sleep(LOCK_POLL.min(remaining));
                if now() >= deadline {
                    return Err(SaveError::Locked);
                }
            }
            Err(TryLockError::Error(e)) => return Err(SaveError::Io(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wait_ends_at_the_deadline_even_if_the_lock_frees_right_after_it() {
        use std::cell::Cell;
        let start = Instant::now();
        let elapsed = Cell::new(Duration::ZERO);
        // The lock frees 5ms in; the caller only waits 1ms.
        let mut try_lock = || {
            if elapsed.get() >= Duration::from_millis(5) {
                Ok(())
            } else {
                Err(TryLockError::WouldBlock)
            }
        };

        let result = poll_lock(
            &mut try_lock,
            &|| start + elapsed.get(),
            &|d| elapsed.set(elapsed.get() + d),
            Duration::from_millis(1),
        );

        assert!(matches!(result, Err(SaveError::Locked)), "{result:?}");
        assert_eq!(elapsed.get(), Duration::from_millis(1));
    }

    /// A writer that changes the ledger after it was loaded wins: the save is a conflict, its bytes stay, and the
    /// prelude (the archive append) never runs.
    #[cfg(unix)]
    #[test]
    fn save_after_a_concurrent_change_conflicts_keeps_the_other_writers_bytes_and_skips_the_prelude(
    ) {
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-save-after-conflict-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(".tdd-features.json");
        std::fs::write(&path, "[]").unwrap();
        let archive = dir.join("archive.json");
        std::fs::write(&archive, "[\"kept\"]").unwrap();
        let loaded = LoadedLedger::load(&path).unwrap();
        std::fs::write(&path, "[ ]").unwrap();

        let result = loaded.save_after("[1]", &|| std::fs::write(&archive, "[\"overwritten\"]"));

        assert!(matches!(result, Err(SaveError::Conflict)), "{result:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[ ]");
        assert_eq!(std::fs::read_to_string(&archive).unwrap(), "[\"kept\"]");
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_write_is_an_io_error_not_a_conflict() {
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-save-io-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(".tdd-features.json");
        std::fs::write(&path, "[]").unwrap();
        let loaded = LoadedLedger::load(&path).unwrap();

        let result = loaded.save_with("[1]", Duration::ZERO, &|_, _| {
            Err(std::io::Error::other("injected"))
        });

        assert!(matches!(result, Err(SaveError::Io(_))), "{result:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[]");
    }

    #[cfg(unix)]
    #[test]
    fn the_lock_is_held_during_the_write_and_free_after_a_failed_one() {
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-save-critical-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(".tdd-features.json");
        std::fs::write(&path, "[]").unwrap();
        let loaded = LoadedLedger::load(&path).unwrap();
        let probe = || {
            let file = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(false)
                .open(dir.join(".tdd-features.json.lock"))
                .unwrap();
            matches!(file.try_lock(), Err(TryLockError::WouldBlock))
        };

        let result = loaded.save_with("[1]", Duration::ZERO, &|_, _| {
            assert!(probe(), "lock not held during the write");
            Err(std::io::Error::other("injected"))
        });

        assert!(matches!(result, Err(SaveError::Io(_))));
        assert!(!probe(), "lock still held after the failed write");
    }
}
