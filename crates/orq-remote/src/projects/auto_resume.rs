//! The server's look at the runs that stopped in a project that resumes them by itself: each is resumed with
//! its advice, or left to its owner, who is told why. What is to be done about a stop is worked out by
//! [`orq_orchestrator::stopped_run_step`]; it outlives a restart, as does what was done about it.
//!
//! The owner is not told of a stop while it is held ([`StoreProjects::keeps_back`]).

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use orq_core::redact::redact;
use orq_orchestrator::{
    auto_resumes, claim_resume, held_stop, held_stops, hold_stop, leave_stopped, owner_resumes,
    record_auto_resume_failed, record_auto_resumed, release_stop, stopped_run_step, summarize_run,
    withhold_stop, AutoResume, Event, HeldStop, RunStore, StopLook, StopStep, StoreError,
    LEFT_STOPPED,
};
use serde_json::{json, Value};

use super::plan::is_plan;
use super::{discover, LaunchError, Project, ResumeRequest, RunLauncher, StoreProjects};
use crate::review_stale_change::has_commit;
use crate::web_push::{notify_later, Push, Sending};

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
        drop(projects.auto_resume_round(SystemTime::now(), restart_pending()));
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
    /// A stop that cannot be dealt with is logged, and looked at again next time. The handles give how many
    /// devices each owner's notice reached.
    pub fn auto_resume_round(&self, now: SystemTime, restart_pending: bool) -> Vec<Sending> {
        let store = RunStore::new(&self.roots.state);
        let held = match held_stops(&store) {
            Ok(held) if held.is_empty() => return Vec::new(),
            Ok(held) => held,
            Err(error) => {
                eprintln!("orq: the stopped runs cannot be read: {error}");
                return Vec::new();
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
        let mut sends = Vec::new();
        let mut errors = HashMap::new();
        for stop in held {
            match self.look_at_stop(&look, &stop) {
                Ok(sending) => sends.extend(sending),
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
        sends
    }

    /// Does what is to be done about `stop`; the notice, when its owner was told.
    fn look_at_stop(&self, look: &Look, stop: &HeldStop) -> Result<Option<Sending>, String> {
        let failed = |error: StoreError| error.to_string();
        let run = &stop.run_id;
        let project = match look.store.load(run) {
            Ok(record) => look.projects.get(&record.project_id),
            Err(StoreError::NotFound(_)) => None,
            Err(error) => return Err(failed(error)),
        };
        // Whether the project asks for it; one that cannot be read may, but its run is not resumed.
        let settings = project
            .ok_or_else(|| "this server does not see its project".to_string())
            .and_then(|project| Ok((project, self.resumes_stopped_runs(project)?)));
        let step = |stop: &HeldStop| {
            let now = StopLook {
                on: settings.as_ref().map_or(true, |(_, on)| *on),
                now: unix_seconds(look.now),
                since: unix_seconds(self.serving_since),
            };
            stopped_run_step(look.store, stop, now).map_err(failed)
        };
        let mut next = step(stop)?;
        if let StopStep::Stay { ending, why } = &next {
            leave_stopped(look.store, run, ending, why).map_err(failed)?;
            next = step(stop)?;
        }
        match next {
            StopStep::Gone => release_stop(look.store, stop).map_err(failed)?,
            StopStep::Resume { .. } if !look.restart_pending => {
                // A slot is counted and taken by one at a time, as when the queue starts a run.
                let _starts = locked(&self.queue_starts);
                let _resumes = locked(&self.resumes);
                // The owner may have resumed it since the look above.
                let now = match held_stop(look.store, run).map_err(failed)? {
                    Some(stop) => step(&stop)?,
                    None => StopStep::Gone,
                };
                if let StopStep::Resume { ending, answer } = now {
                    let project = settings.as_ref().map_err(String::clone)?.0;
                    self.resume_by_itself(look.store, project, run, &ending, answer.as_deref())?
                }
            }
            StopStep::Tell { event_id, reason } => {
                return self.tell_of_stop(look.store, stop, project, event_id, &reason)
            }
            _ => {}
        }
        Ok(None)
    }

    /// Resumes `run` from its stop at `ending` with its advice's `answer`, once there is a slot for it and
    /// unless that was done already.
    fn resume_by_itself(
        &self,
        store: &RunStore,
        project: &Project,
        run: &str,
        ending: &str,
        answer: Option<&str>,
    ) -> Result<(), String> {
        let failed = |error: StoreError| error.to_string();
        let Some(launcher) = &self.launcher else {
            return Err("this server cannot resume runs".to_string());
        };
        if self.resume_over_limit(project, store, run)?.is_some() {
            return Ok(());
        }
        if !claim_resume(store, run, ending, answer).map_err(failed)? {
            return Ok(());
        }
        match launcher.resume_with(&project.path, run, &ResumeRequest { answer }) {
            Ok(next) => record_auto_resumed(store, run, &next).map_err(failed),
            Err(LaunchError::Refused(why) | LaunchError::Failed(why)) => {
                record_auto_resume_failed(store, run, &why).map_err(failed)
            }
        }
    }

    /// Resumes `run` of the project at `repo` as its owner asked, unless orq is doing that by itself; orq then
    /// leaves the stop to them.
    pub(super) fn resume_for_owner(
        &self,
        launcher: &(dyn RunLauncher + Send + Sync),
        store: &RunStore,
        repo: &Path,
        run: &str,
        request: &ResumeRequest,
    ) -> Result<String, LaunchError> {
        let _resumes = locked(&self.resumes);
        if resuming_by_itself(store, run) {
            let why = format!("orq is resuming {run} by itself with its advice");
            return Err(LaunchError::Refused(why));
        }
        let next = launcher.resume_with(repo, run, request)?;
        if let Err(error) = owner_resumes(store, run) {
            eprintln!("orq: cannot record that {run} was resumed by its owner: {error}");
        }
        Ok(next)
    }

    /// Tells the owner that `stop` is theirs, with the `reason` the event `event_id` gives, and lets go of it.
    fn tell_of_stop(
        &self,
        store: &RunStore,
        stop: &HeldStop,
        project: Option<&Project>,
        event_id: String,
        reason: &str,
    ) -> Result<Option<Sending>, String> {
        let sending = match project {
            Some(project) => {
                let push = Push {
                    kind: "failed",
                    project_id: project.id.clone(),
                    run_id: Some(stop.run_id.clone()),
                    event_id: Some(event_id.clone()),
                    once: Some(event_id),
                };
                // A push dropped because too many wait is tried again at the next look.
                match notify_later(&self.roots, push) {
                    Some(sending) => Some(sending),
                    None => return Ok(None),
                }
            }
            None => None,
        };
        let left_at = || {
            stop.repo
                .as_ref()
                .filter(|repo| holds_run(store, stop, repo))
        };
        let repo = project.map(|project| &project.path).or_else(left_at);
        match (&self.launcher, repo) {
            (Some(launcher), Some(repo)) => launcher.tell_owner(repo, &stop.run_id, reason),
            (_, None) => eprintln!(
                "orq: cannot tell the owner that {} stays stopped: its project is gone",
                stop.run_id
            ),
            (None, _) => {}
        }
        release_stop(store, stop).map_err(|error| error.to_string())?;
        Ok(sending)
    }

    /// Whether `project` has its stopped runs resumed by themselves.
    fn resumes_stopped_runs(&self, project: &Project) -> Result<bool, String> {
        let git = orq_git::resolve_project(&project.path).map_err(|error| format!("{error:?}"))?;
        Ok(self.settings_of_git(&git)?.resume_stopped_runs)
    }

    /// Whether the owner is not to be told of the stop a run of project `id` recorded in `event`: orq may still
    /// resume the run and tells them once it stays stopped, or it already did one of the two. A stop that its
    /// process did not leave to the server is held here, so that none goes untold.
    pub(super) fn keeps_back(&self, id: &str, event: &Event) -> bool {
        if event.kind == LEFT_STOPPED {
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
        let newest_first = events.iter().rev();
        let mut since = newest_first.take_while(|later| later.event_id != event.event_id);
        if since.any(|later| later.kind == "run.auto_resume" || later.kind == LEFT_STOPPED) {
            return Ok(true);
        }
        let held = held_stop(&store, run).map_err(failed)?;
        if held.as_ref().is_some_and(|held| held.withheld) {
            return Ok(true);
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

/// Whether the repository at `repo` is still the one the run of `stop` worked on, and not another that took its
/// place: telling the owner runs the command its settings name. Its id only says where it is.
fn holds_run(store: &RunStore, stop: &HeldStop, repo: &Path) -> bool {
    let record = store.load(&stop.run_id);
    record.is_ok_and(|record| {
        orq_git::resolve_project(repo)
            .is_ok_and(|git| orq_git::project_id(&git) == record.project_id)
            && has_commit(repo, &record.base_sha)
    })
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
        hold_stop(store, run, None, true)?;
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

/// Whether orq took the resume of `run`, which has not taken the run over yet.
pub(super) fn resuming_by_itself(store: &RunStore, run: &str) -> bool {
    let taken_over = |run: &str| {
        let events = store.events(run);
        events.is_ok_and(|events| summarize_run(&events).resumed_as.is_some())
    };
    let resumes = auto_resumes(store, run).unwrap_or_default();
    resumes.iter().any(|resume| resume.run_id == run) && !taken_over(run)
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

fn locked(lock: &Mutex<()>) -> MutexGuard<'_, ()> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

fn unix_seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).map_or(0, |at| at.as_secs())
}
