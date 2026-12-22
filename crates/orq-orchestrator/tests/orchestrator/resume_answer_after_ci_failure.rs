//! Which stopped runs take an answer on resume although their session finished cleanly: only one
//! that failed or blocked with its last wait on CI ending in failing checks.

use std::path::PathBuf;

use orq_orchestrator::{check_answer_reaches_session, plan_resume, RunStore};
use serde_json::{json, Value};

use crate::support::{append, append_event, finished_session, FinishedSession};

const REFUSAL: &str = "this run's session already finished cleanly; an answer cannot reach it";

/// One event after the session: its type, its stage and its payload.
type After = (&'static str, Option<&'static str>, Value);

fn ci(kind: &'static str, payload: Value) -> After {
    (kind, Some("ci"), payload)
}

fn ci_failed() -> After {
    ci(
        "stage.failed",
        json!({ "result": "failed", "failing": ["pipeline 4"] }),
    )
}

fn ci_started() -> After {
    ci("stage.started", json!({}))
}

/// A run whose session finished cleanly, that then recorded `after` and ended `ending`: its store
/// and the repository it ran in.
fn stopped_run(tag: &str, after: &[After], ending: &str) -> (RunStore, PathBuf) {
    // A run waiting on a review decision resumes only from the review it left open.
    let round = (ending == "needs_review").then_some(3);
    let FinishedSession { store, repo, .. } =
        finished_session("orq-resume-answer-ci", tag, "gitlab", round);
    for (kind, stage, payload) in after.iter().cloned() {
        append(&store, "run-1", stage, kind, payload);
    }
    let ended = json!({ "ending": ending, "reason": "the run stopped" });
    append_event(&store, "run-1", "run.completed", ended);
    (store, repo)
}

/// Whether the run's resume takes an answer; a refusal must be the one it always gave.
fn takes_an_answer(tag: &str, after: &[After], ending: &str) -> bool {
    let (store, repo) = stopped_run(tag, after, ending);
    let plan = plan_resume(&store, &repo, "repo-1", "F")
        .unwrap_or_else(|e| panic!("{tag}: the run resumes: {e}"));
    assert!(
        plan.skip_implement,
        "{tag}: the session is not started again"
    );
    check_answer_reaches_session(&plan, None).expect("no answer, nothing to drop");
    check_answer_reaches_session(&plan, Some("  ")).expect("a blank answer says nothing");
    match check_answer_reaches_session(&plan, Some("run the migrations first")) {
        Ok(()) => {
            assert!(
                plan.ci_failed,
                "{tag}: an answer is taken only after failing CI"
            );
            true
        }
        Err(refusal) => {
            assert_eq!(refusal, REFUSAL, "{tag}");
            assert!(!plan.ci_failed, "{tag}");
            false
        }
    }
}

#[test]
fn failing_ci_lets_only_a_failed_or_blocked_run_take_an_answer() {
    let red = [ci_started(), ci_failed()];
    for (ending, expected) in [
        ("failed", true),
        ("blocked", true),
        ("needs_review", false),
        ("design_files_needed", false),
    ] {
        assert_eq!(
            takes_an_answer(&format!("ended-{ending}"), &red, ending),
            expected,
            "a run that ended {ending}"
        );
    }
}

#[test]
fn only_a_last_wait_on_ci_that_found_failing_checks_lets_the_resume_take_an_answer() {
    let cases: Vec<(&str, Vec<After>, bool)> = vec![
        ("failed-once", vec![ci_started(), ci_failed()], true),
        (
            "failed-after-fixes",
            vec![
                ci_started(),
                ci_failed(),
                ("stage.started", Some("ci_fix"), json!({})),
                ("stage.completed", Some("ci_fix"), json!({})),
                ("stage.started", Some("verify"), json!({})),
                ("stage.completed", Some("verify"), json!({})),
                ("stage.started", Some("push"), json!({})),
                ("stage.completed", Some("push"), json!({})),
                ci_started(),
                ci_failed(),
                (
                    "run.failed",
                    Some("ci_fix"),
                    json!({ "reason": "CI is still failing after 1 fix attempt(s)" }),
                ),
            ],
            true,
        ),
        (
            "rerun-failed-too",
            vec![
                ci_started(),
                ci_failed(),
                ci("ci.rerun_failed", json!({ "summary": "an unrelated test" })),
            ],
            true,
        ),
        ("no-ci", vec![], false),
        (
            "still-waiting",
            vec![ci_started(), ci_failed(), ci_started()],
            false,
        ),
        (
            "passed-later",
            vec![
                ci_started(),
                ci_failed(),
                ci_started(),
                ci("stage.completed", json!({ "result": "passed" })),
            ],
            false,
        ),
        (
            "skipped-later",
            vec![ci_started(), ci_failed(), ci("stage.skipped", json!({}))],
            false,
        ),
        (
            "timed-out-later",
            vec![
                ci_started(),
                ci_failed(),
                ci_started(),
                ci("stage.failed", json!({ "result": "timed_out" })),
            ],
            false,
        ),
        (
            "errored",
            vec![
                ci_started(),
                ci(
                    "stage.failed",
                    json!({ "result": "errored", "reason": "the provider did not answer" }),
                ),
            ],
            false,
        ),
        (
            "no-result",
            vec![ci_started(), ci("stage.failed", json!({}))],
            false,
        ),
        (
            "result-not-text",
            vec![ci_started(), ci("stage.failed", json!({ "result": true }))],
            false,
        ),
        (
            "another-stage-failed",
            vec![(
                "stage.failed",
                Some("verify"),
                json!({ "result": "failed" }),
            )],
            false,
        ),
    ];
    for (tag, after, expected) in cases {
        assert_eq!(
            takes_an_answer(tag, &after, "failed"),
            expected,
            "{tag}: {after:?}"
        );
    }
}
