//! The feature detail page follows the design system. Improve draft moves a draft forward, so it is a primary
//! button; Edit is a plain secondary button with its pencil. The checkboxes for Depends on and Queue once approved
//! are `settings-check` rows, the box and its text on one line, not pills.

use crate::web_deps;

use serde_json::{json, Value};
use std::process::Command;

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";
const SELECTORS: [&str; 7] = [
    ".feature-detail-actions button.primary-button[data-improve-draft]",
    ".feature-detail-actions button.secondary-button[data-feature-edit] > svg",
    "[data-field-depends]",
    "label.settings-check > [data-field-depends]",
    ".depends-option",
    "[data-queue-when-approved]",
    "label.settings-check > [data-queue-when-approved]",
];

fn feature(name: &str, status: &str) -> Value {
    json!({"name": name, "description": null, "status": status, "depends_on": [], "recorded_at": null})
}

fn ledger(features: Vec<Value>) -> Value {
    json!({"status": 200, "json": {"features": features, "remote_actions": true}})
}

fn projects() -> Value {
    json!({"status": 200, "json": {"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]}})
}

fn todos(items: Vec<Value>) -> Value {
    json!({"status": 200, "json": {"todos": items, "remote_actions": true}})
}

fn run(url: &str, responses: Vec<Value>, todo: Vec<Value>, steps: Vec<Value>) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let dir = env!("CARGO_MANIFEST_DIR");
    let mut all = vec![json!({"submit": TOKEN})];
    all.extend(steps);
    let scenario = json!({"url": url, "responses": responses, "todo": todo, "steps": all, "selectors": SELECTORS});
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
    Some(serde_json::from_slice(&output.stdout).unwrap())
}

fn count(frame: &Value, selector: &str) -> u64 {
    frame["settled"]["matches"][selector]
        .as_u64()
        .unwrap_or_else(|| panic!("{selector} not asked for"))
}

fn last(out: &Value) -> &Value {
    out["frames"].as_array().unwrap().last().unwrap()
}

#[test]
fn detail_actions_follow_the_design_system() {
    let runs =
        json!({"status": 200, "json": {"runs": [], "next_cursor": null, "total": 0, "running": 0}});
    let todo = vec![
        todos(vec![]),
        json!({"status": 200, "json": {"queue_when_approved": false}}),
    ];
    let Some(out) = run(
        "/projects/alpha/features/sketch",
        vec![ledger(vec![feature("sketch", "draft")]), runs, projects()],
        todo,
        vec![],
    ) else {
        return;
    };
    let frame = last(&out);
    assert_eq!(
        count(frame, SELECTORS[0]),
        1,
        "Improve draft is a primary button: {out}"
    );
    assert_eq!(
        count(frame, SELECTORS[1]),
        1,
        "Edit is a secondary button with its icon: {out}"
    );
}

#[test]
fn depends_checkboxes_are_settings_check_rows() {
    let features = (1..=5)
        .map(|n| feature(&format!("f{n}"), "pending"))
        .collect();
    let Some(out) = run(
        "/projects/alpha/features",
        vec![ledger(features), projects()],
        vec![todos(vec![])],
        vec![json!({"click": "[data-feature-add]"})],
    ) else {
        return;
    };
    let frame = last(&out);
    assert_eq!(
        count(frame, SELECTORS[2]),
        5,
        "every feature is offered: {out}"
    );
    assert_eq!(
        count(frame, SELECTORS[3]),
        5,
        "each box sits in a settings-check row: {out}"
    );
    assert_eq!(count(frame, SELECTORS[4]), 0, "no pill is left: {out}");
}

#[test]
fn queue_option_is_a_settings_check_row() {
    let item = json!({"id": 7, "name": "Fix the thing", "description": "about it", "created_at": 100, "updated_at": 100, "version": 3});
    let steps = vec![
        json!({"click": "[data-todo-move]"}),
        json!({"click": "[data-add-target]"}),
        json!({"click": ".feature-modal [data-project-choice=alpha]"}),
    ];
    let Some(out) = run(
        "/todos",
        vec![projects(), ledger(vec![feature("f1", "pending")])],
        vec![todos(vec![item])],
        steps,
    ) else {
        return;
    };
    let frame = last(&out);
    assert_eq!(
        count(frame, SELECTORS[5]),
        1,
        "the queue option is offered: {out}"
    );
    assert_eq!(
        count(frame, SELECTORS[6]),
        1,
        "it sits in a settings-check row: {out}"
    );
    assert_eq!(count(frame, SELECTORS[4]), 0, "no pill is left: {out}");
}
