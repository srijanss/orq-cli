//! Sending a run back from its delivery review: the owner chooses some of its findings, and the
//! run is resumed with exactly those (and the owner's note) as its session's task. The send back is
//! recorded with the run the review belongs to.

use std::path::Path;

use orq_core::project_settings::Delivery;
use orq_core::store::run_queue::MAX_ANSWER_CHARS;
use serde_json::{json, Value};

use crate::delivery_review::{record_event, stored_delivery_review};
use crate::outcome::git_raw;
use crate::store::{Event, RunRecord, RunStore};

/// The event a send back records with the run whose delivery review it came from.
pub const SENT_BACK: &str = "delivery_review.sent_back";
/// How many times a run (with the runs it carries on) may be sent back; after that it is merged or
/// stopped.
pub const SEND_BACK_LIMIT: usize = 2;
/// The event that withdraws the run's last send back, whose resume was refused or failed.
pub const SEND_BACK_CANCELLED: &str = "delivery_review.send_back_cancelled";

/// Withdraw `run_id`'s last send back, as its resume never started: the run waits on its delivery
/// review again, and the send back counts for nothing.
pub fn cancel_send_back(store: &RunStore, run_id: &str) -> Result<(), String> {
    let record = store
        .load(run_id)
        .map_err(|e| format!("cannot read {run_id}: {e:?}"))?;
    record_event(store, &record, SEND_BACK_CANCELLED, json!({}))
        .map_err(|e| format!("cannot record the cancelled send back of {run_id}: {e:?}"))
}

/// Whether a send back in `events` was not withdrawn by a cancel before the next send back.
fn kept_send_back(events: &[Event]) -> bool {
    let (mut kept, mut open) = (false, false);
    for event in events {
        match event.kind.as_str() {
            SENT_BACK => {
                kept |= open;
                open = true;
            }
            SEND_BACK_CANCELLED => open = false,
            _ => {}
        }
    }
    kept || open
}

/// Record that `run_id` is sent back from its delivery review with the findings at `chosen`
/// (positions in the stored review's findings) and `note`, and give the task its session is
/// resumed with. The reason when it cannot be sent back.
pub fn send_back_delivery_review(
    store: &RunStore,
    run_id: &str,
    chosen: &[usize],
    note: &str,
) -> Result<String, String> {
    let record = store
        .load(run_id)
        .map_err(|e| format!("cannot read {run_id}: {e:?}"))?;
    let events = store
        .events(run_id)
        .map_err(|e| format!("cannot read the events of {run_id}: {e:?}"))?;
    if !merged_with_review(&record, &events) && !ready_for_review(&record, &events) {
        return Err(format!("{run_id} is not waiting on its delivery review"));
    }
    if sent_back_before(store, run_id)? >= SEND_BACK_LIMIT {
        return Err(format!(
            "{run_id} was already sent back twice; merge or stop it"
        ));
    }
    if chosen.is_empty() {
        return Err("choose at least one finding to send back".to_string());
    }
    if let Some(twice) = chosen
        .iter()
        .enumerate()
        .find_map(|(n, at)| chosen[..n].contains(at).then_some(at))
    {
        return Err(format!("finding {twice} is chosen twice"));
    }
    let stored = stored_delivery_review(store, run_id)
        .map_err(|e| format!("cannot read the delivery review of {run_id}: {e:?}"))?
        .ok_or_else(|| format!("{run_id} has no delivery review"))?;
    let findings = stored["review"]["findings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let picked = chosen
        .iter()
        .map(|&at| {
            findings
                .get(at)
                .ok_or_else(|| format!("the delivery review of {run_id} has no finding {at}"))
        })
        .collect::<Result<Vec<&Value>, String>>()?;
    let note = note.trim();
    // The task reaches the session as the resume's answer: one the resume would refuse is not recorded.
    let task = task(&picked, note);
    if task.chars().count() > MAX_ANSWER_CHARS {
        return Err(format!(
            "the chosen findings are too long to send back at once (the session's task is at most \
             {MAX_ANSWER_CHARS} characters); choose fewer findings or a shorter note"
        ));
    }
    record_event(
        store,
        &record,
        SENT_BACK,
        json!({ "findings": chosen, "note": note }),
    )
    .map_err(|e| format!("cannot record the send back of {run_id}: {e:?}"))?;
    Ok(task)
}

/// Whether the review-delivery run ended with its review ready and was not resumed since: its
/// merge request waits on the owner, who may send it back instead.
pub fn ready_for_review(record: &RunRecord, events: &[Event]) -> bool {
    record.delivery == Delivery::Review && last_ending_is(events, "review_ready")
}

/// Whether the merge-local run ended merged and was not resumed since: its delivery review, which
/// never stops the landing, may send it back for a fix on top of the merged change.
pub fn merged_with_review(record: &RunRecord, events: &[Event]) -> bool {
    record.delivery == Delivery::MergeLocal && last_ending_is(events, "merged")
}

/// Whether the run's last ending, with no resume since, is `ending`.
fn last_ending_is(events: &[Event], ending: &str) -> bool {
    events
        .iter()
        .rev()
        .find(|e| e.kind == "run.completed" || e.kind == "run.resumed")
        .is_some_and(|e| e.kind == "run.completed" && e.payload["ending"] == ending)
}

/// Whether the run was sent back from its delivery review since it last ended (and was not resumed
/// since): its resume gives a session the chosen findings.
pub fn sent_back_since_ending(events: &[Event]) -> bool {
    events
        .iter()
        .rev()
        .find(|e| {
            matches!(
                e.kind.as_str(),
                "run.completed" | "run.resumed" | SENT_BACK | SEND_BACK_CANCELLED
            )
        })
        .is_some_and(|e| e.kind == SENT_BACK)
}

/// Make the run's worktree again on its branch, as its cleanup removed it (a review-delivery run
/// whose CI passed keeps only its branch). Only a path directly in `repo`'s worktrees directory is
/// made.
pub(crate) fn remake_worktree(repo: &Path, record: &RunRecord) -> Result<(), String> {
    let refused = || {
        format!(
            "{}: the worktree {} no longer exists and is not in the repository's worktrees directory; \
             start a new run instead",
            record.run_id,
            record.worktree.display()
        )
    };
    let worktrees = repo.join(".claude").join("worktrees");
    let (Some(parent), Some(std::path::Component::Normal(_))) = (
        record.worktree.parent(),
        record.worktree.components().next_back(),
    ) else {
        return Err(refused());
    };
    match (parent.canonicalize(), worktrees.canonicalize()) {
        (Ok(parent), Ok(worktrees)) if parent == worktrees => {}
        _ => return Err(refused()),
    }
    let path = record.worktree.to_str().ok_or_else(refused)?;
    let git = |args: &[&str]| {
        let out = git_raw(repo, args).map_err(|e| format!("cannot run git: {e:?}"))?;
        if out.success {
            Ok(())
        } else {
            Err(format!(
                "{}: cannot make the worktree {path} again on {}: {}",
                record.run_id,
                record.branch,
                out.stderr.trim()
            ))
        }
    };
    // The removed worktree may have left its administrative files behind.
    git(&["worktree", "prune"])?;
    git(&["worktree", "add", "--", path, &record.branch])
}

/// The runs that `run_id` carries on, each resumed as the next, with their events: the latest first.
pub(crate) fn runs_before(
    store: &RunStore,
    run_id: &str,
) -> Result<Vec<(String, Vec<Event>)>, String> {
    let read = |run: &str| {
        store
            .events(run)
            .map_err(|e| format!("cannot read the events of {run}: {e:?}"))
    };
    let carried_from = |events: &[Event]| {
        events
            .iter()
            .filter(|e| e.kind == "run.sessions_carried")
            .find_map(|e| e.payload["from"].as_str().map(str::to_string))
    };
    let mut before: Vec<(String, Vec<Event>)> = Vec::new();
    let mut next = carried_from(&read(run_id)?);
    while let Some(from) = next {
        // A chain that loops back on itself is read once.
        if from == run_id || before.iter().any(|(run, _)| *run == from) {
            break;
        }
        let events = read(&from)?;
        next = carried_from(&events);
        before.push((from, events));
    }
    Ok(before)
}

/// How many times the run that `run_id` carries on was sent back: the runs before it, each resumed
/// as the next, that were sent back. A send back whose resume never started counts for nothing.
pub fn sent_back_before(store: &RunStore, run_id: &str) -> Result<usize, String> {
    let before = runs_before(store, run_id)?;
    Ok(before
        .iter()
        .filter(|(_, events)| kept_send_back(events))
        .count())
}

/// The session's task: the chosen findings, each with where it is, what goes wrong and what to
/// check, then the owner's note.
fn task(findings: &[&Value], note: &str) -> String {
    let mut task = String::from(
        "The owner sent this run back from its delivery review to fix the findings below on this \
         branch. For each finding about behaviour, add a test that fails without the fix first, as \
         the TDD cycle does; a finding about anything else needs no test. Fix only these findings.\n",
    );
    for (n, finding) in findings.iter().enumerate() {
        // A resume's answer holds no control character but a new line or tab: any other is a space.
        let text = |key: &str| {
            finding[key]
                .as_str()
                .unwrap_or("")
                .trim()
                .chars()
                .map(|c| match c {
                    '\n' | '\t' => c,
                    c if c.is_control() => ' ',
                    c => c,
                })
                .collect::<String>()
        };
        let line = finding["line"]
            .as_u64()
            .map(|line| format!(":{line}"))
            .unwrap_or_default();
        task.push_str(&format!(
            "\nFinding {} ({}, {}) at {}{line}\nProblem: {}\nFailure scenario: {}\nCheck: {}\n",
            n + 1,
            text("severity"),
            text("area"),
            text("file"),
            text("problem"),
            text("failure_scenario"),
            text("check"),
        ));
    }
    if !note.is_empty() {
        task.push_str(&format!("\nThe owner's note:\n{note}\n"));
    }
    task
}
