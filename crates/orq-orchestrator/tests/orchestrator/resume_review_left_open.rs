//! A run that needs review because its finished session's last review round left a blocking finding
//! open, though that review never escalated (its own round 1, such as the one run on a crate sweep's
//! fixes), is reviewed again from that review; an escalated review still wins, and a run with
//! neither is refused as before.

use orq_orchestrator::plan_resume;
use serde_json::json;

use crate::support::{append_event, finished_session, FinishedSession as World};

/// A run whose implement step finished, its work committed and, when `round` is given, reviewed by
/// one review whose round number `round` left a high finding open, and that then ended needing review.
fn world(tag: &str, round: Option<u64>) -> World {
    let w = finished_session("orq-resume-left-open", tag, "github", round);
    let ended = json!({ "ending": "needs_review", "reason": "the review left 1 finding open: leak (high, bugs)" });
    append_event(&w.store, "run-1", "run.completed", ended);
    w
}

#[test]
fn a_needs_review_run_whose_round_one_left_a_high_finding_open_is_reviewed_again_from_that_review()
{
    let w = world("round-one", Some(1));

    let plan = plan_resume(&w.store, &w.repo, "repo-1", "F")
        .expect("a run its left-open review stopped is reviewed again");

    let review = plan
        .review_again
        .as_ref()
        .expect("the left-open review is reviewed again");
    assert_eq!(review.rounds, 1);
    assert_eq!(review.reviewed_head, w.reviewed);
    let open: Vec<(&str, &str, &str)> = review
        .findings
        .iter()
        .map(|f| (f.id.as_str(), f.severity.as_str(), f.status.as_str()))
        .collect();
    assert_eq!(
        open,
        [("leak", "high", "open")],
        "its open findings go with it"
    );
}

#[test]
fn a_needs_review_run_with_no_review_is_refused_as_having_no_escalated_review() {
    let w = world("no-review", None);

    let refused = plan_resume(&w.store, &w.repo, "repo-1", "F")
        .map(|_| ())
        .unwrap_err();

    assert_eq!(
        refused,
        "run-1: its worktree has no escalated review to review again; accept or discard it"
    );
}

#[test]
fn a_needs_review_run_whose_review_escalated_is_reviewed_again_from_the_escalated_review() {
    // Round 3 is the default round limit: this review escalated, and left its finding open too.
    let w = world("escalated", Some(3));

    let plan = plan_resume(&w.store, &w.repo, "repo-1", "F").expect("an escalated review resumes");

    let review = plan
        .review_again
        .as_ref()
        .expect("the escalated review is reviewed again");
    assert_eq!(review.rounds, 3, "the round that escalated");
    assert_eq!(review.reviewed_head, w.reviewed);
    assert_eq!(review.findings.len(), 1);
}
