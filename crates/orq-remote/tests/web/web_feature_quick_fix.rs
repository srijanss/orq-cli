//! A feature's quick-fix flag on the web: the draft editor offers a "Quick fix" switch (on a new feature, a draft
//! or a pending one, not once a run has worked it) that sends `quick_fix`, and a "Quick fix" badge marks the
//! feature's row on the list and its page.

use crate::web_deps;

use serde_json::{json, Value};

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";
const ON: &str = "[data-field-quick-fix][aria-checked=\"true\"]";
const SELECTORS: [&str; 10] = [
    "[data-quick-fix]",
    "[data-field-quick-fix]",
    ON,
    "[data-feature-edit]",
    "[data-feature-add]",
    "[data-field-name]",
    "[data-field-description]",
    "[data-field-kind]",
    "[data-feature-save]",
    "[data-confirm]",
];

fn run(scenario: Value) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let dir = env!("CARGO_MANIFEST_DIR");
    let output =
        crate::web_deps::react_harness(format!("{dir}/web/app.react.js"), scenario.to_string())
            .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(serde_json::from_slice(&output.stdout).unwrap())
}

fn projects() -> Value {
    json!({"status": 200, "json": {"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 4, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]}})
}

/// "tidy" is a draft marked as a quick fix; "sketch" a plain draft; "next-one" pending; "done-one" completed.
fn ledger() -> Value {
    let feature = |name: &str, status: &str, quick_fix: bool| json!({"name": name, "description": null, "status": status, "depends_on": [], "recorded_at": null, "quick_fix": quick_fix});
    json!({"status": 200, "json": {"features": [feature("tidy", "draft", true), feature("sketch", "draft", false), feature("next-one", "pending", false), feature("done-one", "completed", false)], "remote_actions": true}})
}

fn runs() -> Value {
    json!({"status": 200, "json": {"runs": [], "next_cursor": null, "total": 0, "running": 0}})
}

fn fields(name: &str, quick_fix: bool) -> Value {
    json!({"status": 200, "json": {"fields": {"name": name, "description": "One thing", "depends_on": [], "parallelizable": null, "test_file": null, "target_files": [], "kind": "tdd", "quick_fix": quick_fix}, "version": "v1"}})
}

fn page(url: &str, extra: Vec<Value>, steps: Vec<Value>, detail: bool) -> Option<Value> {
    let mut responses = vec![ledger()];
    if detail {
        responses.push(runs());
    }
    responses.push(projects());
    responses.extend(extra);
    let mut all = vec![json!({"submit": TOKEN})];
    all.extend(steps);
    run(json!({"url": url, "responses": responses, "steps": all, "selectors": SELECTORS}))
}

fn count(frame: &Value, selector: &str) -> u64 {
    frame["settled"]["matches"][selector].as_u64().unwrap()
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

fn last(out: &Value) -> &Value {
    out["frames"].as_array().unwrap().last().unwrap()
}

fn sent_body(out: &Value) -> Value {
    let posts: Vec<&Value> = out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["method"] == "POST")
        .collect();
    assert_eq!(posts.len(), 1, "{out}");
    serde_json::from_str(posts[0]["body"].as_str().unwrap()).unwrap()
}

#[test]
fn the_list_row_and_the_feature_page_show_a_quick_fix_badge_only_on_a_quick_fix() {
    let Some(out) = page("/projects/alpha/features", vec![], vec![], false) else {
        return;
    };
    let end = last(&out);
    assert_eq!(count(end, "[data-quick-fix]"), 1, "only tidy's row: {out}");
    assert!(texts(end).iter().any(|t| t == "Quick fix"), "{out}");

    let Some(out) = page("/projects/alpha/features/tidy", vec![], vec![], true) else {
        return;
    };
    assert_eq!(count(last(&out), "[data-quick-fix]"), 1, "{out}");
    let Some(out) = page("/projects/alpha/features/sketch", vec![], vec![], true) else {
        return;
    };
    assert_eq!(count(last(&out), "[data-quick-fix]"), 0, "{out}");
}

#[test]
fn the_draft_editor_has_a_quick_fix_switch_that_sends_the_changed_flag() {
    let saved = json!({"status": 200, "json": {"feature": "sketch"}});
    let steps = vec![
        json!({"click": "[data-feature-edit]"}),
        json!({"click": "[data-field-quick-fix]"}),
        json!({"click": "[data-feature-save]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = page(
        "/projects/alpha/features/sketch",
        vec![fields("sketch", false), saved],
        steps,
        true,
    ) else {
        return;
    };
    let opened = &out["frames"][2];
    assert_eq!(count(opened, "[data-field-quick-fix]"), 1, "{out}");
    assert_eq!(count(opened, ON), 0, "off for a plain draft: {out}");
    assert_eq!(
        count(&out["frames"][3], ON),
        1,
        "the click turns it on: {out}"
    );
    assert_eq!(
        sent_body(&out),
        json!({"fields": {"quick_fix": true}, "version": "v1"}),
        "only the changed flag is sent"
    );

    let saved = json!({"status": 200, "json": {"feature": "tidy"}});
    let steps = vec![
        json!({"click": "[data-feature-edit]"}),
        json!({"click": "[data-field-quick-fix]"}),
        json!({"click": "[data-feature-save]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = page(
        "/projects/alpha/features/tidy",
        vec![fields("tidy", true), saved],
        steps,
        true,
    ) else {
        return;
    };
    assert_eq!(count(&out["frames"][2], ON), 1, "on for a quick fix: {out}");
    assert_eq!(
        sent_body(&out),
        json!({"fields": {"quick_fix": false}, "version": "v1"})
    );
}

#[test]
fn a_new_feature_can_be_added_as_a_quick_fix_and_a_completed_one_has_no_switch() {
    let added = json!({"status": 200, "json": {"feature": "brand-new"}});
    let steps = vec![
        json!({"click": "[data-feature-add]"}),
        json!({"set": "[data-field-name]", "value": "brand-new"}),
        json!({"click": "[data-field-quick-fix]"}),
        json!({"click": "[data-feature-save]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = page("/projects/alpha/features", vec![added], steps, false) else {
        return;
    };
    assert_eq!(sent_body(&out)["fields"]["quick_fix"], true, "{out}");

    let steps = vec![json!({"click": "[data-feature-edit]"})];
    let Some(out) = page(
        "/projects/alpha/features/done-one",
        vec![fields("done-one", false)],
        steps,
        true,
    ) else {
        return;
    };
    let end = last(&out);
    assert_eq!(count(end, "[data-field-description]"), 1, "{out}");
    assert_eq!(count(end, "[data-field-quick-fix]"), 0, "{out}");
}
