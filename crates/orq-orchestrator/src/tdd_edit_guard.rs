//! The TDD phase guard of an implement session: a PreToolUse hook on the session's file edits that
//! refuses an edit the phase in the worktree's `.tdd-state.json` does not allow. It is a process
//! guard, not a security boundary: whatever it cannot read, it lets through.
//! It does not defend against a session trying to evade it (Bash, a planted dangling link).
//! A test target that is not a file (a cargo selector such as `-p crate --test name`, a
//! `module::test` name, or none) leaves RED edits unchecked: the guard cannot tell which file holds
//! the test.

use std::path::{Path, PathBuf};

use crate::implement::{next_event_id, now_rfc3339};
use crate::store::{Event, RunRecord, RunStore, StoreError};

/// The outside-in-tdd server's state, in the worktree's root.
const STATE_FILE: &str = ".tdd-state.json";

/// The ways forward with a file the level does not own: the advice of the implement prompt's refusal
/// rule (orq-agents). Change both together.
const REFUSAL_ADVICE: &str = "New code, or new behaviour in an existing file: drill_down into it, \
    with its own failing test first. A cleanup, a docs or config edit, or updating an existing test \
    for the intended change: make it with Edit in the REFACTOR phase, and name the file and why in \
    your report.";

/// What the guard decides about one edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditDecision {
    Allow,
    /// The phase does not allow editing `path` (relative to the worktree).
    Refuse {
        phase: String,
        path: String,
        reason: String,
    },
    /// The state is missing or unreadable, so the edit goes ahead unchecked.
    Unchecked,
}

/// Decides whether the edit the PreToolUse hook `input` describes may go ahead in `worktree`. The
/// input is read as a stream, whatever its size: only the path and the directory are kept.
pub fn decide_edit(worktree: &Path, input: impl std::io::Read) -> EditDecision {
    let Some(path) = edited_path(input, worktree) else {
        return EditDecision::Allow;
    };
    let Some(relative) = within(worktree, &path) else {
        return EditDecision::Allow;
    };
    let tdd_file = relative
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with(".tdd-"));
    if tdd_file {
        return EditDecision::Allow;
    }
    let relative = relative.to_string_lossy().to_string();
    let level = match current_level(worktree) {
        Ok(Some(level)) => level,
        Ok(None) => return EditDecision::Allow,
        Err(()) => return EditDecision::Unchecked,
    };
    let phase = level
        .get("phase")
        .and_then(|p| p.as_str())
        .unwrap_or_default()
        .to_string();
    let test_file = test_file_of(
        level
            .get("testFile")
            .and_then(|t| t.as_str())
            .unwrap_or_default(),
    )
    .to_string();
    // The level's files are resolved as the edited path is, so a file declared through a link is
    // the file it reaches.
    let is_declared = |declared: &str| {
        within(worktree, &normalized(&worktree.join(declared)))
            .is_some_and(|path| path.to_string_lossy() == relative)
    };
    let is_test = || is_declared(&test_file);
    let is_target = || {
        level
            .get("targetFiles")
            .and_then(|t| t.as_array())
            .is_some_and(|targets| targets.iter().filter_map(|t| t.as_str()).any(is_declared))
    };
    let reason = match phase.as_str() {
        "implement" if !is_test() && !is_target() => format!(
            "TDD phase is IMPLEMENT: {relative} is not a target of this level. {REFUSAL_ADVICE}"
        ),
        "red" if names_a_file(&test_file) && !is_test() => format!(
            "TDD phase is RED: write the failing test in {test_file} and run_tests first, then \
             edit {relative} in IMPLEMENT if it is a target of this level. If it is not: \
             {REFUSAL_ADVICE}"
        ),
        "verify_red" | "verify_green" => format!(
            "TDD phase is {}: call verify() before editing {relative}; no file is edited at a \
             verify checkpoint.",
            phase.to_uppercase()
        ),
        _ => return EditDecision::Allow,
    };
    // Only a refusal asks git: a file it ignores is never part of the work.
    if git_ignores(worktree, &relative) {
        return EditDecision::Allow;
    }
    EditDecision::Refuse {
        phase,
        path: relative,
        reason,
    }
}

/// The file of a test target that names a test in one (`path::Class::test`, as Python runs do),
/// else the target as it is: a `module::test` name and a runner's selector among them.
fn test_file_of(test: &str) -> &str {
    let spaced = |text: &str| text.chars().any(char::is_whitespace);
    match test.split_once("::") {
        // A module's name has neither a folder nor an extension. A space after the name is a
        // runner's option, unless it is in the name's `[parameters]`.
        Some((file, name))
            if !test.starts_with('-')
                && !spaced(file)
                && !spaced(name.split('[').next().unwrap_or(name))
                && (file.contains('/') || Path::new(file).extension().is_some()) =>
        {
            file
        }
        _ => test,
    }
}

/// Whether the level's test target names a file (one not created yet among them), rather than a
/// test runner's selector: a selector has spaces or options in it, or is a `module::test` path.
fn names_a_file(test: &str) -> bool {
    !test.is_empty()
        && !test.starts_with('-')
        && !test.chars().any(char::is_whitespace)
        && !(test.contains("::") && !test.contains('/'))
}

/// The file the hook's tool edits, as an absolute path with no `.` or `..` in it: a relative one is
/// taken from the session's `cwd`, else from the worktree.
fn edited_path(input: impl std::io::Read, worktree: &Path) -> Option<PathBuf> {
    // Every other field, the edit's content among them, is skipped as it is read, never kept.
    #[derive(serde::Deserialize)]
    struct HookInput {
        cwd: Option<PathBuf>,
        tool_input: ToolInput,
    }
    #[derive(serde::Deserialize)]
    struct ToolInput {
        file_path: Option<String>,
        notebook_path: Option<String>,
    }
    let input: HookInput = serde_json::from_reader(std::io::BufReader::new(input)).ok()?;
    let path = input
        .tool_input
        .file_path
        .or(input.tool_input.notebook_path)?;
    let cwd = input.cwd.unwrap_or_else(|| worktree.to_path_buf());
    Some(normalized(&cwd.join(path)))
}

/// `path` with `.` and `..` worked out by its words alone, as the edit tools take it.
fn normalized(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// `path` relative to the worktree, `None` when it lies outside it. Both are taken as the system
/// resolves them, so a path that reaches a file through a link is the file it reaches.
fn within(worktree: &Path, path: &Path) -> Option<PathBuf> {
    let root = worktree
        .canonicalize()
        .unwrap_or_else(|_| normalized(worktree));
    resolved(path)
        .strip_prefix(root)
        .ok()
        .map(Path::to_path_buf)
}

/// `path` with the links of its existing part resolved; the part not yet created (a new file, a new
/// folder) is added as written.
fn resolved(path: &Path) -> PathBuf {
    let mut existing = path;
    let mut missing = Vec::new();
    loop {
        if let Ok(mut real) = existing.canonicalize() {
            real.extend(missing.iter().rev());
            return real;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name);
                existing = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// Whether git ignores `relative` in the worktree; a git that cannot answer ignores nothing.
fn git_ignores(worktree: &Path, relative: &str) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["check-ignore", "-q", "--"])
        .arg(relative)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// The top level of the state's stack, `None` when the stack is empty (no feature is active), and
/// an error when the state is missing or unreadable.
fn current_level(worktree: &Path) -> Result<Option<serde_json::Value>, ()> {
    let text = std::fs::read_to_string(worktree.join(STATE_FILE)).map_err(|_| ())?;
    let state: serde_json::Value = serde_json::from_str(&text).map_err(|_| ())?;
    let stack = state.get("stack").and_then(|s| s.as_array()).ok_or(())?;
    Ok(stack.last().cloned())
}

/// The kind of the event each refusal records.
const REFUSED_EVENT: &str = "run.edit_refused";

/// The kind of the event that says the guard could not read the state, written once per run.
const UNCHECKED_EVENT: &str = "run.edit_guard_unchecked";

/// The file in the run's folder that says the guard told the log; claimed by whoever writes it.
const UNCHECKED_MARKER: &str = "edit-guard-unchecked";

/// Says in the implement `log`, once per run, that edits went unchecked because the worktree's
/// state could not be read. A marker in the run's folder, claimed before the line is written, says
/// it was, so a later edit costs one file creation, never a read of the run's events; the event is
/// recorded for the run's history. A log that could not be written gives the claim back, so the
/// next unchecked edit tries again.
pub fn note_edits_unchecked(
    store: &RunStore,
    record: &RunRecord,
    log: &Path,
) -> Result<(), String> {
    let marker = store
        .run_dir(&record.run_id)
        .map_err(|err| format!("cannot find the run's folder: {err:?}"))?
        .join(UNCHECKED_MARKER);
    let claimed = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&marker)
    };
    match claimed {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(err) => return Err(format!("cannot mark the unchecked edits as told: {err}")),
    }
    let line = format!(
        "orq: the TDD phase guard cannot read {STATE_FILE}; edits are not checked against the \
         TDD phase until it can\n"
    );
    let append = || -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        // The log is the session's: never a link followed, never a pipe that could block.
        std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(log)?
            .write_all(line.as_bytes())
    };
    if let Err(err) = append() {
        let _ = std::fs::remove_file(&marker);
        return Err(format!("cannot write to the implement log: {err}"));
    }
    store
        .append_event(&guard_event(record, UNCHECKED_EVENT, serde_json::json!({})))
        .map_err(|err| format!("cannot record the unchecked edits: {err:?}"))
}

/// Records on the run that the guard refused an edit of `path` in `phase`.
pub fn record_edit_refused(
    store: &RunStore,
    record: &RunRecord,
    path: &str,
    phase: &str,
) -> Result<(), StoreError> {
    store.append_event(&guard_event(
        record,
        REFUSED_EVENT,
        serde_json::json!({ "path": path, "phase": phase }),
    ))
}

/// The run summary's line for the edits the guard refused, `None` when it refused none.
pub fn edits_refused_summary(events: &[Event]) -> Option<String> {
    match events.iter().filter(|e| e.kind == REFUSED_EVENT).count() {
        0 => None,
        1 => Some("1 edit refused by the TDD phase guard".to_string()),
        n => Some(format!("{n} edits refused by the TDD phase guard")),
    }
}

/// An event of the guard's, on the implement stage it guards.
fn guard_event(record: &RunRecord, kind: &str, payload: serde_json::Value) -> Event {
    Event {
        schema_version: 1,
        event_id: next_event_id(&record.run_id),
        run_id: record.run_id.clone(),
        project_id: record.project_id.clone(),
        feature_id: record.feature_id.clone(),
        kind: kind.to_string(),
        stage: Some("implement_and_review".to_string()),
        attempt: 1,
        occurred_at: now_rfc3339(),
        payload,
    }
}

/// The hook's stdout for a refusal: Claude refuses the tool and shows the session `reason`.
pub fn deny_output(reason: &str) -> String {
    serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }
    })
    .to_string()
}
