//! A draft's editor shows the implementer effort and model the feature asks for and edits them: a changed one
//! is sent, one emptied is sent empty so the save clears it. A pending feature's editor offers them too.

use crate::web_deps::{ledger_feature as entry, no_runs, project_card, project_list, run, TOKEN};

use serde_json::{json, Value};

const SELECTORS: [&str; 3] = [
    "[data-field-effort]",
    "[data-field-model]",
    "[data-field-description]",
];

/// The page of `feature` (whose fields are `fields`), with `steps` after signing in and opening Edit.
fn edit(feature: &str, fields: Value, extra: Vec<Value>, steps: Vec<Value>) -> Option<Value> {
    let ledger = json!({"status": 200, "json": {"features": [entry("sketch", "draft"), entry("next-one", "pending")], "remote_actions": true}});
    let mut responses = vec![
        ledger,
        no_runs(),
        project_list(vec![project_card("alpha", 2)]),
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
