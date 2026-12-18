//! A run sent back from its delivery review: the owner chooses some of its findings, and the run's
//! session is given exactly those (and the owner's note) as its task. A run is sent back at most
//! twice; after that it is merged or stopped.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use orq_core::project_settings::Delivery;
use orq_orchestrator::{
    check_answer_reaches_session, land_on_target_reviewed, plan_resume, run_delivery_review,
    send_back_delivery_review, DeliveryReviewOutcome, DeliveryReviewRequest, DeliveryReviewer,
    Event, Landing, ReviewerAnswer, RunRecord, RunStore,
};
use serde_json::{json, Value};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct World {
    store: RunStore,
    repo: PathBuf,
    worktree: PathBuf,
}

/// A repository on `main` with a linked worktree on `fix--COM-02` holding one commit of its own,
/// and run `run-1` of it, delivered `delivery`.
fn world(tag: &str, delivery: Delivery) -> World {
    let root = orq_test_support::process_temp_dir().join(format!(
        "orq-delivery-send-back-{}-{tag}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    let base = git(&repo, &["rev-parse", "HEAD"]);
    let worktree = repo.join(".claude").join("worktrees").join("fix--COM-02");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "fix--COM-02",
            worktree.to_str().unwrap(),
        ],
    );
    fs::write(worktree.join("mine.txt"), "mine\n").unwrap();
    git(&worktree, &["add", "."]);
    git(&worktree, &["commit", "-q", "-m", "mine"]);

    let store = RunStore::new(&root.join("state"));
    store
        .create(&RunRecord {
            delivery,
            run_id: "run-1".to_string(),
            project_id: "repo-1".to_string(),
            feature_id: "COM-02".to_string(),
            remote: "origin".to_string(),
            provider: "github".to_string(),
            target_branch: "main".to_string(),
            base_sha: base,
            branch: "fix--COM-02".to_string(),
            worktree: worktree.clone(),
            repository: String::new(),
            profiles: BTreeMap::new(),
        })
        .unwrap();
    World {
        store,
        repo,
        worktree,
    }
}

struct Answers(Vec<String>);

impl DeliveryReviewer for Answers {
    fn review(&mut self, _prompt: &str) -> Result<ReviewerAnswer, String> {
        Ok(ReviewerAnswer {
            text: self.0.remove(0),
            usage: None,
        })
    }
}

const AREAS: [&str; 13] = [
    "specification_compliance",
    "architecture",
    "functional_correctness",
    "security",
    "testing",
    "regression",
    "maintainability",
    "complexity",
    "performance",
    "dependencies",
    "reliability",
    "deployment",
    "mr_hygiene",
];

fn answer(verdict: &str, findings: &Value) -> String {
    let areas: Vec<Value> = AREAS
        .iter()
        .map(|area| {
            let flagged = findings
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["area"] == *area);
            json!({
                "area": area,
                "verdict": if flagged { "findings" } else { "ok" },
                "checked": format!("{area}: read mine.txt"),
            })
        })
        .collect();
    json!({
        "areas": areas,
        "findings": findings,
        "where_to_look": [{"file": "mine.txt", "line": 1, "why": "the run's only change"}],
        "verdict": verdict,
    })
    .to_string()
}

fn finding(severity: &str, area: &str, problem: &str) -> Value {
    json!({
        "area": area,
        "severity": severity,
        "file": "mine.txt",
        "line": 1,
        "problem": problem,
        "failure_scenario": format!("{problem}, and a user sees it"),
        "check": format!("check that {problem} no longer happens"),
    })
}

/// Three findings: a critical one, which holds a merge-local run, and two medium ones.
fn three_findings() -> Value {
    json!([
        finding(
            "critical",
            "functional_correctness",
            "mine.txt drops the orders"
        ),
        finding("medium", "maintainability", "mine.txt names no owner"),
        finding("medium", "testing", "mine.txt has no test"),
    ])
}

fn event(w: &World, kind: &str, payload: Value) {
    event_of(w, "run-1", kind, payload);
}

fn event_of(w: &World, run_id: &str, kind: &str, payload: Value) {
    let n = w.store.events(run_id).unwrap().len();
    w.store
        .append_event(&Event {
            schema_version: 1,
            event_id: format!("evt-test-{run_id}-{n}"),
            run_id: run_id.to_string(),
            project_id: "repo-1".to_string(),
            feature_id: "COM-02".to_string(),
            kind: kind.to_string(),
            stage: None,
            attempt: 1,
            occurred_at: format!("2026-12-19T10:00:{n:02}Z"),
            payload,
        })
        .unwrap();
}

/// The merge-local run's delivery review holds it with `findings`, and the run ends held.
fn held(tag: &str, findings: &Value) -> World {
    let w = world(tag, Delivery::MergeLocal);
    let mut reviewer = Answers(vec![answer("hold", findings)]);
    let landed = land_on_target_reviewed(
        &w.store,
        "run-1",
        false,
        true,
        &mut |reason| Ok(Some(reason)),
        &mut || Ok(None),
        &mut || {
            Ok(
                match run_delivery_review(
                    &w.store,
                    "run-1",
                    &DeliveryReviewRequest::default(),
                    &mut reviewer,
                )? {
                    DeliveryReviewOutcome::Reviewed(review) => review.hold_reason(),
                    DeliveryReviewOutcome::Unavailable { .. } => None,
                },
            )
        },
    )
    .unwrap();
    let Landing::Stopped(reason) = landed else {
        panic!("a hold must not land");
    };
    event(
        &w,
        "run.completed",
        json!({"ending": "blocked", "reason": reason}),
    );
    w
}

fn sent_back_events(w: &World) -> Vec<Value> {
    w.store
        .events("run-1")
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "delivery_review.sent_back")
        .map(|e| e.payload)
        .collect()
}

#[test]
fn a_held_run_sent_back_gives_exactly_the_chosen_findings_and_the_note_as_the_task() {
    let w = held("chosen", &three_findings());

    let task =
        send_back_delivery_review(&w.store, "run-1", &[0, 2], "the orders table stays").unwrap();

    assert!(
        task.contains("sent this run back from its delivery review"),
        "{task}"
    );
    for wanted in [
        "mine.txt drops the orders",
        "mine.txt drops the orders, and a user sees it",
        "check that mine.txt drops the orders no longer happens",
        "mine.txt has no test",
        "mine.txt:1",
        "the orders table stays",
        "add a test",
    ] {
        assert!(task.contains(wanted), "the task has {wanted:?}: {task}");
    }
    assert!(
        !task.contains("mine.txt names no owner"),
        "no finding that was not chosen: {task}"
    );
    let recorded = sent_back_events(&w);
    assert_eq!(recorded.len(), 1, "the send back is recorded with the run");
    assert_eq!(recorded[0]["findings"], json!([0, 2]), "{}", recorded[0]);
    assert_eq!(recorded[0]["note"], "the orders table stays");
    assert!(w.worktree.is_dir() && w.repo.is_dir());
}

#[test]
fn a_send_back_with_no_finding_or_one_the_review_lacks_is_refused_and_nothing_is_recorded() {
    let w = held("refused", &three_findings());

    for (chosen, why) in [
        (&[][..], "choose at least one finding"),
        (&[3][..], "no finding 3"),
        (&[1, 1][..], "finding 1 is chosen twice"),
    ] {
        let refused = send_back_delivery_review(&w.store, "run-1", chosen, "").unwrap_err();
        assert!(refused.contains(why), "{chosen:?}: {refused}");
    }
    assert!(sent_back_events(&w).is_empty());
}

#[test]
fn a_send_back_whose_task_is_too_long_for_a_resume_answer_is_refused_and_nothing_is_recorded() {
    // Each finding's problem is in its task three times: about 4,600 characters a finding.
    let long = |n: usize| format!("mine.txt {} {n}", "drops the orders ".repeat(90));
    let w = held(
        "too-long",
        &json!([
            finding("critical", "functional_correctness", &long(1)),
            finding("medium", "testing", &long(2)),
        ]),
    );

    let refused = send_back_delivery_review(&w.store, "run-1", &[0, 1], "").unwrap_err();

    assert!(
        refused.contains("too long") && refused.contains("choose fewer findings"),
        "{refused}"
    );
    assert!(sent_back_events(&w).is_empty());
    assert!(send_back_delivery_review(&w.store, "run-1", &[1], "").is_ok());
}

#[test]
fn a_control_character_in_a_finding_does_not_reach_the_task_a_resume_answer_refuses() {
    let w = held(
        "control",
        &json!([finding(
            "critical",
            "functional_correctness",
            "mine.txt drops\r the\u{1b}[31m orders"
        )]),
    );

    let task = send_back_delivery_review(&w.store, "run-1", &[0], "").unwrap();

    assert!(
        orq_core::store::run_queue::checked_answer(&task).is_ok(),
        "{task:?}"
    );
    assert!(task.contains("mine.txt drops  the [31m orders"), "{task:?}");
}

/// `from` was sent back and resumed as `run_id`, on its branch and worktree, whose delivery review
/// holds it again with `findings`.
fn resumed_and_held_again(w: &World, from: &str, run_id: &str, findings: &Value) {
    let mut record = w.store.load(from).unwrap();
    record.run_id = run_id.to_string();
    w.store.create(&record).unwrap();
    event_of(
        w,
        from,
        "run.resumed",
        json!({"resumed_as": run_id, "session": "started"}),
    );
    event_of(
        w,
        from,
        "run.completed",
        json!({"ending": "resumed", "reason": format!("continued as {run_id}")}),
    );
    event_of(
        w,
        run_id,
        "run.sessions_carried",
        json!({"from": from, "sessions": []}),
    );
    let mut reviewer = Answers(vec![answer("hold", findings)]);
    let outcome = run_delivery_review(
        &w.store,
        run_id,
        &DeliveryReviewRequest::default(),
        &mut reviewer,
    )
    .unwrap();
    let DeliveryReviewOutcome::Reviewed(review) = outcome else {
        panic!("the review is stored");
    };
    event_of(
        w,
        run_id,
        "run.completed",
        json!({"ending": "blocked", "reason": review.hold_reason().unwrap()}),
    );
}

#[test]
fn a_run_is_sent_back_at_most_twice_counting_the_runs_it_carries_on() {
    let w = held("limit", &three_findings());
    send_back_delivery_review(&w.store, "run-1", &[0], "").unwrap();
    resumed_and_held_again(&w, "run-1", "run-2", &three_findings());
    send_back_delivery_review(&w.store, "run-2", &[0], "").unwrap();
    resumed_and_held_again(&w, "run-2", "run-3", &three_findings());

    let refused = send_back_delivery_review(&w.store, "run-3", &[0], "").unwrap_err();

    assert!(
        refused.contains("already sent back twice; merge or stop it"),
        "{refused}"
    );
    let recorded = w
        .store
        .events("run-3")
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "delivery_review.sent_back")
        .count();
    assert_eq!(recorded, 0);
}

#[test]
fn a_send_back_whose_resume_never_started_does_not_count_toward_the_limit() {
    // The first send back's resume never started: sending it back again is not a second one.
    let w = held("retry", &three_findings());
    send_back_delivery_review(&w.store, "run-1", &[0], "").unwrap();
    send_back_delivery_review(&w.store, "run-1", &[0], "").unwrap();
    resumed_and_held_again(&w, "run-1", "run-2", &three_findings());

    send_back_delivery_review(&w.store, "run-2", &[1], "")
        .expect("one send back was resumed, so one is left");
}

#[test]
fn a_cancelled_send_back_leaves_the_run_not_sent_back_and_does_not_count() {
    // The send back's resume was refused: the send back is cancelled, and the run is resumed some
    // other way later.
    let w = held("cancel", &three_findings());
    send_back_delivery_review(&w.store, "run-1", &[0], "").unwrap();

    orq_orchestrator::cancel_send_back(&w.store, "run-1").unwrap();

    let events = w.store.events("run-1").unwrap();
    assert!(!orq_orchestrator::sent_back_since_ending(&events));
    resumed_and_held_again(&w, "run-1", "run-2", &three_findings());
    send_back_delivery_review(&w.store, "run-2", &[0], "").unwrap();
    resumed_and_held_again(&w, "run-2", "run-3", &three_findings());
    send_back_delivery_review(&w.store, "run-3", &[1], "")
        .expect("only one send back was resumed, so one is left");
}

/// The review-delivery run's delivery review found `findings` and the run ended ready for review;
/// its CI passed, so its worktree was cleaned up (the branch is kept).
fn ready_for_review(tag: &str, findings: &Value) -> World {
    let w = world(tag, Delivery::Review);
    let mut reviewer = Answers(vec![answer("check findings", findings)]);
    run_delivery_review(
        &w.store,
        "run-1",
        &DeliveryReviewRequest::default(),
        &mut reviewer,
    )
    .unwrap();
    event(&w, "run.completed", json!({"ending": "review_ready"}));
    git(
        &w.repo,
        &["worktree", "remove", "--", w.worktree.to_str().unwrap()],
    );
    event(&w, "worktree.removed", json!({}));
    w
}

#[test]
fn a_review_delivery_ready_for_review_is_sent_back_with_the_chosen_findings() {
    // The worktree is made again when the run is resumed, which knows the repository.
    let w = ready_for_review("review", &three_findings());

    let task = send_back_delivery_review(&w.store, "run-1", &[1], "").unwrap();

    assert!(task.contains("mine.txt names no owner"), "{task}");
    assert!(!task.contains("mine.txt drops the orders"), "{task}");
    assert_eq!(sent_back_events(&w).len(), 1);
}

#[test]
fn a_review_delivery_sent_back_is_resumed_with_a_session_in_its_worktree_made_again() {
    let w = ready_for_review("resume-review", &three_findings());
    let head = git(&w.repo, &["rev-parse", "fix--COM-02"]);
    send_back_delivery_review(&w.store, "run-1", &[1], "").unwrap();

    let plan = plan_resume(&w.store, &w.repo, "repo-1", "COM-02").unwrap();

    assert_eq!(plan.from.run_id, "run-1");
    assert!(!plan.skip_implement, "a session fixes the findings");
    check_answer_reaches_session(&plan, Some("the findings")).unwrap();
    assert!(
        plan.session_why
            .contains("sent back from its delivery review"),
        "{}",
        plan.session_why
    );
    assert!(w.worktree.is_dir(), "the worktree is made again");
    assert_eq!(
        git(&w.worktree, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "fix--COM-02",
        "on the run's branch"
    );
    assert_eq!(git(&w.worktree, &["rev-parse", "HEAD"]), head);
}

#[test]
fn a_run_whose_delivery_review_did_not_stop_it_is_not_sent_back() {
    // Reviewed with findings, but the run is still going: nothing is waiting on the owner.
    let w = world("running", Delivery::MergeLocal);
    let mut reviewer = Answers(vec![answer("check findings", &three_findings())]);
    run_delivery_review(
        &w.store,
        "run-1",
        &DeliveryReviewRequest::default(),
        &mut reviewer,
    )
    .unwrap();

    let refused = send_back_delivery_review(&w.store, "run-1", &[0], "").unwrap_err();

    assert!(
        refused.contains("is not waiting on its delivery review"),
        "{refused}"
    );
    assert!(sent_back_events(&w).is_empty());
}
