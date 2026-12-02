//! A draft's editor shows the implementer effort and model the feature asks for and edits them: a changed one
//! is sent, one emptied is sent empty so the save clears it. A pending feature's editor offers them too.

use crate::web_deps;

use serde_json::{json, Value};
use std::process::Command;

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";
const SELECTORS: [&str; 3] = [
    "[data-field-effort]",
    "[data-field-model]",
    "[data-field-description]",
];

fn run(scenario: Value) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let dir = env!("CARGO_MANIFEST_DIR");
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

/// The page of `feature` (whose fields are `fields`), with `steps` after signing in and opening Edit.
fn edit(feature: &str, fields: Value, extra: Vec<Value>, steps: Vec<Value>) -> Option<Value> {
    let entry = |name: &str, status: &str| json!({"name": name, "description": null, "status": status, "depends_on": [], "recorded_at": null});
    let ledger = json!({"status": 200, "json": {"features": [entry("sketch", "draft"), entry("next-one", "pending")], "remote_actions": true}});
    let runs =
        json!({"status": 200, "json": {"runs": [], "next_cursor": null, "total": 0, "running": 0}});
    let projects = json!({"status": 200, "json": {"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 2, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]}});
    let mut responses = vec![
        ledger,
        runs,
        projects,
        json!({"status": 200, "json": {"fields": fields, "version": "v1"}}),
    ];
    responses.extend(extra);
    let mut all = vec![
        json!({"submit": TOKEN}),
        json!({"click": "[data-feature-edit]"}),
    ];
    all.extend(steps);
    run(
        json!({"url": format!("/projects/alpha/features/{feature}"), "responses": responses, "steps": all, "selectors": SELECTORS}),
    )
}

fn fields(name: &str, effort: Value, model: Value) -> Value {
    json!({"name": name, "description": null, "depends_on": [], "parallelizable": null, "test_file": null, "target_files": [], "kind": "tdd", "effort": effort, "model": model})
}

fn frame(out: &Value, at: usize) -> &Value {
    &out["frames"][at]["settled"]
}

fn last(out: &Value) -> &Value {
    &out["frames"].as_array().unwrap().last().unwrap()["settled"]
}

fn input_values(settled: &Value) -> Vec<String> {
    settled["inputs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|input| input["value"].as_str())
        .map(String::from)
        .collect()
}

#[test]
fn a_draft_s_editor_shows_and_edits_the_effort_and_model() {
    let saved = json!({"status": 200, "json": {"feature": "sketch"}});
    let steps = vec![
        json!({"set": "[data-field-effort]", "value": ""}),
        json!({"set": "[data-field-model]", "value": "sonnet"}),
        json!({"click": "[data-feature-save]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = edit(
        "sketch",
        fields("sketch", json!("high"), json!("opus")),
        vec![saved],
        steps,
    ) else {
        return;
    };
    let opened = frame(&out, 2);
    assert_eq!(opened["matches"]["[data-field-effort]"], 1, "{out}");
    assert_eq!(opened["matches"]["[data-field-model]"], 1, "{out}");
    let shown = input_values(opened);
    assert!(
        shown.contains(&"high".to_string()) && shown.contains(&"opus".to_string()),
        "{shown:?}"
    );
    let posts: Vec<&Value> = out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["method"] == "POST")
        .collect();
    assert_eq!(posts.len(), 1, "{out}");
    let body: Value = serde_json::from_str(posts[0]["body"].as_str().unwrap()).unwrap();
    assert_eq!(
        body,
        json!({"fields": {"effort": "", "model": "sonnet"}, "version": "v1"})
    );
}

#[test]
fn a_pending_feature_s_editor_offers_the_effort_and_model() {
    let Some(out) = edit(
        "next-one",
        fields("next-one", json!(null), json!(null)),
        vec![],
        vec![],
    ) else {
        return;
    };
    assert_eq!(
        last(&out)["matches"]["[data-field-description]"],
        1,
        "the editor is open: {out}"
    );
    assert_eq!(last(&out)["matches"]["[data-field-effort]"], 1, "{out}");
    assert_eq!(last(&out)["matches"]["[data-field-model]"], 1, "{out}");
}
