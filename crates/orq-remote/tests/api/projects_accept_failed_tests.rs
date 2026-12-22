//! The run page's data names a failed Accept's log and the tests it failed, each with its output, and a failed
//! verify gate's failure carries the same list, all redacted.

use crate::support::{
    plain_provider, project_id, read_ok, run_event, run_record, setup_with_project as setup, Setup,
};

use orq_orchestrator::RunStore;
use serde_json::{json, Value};

const TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";

/// A run with the given events, each `(kind, stage, payload)`, a second apart.
fn add_run(s: &Setup, run: &str, events: &[(&str, Option<&str>, Value)]) {
    let store = RunStore::new(&s.roots.state);
    let record = run_record(&s.scan, &project_id(&s.scan.join("alpha")), run);
    store.create(&record).unwrap();
    for (n, (kind, stage, payload)) in events.iter().enumerate() {
        let at = format!("2026-11-01T10:00:0{n}Z");
        store
            .append_event(&run_event(&record, n, kind, *stage, &at, payload.clone()))
            .unwrap();
    }
}

fn run_page(s: &Setup, run: &str) -> Value {
    let path = format!("/api/projects/alpha/runs/{run}");
    read_ok(&s.roots, &plain_provider(s), &path)
}

fn failed_tests() -> Value {
    json!([
        { "name": "store saves", "output": format!("sent {TOKEN}\n  left: 1\n right: 2") },
        { "name": "queue orders", "output": "the queue was empty" },
    ])
}

#[test]
fn a_failed_accept_names_its_log_file_and_lists_its_failed_tests_redacted() {
    let s = setup("accept-failed-tests");
    let log = s.roots.state.join("logs").join("r-1").join("accept-2.log");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, "the whole output\n").unwrap();
    let failed = json!({ "reason": "2 tests failed: store saves, queue orders", "output": "tail", "log": log.to_str().unwrap(), "failed_tests": failed_tests(), "failed_tests_more": 3 });
    add_run(
        &s,
        "r-1",
        &[
            ("run.started", None, json!({})),
            ("run.failed", None, json!({})),
            ("run.accept_started", None, json!({})),
            ("run.accept_failed", None, failed),
        ],
    );

    let page = run_page(&s, "r-1");

    let failure = &page["run"]["accept_failure"];
    assert_eq!(failure["log"], "accept-2.log", "{failure}");
    assert_eq!(failure["failed_tests"][0]["name"], "store saves");
    assert_eq!(failure["failed_tests"][1]["output"], "the queue was empty");
    assert_eq!(failure["failed_tests_more"], 3);
    assert!(!failure.to_string().contains(TOKEN), "{failure}");
    assert!(
        failure["failed_tests"][0]["output"]
            .as_str()
            .unwrap()
            .contains("right: 2"),
        "{failure}"
    );
}

#[test]
fn an_accept_log_outside_the_runs_own_logs_is_not_named() {
    let s = setup("accept-failed-elsewhere");
    let failed =
        json!({ "reason": "x exited with status 1", "output": "tail", "log": "/etc/passwd" });
    add_run(
        &s,
        "r-1",
        &[
            ("run.started", None, json!({})),
            ("run.failed", None, json!({})),
            ("run.accept_started", None, json!({})),
            ("run.accept_failed", None, failed),
        ],
    );

    let failure = run_page(&s, "r-1")["run"]["accept_failure"].clone();

    assert!(failure["log"].is_null(), "{failure}");
    assert_eq!(failure["failed_tests"], json!([]), "{failure}");
}

#[test]
fn a_failed_verify_gate_lists_its_failed_tests_redacted() {
    let s = setup("gate-failed-tests");
    let failed = json!({ "reason": "gate step 1 (cargo) exited with status 100", "exit_code": 100, "failed_tests": failed_tests(), "failed_tests_more": 0 });
    add_run(
        &s,
        "r-1",
        &[
            ("run.started", None, json!({})),
            ("stage.started", Some("verify"), json!({})),
            ("stage.failed", Some("verify"), failed),
        ],
    );

    let page = run_page(&s, "r-1");

    let event = page["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["kind"] == "stage.failed")
        .unwrap()
        .clone();
    let failure = &event["failure"];
    assert_eq!(
        failure["failed_tests"][1]["name"], "queue orders",
        "{failure}"
    );
    assert_eq!(failure["failed_tests_more"], 0);
    assert!(!failure.to_string().contains(TOKEN), "{failure}");
}
