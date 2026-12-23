//! A session that changed files outside its features' files names them under its step on the Timeline,
//! behind one line that opens to list them; a step with none shows no such line.

use crate::web_deps::{self, count, last, projects, texts, with_token};

use serde_json::{json, Value};

fn open_run(events: Value, steps: Vec<Value>) -> Option<Value> {
    let run = json!({"run_id": "run-1", "feature": "login", "target_branch": "main", "state": "completed", "stage": "implement_and_review", "started_at": "2026-11-16T15:05:49Z", "updated_at": "2026-11-16T15:35:11Z"});
    let page = json!({"status": 200, "json": {"run": run, "events": events, "next_cursor": null}});
    let selectors = ["[data-step-undeclared]", ".run-step [data-step-undeclared]"];
    let scenario = json!({"url": "/projects/alpha/orchestrations/run-1", "responses": [page, projects()], "steps": with_token(steps), "selectors": selectors});
    web_deps::run(scenario).map(|out| last(&out).clone())
}

fn implement_events(files: Option<Value>) -> Value {
    let mut list = vec![
        json!({"event_id": "e0", "kind": "stage.started", "stage": "implement_and_review", "attempt": 1, "occurred_at": "2026-11-16T15:27:21Z"}),
    ];
    list.push(json!({"event_id": "e1", "kind": "stage.completed", "stage": "implement_and_review", "attempt": 1, "occurred_at": "2026-11-16T15:35:07Z"}));
    if let Some(files) = files {
        list.push(json!({"event_id": "e2", "kind": "session.undeclared_files", "stage": "implement_and_review", "attempt": 1, "occurred_at": "2026-11-16T15:35:08Z", "undeclared_files": files}));
    }
    Value::Array(list)
}

#[test]
fn an_implement_step_names_each_file_changed_outside_its_features_files() {
    let opened = vec![json!({"click": "[data-step-undeclared-toggle]"})];
    let Some(frame) = open_run(
        implement_events(Some(json!(["src/other.rs", "fixed.txt", 7]))),
        opened,
    ) else {
        return;
    };
    let texts = texts(&frame);
    for line in [
        "Changed outside its features' files: 2 files",
        "src/other.rs",
        "fixed.txt",
    ] {
        assert!(texts.iter().any(|t| t == line), "{line}: {texts:?}");
    }
    assert_eq!(
        count(&frame, ".run-step [data-step-undeclared]"),
        2,
        "{frame}"
    );
    assert_eq!(
        count(&frame, "[data-step-undeclared]"),
        2,
        "only the Timeline step lists them: {frame}"
    );
}

#[test]
fn a_step_with_no_undeclared_file_has_no_such_line() {
    let Some(frame) = open_run(implement_events(None), vec![]) else {
        return;
    };
    assert_eq!(count(&frame, "[data-step-undeclared]"), 0, "{frame}");
    assert!(
        !texts(&frame)
            .iter()
            .any(|t| t.starts_with("Changed outside")),
        "{:?}",
        texts(&frame)
    );
}
