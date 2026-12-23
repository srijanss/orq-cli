//! A dependency whose run ended failed or blocked after its MR was opened is judged by that MR, as a
//! run delivered for review is: a run that failed watching CI may still have its work merged.

use crate::queue_dependency_lands::{
    entry_b, event, merge_on_origin, mr, push_a, round, run_a, send, setup, started, Setup,
};
use crate::support::git;

use orq_core::project_settings::Delivery;
use orq_core::review_lifecycle::{ProviderState, ReviewLifecycle};
use orq_core::store::Store;
use orq_orchestrator::RunStore;
use serde_json::json;

const RUN: &str = "run-1-DEP-A";

/// DEP-A's run pushes its work, gets an MR in `state` and then ends with the event `kind`. The MR's
/// head.
fn end_after_mr(s: &Setup, kind: &str, state: ProviderState) -> String {
    run_a(s, RUN);
    let head = push_a(s, RUN);
    mr(s, RUN, &head, state);
    event(
        &RunStore::new(&s.roots.state),
        RUN,
        kind,
        json!({"reason": "the drafting session failed (exit status: 1)"}),
    );
    head
}

/// The forge merges DEP-A's MR and the main checkout pulls it.
fn merge_and_pull(s: &Setup) {
    merge_on_origin(s, RUN);
    git(&s.repo, &["pull", "-q", "--ff-only", "origin", "main"]);
}

#[test]
fn test_acceptance_a_dependency_whose_run_failed_after_its_mr_merged_lets_its_dependent_start_from_the_queue(
) {
    let s = setup("failed-mr-merged", Delivery::Review);
    end_after_mr(&s, "run.failed", ProviderState::Merged);
    merge_and_pull(&s);

    let entry = entry_b(&s);
    assert_eq!(
        (&entry["state"], &entry["reason"]),
        (&json!("next"), &json!(null)),
        "the queue page shows no wait"
    );
    round(&s);
    assert_eq!(started(&s), ["DEP-B"]);
}

/// The round starts nothing and the queue page says why DEP-B waits.
fn assert_waits(s: &Setup, reason: &str) {
    round(s);
    assert!(started(s).is_empty(), "DEP-B waits: {reason}");
    assert_eq!(entry_b(s)["reason"], reason);
}

#[test]
fn a_failed_run_whose_mr_merged_holds_its_dependant_until_the_target_is_pulled() {
    let s = setup("failed-mr-not-pulled", Delivery::Review);
    end_after_mr(&s, "run.failed", ProviderState::Merged);
    merge_on_origin(&s, RUN);
    assert_waits(&s, "waiting for DEP-A (merged, not pulled)");
}

#[test]
fn a_failed_run_whose_mr_is_open_holds_its_dependant_as_in_review() {
    let s = setup("failed-mr-open", Delivery::Review);
    end_after_mr(&s, "run.failed", ProviderState::Open);
    assert_waits(&s, "waiting for DEP-A (in review)");
}

#[test]
fn a_failed_run_whose_mr_closed_holds_its_dependant_with_that_reason() {
    let s = setup("failed-mr-closed", Delivery::Review);
    end_after_mr(&s, "run.failed", ProviderState::Closed);
    assert_waits(&s, "waiting for DEP-A (MR closed without merging)");
}

#[test]
fn a_blocked_run_whose_mr_merged_and_was_pulled_lets_its_dependant_start() {
    let s = setup("blocked-mr-merged", Delivery::Review);
    end_after_mr(&s, "run.blocked", ProviderState::Merged);
    merge_and_pull(&s);
    round(&s);
    assert_eq!(started(&s), ["DEP-B"]);
}

/// A review kept here is no MR on a forge, even one merged locally.
#[test]
fn a_failed_run_with_no_forge_mr_recorded_stays_failed() {
    let s = setup("failed-no-mr", Delivery::Review);
    run_a(&s, RUN);
    let head = push_a(&s, RUN);
    event(&RunStore::new(&s.roots.state), RUN, "run.failed", json!({}));
    assert_waits(&s, "waiting for DEP-A (failed)");

    Store::open(&s.roots.database())
        .unwrap()
        .save_lifecycle(RUN, &ReviewLifecycle::merged_locally(&head, &head))
        .unwrap();
    assert_waits(&s, "waiting for DEP-A (failed)");
}

#[test]
fn the_web_run_button_starts_the_dependant_of_a_failed_run_whose_mr_merged_with_no_warning() {
    let s = setup("failed-mr-merged-run-button", Delivery::Review);
    end_after_mr(&s, "run.failed", ProviderState::Merged);
    merge_and_pull(&s);

    assert_eq!(
        send(&s, "POST", "/api/projects/alpha/features/DEP-B/runs", b""),
        (202, json!({"run": "run-q1-DEP-B"}))
    );
}
