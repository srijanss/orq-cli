//! The server's look at the runs that stopped in a project that resumes them by itself: each is resumed with
//! its advice, or left to its owner, who is told why. The same goes for the runs that finished in a project
//! that sends them back by itself, with the findings their review's second look says are worth fixing. What is
//! to be done about a stop is worked out by [`orq_orchestrator::stopped_run_step`]; it outlives a restart, as
//! does what was done about it.
//!
//! The owner is not told of a stop while it is held ([`StoreProjects::keeps_back`]).

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use orq_core::project_settings::ProjectSettings;
use orq_core::redact::redact;
use orq_core::review_lifecycle::{ProviderState, ReviewLifecycle, LOCAL_PROVIDER};
use orq_core::storage::StorageRoots;
use orq_orchestrator::{
    auto_resumes, claim_resume, claim_send_back, held_stop, held_stops, hold_stop, is_finished,
    leave_stopped, owner_resumes, record_auto_resume_failed, record_auto_resumed, release_stop,
    resuming_by_itself, stopped_run_step, withhold_stop, AutoResume, Event, HeldStop, RunStore,
    StopLook, StopStep, StoreError, LEFT_FOR_REVIEW, LEFT_STOPPED,
};
use serde_json::{json, Value};

use super::plan::is_plan;
use super::{discover, LaunchError, Project, ResumeRequest, StoreProjects};
use crate::web_push::{kind_of, notify_once, PushEvent};

/// How long a finished run is left to a server that sees its project, in seconds: one that does not cannot run
/// the project's notify command.
const LEFT_TO_ANOTHER_SERVER: u64 = 10 * 60;

/// The server's looks at the held stops, stopped and joined when dropped.
pub struct ResumeRounds {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

/// Looks at the held stops every `every`. `restart_pending` says whether the server waits to restart.
pub fn start_resume_rounds(
    projects: Arc<StoreProjects>,
    every: Duration,
    restart_pending: impl Fn() -> bool + Send + 'static,
) -> ResumeRounds {
    let (stop, stopped) = channel::<()>();
    let thread = std::thread::spawn(move || loop {
        projects.auto_resume_round(SystemTime::now(), restart_pending());
        if stopped.recv_timeout(every) != Err(RecvTimeoutError::Timeout) {
            break;
        }
    });
    ResumeRounds {
        stop: Some(stop),
        thread: Some(thread),
    }
}

impl Drop for ResumeRounds {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The projects this server sees, by the git project id a run's record names.
type ByGitId = HashMap<String, Project>;

/// A look at the held stops.
struct Look<'a> {
    store: &'a RunStore,
    projects: ByGitId,
    now: SystemTime,
    restart_pending: bool,
}

impl StoreProjects {
    /// One look at every held stop at `now`. With `restart_pending` no run is resumed until the server is back.
    /// A stop that cannot be dealt with is logged, and looked at again next time. Gives how many devices the
    /// owners' notices reached.
    pub fn auto_resume_round(&self, now: SystemTime, restart_pending: bool) -> usize {
        let store = RunStore::new(&self.roots.state);
        let held = match held_stops(&store) {
            Ok(held) if held.is_empty() => return 0,
            Ok(held) => held,
            Err(error) => {
                eprintln!("orq: the stopped runs cannot be read: {error}");
                return 0;
            }
        };
        let seen = |project: Project| {
            let git = orq_git::resolve_project(&project.path).ok()?;
            Some((orq_git::project_id(&git), project))
        };
        let projects = discover(&self.scan_root).into_iter().filter_map(seen);
        let look = Look {
            store: &store,
            projects: projects.collect(),
            now,
            restart_pending,
        };
        let mut reached = 0;
        let mut errors = HashMap::new();
        for stop in held {
            match self.look_at_stop(&look, &stop) {
                Ok(devices) => reached += devices,
                Err(why) => drop(errors.insert(stop.run_id, why)),
            }
        }
        // The rounds are seconds apart, so an error is logged once for as long as it stays the same.
        let mut logged = self
            .held_errors
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for (run, why) in &errors {
            if logged.get(run) != Some(why) {
                eprintln!("orq: the stopped run {run} is still held: {why}");
            }
        }
        *logged = errors;
        reached
    }

    /// Does what is to be done about `stop`; how many devices its owner's notice reached, if it was sent.
    fn look_at_stop(&self, look: &Look, stop: &HeldStop) -> Result<usize, String> {
        let failed = |error: StoreError| error.to_string();
        let run = &stop.run_id;
        let project = match look.store.load(run) {
            Ok(record) => look.projects.get(&record.project_id),
            Err(StoreError::NotFound(_)) => None,
            Err(error) => return Err(failed(error)),
        };
        let held_for = unix_seconds(look.now).saturating_sub(stop.held_at);
        if project.is_none()
            && held_for < LEFT_TO_ANOTHER_SERVER
            && is_finished(look.store, run).map_err(failed)?
        {
            return Ok(0);
        }
        // Whether the project asks for it; one that cannot be read may, but its run is not resumed.
        let settings = project
            .ok_or_else(|| "this server does not see its project".to_string())
            .and_then(|project| Ok((project, self.settings_at(&project.path)?)));
        let before = settings.as_ref().ok().map(|(_, settings)| settings);
        let step =
            |stop: &HeldStop, settings: Option<&ProjectSettings>| -> Result<StopStep, String> {
                let now = StopLook {
                    resumes: settings.is_none_or(|s| s.resume_stopped_runs),
                    sends_back: settings.is_none_or(|s| s.send_back_finished_runs),
                    now: unix_seconds(look.now),
                    since: unix_seconds(self.serving_since),
                };
                let step = stopped_run_step(look.store, stop, now).map_err(failed)?;
                let StopStep::SendBack { ending, .. } = &step else {
                    return Ok(step);
                };
                let ending = ending.clone();
                let stored = forge_review(&self.roots, run);
                let stored = stored
                    .map(|review| review.map_or(ProviderState::Open, |it| it.state))
                    .map_err(|why| format!("its merge request could not be looked up: {why}"));
                Ok(not_open(stored).map_or(step, |why| StopStep::Stay { ending, why }))
            };
        let mut next = step(stop, before)?;
        // What is stored of the merge request may be minutes old, so the forge is asked before the send back,
        // with no lock held.
        if let (StopStep::SendBack { .. }, Ok((project, _)), Some(launcher), false) =
            (&next, &settings, &self.launcher, look.restart_pending)
        {
            if self.resume_over_limit(project, look.store, run)?.is_some() {
                return Ok(0);
            }
            if let Some(why) = not_open(launcher.review_state(run)) {
                // The owner may have acted on it meanwhile.
                next = match step(stop, before)? {
                    StopStep::SendBack { ending, .. } => StopStep::Stay { ending, why },
                    step => step,
                };
            }
        }
        if let StopStep::Stay { ending, why } = &next {
            leave_stopped(look.store, run, ending, why).map_err(failed)?;
            next = step(stop, before)?;
        }
        match next {
            StopStep::Gone => release_stop(look.store, stop).map_err(failed)?,
            StopStep::Resume { .. } | StopStep::SendBack { .. } if !look.restart_pending => {
                // A slot is counted and taken by one at a time, as when the queue starts a run.
                let _starts = locked(&self.queue_starts);
                let _resumes = locked(&self.resumes);
                // The owner may have resumed it, or changed the settings, since the look above.
                let project = settings.as_ref().map_err(String::clone)?.0;
                let settings = self.settings_at(&project.path)?;
                let now = match held_stop(look.store, run).map_err(failed)? {
                    Some(stop) => step(&stop, Some(&settings))?,
                    None => StopStep::Gone,
                };
                let claim = || match now {
                    StopStep::Resume { ending, answer } => {
                        let claimed = claim_resume(look.store, run, &ending, answer.as_deref())?;
                        Ok(claimed.then_some(answer))
                    }
                    StopStep::SendBack { ending, findings } => {
                        let task = claim_send_back(look.store, run, &ending, &findings)?;
                        Ok(task.map(Some))
                    }
                    _ => Ok(None),
                };
                self.resume_by_itself(look.store, project, run, claim)?
            }
            StopStep::Tell {
                event_id,
                reason,
                finished,
            } => {
                let kind = if finished { "review" } else { "failed" };
                return self.tell_of_stop(look.store, stop, project, kind, &event_id, &reason);
            }
            _ => {}
        }
        Ok(0)
    }

    /// Resumes `run` once there is a slot for it, with the answer `claim` gives, if it has one; not at all when
    /// `claim` gives nothing, as the resume is not orq's to do.
    fn resume_by_itself(
        &self,
        store: &RunStore,
        project: &Project,
        run: &str,
        claim: impl FnOnce() -> Result<Option<Option<String>>, StoreError>,
    ) -> Result<(), String> {
        let failed = |error: StoreError| error.to_string();
        let Some(launcher) = &self.launcher else {
            return Err("this server cannot resume runs".to_string());
        };
        if self.resume_over_limit(project, store, run)?.is_some() {
            return Ok(());
        }
        let Some(answer) = claim().map_err(failed)? else {
            return Ok(());
        };
        let request = ResumeRequest {
            answer: answer.as_deref(),
        };
        match launcher.resume_with(&project.path, run, &request) {
            Ok(next) => record_auto_resumed(store, run, &next).map_err(failed),
            Err(LaunchError::Refused(why) | LaunchError::Failed(why)) => {
                record_auto_resume_failed(store, run, &why).map_err(failed)
            }
        }
    }

    /// Lets `resume` resume or send back `run` as its owner asked, unless orq is doing that by itself; orq then
    /// leaves the stop to them.
    pub(super) fn resume_for_owner(
        &self,
        store: &RunStore,
        run: &str,
        resume: impl FnOnce() -> Result<String, LaunchError>,
    ) -> Result<String, LaunchError> {
        let _resumes = locked(&self.resumes);
        if resuming_by_itself(store, run) {
            let why = format!("orq is already resuming {run} by itself");
            return Err(LaunchError::Refused(why));
        }
        let next = resume()?;
        if let Err(error) = owner_resumes(store, run) {
            eprintln!("orq: cannot record that {run} was resumed by its owner: {error}");
        }
        Ok(next)
    }

    /// Tells the owner that `stop` is theirs, with the `reason` the event `event_id` gives, by a push of
    /// `kind`, and only then lets go of it: a notice that was not sent is tried again, also by the next
    /// server. How many devices it reached.
    fn tell_of_stop(
        &self,
        store: &RunStore,
        stop: &HeldStop,
        project: Option<&Project>,
        kind: &str,
        event_id: &str,
        reason: &str,
    ) -> Result<usize, String> {
        let run = &stop.run_id;
        let project_id = match project {
            Some(project) => Ok(project.id.clone()),
            None => store.load(run).map(|record| record.project_id),
        };
        let reached = match &project_id {
            Ok(project_id) => {
                let push = PushEvent {
                    kind,
                    project_id,
                    run_id: Some(run),
                    event_id: Some(event_id),
                };
                notify_once(&self.roots, &push, event_id)
                    .map_err(|error| format!("its owner cannot be told: {error}"))?
            }
            Err(error) => {
                eprintln!("orq: cannot tell the owner that {run} stays stopped: {error}");
                0
            }
        };
        // Telling the owner runs the command the project's settings name, so only a project this server sees is
        // asked to: nothing proves that a checkout elsewhere is still the one the run worked on.
        match (&self.launcher, project) {
            (Some(launcher), Some(project)) => launcher.tell_owner(&project.path, run, reason),
            (_, None) => eprintln!(
                "orq: {run} stays stopped and its project is gone: the project's notify command was not run"
            ),
            (None, _) => {}
        }
        release_stop(store, stop).map_err(|error| error.to_string())?;
        Ok(reached)
    }

    /// The settings of the project at `path`.
    fn settings_at(&self, path: &Path) -> Result<ProjectSettings, String> {
        let git = orq_git::resolve_project(path).map_err(|error| format!("{error:?}"))?;
        self.settings_of_git(&git)
    }

    /// Whether the owner is not to be told of the stop a run of project `id` recorded in `event`: orq may still
    /// resume the run and tells them once it stays stopped, or it already did one of the two. A stop that its
    /// process did not leave to the server is held here, so that none goes untold.
    pub(super) fn keeps_back(&self, id: &str, event: &Event) -> bool {
        if is_left(event) {
            return true;
        }
        self.holds_stop_of(id, event).unwrap_or_else(|why| {
            eprintln!("orq: the stop of {} is not held: {why}", event.run_id);
            false
        })
    }

    fn holds_stop_of(&self, id: &str, event: &Event) -> Result<bool, String> {
        let failed = |error: StoreError| error.to_string();
        let store = RunStore::new(&self.roots.state);
        let run = &event.run_id;
        let events = store.events(run).map_err(failed)?;
        let review = kind_of(event) == Some("review");
        // The review of a run its owner accepted is theirs.
        if review
            && events
                .iter()
                .any(|event| event.kind == "run.accept_started")
        {
            return Ok(false);
        }
        let newest_first = events.iter().rev();
        let mut since = newest_first.take_while(|later| later.event_id != event.event_id);
        if since.any(|later| later.kind == "run.auto_resume" || is_left(later)) {
            return Ok(true);
        }
        let held = held_stop(&store, run).map_err(failed)?;
        if held.as_ref().is_some_and(|held| held.withheld) {
            return Ok(true);
        }
        // Its process held it before it ended, or told the owner itself.
        if review {
            return Ok(false);
        }
        let stored = self.stored_settings_of(id)?;
        if !stored.is_some_and(|(_, stored)| stored.settings.resume_stopped_runs) {
            return Ok(false);
        }
        if held.is_some() {
            return withhold_stop(&store, run).map_err(failed);
        }
        hold_early(&store, run, &events).map_err(failed)
    }
}

/// Holds the stop of `run`, whose project resumes stopped runs by itself, when its process recorded that it
/// stopped but not yet how it ended: it holds the stop itself then, but may die before that. Whether it did.
fn hold_early(store: &RunStore, run: &str, events: &[Event]) -> Result<bool, StoreError> {
    let ends = |event: &&Event| {
        let kinds = ["run.completed", "run.failed", "run.blocked", LEFT_STOPPED];
        kinds.contains(&event.kind.as_str())
    };
    let last = events.iter().rev().find(ends);
    let early = last.is_some_and(|last| last.kind == "run.failed" || last.kind == "run.blocked")
        && !is_plan(events);
    if early {
        hold_stop(store, run, true)?;
    }
    Ok(early)
}

/// The resumes orq did by itself of `run` and those it carries on, for its page, each with the answer it used,
/// redacted; `None` when there are none.
pub(super) fn resumes_shown(store: &RunStore, run: &str) -> Option<Value> {
    let resumes = auto_resumes(store, run).ok()?;
    let shown = |resume: AutoResume| {
        let answer = resume.answer.map(|answer| redact(&answer));
        json!({
            "run_id": resume.run_id,
            "at": resume.at,
            "answer": answer,
            "resumed_as": resume.resumed_as,
        })
    };
    let shown: Vec<Value> = resumes.into_iter().map(shown).collect();
    (!shown.is_empty()).then(|| shown.into())
}

/// Whether orq may still resume the stopped `run`, or has yet to tell its owner that it stays stopped;
/// `on` says whether its project resumes stopped runs by itself.
pub(super) fn stop_is_held(store: &RunStore, run: &str, on: bool) -> bool {
    let held = held_stop(store, run).ok().flatten();
    held.is_some_and(|held| on || held.withheld) || resuming_by_itself(store, run)
}

/// [`stop_is_held`], once a stop its process did not leave to the server yet is held too.
pub(super) fn holds_stop(store: &RunStore, run: &str, on: bool) -> bool {
    let early = || {
        let events = store.events(run)?;
        hold_early(store, run, &events)
    };
    stop_is_held(store, run, on)
        || on
            && early().unwrap_or_else(|error| {
                eprintln!("orq: the stop of {run} is not held: {error}");
                false
            })
}

/// Whether `event` leaves a held run to its owner, whom orq tells of it itself.
fn is_left(event: &Event) -> bool {
    event.kind == LEFT_STOPPED || event.kind == LEFT_FOR_REVIEW
}

/// Why a run whose merge request is in `state` is not sent back; `None` when it is open. An error is a reason
/// as it stands.
fn not_open(state: Result<ProviderState, String>) -> Option<String> {
    match state {
        Ok(ProviderState::Open) => None,
        Ok(state) => Some(format!("its merge request was {}", state.as_str())),
        Err(why) => Some(why),
    }
}

/// The latest forge review of run `run`; `None` while none is recorded.
pub(super) fn forge_review(
    roots: &StorageRoots,
    run: &str,
) -> Result<Option<ReviewLifecycle>, String> {
    if !roots.database().exists() {
        return Ok(None);
    }
    let reviews = orq_core::store::Store::open_read_only(&roots.database())
        .and_then(|store| store.lifecycles_for_run(run))
        .map_err(|error| error.to_string())?;
    let mut of_the_forge = reviews.into_iter().rev();
    Ok(of_the_forge.find(|review| review.provider != LOCAL_PROVIDER))
}

fn locked(lock: &Mutex<()>) -> MutexGuard<'_, ()> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

fn unix_seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).map_or(0, |at| at.as_secs())
}
