//! Tasks a session left for a person in its finish marker are on the run page: the run carries each
//! task (redacted) from its `session.tasks_for_you` events, once, in the order recorded.

use crate::support::{self, git_repo, plain_provider, read_ok, setup, Setup};

use serde_json::{json, Value};

fn add_run(s: &Setup, run: &str, project: &str, events: &[(&str, Value)]) {
    support::add_run(s, run, project, Some("implement_and_review"), events);
}

fn ask(s: &Setup, path: &str) -> Value {
    read_ok(&s.roots, &plain_provider(s), path)
}

#[test]
fn the_run_lists_each_task_its_sessions_left_for_a_person_once_and_redacted() {
    let s = setup("tasks-for-you-shown");
    let alpha = git_repo(&s.scan, "alpha");
    let project = orq_git::project_id(&orq_git::resolve_project(&alpha).unwrap());
    let first = json!({"tasks": ["check the payment page on staging", 7, "rotate ghp_0123456789abcdefghij0123"]});
    let second = json!({"tasks": ["check the payment page on staging", "tell support"]});
    add_run(
        &s,
        "r-1",
        &project,
        &[
            ("stage.started", json!({})),
            ("session.tasks_for_you", first),
            ("stage.completed", json!({"exit_code": 0})),
            ("session.tasks_for_you", second),
        ],
    );

    let page = ask(&s, "/api/projects/alpha/runs/r-1");

    assert_eq!(
        page["run"]["tasks_for_you"],
        json!([
            "check the payment page on staging",
            "rotate [REDACTED]",
            "tell support"
        ]),
        "{page}"
    );
    assert!(!page.to_string().contains("ghp_0123"), "{page}");
}

#[test]
fn a_run_resumed_past_its_implement_stage_lists_the_tasks_of_the_run_it_resumed() {
    let s = setup("tasks-for-you-resumed");
    let alpha = git_repo(&s.scan, "alpha");
    let project = orq_git::project_id(&orq_git::resolve_project(&alpha).unwrap());
    add_run(
        &s,
        "r-0",
        &project,
        &[
            ("stage.started", json!({})),
            (
                "session.tasks_for_you",
                json!({"tasks": ["check the payment page on staging"]}),
            ),
            ("stage.completed", json!({"exit_code": 0})),
        ],
    );
    add_run(
        &s,
        "r-1",
        &project,
        &[("stage.completed", json!({"resumed_from": "r-0"}))],
    );

    let page = ask(&s, "/api/projects/alpha/runs/r-1");

    assert_eq!(
        page["run"]["tasks_for_you"],
        json!(["check the payment page on staging"]),
        "{page}"
    );
}

#[test]
fn a_run_with_no_task_for_a_person_has_no_list() {
    let s = setup("tasks-for-you-none");
    let alpha = git_repo(&s.scan, "alpha");
    let project = orq_git::project_id(&orq_git::resolve_project(&alpha).unwrap());
    add_run(
        &s,
        "r-1",
        &project,
        &[
            ("stage.started", json!({})),
            ("stage.completed", json!({"exit_code": 0})),
        ],
    );

    let page = ask(&s, "/api/projects/alpha/runs/r-1");

    assert!(page["run"].get("tasks_for_you").is_none(), "{page}");
}
