//! The commands a project's `.orq/run.toml` `[after_merge] commands` runs once the queue settles a
//! merge-local run's merge, in the project's main checkout, one after the other, stopping at the first
//! failure. A merge gets at most one go: none for a run that already recorded `after_merge.started` or
//! `after_merge.commands`. A merge the server did not watch land (it restarted as the run ended) gets
//! its go from the next round, unless it left the target branch or a release commit already follows it,
//! which is recorded as not ran with the reason. The commands run on a thread of their own per
//! project, so a round only starts a go and returns; merges landing during one go fold into one more.
//! Every argv, error and reason the run records is redacted.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex, MutexGuard};

use orq_core::project_settings::{
    AfterMergeCommands, Delivery, ReleaseOnMerge, ReleaseSettings, AFTER_MERGE_TIMEOUT_SECS,
};
use orq_core::redact::redact;
use orq_orchestrator::{Event, RunStore};
use serde_json::{json, Value};

use super::release::{self, Env};

/// Written before the first command of a go.
const STARTED: &str = "after_merge.started";
/// Written when a go ended, ran or not, or was found interrupted.
const COMMANDS: &str = "after_merge.commands";
/// Written when a merge's release was made.
const RELEASE_CREATED: &str = "release.created";
/// Written when a merge's release was refused.
const RELEASE_REFUSED: &str = "release.refused";
/// Written when a merge whose go was interrupted before its release needs none any more: it left the
/// target branch, or a later release covers it.
const RELEASE_SKIPPED: &str = "release.skipped";

/// The runs, as (state root, run id), a round saw going in a project that declared `[after_merge]`.
static SEEN: LazyLock<Mutex<HashSet<(PathBuf, String)>>> = LazyLock::new(Mutex::default);
/// The state roots whose interrupted goes were looked for.
static SCANNED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);
/// Each project's go in progress, by main checkout.
static GOES: LazyLock<Mutex<HashMap<PathBuf, Go>>> = LazyLock::new(Mutex::default);
/// The runs, as (state root, run id), a go holds: waiting for it or in it, until it recorded them.
static IN_FLIGHT: LazyLock<Mutex<HashSet<(PathBuf, String)>>> = LazyLock::new(Mutex::default);

#[derive(Default)]
struct Go {
    running: bool,
    pending: Vec<Job>,
    /// The merges whose release has not landed or been refused yet.
    releasing: usize,
}

/// One merge waiting for its release and its commands.
struct Job {
    state: PathBuf,
    run: String,
    project: String,
    feature: String,
    branch: String,
    base: String,
    merged: String,
    /// Empty when the project declares none, or this merge already had its go.
    commands: Vec<Vec<String>>,
    /// How many seconds each of `commands` may run.
    timeout_secs: u64,
    release: Option<(ReleaseSettings, Env)>,
}

/// The release of a project at `root` is not done: the queue starts nothing until it is.
pub(super) fn release_pending(root: &Path) -> bool {
    locked(&GOES).get(root).is_some_and(|go| go.releasing > 0)
}

/// The `[release]` of the project at `root`: `None` when its `.orq/run.toml` has none.
fn declared_release(root: &Path) -> Option<Result<ReleaseSettings, String>> {
    let text = std::fs::read_to_string(root.join(".orq/run.toml")).ok()?;
    match ReleaseSettings::parse(&text) {
        Ok(settings) => settings.map(Ok),
        Err(why) => Some(Err(why)),
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The `[after_merge]` of the project at `root`: `None` when its `.orq/run.toml` has none.
fn declared(root: &Path) -> Option<Result<AfterMergeCommands, String>> {
    let text = std::fs::read_to_string(root.join(".orq/run.toml")).ok()?;
    match AfterMergeCommands::parse(&text) {
        Ok(commands) => commands.map(Ok),
        Err(why) => Some(Err(why)),
    }
}

/// A round saw `run` going in the project at `root`: if the project declares `[after_merge]`, its merge
/// may get a go.
pub(super) fn watch(state: &Path, root: &Path, run: &str) {
    let key = (state.to_path_buf(), run.to_string());
    if locked(&SEEN).contains(&key)
        || (declared(root).is_none() && declared_release(root).is_none())
    {
        return;
    }
    locked(&SEEN).insert(key);
}

/// A round settled `run` in the project at `root`: when its merge landed after it was watched, start its go.
///
/// `env` is called only when the project releases on merge.
pub(super) fn settled(
    state: &Path,
    runs: &RunStore,
    root: &Path,
    run: &str,
    env: &dyn Fn() -> Env,
) {
    if !locked(&SEEN).remove(&(state.to_path_buf(), run.to_string())) {
        return;
    }
    if let Some(job) = job_for(state, runs, root, run, true, env) {
        enqueue(root, vec![job]);
    }
}

/// The go `run`'s merge gets in the project at `root`, recording what is wrong or already done on the run;
/// `None` when it needs none. Its release is made only `with_release`.
fn job_for(
    state: &Path,
    runs: &RunStore,
    root: &Path,
    run: &str,
    with_release: bool,
    env: &dyn Fn() -> Env,
) -> Option<Job> {
    let (Ok(record), Ok(events)) = (runs.load(run), runs.events(run)) else {
        return None;
    };
    if record.delivery != Delivery::MergeLocal {
        return None;
    }
    let had = |kinds: &[&str]| {
        events
            .iter()
            .any(|event| kinds.contains(&event.kind.as_str()))
    };
    let merged = events
        .iter()
        .rev()
        .filter(|event| event.kind == "merge.completed")
        .find_map(|event| event.payload["head_sha"].as_str().map(str::to_string))?;
    let release = if !with_release || had(&[RELEASE_CREATED, RELEASE_REFUSED, RELEASE_SKIPPED]) {
        None
    } else {
        match declared_release(root) {
            Some(Ok(settings)) if settings.release_on_merge == ReleaseOnMerge::Auto => {
                Some((settings, env()))
            }
            Some(Err(why)) => {
                let why = format!("the [release] settings are wrong: {}", redact(&why));
                refused(runs, &record.project_id, run, &merged, &why, &env().roots);
                None
            }
            _ => None,
        }
    };
    let (commands, timeout_secs) = if had(&[STARTED, COMMANDS]) {
        (Vec::new(), AFTER_MERGE_TIMEOUT_SECS)
    } else {
        match declared(root) {
            None => (Vec::new(), AFTER_MERGE_TIMEOUT_SECS),
            Some(Err(why)) => {
                let payload = json!({"ran": false, "ok": false, "merged": merged, "error": redact(&why), "commands": []});
                append(runs, run, COMMANDS, payload);
                (Vec::new(), AFTER_MERGE_TIMEOUT_SECS)
            }
            Some(Ok(declared)) => (declared.commands, declared.timeout_secs),
        }
    };
    if commands.is_empty() && release.is_none() {
        return None;
    }
    // Held from before the run shows its go started until the go recorded it, so a restart never sees
    // the merge neither unsettled nor held.
    locked(&IN_FLIGHT).insert((state.to_path_buf(), run.to_string()));
    if !commands.is_empty() {
        append(
            runs,
            run,
            STARTED,
            json!({"merged": merged, "commands": commands.len()}),
        );
    }
    Some(Job {
        state: state.to_path_buf(),
        run: run.to_string(),
        project: record.project_id.clone(),
        feature: record.feature_id.clone(),
        branch: record.target_branch.clone(),
        base: record.base_sha.clone(),
        merged,
        commands,
        timeout_secs,
        release,
    })
}

/// Puts `jobs` in the project at `root`'s next go together, starting the project's goes if none runs.
fn enqueue(root: &Path, jobs: Vec<Job>) {
    if jobs.is_empty() {
        return;
    }
    let mut goes = locked(&GOES);
    let go = goes.entry(root.to_path_buf()).or_default();
    for job in jobs {
        go.releasing += usize::from(job.release.is_some());
        go.pending.push(job);
    }
    if !go.running {
        go.running = true;
        let root = root.to_path_buf();
        std::thread::spawn(move || drain(&root));
    }
}

/// A merge-local run that ended merged and whose merge's commands or release no go has settled yet.
#[derive(Clone)]
struct Unsettled {
    run: String,
    project: String,
    branch: String,
    merged: String,
    /// When its merge landed, to put several in the order they landed.
    at: String,
    /// A go started its commands, or recorded why it ran none.
    commands_done: bool,
    /// Its release was made, refused or skipped, or a go ended normally without one (the project made
    /// none then). A go closed as interrupted, or a wrong `[after_merge]` recorded, leaves it owed.
    release_done: bool,
}

impl Unsettled {
    /// Whether the merge still owes what the project gives a merge.
    fn owes(&self, wants: &Wants) -> bool {
        (wants.commands && !self.commands_done) || (wants.release && !self.release_done)
    }
}

/// An event log's size and last change: a log only ever grows, so one with the same stamp says what it
/// said before.
type Stamp = (u64, std::time::SystemTime);

/// What each run's log was last found to say, by (state root, run id), so a check reads again only the
/// logs that grew since.
static KNOWN: LazyLock<Mutex<HashMap<(PathBuf, String), Known>>> = LazyLock::new(Mutex::default);

#[cfg(test)]
thread_local! {
    /// How many run histories this thread read in full.
    static HISTORIES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times this thread looked for the projects under the scan root.
    static DISCOVERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times this thread looked at a run's event log to stamp it.
    static LOGS_LOOKED_AT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone)]
enum Known {
    /// Never unsettled again: it is not merge-local, or both its commands and its release are settled,
    /// which no later event undoes.
    Settled,
    /// What the log said when it had the stamp `log`: the unsettled merge, if the run is one.
    At {
        log: Stamp,
        merge: Option<Unsettled>,
        /// The project's main checkout and the stamp its `.orq/run.toml` had (`None`: it had none) when
        /// the merge was found to owe nothing there; while both hold, it still owes nothing.
        owes_nothing: Option<(PathBuf, Option<Stamp>)>,
    },
}

/// The stamp of the file at `path`: `Some(None)` when there is none, `None` when it cannot be told.
fn file_stamp(path: &Path) -> Option<Option<Stamp>> {
    match std::fs::metadata(path) {
        Ok(meta) => Some(Some((meta.len(), meta.modified().ok()?))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(None),
        Err(_) => None,
    }
}

/// The stamp of `run`'s event log under `state`; `None` when it has none or it cannot be read.
fn log_stamp(state: &Path, run: &str) -> Option<Stamp> {
    #[cfg(test)]
    LOGS_LOOKED_AT.with(|looked| looked.set(looked.get() + 1));
    file_stamp(&state.join("runs").join(run).join("events.jsonl")).flatten()
}

/// The stamp of the `.orq/run.toml` of the project at `root`, as [`file_stamp`] tells it.
fn settings_stamp(root: &Path) -> Option<Option<Stamp>> {
    file_stamp(&root.join(".orq/run.toml"))
}

/// Remembers that `run`'s merge owes nothing in the project at `root` while its `.orq/run.toml` has
/// `settings`, unless its log changed since it was read.
fn owes_nothing(state: &Path, run: &str, root: &Path, settings: Option<Stamp>) {
    if let Some(Known::At { owes_nothing, .. }) =
        locked(&KNOWN).get_mut(&(state.to_path_buf(), run.to_string()))
    {
        *owes_nothing = Some((root.to_path_buf(), settings));
    }
}

/// What a run's record and log say.
enum Read {
    /// Never unsettled again.
    Settled,
    /// Not settled for good: the unsettled merge, if the run ended merged.
    Open(Option<Unsettled>),
}

/// What `run`'s record and log say; `None` when either cannot be read.
fn read_run(runs: &RunStore, run: &str) -> Option<Read> {
    #[cfg(test)]
    HISTORIES_READ.with(|read| read.set(read.get() + 1));
    let (Ok(record), Ok(events)) = (runs.load(run), runs.events(run)) else {
        return None;
    };
    if record.delivery != Delivery::MergeLocal {
        return Some(Read::Settled);
    }
    let had = |kinds: &[&str]| {
        events
            .iter()
            .any(|event| kinds.contains(&event.kind.as_str()))
    };
    let commands_done = had(&[STARTED, COMMANDS]);
    // A go that ended normally ran its release first. A wrong [after_merge] is recorded before the
    // release runs, and an interrupted go stopped before it may have, so neither settles it.
    let ended_normally = events.iter().any(|event| {
        event.kind == COMMANDS
            && event.payload["interrupted"] != true
            && event.payload.get("error").is_none()
    });
    let release_done = had(&[RELEASE_CREATED, RELEASE_REFUSED, RELEASE_SKIPPED]) || ended_normally;
    if commands_done && release_done {
        return Some(Read::Settled);
    }
    let ended_merged = events
        .iter()
        .rev()
        .find(|event| event.kind == "run.completed")
        .is_some_and(|event| event.payload["ending"] == "merged");
    if !ended_merged {
        return Some(Read::Open(None));
    }
    let merge = events
        .iter()
        .rev()
        .filter(|event| event.kind == "merge.completed")
        .find_map(|event| {
            Some((
                event.payload["head_sha"].as_str()?.to_string(),
                event.occurred_at.clone(),
            ))
        })
        .map(|(merged, at)| Unsettled {
            run: run.to_string(),
            project: record.project_id,
            branch: record.target_branch,
            merged,
            at,
            commands_done,
            release_done,
        });
    Some(Read::Open(merge))
}

/// The merges under `state` that ended merged with their commands or their release not settled and that
/// no go holds now, by project id. A run's log is read again only when it grew since the last check.
fn unsettled_runs(state: &Path) -> HashMap<String, Vec<Unsettled>> {
    let runs = RunStore::new(state);
    let mut found: HashMap<String, Vec<Unsettled>> = HashMap::new();
    let Ok(ids) = runs.run_ids() else {
        return found;
    };
    for run in &ids {
        let key = (state.to_path_buf(), run.clone());
        if locked(&IN_FLIGHT).contains(&key) {
            continue;
        }
        let cached = locked(&KNOWN).get(&key).cloned();
        if matches!(cached, Some(Known::Settled)) {
            continue;
        }
        // Stamped before the log is read: a log that grows meanwhile is read again next time.
        let stamp = log_stamp(state, run);
        let merge = match (cached, stamp) {
            (
                Some(Known::At {
                    log,
                    merge,
                    owes_nothing,
                }),
                Some(now),
            ) if log == now => match owes_nothing {
                Some((root, settings)) if settings_stamp(&root) == Some(settings) => continue,
                _ => merge,
            },
            _ => match (read_run(&runs, run), stamp) {
                (None, _) => {
                    locked(&KNOWN).remove(&key);
                    continue;
                }
                (Some(Read::Settled), _) => {
                    locked(&KNOWN).insert(key, Known::Settled);
                    continue;
                }
                (Some(Read::Open(merge)), Some(log)) => {
                    let known = Known::At {
                        log,
                        merge: merge.clone(),
                        owes_nothing: None,
                    };
                    locked(&KNOWN).insert(key, known);
                    merge
                }
                (Some(Read::Open(merge)), None) => {
                    locked(&KNOWN).remove(&key);
                    merge
                }
            },
        };
        if let Some(merge) = merge {
            found.entry(merge.project.clone()).or_default().push(merge);
        }
    }
    locked(&KNOWN).retain(|(root, run), _| root != state || ids.binary_search(run).is_ok());
    found
}

/// What a go gives a merge in a project.
struct Wants {
    /// It declares `[after_merge]` commands (or a wrong `[after_merge]`, which the go reports). One with no
    /// commands needs none.
    commands: bool,
    /// It releases on merge (or its `[release]` is wrong, which the go reports).
    release: bool,
}

/// What a go gives a merge in the project at `root`, read from its `.orq/run.toml` at once, and whether
/// that file was read or found missing. One that could not be read gives nothing this time.
fn wants(root: &Path) -> (Wants, bool) {
    let text = match std::fs::read_to_string(root.join(".orq/run.toml")) {
        Ok(text) => text,
        Err(error) => {
            let none = Wants {
                commands: false,
                release: false,
            };
            return (none, error.kind() == std::io::ErrorKind::NotFound);
        }
    };
    let commands = match AfterMergeCommands::parse(&text) {
        Ok(Some(declared)) => !declared.commands.is_empty(),
        Err(_) => true,
        Ok(None) => false,
    };
    let release = match ReleaseSettings::parse(&text) {
        Ok(Some(settings)) => settings.release_on_merge == ReleaseOnMerge::Auto,
        Err(_) => true,
        Ok(None) => false,
    };
    (Wants { commands, release }, true)
}

/// The main checkout of each project under the server's scan root, by project id.
fn project_roots(projects: &super::super::StoreProjects) -> HashMap<String, PathBuf> {
    #[cfg(test)]
    DISCOVERIES.with(|discoveries| discoveries.set(discoveries.get() + 1));
    let mut roots = HashMap::new();
    for project in super::super::discover(&projects.scan_root) {
        let Ok(git) = orq_git::resolve_project(&project.path) else {
            continue;
        };
        let root = orq_git::main_checkout_root(&git).unwrap_or_else(|| git.root.clone());
        roots.insert(orq_git::project_id(&git), root);
    }
    roots
}

/// The version of the first `chore(release)` commit after `merged` on `branch` in `root`, if there is one.
fn released_by(root: &Path, branch: &str, merged: &str) -> Option<String> {
    let range = format!("{merged}..refs/heads/{branch}");
    let subjects = git(root, &["log", "--reverse", "--format=%s", &range])?;
    let subject = subjects
        .lines()
        .find(|subject| subject.starts_with("chore(release)"))?;
    subject.split_whitespace().last().map(str::to_string)
}

impl super::super::StoreProjects {
    /// The unsettled merges that still owe what their project gives a merge, with the project's main
    /// checkout. One found to owe nothing is not looked at again until its log or its project's
    /// `.orq/run.toml` changes.
    fn owing(&self) -> Vec<(PathBuf, Vec<Unsettled>)> {
        let state = &self.roots.state;
        let unsettled = unsettled_runs(state);
        if unsettled.is_empty() {
            return Vec::new();
        }
        let roots = project_roots(self);
        let mut owing = Vec::new();
        for (project, merges) in unsettled {
            let Some(root) = roots.get(&project) else {
                continue;
            };
            // Stamped before the settings are read: settings that change meanwhile are read again.
            let settings = settings_stamp(root);
            let (wants, read) = wants(root);
            let (owe, none): (Vec<_>, Vec<_>) =
                merges.into_iter().partition(|merge| merge.owes(&wants));
            // Settings that could not be read are read again next time, whatever their stamp.
            if let Some(settings) = settings.filter(|_| read) {
                for merge in &none {
                    owes_nothing(state, &merge.run, root, settings);
                }
            }
            if !owe.is_empty() {
                owing.push((root.clone(), owe));
            }
        }
        owing
    }

    /// How many merges an idle restart still waits for: the ones a go holds, and the ones that ended merged
    /// in a project that gives a merge a go and that no go has looked at yet.
    pub fn merges_unsettled(&self) -> usize {
        let state = &self.roots.state;
        // The runs first, then what is held: a go is held before its run shows it started and let go of
        // only after it recorded the run, so a merge that moves on in between is counted once or twice,
        // never missed.
        let waiting: usize = self.owing().iter().map(|(_, merges)| merges.len()).sum();
        let held = locked(&IN_FLIGHT)
            .iter()
            .filter(|(root, _)| root == state)
            .count();
        held + waiting
    }

    /// Gives each merge no round settled (the server restarted as its run ended, or in the middle of its
    /// go) what it missed: one go per project, the newest merge's release with it; a merge no longer on its
    /// target, or a release commit already follows, is recorded as not ran (or its release as skipped,
    /// when its commands had their go) with the reason.
    pub(super) fn settle_unsettled(&self) {
        let state = &self.roots.state;
        let runs = RunStore::new(state);
        for (root, mut merges) in self.owing() {
            let root = &root;
            merges.sort_by(|a, b| a.at.cmp(&b.at));
            let mut kept = Vec::new();
            for merge in merges {
                // A merge this server watched land gets its go as the round would have given it.
                if locked(&SEEN).remove(&(state.clone(), merge.run.clone())) {
                    kept.push(merge.run);
                    continue;
                }
                let on_target = git(
                    root,
                    &[
                        "merge-base",
                        "--is-ancestor",
                        &merge.merged,
                        &format!("refs/heads/{}", merge.branch),
                    ],
                )
                .is_some();
                let reason = if !on_target {
                    Some(format!("not on {}", merge.branch))
                } else {
                    released_by(root, &merge.branch, &merge.merged)
                        .map(|version| format!("released by {version}"))
                };
                match reason {
                    Some(reason) if merge.commands_done => append(
                        &runs,
                        &merge.run,
                        RELEASE_SKIPPED,
                        json!({"merged": merge.merged, "reason": redact(&reason)}),
                    ),
                    Some(reason) => append(
                        &runs,
                        &merge.run,
                        COMMANDS,
                        json!({"ran": false, "ok": false, "merged": merge.merged, "reason": redact(&reason), "commands": []}),
                    ),
                    None => kept.push(merge.run),
                }
            }
            let settings = match orq_git::resolve_project(root) {
                Ok(git) => self.settings_of_git(&git).unwrap_or_default(),
                Err(_) => Default::default(),
            };
            let env = || self.release_env(root, &settings);
            let newest = kept.len().saturating_sub(1);
            let jobs = kept
                .iter()
                .enumerate()
                .filter_map(|(at, run)| job_for(state, &runs, root, run, at == newest, &env))
                .collect();
            enqueue(root, jobs);
        }
    }
}

/// Once per state root, closes each go the server stopped in the middle of as interrupted, without
/// running it again.
pub(super) fn close_interrupted(runs: &RunStore, state: &Path) {
    if !locked(&SCANNED).insert(state.to_path_buf()) {
        return;
    }
    let Ok(ids) = runs.run_ids() else { return };
    for run in ids {
        let Ok(events) = runs.events(&run) else {
            continue;
        };
        let Some(started) = events.iter().find(|event| event.kind == STARTED) else {
            continue;
        };
        if events.iter().any(|event| event.kind == COMMANDS) {
            continue;
        }
        let payload = json!({"ran": false, "ok": false, "interrupted": true, "merged": started.payload["merged"], "reason": "interrupted: the server stopped before the commands finished", "commands": []});
        append(runs, &run, COMMANDS, payload);
    }
}

/// Runs the project's waiting merges as one go at a time, until none waits.
fn drain(root: &Path) {
    loop {
        let batch = {
            let mut goes = locked(&GOES);
            let Some(go) = goes.get_mut(root) else { return };
            if go.pending.is_empty() {
                go.running = false;
                return;
            }
            std::mem::take(&mut go.pending)
        };
        go_once(root, &batch);
        let mut in_flight = locked(&IN_FLIGHT);
        for job in &batch {
            in_flight.remove(&(job.state.clone(), job.run.clone()));
        }
    }
}

/// One go for `batch`, the merges that landed meanwhile: the checkout is checked against the newest, and
/// each run records the outcome.
fn go_once(root: &Path, batch: &[Job]) {
    for job in batch {
        if let Some((settings, env)) = &job.release {
            let runs = RunStore::new(&job.state);
            let merge = release::Merge {
                root,
                branch: &job.branch,
                base: &job.base,
                merged: &job.merged,
                feature: &job.feature,
                run: &job.run,
            };
            match release::release(env, settings, &merge) {
                Ok(made) => created(&runs, job, &made, &env.roots),
                Err(why) => refused(
                    &runs,
                    &job.project,
                    &job.run,
                    &job.merged,
                    &redact(&why),
                    &env.roots,
                ),
            }
            if let Some(go) = locked(&GOES).get_mut(root) {
                go.releasing = go.releasing.saturating_sub(1);
            }
        }
    }
    let with_commands: Vec<&Job> = batch
        .iter()
        .filter(|job| !job.commands.is_empty())
        .collect();
    let Some(newest) = with_commands.last().copied() else {
        return;
    };
    let skipped = checkout_problem(root, &newest.branch, &newest.merged);
    let (results, ok, section) = match &skipped {
        Some(_) => (
            newest
                .commands
                .iter()
                .map(|argv| json!({"argv": shown(argv), "skipped": true}))
                .collect(),
            false,
            Vec::new(),
        ),
        None => {
            let limit = std::time::Duration::from_secs(newest.timeout_secs);
            run_limited(root, &newest.commands, limit)
        }
    };
    for job in &with_commands {
        let mut payload =
            json!({"ran": skipped.is_none(), "ok": ok, "merged": job.merged, "commands": results});
        if skipped.is_none() {
            let path = log_file(&job.state, &job.run);
            match append_log(&path, &section) {
                Ok(()) => payload["log"] = json!(path.display().to_string()),
                Err(error) => eprintln!("orq: cannot write {}: {error}", path.display()),
            }
        }
        if let Some(why) = &skipped {
            payload["skipped_reason"] = json!(redact(why));
        }
        if with_commands.len() > 1 {
            payload["folded"] = json!(with_commands.len());
        }
        append(&RunStore::new(&job.state), &job.run, COMMANDS, payload);
    }
}

/// Records that `job`'s release was made, on the run and in the audit log.
fn created(
    runs: &RunStore,
    job: &Job,
    made: &release::Created,
    roots: &orq_core::storage::StorageRoots,
) {
    let payload = json!({
        "version": made.version, "from": made.from, "level": made.level, "proposed": made.proposed,
        "reason": made.reason, "decided_by": made.decided_by, "merged": job.merged, "commit": made.commit,
    });
    append(runs, &job.run, RELEASE_CREATED, payload);
    audit(
        roots,
        &job.project,
        &job.run,
        orq_core::remote_audit::Outcome::Allowed,
        &format!("released {}", made.version),
    );
}

/// Records that the release of `run`'s merge was refused for `why` (already redacted).
fn refused(
    runs: &RunStore,
    project: &str,
    run: &str,
    merged: &str,
    why: &str,
    roots: &orq_core::storage::StorageRoots,
) {
    append(
        runs,
        run,
        RELEASE_REFUSED,
        json!({"why": why, "merged": merged}),
    );
    audit(
        roots,
        project,
        run,
        orq_core::remote_audit::Outcome::Refused,
        why,
    );
}

fn audit(
    roots: &orq_core::storage::StorageRoots,
    project: &str,
    run: &str,
    outcome: orq_core::remote_audit::Outcome,
    reason: &str,
) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let attempt = orq_core::remote_audit::Attempt {
        identity: "orq serve",
        action: "project.release",
        project,
        run: Some(run),
        outcome,
        reason: Some(reason),
    };
    if let Err(error) = orq_core::remote_audit::record(roots, &attempt, now) {
        eprintln!("orq: cannot audit the release of {run}: {error}");
    }
}

/// Why the checkout at `root` is not where the commands belong: on another branch than `branch`, or at
/// neither the merged commit nor one after it.
fn checkout_problem(root: &Path, branch: &str, merged: &str) -> Option<String> {
    match git(root, &["symbolic-ref", "--short", "-q", "HEAD"]) {
        Some(on) if on == branch => {}
        Some(on) => return Some(format!("checkout on {on}")),
        None => return Some("checkout on a detached HEAD".to_string()),
    }
    let Some(head) = git(root, &["rev-parse", "HEAD"]) else {
        return Some("HEAD cannot be read".to_string());
    };
    if head == merged || git(root, &["merge-base", "--is-ancestor", merged, "HEAD"]).is_some() {
        return None;
    }
    Some(format!("HEAD is {head}, not {merged}"))
}

/// What `git args` printed in `root`, trimmed; `None` when it failed.
fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Whether `word` is a flag (`--name`, not `--name=value`) that names a credential, so the word after it is one.
fn credential_flag(word: &str) -> bool {
    let name = word.to_ascii_lowercase();
    name.starts_with('-')
        && !name.contains('=')
        && [
            "password",
            "passwd",
            "token",
            "secret",
            "api-key",
            "api_key",
            "apikey",
            "credential",
            "auth",
            "private-key",
            "private_key",
            "privatekey",
        ]
        .iter()
        .any(|part| name.contains(part))
}

/// `argv` as an event may hold it: the value after a credential flag is replaced whatever it looks like,
/// and every other word is redacted on its own.
fn shown(argv: &[String]) -> Vec<String> {
    let mut previous_names_credential = false;
    argv.iter()
        .map(|word| {
            let masked = previous_names_credential;
            previous_names_credential = credential_flag(word);
            if masked {
                "[redacted]".to_string()
            } else {
                redact(word)
            }
        })
        .collect()
}

/// Runs each argv in `root` in order, stopping at the first that fails or cannot start; what each did
/// and whether all succeeded.
pub(super) fn run_commands(root: &Path, commands: &[Vec<String>]) -> (Vec<Value>, bool) {
    let mut results = Vec::new();
    let mut failed = false;
    for argv in commands {
        if failed {
            results.push(json!({"argv": shown(argv), "skipped": true}));
            continue;
        }
        let status = Command::new(&argv[0])
            .args(&argv[1..])
            .current_dir(root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        match status {
            Ok(status) => {
                failed = !status.success();
                results.push(json!({"argv": shown(argv), "exit_code": status.code()}));
            }
            Err(error) => {
                failed = true;
                results.push(json!({"argv": shown(argv), "error": redact(&error.to_string())}));
            }
        }
    }
    (results, !failed)
}

/// The file, in a run's log directory, that holds what its after-merge commands printed.
const LOG_FILE: &str = "after-merge.log";
/// How much of that file is kept: its last bytes.
const LOG_LIMIT: u64 = 2 * 1024 * 1024;

/// Where `run`'s after-merge log is, under the state root `state`.
fn log_file(state: &Path, run: &str) -> PathBuf {
    orq_core::storage::run_log_dir(state, run).join(LOG_FILE)
}

/// The last `LOG_LIMIT` bytes of the file at `path`.
fn tail(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(LOG_LIMIT)))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Adds `section` to the log at `path`, keeping its last `LOG_LIMIT` bytes.
fn append_log(path: &Path, section: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let size = std::fs::metadata(path).map_or(0, |meta| meta.len());
    if size + section.len() as u64 <= LOG_LIMIT {
        return std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?
            .write_all(section);
    }
    let mut all = tail(path).unwrap_or_default();
    all.extend_from_slice(section);
    let keep = all.len().saturating_sub(LOG_LIMIT as usize);
    std::fs::write(path, &all[keep..])
}

/// What a command printed, drained from its pipe as it runs and held in memory, only its last
/// `LOG_LIMIT` bytes.
struct Capture {
    printed: std::sync::Arc<Mutex<Printed>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    reader: std::thread::JoinHandle<()>,
}

/// What a command printed so far, only its last `LOG_LIMIT` bytes.
#[derive(Default)]
struct Printed {
    bytes: std::collections::VecDeque<u8>,
    /// The start of the output was dropped.
    cut: bool,
    /// The output so far ends inside a private key block (a BEGIN line seen, no END line after it).
    open: bool,
    /// What the line being printed holds of the markers of a private key block, wherever in the line.
    seen: [bool; 3],
    /// The last bytes of that line, in case a marker spans two reads.
    edge: Vec<u8>,
}

impl Printed {
    const MARKERS: [&'static [u8]; 3] = [b"-----BEGIN ", b"PRIVATE KEY-----", b"-----END "];

    /// Notes whether the line being printed opens or closes a private key block.
    fn note(&mut self) {
        let [begin, private, end] = self.seen;
        if begin && private {
            self.open = true;
        } else if end {
            self.open = false;
        }
        self.seen = [false; 3];
        self.edge.clear();
    }

    fn push(&mut self, chunk: &[u8]) {
        for line in chunk.split_inclusive(|&byte| byte == b'\n') {
            let mut joined = std::mem::take(&mut self.edge);
            joined.extend_from_slice(line);
            for (seen, marker) in self.seen.iter_mut().zip(Self::MARKERS) {
                *seen |= joined.windows(marker.len()).any(|window| window == marker);
            }
            joined.drain(..joined.len().saturating_sub(15));
            self.edge = joined;
            if line.ends_with(b"\n") {
                self.note();
            }
        }
        self.bytes.extend(chunk);
        let over = self.bytes.len().saturating_sub(LOG_LIMIT as usize);
        self.bytes.drain(..over);
        self.cut |= over > 0;
    }
}

/// `printed`, a command's last bytes (`cut`: its start was dropped; `open`: it ends inside a private key
/// block), without what redaction could not recognise for want of the start: a partial first line, the
/// rest of a PEM block whose BEGIN line was dropped, or all of it when it is only such a block's body.
fn whole_blocks(mut printed: &[u8], cut: bool, open: bool) -> &[u8] {
    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }
    fn after_line(bytes: &[u8], from: usize) -> &[u8] {
        let end = bytes[from..]
            .iter()
            .position(|&byte| byte == b'\n')
            .map_or(bytes.len(), |at| from + at + 1);
        &bytes[end..]
    }
    if !cut {
        return printed;
    }
    printed = after_line(printed, 0);
    if open && find(printed, b"-----BEGIN ").is_none() {
        return &[];
    }
    if let Some(end) = find(printed, b"-----END ") {
        if find(printed, b"-----BEGIN ").is_none_or(|begin| begin > end) {
            printed = after_line(printed, end);
        }
    }
    printed
}

impl Capture {
    fn start(mut pipe: std::io::PipeReader) -> Capture {
        use std::io::Read;
        use std::os::fd::AsRawFd;
        use std::sync::atomic::Ordering;
        let printed = std::sync::Arc::new(Mutex::new(Printed::default()));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (held, stopped) = (printed.clone(), stop.clone());
        let reader = std::thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            while !stopped.load(Ordering::Relaxed) {
                // Waits for output, but at most 50 ms, so a stop is noticed though a process the
                // command left running still holds the pipe open; a read then never blocks.
                let mut wait = libc::pollfd {
                    fd: pipe.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: polls one valid descriptor this thread owns.
                let ready = unsafe { libc::poll(&mut wait, 1, 50) };
                if ready < 0 {
                    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
                if ready == 0 {
                    continue;
                }
                match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => locked(&held).push(&chunk[..n]),
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        });
        Capture {
            printed,
            stop,
            reader,
        }
    }

    /// What was printed, once the command ended: waits briefly for the pipe to close, which a process
    /// the command left running may hold open, then stops reading.
    fn finish(self) -> (Vec<u8>, bool, bool) {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while !self.reader.is_finished() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = self.reader.join();
        let mut printed = locked(&self.printed);
        printed.note();
        let bytes = printed.bytes.iter().copied().collect();
        (bytes, printed.cut, printed.open)
    }
}

/// Runs each argv in `root` in order like [`run_commands`], but each for at most `limit`: one still going
/// then is killed with its process group and counts as failed. Also gives what the go printed, stdout and
/// stderr together, redacted, with each command line before its output.
fn run_limited(
    root: &Path,
    commands: &[Vec<String>],
    limit: std::time::Duration,
) -> (Vec<Value>, bool, Vec<u8>) {
    use std::os::unix::process::CommandExt;
    let mut results = Vec::new();
    let mut section = Vec::new();
    let mut failed = false;
    for argv in commands {
        if failed {
            results.push(json!({"argv": shown(argv), "skipped": true}));
            continue;
        }
        section.extend_from_slice(format!("$ {}\n", shown(argv).join(" ")).as_bytes());
        let pipe =
            std::io::pipe().and_then(|(reader, writer)| Ok((reader, writer.try_clone()?, writer)));
        let (capture, out, err) = match pipe {
            Ok((reader, out, err)) => (
                Some(Capture::start(reader)),
                Stdio::from(out),
                Stdio::from(err),
            ),
            Err(_) => (None, Stdio::null(), Stdio::null()),
        };
        let started = Command::new(&argv[0])
            .args(&argv[1..])
            .current_dir(root)
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .process_group(0)
            .spawn();
        let mut child = match started {
            Ok(child) => child,
            Err(error) => {
                failed = true;
                let error = redact(&error.to_string());
                section.extend_from_slice(format!("{error}\n").as_bytes());
                results.push(json!({"argv": shown(argv), "error": error}));
                continue;
            }
        };
        // A limit too long to be a time on the clock is a limit of a year.
        let deadline = std::time::Instant::now()
            .checked_add(limit)
            .unwrap_or_else(|| {
                std::time::Instant::now() + std::time::Duration::from_secs(365 * 24 * 3600)
            });
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(Some(status)),
                Ok(None) if std::time::Instant::now() >= deadline => {
                    // SAFETY: signals the process group `process_group(0)` made for the child.
                    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
                    let _ = child.kill();
                    let _ = child.wait();
                    break Ok(None);
                }
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
                Err(error) => break Err(error),
            }
        };
        if let Some(capture) = capture {
            let (printed, cut, open) = capture.finish();
            let printed = whole_blocks(&printed, cut, open);
            section.extend_from_slice(&orq_core::redact::redact_bytes(printed));
            if !printed.ends_with(b"\n") && !printed.is_empty() {
                section.push(b'\n');
            }
        }
        failed = true;
        match status {
            Ok(Some(status)) => {
                failed = !status.success();
                results.push(json!({"argv": shown(argv), "exit_code": status.code()}));
            }
            Ok(None) => {
                let error = format!("timed out after {} s", limit.as_secs());
                section.extend_from_slice(format!("{error}\n").as_bytes());
                results.push(json!({"argv": shown(argv), "error": error}));
            }
            Err(error) => {
                results.push(json!({"argv": shown(argv), "error": redact(&error.to_string())}));
            }
        }
    }
    (results, !failed, section)
}

/// Records `kind` on `run`; a run that cannot be written to is logged and goes on.
fn append(runs: &RunStore, run: &str, kind: &str, payload: Value) {
    let Ok(record) = runs.load(run) else { return };
    let event = Event {
        schema_version: 1,
        event_id: format!("{run}-{}", kind.replace('.', "-")),
        run_id: run.to_string(),
        project_id: record.project_id,
        feature_id: record.feature_id,
        kind: kind.to_string(),
        stage: None,
        attempt: 1,
        occurred_at: super::utc_now(),
        payload,
    };
    if let Err(error) = runs.append_event(&event) {
        eprintln!("orq: cannot record {kind} on {run}: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orq_orchestrator::RunRecord;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn event(runs: &RunStore, run: &str, kind: &str, payload: Value) {
        let record = runs.load(run).unwrap();
        let n = runs.events(run).unwrap().len();
        let event = Event {
            schema_version: 1,
            event_id: format!("{run}-{n}"),
            run_id: run.into(),
            project_id: record.project_id,
            feature_id: record.feature_id,
            kind: kind.into(),
            stage: None,
            attempt: 1,
            occurred_at: format!("2026-11-25T15:42:0{n}Z"),
            payload,
        };
        runs.append_event(&event).unwrap();
    }

    /// A server over project `alpha` with one `[after_merge]` command, and its run `run-1` merged at HEAD.
    fn merged_project(tag: &str) -> (super::super::super::StoreProjects, PathBuf, PathBuf) {
        let base = orq_test_support::process_temp_dir()
            .join(format!("orq-after-merge-unit-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let roots = orq_core::storage::StorageRoots {
            data: base.join("data"),
            config: base.join("config"),
            state: base.join("state"),
            cache: base.join("cache"),
        };
        roots.create_all().unwrap();
        let scan = base.join("code");
        std::fs::create_dir_all(scan.join("alpha")).unwrap();
        let repo = std::fs::canonicalize(scan.join("alpha")).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join(".gitignore"), ".orq/\n").unwrap();
        git(&repo, &["add", ".gitignore"]);
        git(&repo, &["commit", "-q", "-m", "start"]);
        std::fs::create_dir_all(repo.join(".orq")).unwrap();
        std::fs::write(
            repo.join(".orq/run.toml"),
            "[after_merge]\ncommands = [[\"true\"]]\n",
        )
        .unwrap();
        let runs = RunStore::new(&roots.state);
        let head = git(&repo, &["rev-parse", "HEAD"]);
        let record = RunRecord {
            delivery: Delivery::MergeLocal,
            run_id: "run-1".into(),
            project_id: orq_git::project_id(&orq_git::resolve_project(&repo).unwrap()),
            feature_id: "F-1".into(),
            remote: "origin".into(),
            provider: "github".into(),
            target_branch: "main".into(),
            base_sha: head.clone(),
            branch: "orq/run-1".into(),
            worktree: repo.join(".claude/worktrees/run-1"),
            repository: String::new(),
            profiles: Default::default(),
        };
        runs.create(&record).unwrap();
        event(
            &runs,
            "run-1",
            "merge.completed",
            json!({"head_sha": head, "target_branch": "main"}),
        );
        event(&runs, "run-1", "run.completed", json!({"ending": "merged"}));
        let state = roots.state.clone();
        (
            super::super::super::StoreProjects::new(roots, scan),
            state,
            repo,
        )
    }

    #[test]
    fn a_merge_whose_go_is_made_but_not_yet_queued_still_counts_as_unsettled() {
        let (projects, state, repo) = merged_project("made");
        assert_eq!(projects.merges_unsettled(), 1);
        let job = job_for(
            &state,
            &RunStore::new(&state),
            &repo,
            "run-1",
            false,
            &|| unreachable!("no release"),
        );
        assert!(job.is_some());
        assert!(RunStore::new(&state)
            .events("run-1")
            .unwrap()
            .iter()
            .any(|event| event.kind == STARTED));
        assert_eq!(
            projects.merges_unsettled(),
            1,
            "the go is made and the merge started, but nothing holds it yet"
        );
    }

    #[test]
    fn a_settled_merge_is_not_read_again_until_its_log_grows() {
        let (projects, state, _repo) = merged_project("settled-cached");
        let runs = RunStore::new(&state);
        let reads = || HISTORIES_READ.with(std::cell::Cell::get);
        assert_eq!(projects.merges_unsettled(), 1);
        let before = reads();
        assert_eq!(projects.merges_unsettled(), 1);
        assert_eq!(reads(), before, "an unchanged log is not read again");
        event(
            &runs,
            "run-1",
            COMMANDS,
            json!({"ran": true, "ok": true, "merged": "abc", "commands": []}),
        );
        assert_eq!(projects.merges_unsettled(), 0);
        assert_eq!(reads(), before + 1, "a grown log is read again");
        assert_eq!(projects.merges_unsettled(), 0);
        assert_eq!(reads(), before + 1, "a settled merge is never read again");
    }

    #[test]
    fn a_merge_its_project_gives_nothing_needs_no_discovery_until_the_project_settings_change() {
        let (projects, _state, repo) = merged_project("owes-nothing");
        std::fs::write(repo.join(".orq/run.toml"), "").unwrap();
        let discoveries = || DISCOVERIES.with(std::cell::Cell::get);
        assert_eq!(projects.merges_unsettled(), 0);
        let before = discoveries();
        assert_eq!(projects.merges_unsettled(), 0);
        projects.settle_unsettled();
        assert_eq!(
            discoveries(),
            before,
            "a merge that owes nothing is not looked at again"
        );
        std::fs::write(
            repo.join(".orq/run.toml"),
            "[after_merge]\ncommands = [[\"true\"]]\n",
        )
        .unwrap();
        assert_eq!(
            projects.merges_unsettled(),
            1,
            "changed settings are read again"
        );
    }

    #[test]
    fn settings_that_could_not_be_read_are_read_again_though_their_stamp_is_the_same() {
        use std::os::unix::fs::PermissionsExt;
        let (projects, _state, repo) = merged_project("unreadable-settings");
        let path = repo.join(".orq/run.toml");
        let mode = |mode| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode));
        mode(0o000).unwrap();
        if std::fs::read_to_string(&path).is_ok() {
            // Permissions do not stop this user from reading.
            mode(0o644).unwrap();
            return;
        }
        assert_eq!(projects.merges_unsettled(), 0);
        mode(0o644).unwrap();
        assert_eq!(
            projects.merges_unsettled(),
            1,
            "the settings are read now and give the merge commands"
        );
    }

    #[test]
    fn a_settled_merge_s_log_is_not_even_looked_at_again() {
        let (projects, state, _repo) = merged_project("settled-unstatted");
        event(
            &RunStore::new(&state),
            "run-1",
            COMMANDS,
            json!({"ran": true, "ok": true, "merged": "abc", "commands": []}),
        );
        let looks = || LOGS_LOOKED_AT.with(std::cell::Cell::get);
        assert_eq!(projects.merges_unsettled(), 0);
        let before = looks();
        assert_eq!(projects.merges_unsettled(), 0);
        assert_eq!(looks(), before, "a settled run's log is not looked at");
    }

    #[test]
    fn a_wrong_after_merge_recorded_before_the_release_leaves_the_release_owed() {
        let (_projects, state, _repo) = merged_project("wrong");
        let runs = RunStore::new(&state);
        event(
            &runs,
            "run-1",
            COMMANDS,
            json!({"ran": false, "ok": false, "merged": "abc", "error": "wrong", "commands": []}),
        );
        let found = unsettled_runs(&state);
        let merge = found
            .values()
            .flatten()
            .find(|merge| merge.run == "run-1")
            .expect("still unsettled");
        assert!(merge.commands_done);
        assert!(
            !merge.release_done,
            "the error was written before the release ran"
        );
    }
}
