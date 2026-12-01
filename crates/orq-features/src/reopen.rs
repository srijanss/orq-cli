use std::collections::HashSet;
use std::path::Path;

use orq_core::FeatureStatus;

use crate::{set_entry_statuses, LedgerError, LedgerStatus, LoadedLedger, SaveError};

/// How many times a save that lost a race to another writer is retried from a fresh load.
const CONFLICT_RETRIES: usize = 3;

/// Puts each of `names` that the ledger at `path` records as `in_progress` back to `pending`, so
/// a feature whose run left nothing to continue can be launched again. Any other status, and
/// any name the ledger does not have, is left alone; so is every other byte of the file. A
/// missing ledger reopens nothing and is not created; when nothing needs reopening nothing is
/// written. The save happens under the ledger's lock, and one that loses a race to another
/// writer starts again from what that writer left. Returns the names that were reopened.
///
/// This deliberately bypasses the user-facing transition policy (which only promotes drafts):
/// it undoes what the agent's TDD server recorded, not a choice the user made.
pub fn reopen_features(path: &Path, names: &[String]) -> Result<Vec<String>, String> {
    reopen_features_before_save(path, names, &mut || {})
}

/// [`reopen_features`] for a discarded run: its work is gone with it, so of `names` those in
/// `completed_too` also go back to `pending` when the ledger records them as `completed` or
/// `awaiting_delivery`. The caller leaves out a feature whose status this run cannot have written.
pub fn reopen_discarded_features(
    path: &Path,
    names: &[String],
    completed_too: &[String],
) -> Result<Vec<String>, String> {
    let built = |status: &LedgerStatus| {
        is(status, FeatureStatus::Completed) || is(status, FeatureStatus::AwaitingDelivery)
    };
    reopen(
        path,
        names,
        &|status, name| {
            is(status, FeatureStatus::InProgress)
                || (built(status) && completed_too.iter().any(|c| c == name))
        },
        FeatureStatus::Pending,
        &mut || {},
    )
}

/// For features a session of the run on `branch` (run `run_id`) built: each of `names` the ledger at
/// `path` records as `pending`, `in_progress` or `completed`, or as `awaiting_delivery` on `branch` held
/// by another run (one this run resumes), becomes `awaiting_delivery` with `heldOn` `branch` and `heldBy`
/// `run_id`. One already held by `run_id` on `branch`, one awaiting another branch, and any other
/// status are left alone. Saved as [`reopen_features`] saves; returns the names that were set.
pub fn await_delivery(
    path: &Path,
    names: &[String],
    branch: &str,
    run_id: &str,
) -> Result<Vec<String>, String> {
    let held = |entry: &crate::FeatureEntry| match &entry.status {
        LedgerStatus::Known(
            FeatureStatus::Pending | FeatureStatus::InProgress | FeatureStatus::Completed,
        ) => true,
        LedgerStatus::Known(FeatureStatus::AwaitingDelivery) => {
            entry.held_on.as_deref() == Some(branch) && entry.held_by.as_deref() != Some(run_id)
        }
        _ => false,
    };
    let branch_value = serde_json::Value::from(branch).to_string();
    let run_value = serde_json::Value::from(run_id).to_string();
    edit_entries(
        path,
        names,
        &held,
        &|text, held| {
            let text = set_entry_statuses(text, held, FeatureStatus::AwaitingDelivery)
                .map_err(|e| format!("{e:?}"))?;
            with_fields(
                &text,
                held,
                &[
                    ("heldOn", branch_value.clone()),
                    ("heldBy", run_value.clone()),
                ],
            )
        },
        &mut || {},
    )
}

/// For a run on `branch` that delivered, as one save: each of `features` (the run's own) the ledger at
/// `path` records as `pending` or `in_progress`, and each of `added` (features its sessions started)
/// it records as `in_progress`, and each of either awaiting delivery on `branch`, becomes `completed`
/// with `recordedAt` set to `recorded_at`. Any other status, and any name the ledger does not have, is
/// left alone. Returns the names that were completed, `features` first.
pub fn deliver_run_features(
    path: &Path,
    features: &[String],
    added: &[String],
    branch: &str,
    recorded_at: &str,
) -> Result<Vec<String>, String> {
    let names: Vec<String> = features
        .iter()
        .chain(added.iter().filter(|name| !features.contains(name)))
        .cloned()
        .collect();
    let deliverable = |entry: &crate::FeatureEntry| match &entry.status {
        LedgerStatus::Known(FeatureStatus::AwaitingDelivery) => {
            entry.held_on.as_deref() == Some(branch)
        }
        LedgerStatus::Known(FeatureStatus::InProgress) => true,
        LedgerStatus::Known(FeatureStatus::Pending) => features.contains(&entry.feature_name),
        _ => false,
    };
    edit_entries(
        path,
        &names,
        &deliverable,
        &|text, completed| {
            let text = set_entry_statuses(text, completed, FeatureStatus::Completed)
                .map_err(|e| format!("{e:?}"))?;
            with_recorded_at(&text, completed, recorded_at)
        },
        &mut || {},
    )
}

/// For a run that ended without delivering but left commits to resume: each of `names` that the
/// ledger at `path` records as `completed` goes back to `in_progress`, since the agent marked it
/// before its run was done. Saved as [`reopen_features`] saves; returns the names that were reopened.
pub fn reopen_unfinished_features(path: &Path, names: &[String]) -> Result<Vec<String>, String> {
    reopen(
        path,
        names,
        &|status, _| is(status, FeatureStatus::Completed),
        FeatureStatus::InProgress,
        &mut || {},
    )
}

/// [`reopen_features`], calling `before_save` between each load and its save: a seam for tests
/// that race another writer against the save.
#[doc(hidden)]
pub fn reopen_features_before_save(
    path: &Path,
    names: &[String],
    before_save: &mut dyn FnMut(),
) -> Result<Vec<String>, String> {
    reopen(
        path,
        names,
        &|status, _| is(status, FeatureStatus::InProgress),
        FeatureStatus::Pending,
        before_save,
    )
}

/// Closes the features a run's fix sessions started, at the run's end. With `to` `completed` (the run
/// completed) each of `names` the ledger at `path` records as `in_progress` becomes `completed`, with
/// `recordedAt` set to `recorded_at`; with `to` `abandoned` (the run was discarded) each one still
/// `in_progress` or `pending`, or already `completed` (its work goes with the run), becomes `abandoned`. Any other status, any other `to`, and any name the
/// ledger does not have are left alone, and so is every other byte of the file. Saved as
/// [`reopen_features`] saves; returns the names that were closed.
pub fn close_features(
    path: &Path,
    names: &[String],
    to: FeatureStatus,
    recorded_at: &str,
) -> Result<Vec<String>, String> {
    let closable = |status: &LedgerStatus, _: &str| match to {
        FeatureStatus::Completed => {
            is(status, FeatureStatus::InProgress) || is(status, FeatureStatus::AwaitingDelivery)
        }
        FeatureStatus::Abandoned => {
            is(status, FeatureStatus::InProgress)
                || is(status, FeatureStatus::Pending)
                || is(status, FeatureStatus::Completed)
                || is(status, FeatureStatus::AwaitingDelivery)
        }
        _ => false,
    };
    edit(
        path,
        names,
        &closable,
        &|text, closed| {
            let text = set_entry_statuses(text, closed, to).map_err(|e| format!("{e:?}"))?;
            if to != FeatureStatus::Completed {
                return Ok(text);
            }
            with_recorded_at(&text, closed, recorded_at)
        },
        &mut || {},
    )
}

/// For a run that delivered: each of `names` the ledger at `path` still records as `pending`,
/// `in_progress` or `awaiting_delivery` becomes `completed`, with `recordedAt` set to `recorded_at`. Any
/// other status, and any name the ledger does not have, is left alone; saved as [`reopen_features`]
/// saves. Returns the names that were completed.
pub fn complete_run_features(
    path: &Path,
    names: &[String],
    recorded_at: &str,
) -> Result<Vec<String>, String> {
    let open = |status: &LedgerStatus, _: &str| {
        is(status, FeatureStatus::Pending)
            || is(status, FeatureStatus::InProgress)
            || is(status, FeatureStatus::AwaitingDelivery)
    };
    edit(
        path,
        names,
        &open,
        &|text, completed| {
            let text = set_entry_statuses(text, completed, FeatureStatus::Completed)
                .map_err(|e| format!("{e:?}"))?;
            with_recorded_at(&text, completed, recorded_at)
        },
        &mut || {},
    )
}

/// For a feature a session of a run completed, which the ledger lost: each of `names` the ledger at
/// `path` records as `pending`, `in_progress` or `abandoned` becomes `completed`, with `recordedAt` set
/// to `recorded_at`. The caller checks that a session did complete it. Any other status, and any name
/// the ledger does not have, is left alone; saved as [`reopen_features`] saves. Returns the names that
/// were completed.
pub fn restore_completed_features(
    path: &Path,
    names: &[String],
    recorded_at: &str,
) -> Result<Vec<String>, String> {
    let lost = |status: &LedgerStatus, _: &str| {
        is(status, FeatureStatus::Pending)
            || is(status, FeatureStatus::InProgress)
            || is(status, FeatureStatus::Abandoned)
    };
    edit(
        path,
        names,
        &lost,
        &|text, completed| {
            let text = set_entry_statuses(text, completed, FeatureStatus::Completed)
                .map_err(|e| format!("{e:?}"))?;
            with_recorded_at(&text, completed, recorded_at)
        },
        &mut || {},
    )
}

/// `text` with the `recordedAt` of each entry in `names` set to `at`, in one pass.
fn with_recorded_at(text: &str, names: &[String], at: &str) -> Result<String, String> {
    with_fields(
        text,
        names,
        &[("recordedAt", serde_json::Value::from(at).to_string())],
    )
}

/// `text` with the given members of each entry in `names` set to the given JSON values, in one pass. A
/// member added to an entry laid out one member per line goes on a line of its own, indented as the
/// member before it.
fn with_fields(text: &str, names: &[String], members: &[(&str, String)]) -> Result<String, String> {
    if names.is_empty() {
        return Ok(text.to_string());
    }
    crate::edit::set_entries_fields(text, names, members).map_err(|e| format!("{e:?}"))
}

fn is(status: &LedgerStatus, wanted: FeatureStatus) -> bool {
    *status == LedgerStatus::Known(wanted)
}

/// Sets each of `names` whose entry `reopenable` accepts (given its status and name) to `to`.
fn reopen(
    path: &Path,
    names: &[String],
    reopenable: &dyn Fn(&LedgerStatus, &str) -> bool,
    to: FeatureStatus,
    before_save: &mut dyn FnMut(),
) -> Result<Vec<String>, String> {
    edit(
        path,
        names,
        reopenable,
        &|text, reopened| set_entry_statuses(text, reopened, to).map_err(|e| format!("{e:?}")),
        before_save,
    )
}

/// Applies `change` to the ledger text for those of `names` whose entry `editable` accepts (given its
/// status and name), under the ledger's lock, retrying from a fresh load when another writer won the race.
fn edit(
    path: &Path,
    names: &[String],
    editable: &dyn Fn(&LedgerStatus, &str) -> bool,
    change: &dyn Fn(&str, &[String]) -> Result<String, String>,
    before_save: &mut dyn FnMut(),
) -> Result<Vec<String>, String> {
    edit_entries(
        path,
        names,
        &|entry| editable(&entry.status, &entry.feature_name),
        change,
        before_save,
    )
}

/// [`edit`], with `editable` given the whole entry.
fn edit_entries(
    path: &Path,
    names: &[String],
    editable: &dyn Fn(&crate::FeatureEntry) -> bool,
    change: &dyn Fn(&str, &[String]) -> Result<String, String>,
    before_save: &mut dyn FnMut(),
) -> Result<Vec<String>, String> {
    for _ in 0..CONFLICT_RETRIES {
        let loaded = match LoadedLedger::load(path) {
            Ok(loaded) => loaded,
            Err(LedgerError::Missing { .. }) => return Ok(Vec::new()),
            Err(err) => return Err(format!("cannot read {}: {err:?}", path.display())),
        };
        let accepted: HashSet<&str> = loaded
            .entries()
            .iter()
            .filter(|e| editable(e))
            .map(|e| e.feature_name.as_str())
            .collect();
        let edited: Vec<String> = names
            .iter()
            .filter(|name| accepted.contains(name.as_str()))
            .cloned()
            .collect();
        if edited.is_empty() {
            return Ok(edited);
        }
        let text = std::str::from_utf8(loaded.bytes())
            .map_err(|e| format!("{} is not UTF-8: {e}", path.display()))?;
        let text =
            change(text, &edited).map_err(|e| format!("cannot edit {}: {e}", path.display()))?;
        before_save();
        match loaded.save(&text) {
            Ok(()) => return Ok(edited),
            Err(SaveError::Conflict) => continue,
            Err(err) => return Err(format!("cannot save {}: {err:?}", path.display())),
        }
    }
    Err(format!(
        "{} kept changing while its features were being edited",
        path.display()
    ))
}
