//! The review list filters by status, risk and freshness and lists the newest review first; the
//! stale or unverified marker stays on every row it applies to.

use crate::web_deps;

use std::process::Command;

use serde_json::{json, Value};

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";

fn run(responses: Value, steps: Value) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let dir = env!("CARGO_MANIFEST_DIR");
    let scenario = json!({"url": "/reviews", "responses": responses, "steps": steps});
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

fn list() -> Value {
    json!({"status": 200, "json": {"reviews": [
        {"run_id": "run-1", "feature": "f-old", "status": "approved", "risk": "low", "stale": false, "freshness": "current", "generated_at": "2026-11-01T10:00:00Z"},
        {"run_id": "run-2", "feature": "f-newest", "status": "needs changes", "risk": "high", "stale": true, "freshness": "stale", "generated_at": "2026-11-05T10:00:00Z"},
        {"run_id": "run-3", "feature": "f-middle", "status": "approved", "risk": "high", "stale": false, "freshness": "unverified", "generated_at": "2026-11-03T10:00:00Z"},
        {"run_id": "run-4", "feature": "f-undated", "status": "approved", "risk": "low", "stale": false, "freshness": "current", "generated_at": null}
    ]}})
}

/// The feature names on the rows, in the order shown.
fn rows(frame: &Value) -> Vec<String> {
    frame["settled"]["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b.as_str())
        .filter(|b| b.starts_with("f-"))
        .map(String::from)
        .collect()
}

fn texts(frame: &Value) -> String {
    frame["settled"]["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .collect::<Vec<_>>()
        .join(" | ")
}

fn filtered(filter: &str, value: &str) -> Value {
    let steps = json!([{"submit": TOKEN}, {"set": format!("select[data-filter={filter}]"), "value": value}]);
    let out = run(json!([list()]), steps).unwrap_or(Value::Null);
    out["frames"]
        .as_array()
        .and_then(|f| f.last())
        .cloned()
        .unwrap_or(Value::Null)
}

#[test]
fn the_newest_review_is_first_and_an_undated_one_is_last() {
    let Some(out) = run(json!([list()]), json!([{"submit": TOKEN}])) else {
        return;
    };
    assert_eq!(
        rows(&out["frames"][1]),
        ["f-newest", "f-middle", "f-old", "f-undated"],
        "{out}"
    );
}

#[test]
fn each_filter_narrows_the_list_and_all_shows_everything_again() {
    if !web_deps::ready() {
        return;
    }
    assert_eq!(
        rows(&filtered("status", "approved")),
        ["f-middle", "f-old", "f-undated"]
    );
    assert_eq!(rows(&filtered("risk", "high")), ["f-newest", "f-middle"]);
    assert_eq!(rows(&filtered("freshness", "stale")), ["f-newest"]);
    assert_eq!(rows(&filtered("freshness", "unverified")), ["f-middle"]);
    assert_eq!(rows(&filtered("status", "")).len(), 4);
}

#[test]
fn the_stale_and_unverified_markers_stay_on_their_rows() {
    let Some(out) = run(json!([list()]), json!([{"submit": TOKEN}])) else {
        return;
    };
    let text = texts(&out["frames"][1]);
    assert!(text.contains("stale, may be out of date"), "{text}");
    assert!(text.contains("unverified, could not be checked"), "{text}");
    // Filtering to the unverified row keeps its marker.
    assert!(
        texts(&filtered("freshness", "unverified")).contains("unverified, could not be checked")
    );
}

#[test]
fn a_filter_that_matches_nothing_says_so() {
    if !web_deps::ready() {
        return;
    }
    let steps = json!([{"submit": TOKEN}, {"set": "select[data-filter=status]", "value": "needs changes"}, {"set": "select[data-filter=risk]", "value": "low"}]);
    let out = run(json!([list()]), steps).unwrap();
    let last = out["frames"].as_array().unwrap().last().unwrap();
    assert!(
        texts(last).contains("No reviews match these filters."),
        "{out}"
    );
}

#[test]
fn clearing_a_filter_brings_back_its_rows_while_another_filter_stays() {
    if !web_deps::ready() {
        return;
    }
    let set = |filter: &str, value: &str| json!({"set": format!("select[data-filter={filter}]"), "value": value});
    let steps = json!([{"submit": TOKEN}, set("status", "approved"), set("risk", "high"), set("status", ""), set("risk", "")]);
    let out = run(json!([list()]), steps).unwrap();
    let frames = out["frames"].as_array().unwrap();
    let n = frames.len();
    assert_eq!(rows(&frames[n - 3]), ["f-middle"], "both filters: {out}");
    assert_eq!(
        rows(&frames[n - 2]),
        ["f-newest", "f-middle"],
        "status cleared, risk stays: {out}"
    );
    assert_eq!(
        rows(&frames[n - 1]),
        ["f-newest", "f-middle", "f-old", "f-undated"],
        "all back, newest first: {out}"
    );
}

fn some_done() -> Value {
    json!({"status": 200, "json": {"reviews": [
        {"run_id": "run-1", "feature": "f-waiting", "status": "approved", "risk": "low", "stale": false, "freshness": "current", "generated_at": "2026-11-01T10:00:00Z"},
        {"run_id": "run-2", "feature": "f-merged", "status": "merged", "risk": "low", "stale": false, "freshness": "current", "generated_at": "2026-11-05T10:00:00Z"}
    ]}})
}

fn run_at(url: &str, responses: Value, steps: Value) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let dir = env!("CARGO_MANIFEST_DIR");
    let scenario = json!({"url": url, "responses": responses, "steps": steps});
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

#[test]
fn the_status_filter_follows_the_address_while_the_list_stays_open() {
    let steps = json!([{"submit": TOKEN}, {"go": "/reviews"}, {"back": true}]);
    let Some(out) = run_at("/reviews?status=waiting", json!([some_done()]), steps) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    assert_eq!(
        rows(&frames[1]),
        ["f-waiting"],
        "the waiting link shows only what waits"
    );
    assert_eq!(
        rows(&frames[2]),
        ["f-waiting", "f-merged"],
        "the plain address shows every review"
    );
    assert_eq!(
        rows(&frames[3]),
        ["f-waiting"],
        "Back returns to the waiting ones"
    );
}

#[test]
fn opening_a_waiting_review_and_going_back_to_the_list_keeps_it_on_waiting() {
    let detail = json!({"status": 200, "json": {"stale": false, "freshness": "current", "link_allowed": false, "link": null, "summary": ["adds the thing"], "risks": [], "files": [], "tests": [], "rounds": []}});
    let steps = json!([{"submit": TOKEN}, {"click": "button[data-open-run]", "index": 0}, {"nav": "[data-back=list]"}]);
    let Some(out) = run_at(
        "/reviews?status=waiting",
        json!([some_done(), detail, some_done()]),
        steps,
    ) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    assert_eq!(frames[3]["settled"]["path"], "/reviews?status=waiting");
    assert_eq!(
        rows(&frames[3]),
        ["f-waiting"],
        "the list is still on Waiting"
    );
}

#[test]
fn a_review_with_every_finding_fixed_shows_risks_fixed_naming_the_worst_and_sorts_after_low() {
    let label = "Risks fixed (highest was high)";
    let badge = format!(
        ".status-pill[data-risk=\"risk-resolved\"][aria-label=\"{label}\"][title=\"{label}\"]"
    );
    let reviews = json!({"status": 200, "json": {"reviews": [
        {"run_id": "run-1", "feature": "f-low", "status": "approved", "risk": "low", "stale": false, "freshness": "current", "generated_at": "2026-11-01T10:00:00Z"},
        {"run_id": "run-2", "feature": "f-fixed", "status": "approved", "risk": "resolved", "fixed_risk": "high", "stale": false, "freshness": "current", "generated_at": "2026-11-05T10:00:00Z"},
        {"run_id": "run-3", "feature": "f-medium", "status": "approved", "risk": "medium", "stale": false, "freshness": "current", "generated_at": "2026-11-03T10:00:00Z"},
        {"run_id": "run-4", "feature": "f-high", "status": "approved", "risk": "high", "stale": false, "freshness": "current", "generated_at": "2026-11-02T10:00:00Z"}
    ]}});
    if !web_deps::ready() {
        return;
    }
    let dir = env!("CARGO_MANIFEST_DIR");
    let steps =
        json!([{"submit": TOKEN}, {"set": "select[data-filter=risk]", "value": "resolved"}]);
    let scenario =
        json!({"url": "/reviews", "responses": [reviews], "steps": steps, "selectors": [badge]});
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
    let out: Value = serde_json::from_slice(&output.stdout).unwrap();
    let listed = &out["frames"][1];
    assert_eq!(listed["settled"]["matches"][&badge], 1, "{out}");
    assert!(texts(listed).contains("Risks fixed"), "{out}");
    let all: Vec<&str> = listed["settled"]["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .collect();
    let at = all.iter().position(|t| *t == "Risk: All").unwrap();
    // The options are in risk order and name their filter, then the risk in words.
    assert_eq!(
        all[at + 1..at + 5],
        ["Risk: High", "Risk: Medium", "Risk: Low", "Risk: Fixed"],
        "{out}"
    );
    let last = out["frames"].as_array().unwrap().last().unwrap();
    assert_eq!(rows(last), ["f-fixed"], "{out}");
}
