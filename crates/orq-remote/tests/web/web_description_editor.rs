//! The feature editor's Description is a textarea that keeps line breaks, with a Write/Preview switch that
//! shows the text as Markdown. What is saved is exactly what was typed.

use crate::web_deps::{count, last, ledger_feature as feature, no_runs, projects, run, TOKEN};

use serde_json::{json, Value};

const SELECTORS: [&str; 6] = [
    "textarea[data-field-description]",
    "input[data-field-description]",
    "[data-description-preview]",
    "[data-description-write]",
    "[data-description-rendered]",
    "[data-description-rendered] strong",
];
const TYPED: &str = "First line\n\n**bold** second\n- item";

fn edit(steps: Vec<Value>) -> Option<Value> {
    let ledger = json!({"status": 200, "json": {"features": [feature("next-one", "pending")], "remote_actions": true}});
    let fields = json!({"status": 200, "json": {"fields": {"name": "next-one", "description": "One thing", "depends_on": [], "parallelizable": null, "test_file": null, "target_files": []}, "version": "v1"}});
    let saved = json!({"status": 200, "json": {"feature": "next-one"}});
    let mut all = vec![
        json!({"submit": TOKEN}),
        json!({"click": "[data-feature-edit]"}),
    ];
    all.extend(steps);
    run(
        json!({"url": "/projects/alpha/features/next-one", "responses": [ledger, no_runs(), projects(), fields, saved], "steps": all, "selectors": SELECTORS}),
    )
}

#[test]
fn the_description_is_a_textarea_with_a_write_and_preview_switch() {
    let Some(out) = edit(vec![]) else { return };
    assert_eq!(
        count(last(&out), "textarea[data-field-description]"),
        1,
        "{out}"
    );
    assert_eq!(
        count(last(&out), "input[data-field-description]"),
        0,
        "{out}"
    );
    assert_eq!(count(last(&out), "[data-description-preview]"), 1, "{out}");
    assert_eq!(
        count(last(&out), "[data-description-rendered]"),
        0,
        "Write is the default: {out}"
    );
}

#[test]
fn preview_renders_the_typed_markdown_and_write_brings_the_text_back() {
    let Some(out) = edit(vec![
        json!({"set": "[data-field-description]", "value": TYPED}),
        json!({"click": "[data-description-preview]"}),
    ]) else {
        return;
    };
    assert_eq!(
        count(last(&out), "[data-description-rendered] strong"),
        1,
        "{out}"
    );
    assert_eq!(
        count(last(&out), "textarea[data-field-description]"),
        0,
        "{out}"
    );
    let Some(out) = edit(vec![
        json!({"set": "[data-field-description]", "value": TYPED}),
        json!({"click": "[data-description-preview]"}),
        json!({"click": "[data-description-write]"}),
    ]) else {
        return;
    };
    assert_eq!(count(last(&out), "[data-description-rendered]"), 0, "{out}");
    assert_eq!(
        count(last(&out), "textarea[data-field-description]"),
        1,
        "{out}"
    );
}

#[test]
fn the_saved_description_equals_the_typed_text_line_breaks_included() {
    let steps = vec![
        json!({"set": "[data-field-description]", "value": TYPED}),
        json!({"click": "[data-description-preview]"}),
        json!({"click": "[data-feature-save]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = edit(steps) else { return };
    let sent: Vec<&Value> = out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["method"] == "POST")
        .collect();
    assert_eq!(sent.len(), 1, "{out}");
    let body: Value = serde_json::from_str(sent[0]["body"].as_str().unwrap()).unwrap();
    assert_eq!(body["fields"]["description"], TYPED, "{out}");
}
