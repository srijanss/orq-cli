//! A start that is held back shows its reason once: under the actions row on a feature's page, and once in
//! the Features list's selection bar. A free start shows no note.

use crate::web_deps::{self, ledger_feature as feature, TOKEN};

use serde_json::{json, Value};

const REASON: &str = "alpha already has 1 active run (run-seed, COM-02): wait for it to finish, or raise the limit in project settings";

fn project(blocked: Value) -> Value {
    json!({"id": "alpha", "name": "alpha", "available": true, "features": 3, "active_runs": 0, "max_active_runs": null, "start_blocked": blocked, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24})
}

fn ledger(blocked: Value) -> Value {
    json!({"features": [feature("p1", "pending"), feature("p2", "pending"), feature("sketch", "draft")], "remote_actions": true, "start_blocked": blocked})
}

fn no_runs() -> Value {
    json!({"runs": [], "next_cursor": null, "total": 0, "running": 0, "remote_actions": true})
}

fn jsdom(url: &str, responses: Vec<Value>, steps: Vec<Value>, selectors: &[&str]) -> Option<Value> {
    web_deps::run(
        json!({"url": url, "responses": responses, "steps": steps, "selectors": selectors}),
    )
}

fn count(out: &Value, selector: &str) -> u64 {
    web_deps::count(web_deps::last(out), selector)
}

const DETAIL: [&str; 6] = [
    ".feature-detail-actions [data-start]",
    ".feature-detail-actions [data-queue-feature]",
    ".feature-detail-actions [data-feature-edit]",
    "[data-start-blocked]",
    ".feature-detail-actions [data-start-blocked]",
    ".feature-detail-actions + [data-start-blocked]",
];

fn detail(blocked: Value) -> Option<Value> {
    let responses = vec![
        json!({"status": 200, "json": ledger(blocked.clone())}),
        json!({"status": 200, "json": no_runs()}),
        json!({"status": 200, "json": {"projects": [project(blocked)]}}),
    ];
    jsdom(
        "/projects/alpha/features/p1",
        responses,
        vec![json!({"submit": TOKEN})],
        &DETAIL,
    )
}

#[test]
fn a_held_back_start_says_why_once_on_the_feature_page_and_in_the_selection_bar() {
    let Some(out) = detail(Value::Null) else {
        return;
    };
    for selector in &DETAIL[..3] {
        assert_eq!(count(&out, selector), 1, "{selector}: {out}");
    }
    assert_eq!(count(&out, DETAIL[3]), 0, "free to start, no note: {out}");
    let out = detail(json!(REASON)).unwrap();
    assert_eq!(count(&out, DETAIL[3]), 1, "the note shows once: {out}");
    assert_eq!(count(&out, DETAIL[4]), 0, "not inside the row: {out}");
    assert_eq!(count(&out, DETAIL[5]), 1, "under the row: {out}");

    let selectors = [
        "[data-start-blocked]",
        ".marked-group > [data-start-blocked]",
    ];
    let responses = vec![
        json!({"status": 200, "json": ledger(json!(REASON))}),
        json!({"status": 200, "json": {"projects": [project(json!(REASON))]}}),
    ];
    let steps = vec![
        json!({"submit": TOKEN}),
        json!({"click": "[data-mark=\"p1\"]"}),
        json!({"click": "[data-mark=\"sketch\"]"}),
    ];
    let out = jsdom("/projects/alpha/features", responses, steps, &selectors).unwrap();
    for selector in selectors {
        assert_eq!(count(&out, selector), 1, "{selector}: {out}");
    }
}
