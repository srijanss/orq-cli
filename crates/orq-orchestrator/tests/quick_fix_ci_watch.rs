//! The run record of a quick fix whose CI is pushed and watched: the push and CI stage events the watch writes
//! do not take the run out of "ready to merge"; what the watch found is read back from its own two events.

use orq_orchestrator::{
    check_ci_syntax, ci_files_changed, quick_fix_ci_pushed_other_head, quick_fix_ci_state,
    summarize_run, Event, RunPhase, QUICK_FIX_CI_FINISHED, QUICK_FIX_CI_STARTED, QUICK_FIX_READY,
};
use serde_json::{json, Value};

fn event(n: usize, kind: &str, stage: Option<&str>, payload: Value) -> Event {
    Event {
        schema_version: 1,
        event_id: format!("r-{n}"),
        run_id: "r".into(),
        project_id: "p".into(),
        feature_id: "f".into(),
        kind: kind.into(),
        stage: stage.map(str::to_string),
        attempt: 1,
        occurred_at: format!("2026-12-18T10:00:{n:02}Z"),
        payload,
    }
}

fn ready() -> Vec<Event> {
    vec![
        event(0, "run.started", None, json!({})),
        event(
            1,
            "run.completed",
            None,
            json!({ "ending": "needs_review", "reason": QUICK_FIX_READY }),
        ),
    ]
}

#[test]
fn a_quick_fix_stays_ready_to_merge_while_its_ci_is_pushed_and_watched() {
    let mut events = ready();
    events.push(event(
        2,
        QUICK_FIX_CI_STARTED,
        None,
        json!({ "head_sha": "h1" }),
    ));
    events.push(event(3, "stage.started", Some("push"), json!({})));
    events.push(event(4, "stage.completed", Some("push"), json!({})));
    events.push(event(5, "stage.started", Some("ci"), json!({})));
    assert_eq!(summarize_run(&events).phase, RunPhase::NeedsReview);
    events.push(event(6, "stage.failed", Some("ci"), json!({})));
    events.push(event(
        7,
        QUICK_FIX_CI_FINISHED,
        None,
        json!({ "result": "failed", "head_sha": "h1", "failing": ["test"], "log_tail": "boom" }),
    ));
    let summary = summarize_run(&events);
    assert_eq!(summary.phase, RunPhase::NeedsReview);
    assert_eq!(summary.reason.as_deref(), Some(QUICK_FIX_READY));

    // A stage event outside a watch still means the run is working again.
    events.push(event(8, "stage.started", Some("implement"), json!({})));
    assert_eq!(summarize_run(&events).phase, RunPhase::Running);
}

#[test]
fn the_watch_is_read_back_at_the_head_it_ran_at() {
    let mut events = ready();
    assert_eq!(quick_fix_ci_state(&events, "h1").state, "not_pushed");
    events.push(event(
        2,
        QUICK_FIX_CI_STARTED,
        None,
        json!({ "head_sha": "h1" }),
    ));
    assert_eq!(quick_fix_ci_state(&events, "h1").state, "watching");
    events.push(event(
        3,
        QUICK_FIX_CI_FINISHED,
        None,
        json!({ "result": "failed", "head_sha": "h1", "failing": ["test"], "log_tail": "boom" }),
    ));
    let failed = quick_fix_ci_state(&events, "h1");
    assert_eq!(failed.state, "failed");
    assert_eq!(failed.failing, ["test"]);
    assert_eq!(failed.log_tail, "boom");
    // A new commit makes what the watch found at the old head say nothing.
    assert_eq!(quick_fix_ci_state(&events, "h2").state, "not_pushed");
}

#[test]
fn a_pipeline_is_watched_only_for_the_commit_that_was_checked() {
    assert_eq!(quick_fix_ci_pushed_other_head("h1", "h1"), None);
    let why = quick_fix_ci_pushed_other_head("h1", "h2").expect("another commit was pushed");
    assert!(why.contains("h1") && why.contains("h2"), "{why}");
    assert!(why.contains("push it again"), "{why}");
}

#[test]
fn ci_files_are_the_ones_ci_wait_recognises_and_a_broken_one_is_named_before_any_push() {
    let names: Vec<String> = [
        "src/main.rs",
        ".gitlab-ci.yml",
        ".github/workflows/test.yml",
        "docs/.gitlab-ci.yml",
    ]
    .map(str::to_string)
    .to_vec();
    assert_eq!(
        ci_files_changed(&names),
        [".gitlab-ci.yml", ".github/workflows/test.yml"]
    );

    let dir = orq_test_support::process_temp_dir().join("quick-fix-ci-syntax");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let files = vec![".gitlab-ci.yml".to_string()];
    let write = |text: &str| std::fs::write(dir.join(".gitlab-ci.yml"), text).unwrap();

    write("test:\n  script: [cargo test, cargo clippy]\n  only: ['main', \"dev\"]\n");
    assert_eq!(check_ci_syntax(&dir, &files), Ok(()));
    write("test:\n  script: |\n    echo \"it's [fine\n    echo '{'\nbuild:\n  script: [a, b]\n");
    assert_eq!(check_ci_syntax(&dir, &files), Ok(()));
    write("test:\n  script:\n    - echo \"a [b\"\n    - cargo test # [x\n");
    assert_eq!(check_ci_syntax(&dir, &files), Ok(()));

    write("test:\n  script: [cargo test\nbuild:\n  script: [a]\n");
    let broken = check_ci_syntax(&dir, &files).unwrap_err();
    assert!(
        broken.contains(".gitlab-ci.yml") && broken.contains("line 2"),
        "{broken}"
    );
    write("test:\n\tscript: [a]\n");
    assert!(check_ci_syntax(&dir, &files).unwrap_err().contains("tab"));
    write("test:\n  script: \"cargo test\n");
    assert!(check_ci_syntax(&dir, &files)
        .unwrap_err()
        .contains("not closed"));
}
