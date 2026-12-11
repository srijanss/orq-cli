//! The worktrees orq made and then kept: listed with what is in them, so a person can see what
//! deleting one would lose.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::cleanup::{printable, record_event, scan_work};
use crate::outcome::git_raw;
use crate::reap::within_worktrees_dir;
use crate::run_status::{summarize_run, RunPhase};
use crate::store::{Event, RunRecord, RunStore, StoreError};

/// How many changed files an entry names; the rest are counted.
const SHOWN_FILES: usize = 20;
/// How long the size of one worktree may take to measure before it is left unknown.
const SIZE_BUDGET: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// A tracked file with changes not committed.
    Tracked,
    Untracked,
    /// An ignored file orq, the tooling or a build did not leave there.
    Ignored,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    /// Printable: control characters are written out.
    pub path: String,
    pub kind: ChangeKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptWorktree {
    pub branch: String,
    pub path: PathBuf,
    /// The commit the worktree is on.
    pub head: String,
    /// The newest run recorded on the worktree, when its record exists.
    pub run_id: Option<String>,
    /// How that run ended, as [`RunPhase::as_str`] says it.
    pub ending: Option<String>,
    /// Why cleanup kept the worktree, from its last `worktree.kept` event.
    pub kept_reason: Option<String>,
    /// The branch the commits are counted against.
    pub target: String,
    /// Commits on the worktree that are not on the target; `None` when git could not say.
    pub commits: Option<u64>,
    /// The first changed files.
    pub files: Vec<ChangedFile>,
    /// How many more changed files there are than `files` names.
    pub more_files: usize,
    /// The worktree's status could not be read, so what it holds is unknown.
    pub files_unreadable: bool,
    /// Every changed file, shown or counted, is an ignored one.
    pub only_ignored: bool,
    /// Bytes on disk; `None` when they could not be measured in time.
    pub size: Option<u64>,
    /// A hash of the head, the commit count and the changed files as listed: a delete names it, so
    /// only what was shown goes.
    pub version: String,
    /// Its run can still be resumed, which needs this worktree and its branch.
    pub resumable: bool,
    /// Its run can be resumed and has not committed anything: the head is still where it started.
    pub no_commits: bool,
}

impl KeptWorktree {
    /// Every commit on it is on the target. One whose resumable run has not committed anything has
    /// nothing to be merged.
    pub fn merged(&self) -> bool {
        self.commits == Some(0) && !self.no_commits
    }

    /// Merged, nothing in it but ignored files and no run to resume: deleting it loses no commit, no
    /// tracked work and no run.
    pub fn safe(&self) -> bool {
        self.merged() && !self.resumable && !self.files_unreadable && self.only_ignored
    }
}

/// One `git worktree list` entry.
struct Listed {
    path: PathBuf,
    head: String,
    branch: Option<String>,
}

fn listed_worktrees(repo: &Path) -> Result<Vec<Listed>, StoreError> {
    let out = git_raw(repo, &["worktree", "list", "--porcelain", "-z"])?;
    if !out.success {
        return Err(StoreError::Corrupt(format!(
            "git could not list the worktrees: {}",
            out.stderr.trim()
        )));
    }
    let mut listed = Vec::new();
    let mut current: Option<Listed> = None;
    for field in out.stdout.split('\0') {
        if let Some(path) = field.strip_prefix("worktree ") {
            listed.extend(current.take());
            current = Some(Listed {
                path: PathBuf::from(path),
                head: String::new(),
                branch: None,
            });
        } else if let Some(entry) = current.as_mut() {
            if let Some(head) = field.strip_prefix("HEAD ") {
                entry.head = head.to_string();
            } else if let Some(branch) = field.strip_prefix("branch refs/heads/") {
                entry.branch = Some(branch.to_string());
            }
        }
    }
    listed.extend(current);
    Ok(listed)
}

fn branch_prefix(repo: &Path) -> String {
    crate::run_settings::load_run_settings(repo, &|name| std::env::var(name).ok())
        .ok()
        .and_then(|settings| settings.branch_prefix)
        .unwrap_or_else(|| orq_core::naming::DEFAULT_BRANCH_PREFIX.to_string())
}

fn is_active(phase: RunPhase) -> bool {
    matches!(
        phase,
        RunPhase::Running | RunPhase::PauseRequested | RunPhase::Paused
    )
}

/// A run recorded on a worktree, with its events.
struct Recorded {
    record: RunRecord,
    events: Vec<Event>,
}

/// Every run record, without its events: those are read only for the runs a worktree turns out to have.
/// One index serves several listings and deletes, so a page or a batch reads the records once; before each
/// delete it reads the records of runs started since, so a run that began meanwhile still holds its worktree.
pub struct RunIndex {
    records: Vec<RunRecord>,
    seen: std::collections::HashSet<String>,
    version_limits: VersionLimits,
}

impl RunIndex {
    pub fn load(store: &RunStore) -> Result<RunIndex, StoreError> {
        let mut index = RunIndex {
            records: Vec::new(),
            seen: Default::default(),
            version_limits: VersionLimits::default(),
        };
        index.refresh(store)?;
        Ok(index)
    }

    /// How long a version may spend reading what the worktree holds; a delete whose version could not be
    /// read in full within it is refused.
    pub fn with_version_budget(mut self, budget: Duration) -> RunIndex {
        self.version_limits.budget = budget;
        self
    }

    /// How many files and folders a version may read inside the folders git lists as one entry; a delete
    /// whose version would need more is refused.
    pub fn with_version_entry_limit(mut self, entries: usize) -> RunIndex {
        self.version_limits.entries = entries;
        self
    }

    /// The clock a version measures its time by; for tests that need the time to run out at a chosen point.
    #[doc(hidden)]
    pub fn with_version_clock(mut self, clock: fn() -> Instant) -> RunIndex {
        self.version_limits.clock = clock;
        self
    }

    /// Reads the records of runs this index has not seen; a record, once written, keeps its worktree and branch.
    fn refresh(&mut self, store: &RunStore) -> Result<(), StoreError> {
        for run_id in store.run_ids()? {
            if self.seen.contains(&run_id) {
                continue;
            }
            // A record that cannot be read yet, say one still being written, is tried again next time.
            let Ok(record) = store.load(&run_id) else {
                continue;
            };
            self.seen.insert(run_id);
            self.records.push(record);
        }
        Ok(())
    }

    /// Every worktree of `repo` that orq made and no active run holds: inside the repository's worktrees
    /// folder, on a branch with the run prefix or a recorded run's branch.
    pub fn list(&self, store: &RunStore, repo: &Path) -> Result<Vec<KeptWorktree>, StoreError> {
        list_with(store, &self.records, repo, self.version_limits)
    }

    /// Delete the kept worktree on `branch` and the branch itself, if it is still what `version` says
    /// and, unless `force`, holds nothing but ignored files and commits on its target.
    pub fn delete(
        &mut self,
        store: &RunStore,
        repo: &Path,
        branch: &str,
        version: &str,
        force: bool,
    ) -> Result<Result<DeletedWorktree, DeleteRefusal>, StoreError> {
        self.refresh(store)?;
        delete_with(
            store,
            &self.records,
            repo,
            branch,
            version,
            force,
            self.version_limits,
        )
    }
}

/// `record` with its events. Events that cannot be read say nothing about the run: it counts as still going.
fn with_events(store: &RunStore, record: &RunRecord) -> Recorded {
    let events = store
        .events(&record.run_id)
        .unwrap_or_else(|_| vec![running_marker(record)]);
    Recorded {
        record: record.clone(),
        events,
    }
}

/// An event that leaves a run running, for a run whose events cannot be read.
fn running_marker(record: &RunRecord) -> Event {
    Event {
        schema_version: 1,
        event_id: String::new(),
        run_id: record.run_id.clone(),
        project_id: record.project_id.clone(),
        feature_id: record.feature_id.clone(),
        kind: "stage.started".to_string(),
        stage: None,
        attempt: 1,
        occurred_at: String::new(),
        payload: serde_json::Value::Null,
    }
}

/// Whether some active run holds the worktree: one recorded on it, or one holding the feature lock of
/// a run recorded on it.
fn held(store: &RunStore, all: &[RunRecord], mine: &[Recorded]) -> Result<bool, StoreError> {
    for run in mine {
        if is_active(summarize_run(&run.events).phase) {
            return Ok(true);
        }
        if let Some(owner) = store.active_run(&run.record.project_id, &run.record.feature_id)? {
            let owner_active = match all.iter().find(|r| r.run_id == owner) {
                Some(owner) => is_active(summarize_run(&with_events(store, owner).events).phase),
                // A lock whose run has no record: nothing says it is over.
                None => true,
            };
            if owner_active {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn same_place(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Every worktree of `repo` that orq made and no active run holds: inside the repository's worktrees
/// folder, on a branch with the run prefix or a recorded run's branch.
pub fn list_kept_worktrees(store: &RunStore, repo: &Path) -> Result<Vec<KeptWorktree>, StoreError> {
    RunIndex::load(store)?.list(store, repo)
}

fn list_with(
    store: &RunStore,
    all: &[RunRecord],
    repo: &Path,
    limits: VersionLimits,
) -> Result<Vec<KeptWorktree>, StoreError> {
    let prefix = branch_prefix(repo);
    let mut kept = Vec::new();
    for listed in listed_worktrees(repo)?.into_iter().skip(1) {
        let Some(branch) = listed.branch.clone() else {
            continue;
        };
        if same_place(&listed.path, repo) || !within_worktrees_dir(repo, &listed.path) {
            continue;
        }
        let mine = recorded_on(store, all, repo, &branch, &listed.path);
        if !branch.starts_with(&prefix) && mine.is_empty() {
            continue;
        }
        if held(store, all, &mine)? {
            continue;
        }
        kept.push(describe(repo, &listed, branch, mine.last(), true, limits)?.0);
    }
    kept.sort_by(|a, b| a.branch.cmp(&b.branch));
    Ok(kept)
}

/// The runs recorded on this worktree: on its path, or on its branch in a worktree of the same
/// repository. A run of another repository on a branch of the same name says nothing about it.
fn recorded_on(
    store: &RunStore,
    all: &[RunRecord],
    repo: &Path,
    branch: &str,
    path: &Path,
) -> Vec<Recorded> {
    all.iter()
        .filter(|run| {
            same_place(&run.worktree, path)
                || (run.branch == branch
                    && repository_of(&run.worktree).is_some_and(|r| same_place(r, repo)))
        })
        .map(|run| with_events(store, run))
        .collect()
}

/// The repository a worktree orq made belongs to: the folder holding `.claude/worktrees` above it.
fn repository_of(worktree: &Path) -> Option<&Path> {
    worktree.ancestors().find_map(|dir| {
        let claude = dir.parent()?;
        (dir.file_name()? == "worktrees" && claude.file_name()? == ".claude")
            .then(|| claude.parent())
            .flatten()
    })
}

/// Why a kept worktree was not deleted. Nothing was deleted in any of these cases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteRefusal {
    /// No worktree orq made is on that branch.
    NotFound,
    /// The worktree's path is not one orq may delete: why.
    Unsafe(String),
    /// An active run holds the worktree or its feature.
    Active,
    /// What the worktree holds is not what the caller saw.
    Changed,
    /// What the worktree holds could not all be read, so a change since the caller saw it could go unseen.
    Unverifiable,
    /// It has commits not on the target or files that are not ignored, and force was not given.
    NeedsForce,
}

impl std::fmt::Display for DeleteRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeleteRefusal::NotFound => write!(f, "no kept worktree is on that branch; nothing was deleted"),
            DeleteRefusal::Unsafe(why) => write!(f, "{why}; nothing was deleted"),
            DeleteRefusal::Active => write!(f, "a run still uses the worktree; nothing was deleted"),
            DeleteRefusal::Changed => write!(f, "the worktree changed since you opened it; nothing was deleted"),
            DeleteRefusal::Unverifiable => write!(
                f,
                "what the worktree holds could not all be read, so a change since you opened it could go unseen; \
                 nothing was deleted"
            ),
            DeleteRefusal::NeedsForce => {
                write!(f, "the worktree has commits, files or a run to resume that would be lost; confirm to delete them")
            }
        }
    }
}

/// What a delete removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedWorktree {
    pub branch: String,
    pub path: PathBuf,
    /// The commit the branch pointed at.
    pub sha: String,
    pub run_id: Option<String>,
}

/// Delete the kept worktree on `branch` and the branch itself, if it is still what `version` says
/// and, unless `force`, holds nothing but ignored files and commits on its target.
pub fn delete_kept_worktree(
    store: &RunStore,
    repo: &Path,
    branch: &str,
    version: &str,
    force: bool,
) -> Result<Result<DeletedWorktree, DeleteRefusal>, StoreError> {
    RunIndex::load(store)?.delete(store, repo, branch, version, force)
}

fn delete_with(
    store: &RunStore,
    all: &[RunRecord],
    repo: &Path,
    branch: &str,
    version: &str,
    force: bool,
    limits: VersionLimits,
) -> Result<Result<DeletedWorktree, DeleteRefusal>, StoreError> {
    let prefix = branch_prefix(repo);
    let Some(listed) = listed_worktrees(repo)?
        .into_iter()
        .skip(1)
        .find(|listed| listed.branch.as_deref() == Some(branch))
    else {
        return Ok(Err(DeleteRefusal::NotFound));
    };
    let mine = recorded_on(store, all, repo, branch, &listed.path);
    if !branch.starts_with(&prefix) && mine.is_empty() {
        return Ok(Err(DeleteRefusal::NotFound));
    }
    if let Some(why) = unsafe_path(repo, &listed.path) {
        return Ok(Err(DeleteRefusal::Unsafe(why)));
    }
    if held(store, all, &mine)? {
        return Ok(Err(DeleteRefusal::Active));
    }
    let run = mine.last();
    let (entry, verified) = describe(repo, &listed, branch.to_string(), run, false, limits)?;
    if !verified {
        return Ok(Err(DeleteRefusal::Unverifiable));
    }
    if entry.version != version {
        return Ok(Err(DeleteRefusal::Changed));
    }
    if !entry.safe() && !force {
        return Ok(Err(DeleteRefusal::NeedsForce));
    }
    let path = listed.path.to_string_lossy().to_string();
    let removed = git_raw(repo, &["worktree", "remove", "--force", "--", &path])?;
    if !removed.success {
        return Err(StoreError::Corrupt(format!(
            "git could not remove the worktree: {}",
            removed.stderr.trim()
        )));
    }
    let dropped = git_raw(
        repo,
        &[
            "update-ref",
            "-d",
            &format!("refs/heads/{branch}"),
            &listed.head,
        ],
    )?;
    if !dropped.success {
        return Err(StoreError::Corrupt(format!(
            "the worktree was removed but git could not delete its branch: {}",
            dropped.stderr.trim()
        )));
    }
    // A failed prune leaves only stale bookkeeping behind; the worktree and branch are gone.
    let _ = git_raw(repo, &["worktree", "prune"])?;
    // The worktree and branch are gone either way: a history that cannot take the event does not undo that.
    if let Some(run) = run {
        let _ = record_event(
            store,
            &run.record,
            "worktree.deleted",
            serde_json::json!({ "worktree": listed.path, "branch": branch, "sha": listed.head }),
        );
    }
    Ok(Ok(DeletedWorktree {
        branch: branch.to_string(),
        path: listed.path,
        sha: listed.head,
        run_id: run.map(|run| run.record.run_id.clone()),
    }))
}

/// Why `path` is not a worktree orq may delete, if it is not: outside the worktrees folder, the
/// main worktree, written with `..`, or reached through a symlink.
fn unsafe_path(repo: &Path, path: &Path) -> Option<String> {
    if path
        .components()
        .any(|part| part == std::path::Component::ParentDir)
    {
        return Some("the worktree's path goes up a folder".to_string());
    }
    // Git lists worktrees by absolute path; the repository may be given relative, or through a symlink.
    let below = [std::path::absolute(repo).ok(), repo.canonicalize().ok()]
        .into_iter()
        .flatten()
        .find_map(|base| {
            let below = path
                .strip_prefix(base.join(".claude").join("worktrees"))
                .ok()?
                .to_path_buf();
            Some((base, below))
        });
    let Some((mut step, below)) = below else {
        return Some("the worktree is not inside the worktrees folder".to_string());
    };
    for part in [".claude", "worktrees"] {
        step.push(part);
        if step
            .symlink_metadata()
            .map_or(true, |meta| meta.file_type().is_symlink())
        {
            return Some("the worktrees folder is a symlink or missing".to_string());
        }
    }
    for part in below.components() {
        step.push(part);
        if step
            .symlink_metadata()
            .map_or(true, |meta| meta.file_type().is_symlink())
        {
            return Some("the worktree's path is a symlink or missing".to_string());
        }
    }
    if same_place(path, repo) || !within_worktrees_dir(repo, path) {
        return Some("the worktree is not inside the worktrees folder".to_string());
    }
    None
}

fn describe(
    repo: &Path,
    listed: &Listed,
    branch: String,
    run: Option<&Recorded>,
    measure: bool,
    limits: VersionLimits,
) -> Result<(KeptWorktree, bool), StoreError> {
    let target = match run {
        Some(run) => run.record.target_branch.clone(),
        None => current_branch(repo)?.unwrap_or_else(|| "main".to_string()),
    };
    let counted = git_raw(
        &listed.path,
        &["rev-list", "--count", &format!("{target}..HEAD"), "--"],
    )?;
    let commits = counted
        .success
        .then(|| counted.stdout.trim().parse::<u64>().ok())
        .flatten();
    let resumable = run.is_some_and(|run| can_be_resumed(repo, run));
    let no_commits = resumable && run.is_some_and(|run| listed.head == run.record.base_sha);
    // A delete confirms the run too: one that stops being resumable, or is another run, is a new version.
    let resume = format!(
        "{}\n{resumable}\n{no_commits}",
        run.map_or("", |run| run.record.run_id.as_str())
    );
    let (files, more_files, only_ignored, files_unreadable, (version, verified)) =
        match scan_work(&listed.path, None)? {
            Ok(Some(scan)) => {
                let all: Vec<ChangedFile> = scan
                    .entries
                    .iter()
                    .map(|entry| changed_file(entry))
                    .collect();
                let only_ignored = all.iter().all(|file| file.kind == ChangeKind::Ignored);
                let more = all.len().saturating_sub(SHOWN_FILES);
                let version = version_of(
                    &listed.head,
                    &target,
                    commits,
                    &listed.path,
                    Some(&scan.entries),
                    &resume,
                    limits,
                );
                (
                    all.into_iter().take(SHOWN_FILES).collect(),
                    more,
                    only_ignored,
                    false,
                    version,
                )
            }
            _ => (
                Vec::new(),
                0,
                false,
                true,
                version_of(
                    &listed.head,
                    &target,
                    commits,
                    &listed.path,
                    None,
                    &resume,
                    limits,
                ),
            ),
        };
    let entry = KeptWorktree {
        resumable,
        no_commits,
        branch,
        path: listed.path.clone(),
        head: listed.head.clone(),
        run_id: run.map(|run| run.record.run_id.clone()),
        ending: run.map(|run| summarize_run(&run.events).phase.as_str().to_string()),
        kept_reason: run.and_then(|run| kept_reason(&run.events)),
        target,
        commits,
        files,
        more_files,
        files_unreadable,
        only_ignored,
        size: measure
            .then(|| size_within(&listed.path, SIZE_BUDGET))
            .flatten(),
        version,
    };
    Ok((entry, verified))
}

/// Whether `run` can be resumed, as [`crate::plan_resume`] decides it from how it ended: a failed
/// run, or one needing review, whose work was merged by hand cannot. An accept in progress counts:
/// it can put its run back to needing review.
fn can_be_resumed(repo: &Path, run: &Recorded) -> bool {
    match summarize_run(&run.events).phase {
        RunPhase::Failed | RunPhase::NeedsReview => !crate::work_is_on_target(repo, &run.record),
        RunPhase::Blocked | RunPhase::DesignFilesNeeded | RunPhase::Accepting => true,
        _ => false,
    }
}

fn current_branch(repo: &Path) -> Result<Option<String>, StoreError> {
    let out = git_raw(repo, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    Ok(out
        .success
        .then(|| out.stdout.trim().to_string())
        .filter(|b| !b.is_empty()))
}

fn kept_reason(events: &[Event]) -> Option<String> {
    events
        .iter()
        .rev()
        .find(|event| event.kind == "worktree.kept")
        .and_then(|event| event.payload.get("reason")?.as_str().map(printable))
}

/// A status entry, "XY path", as a changed file.
fn changed_file(entry: &str) -> ChangedFile {
    let kind = match entry.get(..2) {
        Some("!!") => ChangeKind::Ignored,
        Some("??") => ChangeKind::Untracked,
        _ => ChangeKind::Tracked,
    };
    ChangedFile {
        path: printable(entry.get(3..).unwrap_or(entry)),
        kind,
    }
}

/// A fingerprint of what deleting the worktree loses: its commit, its target, and every status entry with
/// what is on disk there, so editing an already changed file counts too. Whether it was all read, within
/// `limits`: a version read only in part could miss a change, so it cannot confirm a delete.
fn version_of(
    head: &str,
    target: &str,
    commits: Option<u64>,
    root: &Path,
    entries: Option<&[String]>,
    resume: &str,
    limits: VersionLimits,
) -> (String, bool) {
    let mut text = format!("{head}\n{target}\n{commits:?}\n{resume}\n");
    let mut verified = true;
    match entries {
        None => {
            verified = false;
            text.push_str("unreadable\n");
        }
        Some(entries) => {
            let mut reading = Reading::new(limits);
            for entry in entries {
                // Every entry, whatever it turns out to be, is read only while time and entries are left.
                let stamp = reading.take_entry().and_then(|()| match entry.get(3..) {
                    Some(path) => {
                        stamp_of(&root.join(path.trim_end_matches('/')), &mut reading).map(Some)
                    }
                    None => Some(None),
                });
                let Some(stamp) = stamp else {
                    verified = false;
                    text.push_str("not all read\n");
                    break;
                };
                text.push_str(&format!("{entry}\0{stamp:?}\n"));
            }
        }
    }
    (format!("{:016x}", fnv1a(text.as_bytes())), verified)
}

/// How much a version may read: for how long, and how many status entries and files and folders inside
/// the folders git lists as one entry.
#[derive(Debug, Clone, Copy)]
struct VersionLimits {
    budget: Duration,
    entries: usize,
    clock: fn() -> Instant,
}

impl Default for VersionLimits {
    fn default() -> VersionLimits {
        VersionLimits {
            budget: Duration::from_secs(2),
            entries: 100_000,
            clock: Instant::now,
        }
    }
}

/// What a version has left to read with.
struct Reading {
    deadline: Instant,
    entries_left: usize,
    clock: fn() -> Instant,
}

impl Reading {
    fn new(limits: VersionLimits) -> Reading {
        Reading {
            deadline: (limits.clock)() + limits.budget,
            entries_left: limits.entries,
            clock: limits.clock,
        }
    }

    fn out_of_time(&self) -> bool {
        (self.clock)() >= self.deadline
    }

    /// Counts one more entry read; `None` once there is none left to read.
    fn take_entry(&mut self) -> Option<()> {
        if self.out_of_time() {
            return None;
        }
        self.entries_left = self.entries_left.checked_sub(1)?;
        Some(())
    }
}

/// What is at `path`, not a directory: a symlink's target, or a file's contents read in full,
/// so a tool that keeps a file's size and modification time still changes it. `None` when it could not
/// be read, or not in full before `deadline`.
fn content_of(path: &Path, meta: &std::fs::Metadata, reading: &Reading) -> Option<String> {
    use std::io::Read;
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(path).ok()?;
        return Some(format!(
            "link {:016x}",
            fnv1a(target.as_os_str().as_encoded_bytes())
        ));
    }
    if !meta.is_file() {
        return Some(format!("special {:?}", meta.file_type()));
    }
    let mut file = open_checked(path, meta)?;
    let mut hash = FNV_OFFSET;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        if reading.out_of_time() {
            return None;
        }
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => hash = fnv1a_from(hash, &buffer[..n]),
            Err(_) => return None,
        }
    }
    Some(format!("file {} {hash:016x}", meta.len()))
}

/// The regular file at `path`, opened only if it is still the one `meta` describes: a link put in its
/// place is not followed and a pipe or device is not waited on, so the version never reads outside the
/// worktree or hangs on something that was swapped in after it was checked.
#[cfg(unix)]
fn open_checked(path: &Path, meta: &std::fs::Metadata) -> Option<std::fs::File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let opened = file.metadata().ok()?;
    if !opened.is_file() || (opened.dev(), opened.ino()) != (meta.dev(), meta.ino()) {
        return None;
    }
    Some(file)
}

/// Where a file cannot be opened without following a link swapped in after it was checked, none is
/// opened: the version cannot read what the worktree holds, so a delete it would confirm is refused.
#[cfg(not(unix))]
fn open_checked(_path: &Path, _meta: &std::fs::Metadata) -> Option<std::fs::File> {
    None
}

/// What `path` holds; for a directory git lists as one entry (a nested repository, a submodule, an
/// ignored folder), what everything under it holds, symlinks not followed. Entries are read as the folder
/// gives them and combined in an order-free way, so a large folder is neither held in memory nor sorted.
/// `None` when something there could not be read, or not all of it within what `reading` has left.
fn stamp_of(path: &Path, reading: &mut Reading) -> Option<String> {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Some("missing".to_string())
        }
        Err(_) => return None,
    };
    if !meta.is_dir() {
        return content_of(path, &meta, reading);
    }
    let (mut sum, mut mixed) = (0u64, 0u64);
    let mut pending = vec![path.to_path_buf()];
    while let Some(dir) = pending.pop() {
        reading.take_entry()?;
        for entry in std::fs::read_dir(&dir).ok()? {
            reading.take_entry()?;
            let child = entry.ok()?.path();
            let meta = child.symlink_metadata().ok()?;
            let relative = child
                .strip_prefix(path)
                .unwrap_or(&child)
                .as_os_str()
                .as_encoded_bytes()
                .to_vec();
            let content = if meta.is_dir() {
                pending.push(child);
                "dir".to_string()
            } else {
                content_of(&child, &meta, reading)?
            };
            let line = [relative.as_slice(), b"\0", content.as_bytes()].concat();
            let hash = fnv1a(&line);
            sum = sum.wrapping_add(hash);
            mixed = mixed.wrapping_add(hash.wrapping_mul(hash) | 1);
        }
    }
    Some(format!("dir {sum:016x} {mixed:016x}"))
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

fn fnv1a_from(hash: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(hash, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn fnv1a(bytes: &[u8]) -> u64 {
    fnv1a_from(FNV_OFFSET, bytes)
}

/// The bytes of the files under `root`, symlinks not followed; `None` past `budget`.
fn size_within(root: &Path, budget: Duration) -> Option<u64> {
    let deadline = Instant::now() + budget;
    let mut total = 0u64;
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).ok()? {
            if Instant::now() > deadline {
                return None;
            }
            let entry = entry.ok()?;
            let meta = entry.path().symlink_metadata().ok()?;
            if meta.is_dir() {
                pending.push(entry.path());
            } else {
                total += meta.len();
            }
        }
    }
    Some(total)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn reading() -> Reading {
        Reading::new(VersionLimits::default())
    }

    #[test]
    fn a_file_swapped_for_a_link_after_it_was_checked_is_not_read_through_the_link() {
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-content-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("work.txt");
        std::fs::write(&path, "mine").unwrap();
        let outside = dir.join("outside.txt");
        std::fs::write(&outside, "someone else's").unwrap();
        let meta = path.symlink_metadata().unwrap();
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&outside, &path).unwrap();

        let content = content_of(&path, &meta, &reading());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(content, None);
    }

    #[test]
    fn a_file_swapped_for_a_pipe_after_it_was_checked_is_not_waited_on() {
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-content-pipe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("work.txt");
        std::fs::write(&path, "mine").unwrap();
        let meta = path.symlink_metadata().unwrap();
        std::fs::remove_file(&path).unwrap();
        let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);

        let (sender, receiver) = std::sync::mpsc::channel();
        let reader = path.clone();
        std::thread::spawn(move || sender.send(content_of(&reader, &meta, &reading())));
        let content = receiver.recv_timeout(Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(content, Ok(None));
    }
}

/// Where a file cannot be opened without following a link swapped in after it was checked, a version
/// reads no file at all, so a delete it would confirm is refused instead.
#[cfg(all(test, not(unix)))]
mod tests_without_checked_open {
    use super::*;

    #[test]
    fn a_file_is_never_read_where_it_cannot_be_opened_without_following_a_link() {
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-content-unchecked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("work.txt");
        std::fs::write(&path, "mine").unwrap();
        let meta = path.symlink_metadata().unwrap();

        let content = content_of(&path, &meta, &Reading::new(VersionLimits::default()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(content, None);
    }
}
