//! A gate whose tests passed only on a retry says which, on the run page: a `gate.flaky_tests` event carries
//! each test's name and the retry it passed on, and nothing else of its payload.

use crate::support::{self, git_repo, plain_provider, read_ok, setup, Setup};

use serde_json::{json, Value};

fn add_run(s: &Setup, run: &str, project: &str, events: &[(&str, Value)]) {
    support::add_run(s, run, project, Some("verify"), events);
}

fn ask(s: &Setup, path: &str) -> Value {
    read_ok(&s.roots, &plain_provider(s), path)
}

#[test]
fn a_flaky_gate_event_lists_each_test_and_its_retry_and_no_other_event_has_them() {
    let s = setup("gate-flaky-shown");
    let alpha = git_repo(&s.scan, "alpha");
    let project = orq_git::project_id(&orq_git::resolve_project(&alpha).unwrap());
    let flaky = json!({"tests": [
        {"name": "orq-cli::pipeline two_runs_in_one_second", "retry": 1, "log": "/home/someone/.local/state/orq/gate.log"},
        {"name": 7, "retry": 1},
        {"name": "orq-core::store a_slow_lock", "retry": "two"},
    ], "secret": "token-0123"});
    add_run(
        &s,
        "r-1",
        &project,
        &[
            ("stage.started", json!({})),
            ("gate.flaky_tests", flaky),
            ("stage.completed", json!({"exit_code": 0})),
        ],
    );

    let page = ask(&s, "/api/projects/alpha/runs/r-1");

    let events = page["events"].as_array().unwrap();
    let event = events
        .iter()
        .find(|event| event["kind"] == "gate.flaky_tests")
        .unwrap();
    assert_eq!(
        event["flaky_tests"],
        json!([
            {"name": "orq-cli::pipeline two_runs_in_one_second", "retry": 1},
            {"name": "orq-core::store a_slow_lock", "retry": null},
        ]),
        "{page}"
    );
    assert!(
        !page.to_string().contains("token-0123") && !page.to_string().contains("gate.log"),
        "{page}"
    );
    assert!(
        events
            .iter()
            .filter(|event| event["kind"] != "gate.flaky_tests")
            .all(|event| event.get("flaky_tests").is_none()),
        "{page}"
    );
}
