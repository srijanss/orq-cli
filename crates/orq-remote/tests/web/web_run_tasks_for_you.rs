//! A run whose sessions left tasks for a person shows them under "For you" on its page, whatever
//! state it ended in; a run with none shows no such list.

use crate::web_deps;

use serde_json::{json, Value};
use std::process::Command;

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";

fn projects() -> Value {
    json!({"status": 200, "json": {"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]}})
}

fn open_run(tasks: Option<Value>) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let mut run = json!({"run_id": "run-1", "feature": "login", "target_branch": "main", "state": "merged", "stage": "merge", "delivery": "merge_local", "started_at": "2026-11-16T15:05:49Z", "updated_at": "2026-11-16T15:35:11Z"});
    if let Some(tasks) = tasks {
        run["tasks_for_you"] = tasks;
    }
    let events = json!([{"event_id": "e0", "kind": "stage.started", "stage": "implement_and_review", "attempt": 1, "occurred_at": "2026-11-16T15:27:21Z"}]);
    let page = json!({"status": 200, "json": {"run": run, "events": events, "next_cursor": null}});
    let dir = env!("CARGO_MANIFEST_DIR");
    let selectors = ["[data-tasks-for-you]", "[data-task-for-you]"];
    let scenario = json!({"url": "/projects/alpha/orchestrations/run-1", "responses": [page, projects()], "steps": [{"submit": TOKEN}], "selectors": selectors});
    let output = Command::new("node")
        .arg(format!("{dir}/tests/web_react_harness.mjs"))
        .arg(format!("{dir}/web/app.react.js"))
        .arg(scenario.to_string())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let out: Value = serde_json::from_slice(&output.stdout).unwrap();
    Some(out["frames"].as_array().unwrap().last().unwrap().clone())
}

fn texts(frame: &Value) -> Vec<String> {
    frame["settled"]["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .map(String::from)
        .collect()
}

fn count(frame: &Value, selector: &str) -> u64 {
    frame["settled"]["matches"][selector]
        .as_u64()
        .unwrap_or_else(|| panic!("{selector} not counted"))
}

#[test]
fn a_merged_run_lists_each_task_left_for_a_person_under_for_you() {
    let Some(frame) = open_run(Some(json!([
        "check the payment page on staging",
        7,
        "tell support"
    ]))) else {
        return;
    };
    let texts = texts(&frame);
    for line in [
        "For you",
        "check the payment page on staging",
        "tell support",
    ] {
        assert!(texts.iter().any(|t| t == line), "{line}: {texts:?}");
    }
    assert_eq!(count(&frame, "[data-tasks-for-you]"), 1, "{frame}");
    assert_eq!(count(&frame, "[data-task-for-you]"), 2, "{frame}");
}

#[test]
fn a_run_with_no_task_for_a_person_has_no_for_you_list() {
    let Some(frame) = open_run(None) else { return };
    assert_eq!(count(&frame, "[data-tasks-for-you]"), 0, "{frame}");
}
