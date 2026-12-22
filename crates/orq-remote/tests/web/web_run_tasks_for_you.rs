//! A run whose sessions left tasks for a person shows them under "For you" on its page, whatever
//! state it ended in; a run with none shows no such list.

use crate::web_deps::{self, count, last, projects, texts, TOKEN};

use serde_json::{json, Value};

fn open_run(tasks: Option<Value>) -> Option<Value> {
    let mut run = json!({"run_id": "run-1", "feature": "login", "target_branch": "main", "state": "merged", "stage": "merge", "delivery": "merge_local", "started_at": "2026-11-16T15:05:49Z", "updated_at": "2026-11-16T15:35:11Z"});
    if let Some(tasks) = tasks {
        run["tasks_for_you"] = tasks;
    }
    let events = json!([{"event_id": "e0", "kind": "stage.started", "stage": "implement_and_review", "attempt": 1, "occurred_at": "2026-11-16T15:27:21Z"}]);
    let page = json!({"status": 200, "json": {"run": run, "events": events, "next_cursor": null}});
    let selectors = ["[data-tasks-for-you]", "[data-task-for-you]"];
    let scenario = json!({"url": "/projects/alpha/orchestrations/run-1", "responses": [page, projects()], "steps": [{"submit": TOKEN}], "selectors": selectors});
    web_deps::run(scenario).map(|out| last(&out).clone())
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
