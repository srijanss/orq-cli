//! A feature's Start is the primary button and its other actions are secondary, with any note on why a
//! start is held back shown once under the row; the Features list's selection bar has Start as primary and
//! Queue and Promote as secondary.

use crate::web_deps;

use serde_json::{json, Value};

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";
const REASON: &str = "alpha already has 1 active run (run-seed, COM-02): wait for it to finish, or raise the limit in project settings";

fn project(blocked: Value) -> Value {
    json!({"id": "alpha", "name": "alpha", "available": true, "features": 3, "active_runs": 0, "max_active_runs": null, "start_blocked": blocked, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24})
}

fn ledger(blocked: Value) -> Value {
    let feature = |name: &str, status: &str| json!({"name": name, "description": null, "status": status, "depends_on": [], "recorded_at": null});
    json!({"features": [feature("p1", "pending"), feature("p2", "pending"), feature("sketch", "draft")], "remote_actions": true, "start_blocked": blocked})
}

fn no_runs() -> Value {
    json!({"runs": [], "next_cursor": null, "total": 0, "running": 0, "remote_actions": true})
}

fn jsdom(url: &str, blocked: Value, selectors: &[&str]) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let dir = env!("CARGO_MANIFEST_DIR");
    let responses = vec![
        json!({"status": 200, "json": ledger(blocked.clone())}),
        json!({"status": 200, "json": no_runs()}),
        json!({"status": 200, "json": {"projects": [project(blocked)]}}),
    ];
    let scenario = json!({"url": url, "responses": responses, "steps": [{"submit": TOKEN}], "selectors": selectors});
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

fn count(out: &Value, selector: &str) -> u64 {
    out["frames"].as_array().unwrap().last().unwrap()["settled"]["matches"][selector]
        .as_u64()
        .unwrap_or_else(|| panic!("no count for {selector}: {out}"))
}

const DETAIL: [&str; 7] = [
    ".feature-detail-actions button.primary-button[data-start]",
    ".feature-detail-actions button.secondary-button[data-start-with]:not(.primary-button)",
    ".feature-detail-actions button.secondary-button[data-queue-feature]:not(.primary-button)",
    ".feature-detail-actions button.secondary-button[data-feature-edit]:not(.primary-button)",
    "[data-start-blocked]",
    ".feature-detail-actions [data-start-blocked]",
    ".feature-detail-actions + [data-start-blocked]",
];

#[test]
fn a_features_start_is_primary_its_other_actions_secondary_and_a_held_back_start_says_why_once_under_the_row(
) {
    let Some(out) = jsdom("/projects/alpha/features/p1", Value::Null, &DETAIL) else {
        return;
    };
    for selector in &DETAIL[..4] {
        assert_eq!(count(&out, selector), 1, "{selector}: {out}");
    }
    assert_eq!(count(&out, DETAIL[4]), 0, "free to start, no note: {out}");
    let Some(out) = jsdom("/projects/alpha/features/p1", json!(REASON), &DETAIL) else {
        return;
    };
    assert_eq!(count(&out, DETAIL[4]), 1, "the note shows once: {out}");
    assert_eq!(count(&out, DETAIL[5]), 0, "not inside the row: {out}");
    assert_eq!(count(&out, DETAIL[6]), 1, "under the row: {out}");
}

#[test]
fn the_selection_bars_queue_and_promote_are_secondary_and_its_note_shows_once() {
    let selectors = [
        "[data-queue-marked].secondary-button:not(.primary-button)",
        "[data-promote-marked].secondary-button:not(.primary-button)",
        "[data-start-marked].primary-button",
        "[data-start-blocked]",
        ".marked-group > [data-start-blocked]",
    ];
    if !web_deps::ready() {
        return;
    }
    let dir = env!("CARGO_MANIFEST_DIR");
    let responses = vec![
        json!({"status": 200, "json": ledger(json!(REASON))}),
        json!({"status": 200, "json": {"projects": [project(json!(REASON))]}}),
    ];
    let steps = vec![
        json!({"submit": TOKEN}),
        json!({"click": "[data-mark=\"p1\"]"}),
        json!({"click": "[data-mark=\"sketch\"]"}),
    ];
    let scenario = json!({"url": "/projects/alpha/features", "responses": responses, "steps": steps, "selectors": selectors});
    let output =
        crate::web_deps::react_harness(format!("{dir}/web/app.react.js"), scenario.to_string())
            .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let out: Value = serde_json::from_slice(&output.stdout).unwrap();
    for selector in selectors {
        assert_eq!(count(&out, selector), 1, "{selector}: {out}");
    }
}
