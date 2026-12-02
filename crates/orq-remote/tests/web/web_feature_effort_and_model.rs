//! A feature's page says which implementer works it (its own model and effort, else the project's default marked
//! as such), and the editor offers the effort and model on a draft and on a pending feature, never on a running or
//! finished one. A value the server refuses shows its reason and the editor stays open.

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

/// The ledger as the server lists it: `feature` with the given status, effort and model, and the project's
/// default implementer on the entry.
fn ledger(feature: &str, status: &str, effort: Value, model: Value, default: Value) -> Value {
    let entry = json!({"name": feature, "description": null, "status": status, "depends_on": [], "recorded_at": null, "effort": effort, "model": model, "implementer_default": default});
    json!({"status": 200, "json": {"features": [entry], "remote_actions": true}})
}

fn runs() -> Value {
    json!({"status": 200, "json": {"runs": [], "next_cursor": null, "total": 0, "running": 0}})
}

fn projects() -> Value {
    json!({"status": 200, "json": {"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]}})
}

fn fields(feature: &str, effort: Value, model: Value) -> Value {
    json!({"status": 200, "json": {"fields": {"name": feature, "description": null, "depends_on": [], "parallelizable": null, "test_file": null, "target_files": [], "kind": "tdd", "effort": effort, "model": model}, "version": "v1"}})
}

/// The feature's page after signing in, then `extra` responses and `steps`.
fn page(ledger: Value, feature: &str, extra: Vec<Value>, steps: Vec<Value>) -> Option<Value> {
    let mut responses = vec![ledger, runs(), projects()];
    responses.extend(extra);
    let mut all = vec![json!({"submit": TOKEN})];
    all.extend(steps);
    run(
        json!({"url": format!("/projects/alpha/features/{feature}"), "responses": responses, "steps": all, "selectors": SELECTORS}),
    )
}

fn texts(frame: &Value) -> Vec<String> {
    frame["settled"]["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|text| text.as_str())
        .map(String::from)
        .collect()
}

fn last(out: &Value) -> &Value {
    out["frames"].as_array().unwrap().last().unwrap()
}

fn count(frame: &Value, selector: &str) -> u64 {
    frame["settled"]["matches"][selector].as_u64().unwrap()
}

fn input_values(frame: &Value) -> Vec<String> {
    frame["settled"]["inputs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|input| input["value"].as_str())
        .map(String::from)
        .collect()
}

fn posts(out: &Value) -> Vec<Value> {
    out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|request| request["method"] == "POST")
        .cloned()
        .collect()
}

fn default_implementer() -> Value {
    json!({"model": "claude-opus-5-5", "effort": "medium"})
}

#[test]
fn a_feature_that_sets_its_effort_and_model_shows_them_as_they_are() {
    let Some(out) = page(
        ledger(
            "sketch",
            "draft",
            json!("high"),
            json!("claude-sonnet-5-5"),
            default_implementer(),
        ),
        "sketch",
        vec![],
        vec![],
    ) else {
        return;
    };
    assert!(
        texts(last(&out))
            .iter()
            .any(|text| text == "Implementer: claude-sonnet-5-5, effort high"),
        "{out}"
    );
}

#[test]
fn a_feature_that_sets_neither_shows_the_project_default_marked_as_such() {
    let Some(out) = page(
        ledger(
            "sketch",
            "draft",
            json!(null),
            json!(null),
            default_implementer(),
        ),
        "sketch",
        vec![],
        vec![],
    ) else {
        return;
    };
    assert!(
        texts(last(&out)).iter().any(|text| text
            == "Implementer: claude-opus-5-5 (project default), effort medium (project default)"),
        "{out}"
    );
}

#[test]
fn a_project_default_without_an_effort_says_effort_not_set() {
    let Some(out) = page(
        ledger(
            "sketch",
            "pending",
            json!(null),
            json!("claude-sonnet-5-5"),
            json!({"model": "claude-opus-5-5", "effort": null}),
        ),
        "sketch",
        vec![],
        vec![],
    ) else {
        return;
    };
    assert!(
        texts(last(&out))
            .iter()
            .any(|text| text == "Implementer: claude-sonnet-5-5, effort not set"),
        "{out}"
    );
}

#[test]
fn a_default_the_server_could_not_work_out_says_effort_not_known() {
    let Some(out) = page(
        ledger(
            "sketch",
            "pending",
            json!(null),
            json!("claude-sonnet-5-5"),
            json!(null),
        ),
        "sketch",
        vec![],
        vec![],
    ) else {
        return;
    };
    assert!(
        texts(last(&out))
            .iter()
            .any(|text| text == "Implementer: claude-sonnet-5-5, effort not known"),
        "{out}"
    );
}

#[test]
fn a_pending_feature_s_editor_offers_both_fields_and_saves_only_a_changed_effort() {
    let saved = json!({"status": 200, "json": {"feature": "next-one"}});
    let steps = vec![
        json!({"click": "[data-feature-edit]"}),
        json!({"set": "[data-field-effort]", "value": "medium"}),
        json!({"click": "[data-feature-save]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = page(
        ledger(
            "next-one",
            "pending",
            json!("high"),
            json!("claude-sonnet-5-5"),
            default_implementer(),
        ),
        "next-one",
        vec![
            fields("next-one", json!("high"), json!("claude-sonnet-5-5")),
            saved,
        ],
        steps,
    ) else {
        return;
    };
    let opened = &out["frames"][2];
    assert_eq!(count(opened, "[data-field-effort]"), 1, "{out}");
    assert_eq!(count(opened, "[data-field-model]"), 1, "{out}");
    let shown = input_values(opened);
    assert!(
        shown.contains(&"high".to_string()) && shown.contains(&"claude-sonnet-5-5".to_string()),
        "{shown:?}"
    );
    let sent = posts(&out);
    assert_eq!(sent.len(), 1, "{out}");
    let body: Value = serde_json::from_str(sent[0]["body"].as_str().unwrap()).unwrap();
    assert_eq!(
        body,
        json!({"fields": {"effort": "medium"}, "version": "v1"})
    );
}

#[test]
fn a_completed_feature_s_editor_offers_neither_field_and_the_page_line_stays() {
    let Some(out) = page(
        ledger(
            "done-one",
            "completed",
            json!("high"),
            json!("claude-sonnet-5-5"),
            default_implementer(),
        ),
        "done-one",
        vec![fields(
            "done-one",
            json!("high"),
            json!("claude-sonnet-5-5"),
        )],
        vec![json!({"click": "[data-feature-edit]"})],
    ) else {
        return;
    };
    let editing = last(&out);
    assert_eq!(
        count(editing, "[data-field-description]"),
        1,
        "the editor is open: {out}"
    );
    assert_eq!(count(editing, "[data-field-effort]"), 0, "{out}");
    assert_eq!(count(editing, "[data-field-model]"), 0, "{out}");
    assert!(
        texts(editing)
            .iter()
            .any(|text| text == "Implementer: claude-sonnet-5-5, effort high"),
        "{out}"
    );
}

#[test]
fn an_effort_the_server_refuses_shows_its_reason_and_the_editor_stays_open() {
    let refused = json!({"status": 400, "json": {"error": "effort turbo is not a level claude takes: low, medium, high"}});
    let steps = vec![
        json!({"click": "[data-feature-edit]"}),
        json!({"set": "[data-field-effort]", "value": "turbo"}),
        json!({"click": "[data-feature-save]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = page(
        ledger(
            "next-one",
            "pending",
            json!("high"),
            json!(null),
            default_implementer(),
        ),
        "next-one",
        vec![fields("next-one", json!("high"), json!(null)), refused],
        steps,
    ) else {
        return;
    };
    let end = last(&out);
    assert!(
        texts(end)
            .iter()
            .any(|text| text == "effort turbo is not a level claude takes: low, medium, high"),
        "{out}"
    );
    assert_eq!(count(end, "[data-field-effort]"), 1, "{out}");
    assert_eq!(posts(&out).len(), 1, "{out}");
}
