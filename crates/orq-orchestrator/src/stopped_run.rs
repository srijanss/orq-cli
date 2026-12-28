//! What becomes of a stopped run in a project that resumes them by itself. The run's process only holds its
//! stop ([`hold_stop`]) and ends; the server looks at the held stops, and either resumes the run with its
//! advice or leaves it to its owner with why ([`stopped_run_step`]).
//!
//! A held stop is a note beside the run's advice. It outlives a restart, and is only dropped once the run was
//! resumed or its owner was told, so that no stop is lost in between.
//!
//! A run that finished with its merge request ready is held the same way in a project that sends those back by
//! itself: it is resumed with findings of its delivery review, or left to its owner.

use std::time::{SystemTime, UNIX_EPOCH};

use orq_core::redact::redact;
use serde_json::{json, Value};

use crate::delivery_review::cut;
use crate::delivery_send_back::{
    cancel_send_back_by_orq, findings_by_itself, owners_send_back, ready_for_review, runs_before,
    send_back_by_orq,
};
use crate::implement::{next_event_id, now_rfc3339};
use crate::retention_facts::parse_rfc3339;
use crate::run_advice::{
    file, last_ending, lock_requests, read, remove, run_advice, runs_with, stopped_by_owner, write,
    HELD, RESUME_AS_IS, RESUME_WITH_ANSWER,
};
use crate::run_status::{summarize_live_run, summarize_run, RunPhase};
use crate::store::{Event, RunStore, StoreError};

/// How long after a stop its advice may still be asked for, in seconds: a run asks right after it ended.
const ASKED_WITHIN: u64 = 60;
/// How long advice that was asked for may take, in seconds: other runs may be looked into first.
const ADVISED_WITHIN: u64 = 2 * 60 * 60;
/// How long after a stop a resume may still wait to be started, in seconds: for a slot, say.
const STARTABLE_WITHIN: u64 = 4 * 60 * 60;
/// How long a server that just started may still take over a stop whose time is up, in seconds: nobody looked
/// at it while no server ran.
const CAUGHT_UP_WITHIN: u64 = 30 * 60;
/// Once a stop was held this long, in seconds, a server that just started has only [`ASKED_WITHIN`] for it, so
/// that one that keeps restarting does not hold it for ever.
const HELD_WITHIN: u64 = 24 * 60 * 60;

/// How often a run is resumed by itself, over all the runs it continued as.
const RESUMES: usize = 2;

/// How long a resume may take to take the run over, in seconds.
const STARTED_WITHIN: u64 = 10 * 60;

/// The event that takes a resume for orq, and those that say which run it started or why it did not.
const CLAIMED: &str = "run.auto_resume";
const STARTED: &str = "run.auto_resumed";
const FAILED: &str = "run.auto_resume_failed";
/// The event that leaves a held stop to the owner, with the `reason` they are told.
pub const LEFT_STOPPED: &str = "run.left_stopped";
/// The event that leaves a finished run to its owner, with the `reason` they are told.
pub const LEFT_FOR_REVIEW: &str = "run.left_for_review";

/// How much of why a run stays stopped is told, in bytes.
const REASON_LIMIT: usize = 2000;

/// A stop whose run may still be resumed by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldStop {
    pub run_id: String,
    /// Whether the owner's notice of the stop was held back: they must be told if the run stays stopped.
    pub withheld: bool,
    /// When it was held, in Unix seconds.
    pub held_at: u64,
    /// When the owner resumed the run, in Unix seconds.
    owner_resumed_at: Option<u64>,
}

/// How things stand when a held stop is looked at.
#[derive(Debug, Clone, Copy)]
pub struct StopLook {
    /// Whether the project resumes stopped runs by itself.
    pub resumes: bool,
    /// Whether the project sends finished runs back by itself.
    pub sends_back: bool,
    /// Unix seconds.
    pub now: u64,
    /// When the server started, in Unix seconds: no advice was given before that.
    pub since: u64,
}

/// What is to be done about a held stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopStep {
    /// Nothing yet.
    Wait,
    /// It is over: the run was resumed or discarded, or did not stop after all.
    Gone,
    /// Resume the run from `ending`, with `answer` if the advice has one.
    Resume {
        ending: String,
        answer: Option<String>,
    },
    /// Send the finished run back from its delivery review at `ending`, with the findings at `findings`.
    SendBack {
        ending: String,
        findings: Vec<usize>,
    },
    /// Leave the run stopped at `ending`, because of `why` ([`leave_stopped`]).
    Stay { ending: String, why: String },
    /// It was left stopped, or `finished`, by the event `event_id`: tell its owner the `reason`, then let go of
    /// the stop.
    Tell {
        event_id: String,
        reason: String,
        finished: bool,
    },
}

/// Holds the stop `run_id` is about to end with. `withheld` when its owner is not told of it now.
pub fn hold_stop(store: &RunStore, run_id: &str, withheld: bool) -> Result<(), StoreError> {
    let _requests = lock_requests(store)?;
    // An earlier stop of the run its owner was not told of yet is told with this one.
    let before = held_note(store, run_id)?.unwrap_or(json!({"withheld": false}));
    let withheld = withheld || before["withheld"] != false;
    let note = json!({"withheld": withheld, "held_at": unix_now()});
    write(&file(store, HELD, run_id)?, &note)
}

/// Marks the held stop of `run_id` as one its owner was not told of: whether it is still held.
pub fn withhold_stop(store: &RunStore, run_id: &str) -> Result<bool, StoreError> {
    let _requests = lock_requests(store)?;
    let Some(mut note) = held_note(store, run_id)? else {
        return Ok(false);
    };
    note["withheld"] = true.into();
    write(&file(store, HELD, run_id)?, &note)?;
    Ok(true)
}

/// Lets go of the stop `held`, but not of one that took its place because the run ended again meanwhile.
pub fn release_stop(store: &RunStore, held: &HeldStop) -> Result<(), StoreError> {
    let _requests = lock_requests(store)?;
    match held_stop(store, &held.run_id)? {
        Some(now) if now.held_at == held.held_at => remove(&file(store, HELD, &held.run_id)?),
        _ => Ok(()),
    }
}

/// The held stops, the one held longest first.
pub fn held_stops(store: &RunStore) -> Result<Vec<HeldStop>, StoreError> {
    let runs = runs_with(store, HELD)?;
    let held = runs.iter().map(|run_id| held_stop(store, run_id));
    held.filter_map(Result::transpose).collect()
}

/// The note of a held stop. One that is damaged says nothing, but its stop is still held.
fn held_note(store: &RunStore, run_id: &str) -> Result<Option<Value>, StoreError> {
    match read(&file(store, HELD, run_id)?) {
        Err(StoreError::Corrupt(_)) => Ok(Some(json!({}))),
        note => note,
    }
}

/// The held stop of `run_id`, if there is one.
pub fn held_stop(store: &RunStore, run_id: &str) -> Result<Option<HeldStop>, StoreError> {
    let note = held_note(store, run_id)?;
    Ok(note.map(|note| HeldStop {
        run_id: run_id.to_string(),
        withheld: note["withheld"] != false,
        held_at: note["held_at"].as_u64().unwrap_or(0),
        owner_resumed_at: note["owner_resumed_at"].as_u64(),
    }))
}

/// Whether the run with these events finished with its merge request ready, and its owner did not accept it.
fn finished(store: &RunStore, run_id: &str, events: &[Event]) -> Result<bool, StoreError> {
    let accepted = |event: &Event| event.kind == "run.accept_started";
    Ok(!events.iter().any(accepted) && ready_for_review(&store.load(run_id)?, events))
}

/// Whether `run_id` finished with its merge request ready, rather than stopped. One that is gone did neither.
pub fn is_finished(store: &RunStore, run_id: &str) -> Result<bool, StoreError> {
    match store.events(run_id) {
        Ok(events) => finished(store, run_id, &events),
        Err(StoreError::NotFound(_)) => Ok(false),
        Err(err) => Err(err),
    }
}

/// What is to be done about the stop `held`.
pub fn stopped_run_step(
    store: &RunStore,
    held: &HeldStop,
    look: StopLook,
) -> Result<StopStep, StoreError> {
    let events = match store.events(&held.run_id) {
        Ok(events) => events,
        Err(StoreError::NotFound(_)) => return Ok(StopStep::Gone),
        Err(err) => return Err(err),
    };
    let summary = summarize_live_run(&events);
    if summary.resumed_as.is_some() {
        return Ok(StopStep::Gone);
    }
    let finished = finished(store, &held.run_id, &events)?;
    match summary.phase {
        RunPhase::Failed | RunPhase::Blocked | RunPhase::NeedsReview => {}
        RunPhase::Completed if finished => {}
        // It is about to end, or its owner is accepting it.
        RunPhase::Running | RunPhase::PauseRequested | RunPhase::Accepting => {
            return Ok(StopStep::Wait)
        }
        _ => return Ok(StopStep::Gone),
    }
    let held_for = look.now.saturating_sub(held.held_at);
    let served_for = look.now.saturating_sub(look.since);
    let catch_up = if held_for < HELD_WITHIN {
        CAUGHT_UP_WITHIN
    } else {
        ASKED_WITHIN
    };
    let time_is_up = |within: u64| held_for >= within && served_for >= within.min(catch_up);
    // A process that died before it wrote the ending left its last event as one.
    let cut_off = || {
        let mut latest = events.iter().rev();
        latest.find(|event| !is_left(event) && time_is_up(ASKED_WITHIN))
    };
    let Some(ending) = last_ending(&events).or_else(cut_off) else {
        return Ok(StopStep::Wait);
    };
    if let Some(left) = left_at(&events, &ending.event_id) {
        return Ok(StopStep::Tell {
            event_id: left.event_id.clone(),
            reason: left.payload["reason"].as_str().unwrap_or_default().into(),
            finished: left.kind == LEFT_FOR_REVIEW,
        });
    }
    let stay = |why: String| {
        Ok(StopStep::Stay {
            ending: ending.event_id.clone(),
            why,
        })
    };
    let (on, doing, done) = if finished {
        (
            look.sends_back,
            "sending finished runs back",
            "send it back",
        )
    } else {
        (look.resumes, "resuming stopped runs", "resume it")
    };
    let claims = claims(&events);
    if let Some(claim) = claims.iter().find(|claim| claim.ending == ending.event_id) {
        return match claim.came_to_nothing(store, look.now) {
            Some(why) => stay(format!("orq could not {done} by itself: {why}")),
            None => Ok(StopStep::Wait),
        };
    }
    if events.iter().any(stopped_by_owner) {
        return stay("you stopped it".to_string());
    }
    let sent_back_at = || owners_send_back(&events).map(|at| parse_rfc3339(at).unwrap_or(0));
    if let Some(at) = held.owner_resumed_at.or_else(sent_back_at) {
        if look.now.saturating_sub(at) < STARTED_WITHIN {
            return Ok(StopStep::Wait);
        }
        return stay("your resume of it did not start".to_string());
    }
    if !on {
        return if held.withheld {
            stay(format!("{doing} by itself was turned off"))
        } else {
            Ok(StopStep::Gone)
        };
    }
    if pause_asked_for(&events) {
        return stay("you asked for a pause".to_string());
    }
    let for_hours = || {
        format!(
            "orq could not {done} by itself for hours: no run could be started, or its project not read"
        )
    };
    if finished {
        return match findings_by_itself(store, &held.run_id, &events) {
            Ok(_) if time_is_up(STARTABLE_WITHIN) => stay(for_hours()),
            Ok(findings) => Ok(StopStep::SendBack {
                ending: ending.event_id.clone(),
                findings,
            }),
            Err(why) => stay(why),
        };
    }
    match resumed_by_itself(store, &held.run_id, &events) {
        Ok(times) if times >= RESUMES => {
            return stay("both resumes orq does by itself are used".to_string())
        }
        Ok(_) => {}
        Err(why) => return stay(format!("orq cannot tell how often it was resumed: {why}")),
    }
    let advice = match run_advice(store, &held.run_id) {
        Ok(advice) => advice,
        Err(_) if !time_is_up(ASKED_WITHIN) => return Ok(StopStep::Wait),
        Err(err) => return stay(format!("its advice could not be read: {err}")),
    };
    match advice {
        Some(advice) if advice["status"] == "working" => {
            if time_is_up(ADVISED_WITHIN) {
                stay("there is no advice: it took too long".to_string())
            } else {
                Ok(StopStep::Wait)
            }
        }
        Some(advice) if advice["current"] == true => match followed(&advice) {
            Ok(_) if time_is_up(STARTABLE_WITHIN) => stay(for_hours()),
            Ok(answer) => Ok(StopStep::Resume {
                ending: ending.event_id.clone(),
                answer,
            }),
            Err(why) => stay(why),
        },
        _ if !time_is_up(ASKED_WITHIN) => Ok(StopStep::Wait),
        _ => stay("there is no advice on it".to_string()),
    }
}

/// Takes the resume of `run_id` from its stop at `ending` for orq, before it is started: whether it is orq's.
/// Of one stop it is given once, whoever asks and however often the server restarts.
pub fn claim_resume(
    store: &RunStore,
    run_id: &str,
    ending: &str,
    answer: Option<&str>,
) -> Result<bool, StoreError> {
    let _requests = lock_requests(store)?;
    claim(store, run_id, json!({"ending": ending, "answer": answer}))
}

/// Takes the send back of the finished `run_id` from its `ending` for orq, as [`claim_resume`] takes a resume,
/// and records it with the findings at `findings`: the task to resume the run with, if it is orq's.
pub fn claim_send_back(
    store: &RunStore,
    run_id: &str,
    ending: &str,
    findings: &[usize],
) -> Result<Option<String>, StoreError> {
    let _requests = lock_requests(store)?;
    if owners_send_back(&store.events(run_id)?).is_some()
        || !claim(store, run_id, json!({"ending": ending, "send_back": true}))?
    {
        return Ok(None);
    }
    match send_back_by_orq(store, run_id, findings) {
        Ok(task) => Ok(Some(task)),
        Err(why) => {
            record_auto_resume_failed(store, run_id, &why)?;
            Ok(None)
        }
    }
}

/// Records the `payload` of a resume orq takes, unless the run went on from its `ending` or that was taken.
fn claim(store: &RunStore, run_id: &str, payload: Value) -> Result<bool, StoreError> {
    let events = store.events(run_id)?;
    let stands = last_ending(&events).is_some_and(|last| payload["ending"] == last.event_id)
        && summarize_live_run(&events).resumed_as.is_none();
    if !stands
        || claims(&events)
            .iter()
            .any(|c| payload["ending"] == c.ending)
    {
        return Ok(false);
    }
    record(store, run_id, CLAIMED, payload)?;
    Ok(true)
}

/// The resume orq claimed last of `run_id` started, as the run `resumed_as`.
pub fn record_auto_resumed(
    store: &RunStore,
    run_id: &str,
    resumed_as: &str,
) -> Result<(), StoreError> {
    record(store, run_id, STARTED, json!({"resumed_as": resumed_as}))
}

/// The resume orq claimed last of `run_id` was refused or failed to start: `why`. A send back it was for is
/// withdrawn.
pub fn record_auto_resume_failed(
    store: &RunStore,
    run_id: &str,
    why: &str,
) -> Result<(), StoreError> {
    cancel_send_back_by_orq(store, run_id)?;
    record(store, run_id, FAILED, json!({"reason": redact(why)}))
}

/// Leaves `run_id` stopped at `ending`, or finished, because of `why`: orq does not resume it from there any
/// more.
pub fn leave_stopped(
    store: &RunStore,
    run_id: &str,
    ending: &str,
    why: &str,
) -> Result<(), StoreError> {
    let _requests = lock_requests(store)?;
    let events = store.events(run_id)?;
    if left_at(&events, ending).is_some() {
        return Ok(());
    }
    let stopped = summarize_live_run(&events).reason;
    let stopped = stopped.map(|reason| format!(". It had stopped with: {reason}"));
    // Redacted before it is cut: half a secret is not known as one.
    let reason = redact(&format!("{why}{}", stopped.unwrap_or_default()));
    let reason = cut(&reason, REASON_LIMIT);
    // One that a server recorded and then died before it started.
    cancel_send_back_by_orq(store, run_id)?;
    let kind = if finished(store, run_id, &events)? {
        LEFT_FOR_REVIEW
    } else {
        LEFT_STOPPED
    };
    record(
        store,
        run_id,
        kind,
        json!({"ending": ending, "reason": reason}),
    )
}

/// Whether `event` leaves a held run to its owner.
fn is_left(event: &Event) -> bool {
    event.kind == LEFT_STOPPED || event.kind == LEFT_FOR_REVIEW
}

/// The event that left the run with these events stopped at `ending`, if it was.
fn left_at<'a>(events: &'a [Event], ending: &str) -> Option<&'a Event> {
    let left = |event: &&Event| is_left(event) && event.payload["ending"] == ending;
    events.iter().find(left)
}

/// The owner resumed `run_id`: orq leaves its stop to them, if it is held.
pub fn owner_resumes(store: &RunStore, run_id: &str) -> Result<(), StoreError> {
    let _requests = lock_requests(store)?;
    let Some(mut note) = held_note(store, run_id)? else {
        return Ok(());
    };
    note["owner_resumed_at"] = unix_now().into();
    write(&file(store, HELD, run_id)?, &note)
}

/// A resume orq did by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoResume {
    /// The stopped run.
    pub run_id: String,
    /// When, in Unix seconds.
    pub at: u64,
    /// The advice's answer it was resumed with, if there was one.
    pub answer: Option<String>,
    /// The run it goes on as, once that is known.
    pub resumed_as: Option<String>,
}

/// Whether orq took a resume or a send back of `run_id`, which has not taken the run over yet.
pub fn resuming_by_itself(store: &RunStore, run_id: &str) -> bool {
    let events = store.events(run_id).unwrap_or_default();
    summarize_run(&events).resumed_as.is_none() && claims(&events).iter().any(|c| c.counts(&events))
}

/// The resumes orq did by itself of `run_id` and the runs it carries on, the first one first, but not its send
/// backs. Those of the runs before are left out when they cannot be read.
pub fn auto_resumes(store: &RunStore, run_id: &str) -> Result<Vec<AutoResume>, StoreError> {
    let mut runs = vec![(run_id.to_string(), store.events(run_id)?)];
    runs.extend(runs_before(store, run_id).unwrap_or_default());
    let resumes = |(run, events): &(String, Vec<Event>)| {
        let claims = claims(events).into_iter();
        let resumes = claims.filter(|claim| !claim.send_back && claim.counts(events));
        let resume = |claim: Claimed| AutoResume {
            run_id: run.clone(),
            at: claim.at,
            answer: claim.answer,
            resumed_as: claim.resumed_as,
        };
        resumes.map(resume).collect::<Vec<_>>()
    };
    Ok(runs.iter().rev().flat_map(resumes).collect())
}

/// A resume orq claimed.
struct Claimed {
    /// The stop it is of.
    ending: String,
    answer: Option<String>,
    /// Whether it sends a finished run back.
    send_back: bool,
    /// When it was claimed, in Unix seconds.
    at: u64,
    /// The run it started as, once that is known.
    resumed_as: Option<String>,
    /// Why it was not started.
    failed: Option<String>,
}

impl Claimed {
    /// Why the run it is of was not resumed by it, once that is certain. That run was not taken over yet.
    fn came_to_nothing(&self, store: &RunStore, now: u64) -> Option<String> {
        if let Some(why) = &self.failed {
            return Some(why.clone());
        }
        let working = |run: &String| {
            let events = store.events(run).unwrap_or_default();
            !events.is_empty() && summarize_live_run(&events).phase == RunPhase::Running
        };
        if self.resumed_as.as_ref().is_some_and(working)
            || now.saturating_sub(self.at) < STARTED_WITHIN
        {
            return None;
        }
        Some(match &self.resumed_as {
            Some(run) => format!("{run} ended before it took over"),
            None => "it may not have started".to_string(),
        })
    }

    /// Whether the run with these events, which it is of, was resumed by it or may still be.
    fn counts(&self, events: &[Event]) -> bool {
        match (&self.resumed_as, summarize_run(events).resumed_as) {
            (Some(own), Some(run)) => *own == run,
            _ => self.failed.is_none(),
        }
    }
}

/// The resumes orq claimed of the run with these events, in order.
fn claims(events: &[Event]) -> Vec<Claimed> {
    let mut claims: Vec<Claimed> = Vec::new();
    for event in events {
        let text = |field: &str| event.payload[field].as_str().map(str::to_string);
        match (event.kind.as_str(), claims.last_mut()) {
            (CLAIMED, _) => claims.push(Claimed {
                ending: text("ending").unwrap_or_default(),
                answer: text("answer"),
                send_back: event.payload["send_back"] == true,
                at: parse_rfc3339(&event.occurred_at).unwrap_or(0),
                resumed_as: None,
                failed: None,
            }),
            (STARTED, Some(claim)) => claim.resumed_as = text("resumed_as"),
            (FAILED, Some(claim)) => claim.failed = text("reason"),
            // The owner was told that it is theirs: a resume after that is not this one.
            (_, Some(claim)) if is_left(event) && event.payload["ending"] == *claim.ending => {
                claim.failed = text("reason")
            }
            _ => {}
        }
    }
    claims
}

/// How often orq resumed `run_id` by itself, over all the runs it carries on; or why that cannot be read.
fn resumed_by_itself(store: &RunStore, run_id: &str, events: &[Event]) -> Result<usize, String> {
    let times = |events: &[Event]| {
        let claims = claims(events).into_iter();
        let resumes = claims.filter(|claim| !claim.send_back && claim.counts(events));
        resumes.count()
    };
    let before = runs_before(store, run_id)?;
    let earlier: usize = before.iter().map(|(_, events)| times(events)).sum();
    Ok(earlier + times(events))
}

fn record(store: &RunStore, run_id: &str, kind: &str, payload: Value) -> Result<(), StoreError> {
    let run = store.load(run_id)?;
    store.append_event(&Event {
        schema_version: 1,
        event_id: next_event_id(run_id),
        run_id: run.run_id,
        project_id: run.project_id,
        feature_id: run.feature_id,
        kind: kind.to_string(),
        stage: None,
        attempt: 1,
        occurred_at: now_rfc3339(),
        payload,
    })
}

/// The answer to resume with as `advice` says, if it has one; or why it leaves the run to its owner.
fn followed(advice: &Value) -> Result<Option<String>, String> {
    let said = |field: &str| advice[field].as_str().filter(|text| !text.is_empty());
    if advice["status"] != "advised" {
        let why = said("reason").unwrap_or("it says nothing");
        return Err(format!("there is no advice: {why}"));
    }
    let recommendation = said("recommendation").unwrap_or_default();
    let resumes = recommendation == RESUME_WITH_ANSWER || recommendation == RESUME_AS_IS;
    if !resumes || advice["needs_owner"] != false {
        let decision = said("decision")
            .map(str::to_string)
            .unwrap_or_else(|| format!("whether to follow its advice, {recommendation}"));
        return Err(format!("a decision is needed: {decision}"));
    }
    Ok(said("answer").map(str::to_string))
}

/// Whether the owner asked the run to pause and it stopped before it did.
fn pause_asked_for(events: &[Event]) -> bool {
    let asked =
        |event: &&Event| matches!(event.kind.as_str(), "run.pause_requested" | "run.resumed");
    let last = events.iter().rev().find(asked);
    last.is_some_and(|event| event.kind == "run.pause_requested")
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |now| now.as_secs())
}
