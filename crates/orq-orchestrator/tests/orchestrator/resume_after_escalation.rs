//! A run whose implement step finished but whose review stopped it (escalated with findings open) is
//! resumed with a session, not as finished; a resume that would skip the session refuses an answer
//! instead of dropping it.

use std::fs;

use orq_orchestrator::{
    check_answer_reaches_session, plan_resume, supersede_resumed_with_session, RunStore,
};
use serde_json::json;

use crate::support::{
    append_event, append_stage_event, commit, finished_session, FinishedSession as World,
};

/// A run whose implement step completed (its work committed and reviewed with one open finding at
/// the escalation) and that then ended `ending` for `reason`.
fn world(tag: &str, ending: &str, reason: &str, review_stopped: bool) -> World {
    world_at(tag, ending, reason, review_stopped, None)
}

/// [`world`], with the run in step `last_stage` (when given) after its implement step when it ended.
fn world_at(
    tag: &str,
    ending: &str,
    reason: &str,
    review_stopped: bool,
    last_stage: Option<&str>,
) -> World {
    let round = review_stopped.then_some(3);
    let w = finished_session("orq-resume-escalation", tag, "github", round);
    if let Some(stage) = last_stage {
        append_stage_event(&w.store, "run-1", stage, "stage.started", json!({}));
    }
    let ended = json!({ "ending": ending, "reason": reason });
    append_event(&w.store, "run-1", "run.completed", ended);
    w
}

const ESCALATED: &str = "the review escalated after 3 rounds with 1 finding open, and an unattended run does not leave a high-severity or security finding for later: leak (high, bugs)";

#[test]
fn resume_after_escalation_a_run_blocked_by_its_escalated_review_is_resumed_with_a_session_that_reviews_what_came_after_the_escalated_head(
) {
    let w = world("escalated", "blocked", ESCALATED, true);
    let session_commit = commit(&w.worktree, "fix.txt", "the session's fix");

    let plan = plan_resume(&w.store, &w.repo, "repo-1", "F").expect("a blocked run resumes");

    assert!(!plan.skip_implement, "the session runs again");
    let review = plan
        .review_again
        .as_ref()
        .expect("the review is asked for again");
    assert_eq!(review.reviewed_head, w.reviewed);
    let unreviewed: Vec<&str> = review
        .unreviewed_commits
        .iter()
        .map(|c| c.sha.as_str())
        .collect();
    assert_eq!(
        unreviewed,
        vec![session_commit.as_str()],
        "only commits after the escalated head"
    );
    // An answer reaches the session, so it is not refused.
    check_answer_reaches_session(&plan, Some("rename the helper"))
        .expect("the answer reaches the session");
}

#[test]
fn resume_after_escalation_a_needs_review_run_with_no_escalated_review_is_refused_also_an_old_one_its_design_review_stopped(
) {
    let w = world_at(
        "design-stopped",
        "needs_review",
        "the design review is blocked",
        false,
        Some("design_review"),
    );

    let refused = plan_resume(&w.store, &w.repo, "repo-1", "F")
        .map(|_| ())
        .unwrap_err();

    assert_eq!(
        refused,
        "run-1: its worktree has no escalated review to review again; accept or discard it"
    );
    let plain = world(
        "needs-review",
        "needs_review",
        "the review escalated",
        false,
    );
    let refused = plan_resume(&plain.store, &plain.repo, "repo-1", "F")
        .map(|_| ())
        .unwrap_err();
    assert!(
        refused.contains("no escalated review to review again"),
        "{refused}"
    );
}

#[test]
fn resume_after_escalation_with_no_new_commits_the_escalated_findings_are_still_the_ones_to_review_again(
) {
    let w = world("no-new", "blocked", ESCALATED, true);

    let plan = plan_resume(&w.store, &w.repo, "repo-1", "F").unwrap();

    assert!(!plan.skip_implement);
    let review = plan
        .review_again
        .as_ref()
        .expect("the review is asked for again");
    assert!(review.unreviewed_commits.is_empty());
    let open: Vec<&str> = review
        .findings
        .iter()
        .filter(|f| f.status == "open")
        .map(|f| f.id.as_str())
        .collect();
    assert_eq!(open, vec!["leak"], "the same open findings are named");
}

#[test]
fn resume_after_escalation_a_gate_failure_after_a_clean_review_still_skips_the_session_and_refuses_an_answer(
) {
    let w = world("gate", "failed", "the gate failed", false);

    let plan = plan_resume(&w.store, &w.repo, "repo-1", "F").unwrap();

    assert!(plan.skip_implement);
    assert!(plan.review_again.is_none());
    let refused = check_answer_reaches_session(&plan, Some("please fix it")).unwrap_err();
    assert_eq!(
        refused,
        "this run's session already finished cleanly; an answer cannot reach it"
    );
    check_answer_reaches_session(&plan, None).expect("no answer, nothing to drop");
    check_answer_reaches_session(&plan, Some("  ")).expect("a blank answer says nothing");
}

#[test]
fn resume_after_escalation_run_resumed_records_whether_the_session_was_started_or_inherited_and_why(
) {
    let w = world("recorded", "blocked", ESCALATED, true);
    let plan = plan_resume(&w.store, &w.repo, "repo-1", "F").unwrap();
    let (session, why) = plan.session();
    assert_eq!(session, "started");
    assert!(why.contains("review"), "{why}");
    supersede_resumed_with_session(&w.store, &plan.from, "run-2", session, &why).unwrap();

    let gate = world("recorded-gate", "failed", "the gate failed", false);
    let plan = plan_resume(&gate.store, &gate.repo, "repo-1", "F").unwrap();
    let (session, why) = plan.session();
    assert_eq!(session, "inherited");
    supersede_resumed_with_session(&gate.store, &plan.from, "run-2", session, &why).unwrap();

    let resumed = |store: &RunStore| {
        store
            .events("run-1")
            .unwrap()
            .into_iter()
            .find(|e| e.kind == "run.resumed")
            .expect("run.resumed")
            .payload
    };
    let started = resumed(&w.store);
    assert_eq!(started["resumed_as"], "run-2");
    assert_eq!(started["session"], "started");
    assert!(started["why"].as_str().unwrap().contains("review"));
    let inherited = resumed(&gate.store);
    assert_eq!(inherited["session"], "inherited");
    assert!(!inherited["why"].as_str().unwrap().is_empty());
}

#[test]
fn resume_after_escalation_a_session_problem_resumes_even_when_the_review_ledger_is_unreadable() {
    let w = world(
        "unreadable-ledger",
        "failed",
        "the implement session reported a problem: the tests hang",
        false,
    );
    fs::write(w.worktree.join(".tdd-review-rounds.json"), "not json").unwrap();

    let plan = plan_resume(&w.store, &w.repo, "repo-1", "F")
        .expect("an unrelated session problem still resumes");

    assert!(!plan.skip_implement);
    assert!(plan.review_again.is_none());
}

#[test]
fn resume_after_escalation_a_session_problem_mentioning_the_review_resumes_when_the_ledger_is_unreadable(
) {
    let w = world(
        "unreadable-ledger-review-text",
        "failed",
        "the implement session reported a problem: the tests for the review UI fail",
        false,
    );
    fs::write(w.worktree.join(".tdd-review-rounds.json"), "not json").unwrap();

    let plan = plan_resume(&w.store, &w.repo, "repo-1", "F")
        .expect("a session problem that merely mentions the review still resumes");

    assert!(!plan.skip_implement);
    assert!(plan.review_again.is_none());
}

#[test]
fn resume_after_escalation_a_session_problem_quoting_the_review_stop_text_resumes_when_the_ledger_is_unreadable(
) {
    let w = world(
        "unreadable-ledger-quoted-stop",
        "failed",
        "the implement session reported a problem: the review escalated earlier",
        false,
    );
    fs::write(w.worktree.join(".tdd-review-rounds.json"), "not json").unwrap();

    let plan = plan_resume(&w.store, &w.repo, "repo-1", "F")
        .expect("a session problem that quotes the review's stop text still resumes");

    assert!(!plan.skip_implement);
    assert!(plan.review_again.is_none());
}

#[test]
fn resume_after_escalation_a_run_stopped_by_its_review_with_an_unreadable_ledger_is_an_error() {
    let w = world(
        "unreadable-ledger-review-stop",
        "blocked",
        "the review escalated after 3 rounds with 2 findings open",
        true,
    );
    fs::write(w.worktree.join(".tdd-review-rounds.json"), "not json").unwrap();

    let err = plan_resume(&w.store, &w.repo, "repo-1", "F")
        .err()
        .expect("a review stop needs a readable ledger");

    assert!(err.contains("cannot read the review ledger"), "{err}");
}
