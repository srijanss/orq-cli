//! Which stopped runs take an answer on resume although their session finished cleanly: only one
//! that failed or blocked with its last wait on CI ending in failing checks.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use orq_orchestrator::{check_answer_reaches_session, plan_resume, Event, RunRecord, RunStore};
use serde_json::{json, Value};

const REFUSAL: &str = "this run's session already finished cleanly; an answer cannot reach it";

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
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit(dir: &Path, file: &str, message: &str) {
    fs::write(dir.join(file), message).unwrap();
    git(dir, &["add", file]);
    git(dir, &["commit", "-q", "-m", message]);
}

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
    let root = orq_test_support::process_temp_dir()
        .join(format!("orq-resume-answer-ci-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    commit(&repo, "a.txt", "base");
    let worktree = repo.join(".claude/worktrees/fix--F");
    fs::create_dir_all(worktree.parent().unwrap()).unwrap();
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "fix--F",
            worktree.to_str().unwrap(),
        ],
    );
    let base_sha = git(&repo, &["rev-parse", "main"]);
    commit(&worktree, "work.txt", "the work");
    if ending == "needs_review" {
        // A run waiting on a review decision resumes only from the review it left open.
        let head = git(&worktree, &["rev-parse", "HEAD"]);
        let scope = format!("review:{base_sha}");
        let finding = json!({
            "id": "leak", "severity": "high", "file": "src/lib.rs", "line": 7, "category": "bugs",
            "claim": "claim of leak", "suggestion": "fix it", "status": "open", "reviewer": "pi", "model": "m",
        });
        let round = json!({
            "start": base_sha, "head": head, "reviewer": "pi", "model": "m", "findings": [finding.clone()],
            "round": 3, "recordedAt": "2026-12-08T09:00:00+00:00",
        });
        fs::write(
            worktree.join(".tdd-review-rounds.json"),
            json!({ &scope: [round] }).to_string(),
        )
        .unwrap();
        fs::write(
            worktree.join(".tdd-review-findings.json"),
            json!({ &scope: [finding] }).to_string(),
        )
        .unwrap();
    }
    let store = RunStore::new(&root.join("state"));
    let record = RunRecord {
        delivery: Default::default(),
        run_id: "run-1".to_string(),
        project_id: "repo-1".to_string(),
        feature_id: "F".to_string(),
        remote: "origin".to_string(),
        provider: "gitlab".to_string(),
        target_branch: "main".to_string(),
        base_sha,
        branch: "fix--F".to_string(),
        worktree,
        repository: "https://gitlab.example/o/r".to_string(),
        profiles: BTreeMap::new(),
    };
    store.create(&record).unwrap();
    let session = "implement_and_review";
    let mut events: Vec<After> = vec![
        ("run.started", None, json!({})),
        ("stage.started", Some(session), json!({})),
        ("stage.completed", Some(session), json!({})),
    ];
    events.extend(after.iter().cloned());
    events.push((
        "run.completed",
        None,
        json!({ "ending": ending, "reason": "the run stopped" }),
    ));
    for (n, (kind, stage, payload)) in events.into_iter().enumerate() {
        store
            .append_event(&Event {
                schema_version: 1,
                event_id: format!("run-1-{n}"),
                run_id: record.run_id.clone(),
                project_id: record.project_id.clone(),
                feature_id: record.feature_id.clone(),
                kind: kind.to_string(),
                stage: stage.map(str::to_string),
                attempt: 1,
                occurred_at: format!("2026-12-08T10:00:{n:02}Z"),
                payload,
            })
            .unwrap();
    }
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
