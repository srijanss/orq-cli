//! Files whose formatting orq undid after a session, outside its features' files, are listed under
//! the step on the Timeline with the files the session changed outside them, each marked as undone.

use crate::web_deps::{self, count, last, projects, texts, with_token};

use serde_json::{json, Value};

fn open_run(events: Value, steps: Vec<Value>) -> Option<Value> {
    let run = json!({"run_id": "run-1", "feature": "login", "target_branch": "main", "state": "completed", "stage": "implement_and_review", "started_at": "2026-11-16T15:05:49Z", "updated_at": "2026-11-16T15:35:11Z"});
    let page = json!({"status": 200, "json": {"run": run, "events": events, "next_cursor": null}});
    let selectors = [
        "[data-step-undeclared]",
        "[data-step-format-reverted]",
        ".run-step [data-step-format-reverted]",
    ];
    let scenario = json!({"url": "/projects/alpha/orchestrations/run-1", "responses": [page, projects()], "steps": with_token(steps), "selectors": selectors});
    web_deps::run(scenario).map(|out| last(&out).clone())
}

fn implement_events(undeclared: Option<Value>, reverted: Value) -> Value {
    let mut list = vec![
        json!({"event_id": "e0", "kind": "stage.started", "stage": "implement_and_review", "attempt": 1, "occurred_at": "2026-11-16T15:27:21Z"}),
    ];
    list.push(json!({"event_id": "e1", "kind": "stage.completed", "stage": "implement_and_review", "attempt": 1, "occurred_at": "2026-11-16T15:35:07Z"}));
    list.push(json!({"event_id": "e2", "kind": "session.format_reverted", "stage": "implement_and_review", "attempt": 1, "occurred_at": "2026-11-16T15:35:08Z", "format_reverted": reverted}));
    if let Some(files) = undeclared {
        list.push(json!({"event_id": "e3", "kind": "session.undeclared_files", "stage": "implement_and_review", "attempt": 1, "occurred_at": "2026-11-16T15:35:09Z", "undeclared_files": files}));
    }
    Value::Array(list)
}

#[test]
fn an_implement_step_lists_the_files_whose_formatting_was_undone_with_the_undeclared_ones() {
    let opened = vec![json!({"click": "[data-step-undeclared-toggle]"})];
    let events = implement_events(Some(json!(["src/real.rs"])), json!(["src/fmt.rs", 7]));
    let Some(frame) = open_run(events, opened) else {
        return;
    };
    let texts = texts(&frame);
    for line in [
        "Changed outside its features' files: 2 files",
        "src/real.rs",
        "src/fmt.rs (formatting undone)",
    ] {
        assert!(texts.iter().any(|t| t == line), "{line}: {texts:?}");
    }
    assert_eq!(count(&frame, "[data-step-undeclared]"), 1, "{frame}");
    assert_eq!(
        count(&frame, ".run-step [data-step-format-reverted]"),
        1,
        "{frame}"
    );
    assert_eq!(
        count(&frame, "[data-step-format-reverted]"),
        1,
        "only the Timeline step lists them: {frame}"
    );
}
