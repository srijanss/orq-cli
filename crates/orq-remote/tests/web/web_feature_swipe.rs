//! On a phone the features list has no marks and no "promote/start the marked ones" buttons: a row is swiped
//! left to show Promote (a draft) or Start (a pending feature) for that one feature, inline in the row beside
//! its state, and a swipe right hides it again. The row does not slide away. The revealed button asks first,
//! as everywhere, then sends that feature's own promote or start. On a wider screen the marked-actions
//! buttons sit apart with a gap.

use crate::web_deps::{
    self, count, ledger_feature as feature, project_card, project_list, with_token,
};

use serde_json::{json, Value};

const SELECTORS: [&str; 7] = [
    "tr[data-feature-row=\"d1\"].swiped > td > .feature-state-cell > button[data-swipe-promote=\"d1\"]",
    "tr[data-feature-row=\"p1\"].swiped > td > .feature-state-cell > button[data-swipe-start=\"p1\"]",
    "[data-swipe-promote], [data-swipe-start]",
    "tr.feature.swiped",
    "td.row-question .confirm [data-confirm]",
    "td.swipe-cell, th.swipe-cell",
    "tr.feature.swiped > td > .feature-state-cell > .status-pill[data-feature-state]",
];

fn ledger() -> Value {
    json!({"status": 200, "json": {"features": [feature("d1", "draft"), feature("p1", "pending"), feature("c1", "completed")], "remote_actions": true}})
}

fn projects() -> Value {
    project_list(vec![project_card("alpha", 3)])
}

fn run(steps: Vec<Value>) -> Option<Value> {
    let started = json!({"status": 200, "json": {"run": "run-7"}});
    let scenario = json!({"url": "/projects/alpha/features", "responses": [ledger(), projects(), started, ledger(), projects()], "steps": with_token(steps), "selectors": SELECTORS});
    web_deps::run(scenario)
}

#[test]
fn a_swipe_left_shows_the_rows_one_action_inline_beside_its_state_and_a_swipe_right_hides_it() {
    let steps = vec![
        json!({"swipe": "[data-feature-row=\"p1\"]", "dx": -90}),
        json!({"swipe": "[data-feature-row=\"d1\"]", "dx": -90}),
        json!({"swipe": "[data-feature-row=\"d1\"]", "dx": 90}),
        json!({"swipe": "[data-feature-row=\"c1\"]", "dx": -90}),
    ];
    let Some(out) = run(steps) else { return };
    let frames = out["frames"].as_array().unwrap();
    assert_eq!(
        count(&frames[1], SELECTORS[2]),
        0,
        "nothing until a swipe: {out}"
    );
    assert_eq!(
        count(&frames[1], SELECTORS[5]),
        0,
        "no column of its own: {out}"
    );
    assert_eq!(
        count(&frames[2], SELECTORS[1]),
        1,
        "a pending feature offers Start: {out}"
    );
    assert_eq!(
        count(&frames[2], SELECTORS[6]),
        1,
        "beside its state: {out}"
    );
    assert_eq!(
        count(&frames[3], SELECTORS[0]),
        1,
        "a draft offers Promote: {out}"
    );
    assert_eq!(
        count(&frames[3], SELECTORS[3]),
        1,
        "one row at a time: {out}"
    );
    assert_eq!(count(&frames[4], SELECTORS[3]), 0, "{out}");
    assert_eq!(
        count(&frames[5], SELECTORS[3]),
        0,
        "a completed one offers nothing: {out}"
    );
}

#[test]
fn the_revealed_start_asks_then_starts_that_one_feature() {
    let steps = vec![
        json!({"swipe": "[data-feature-row=\"p1\"]", "dx": -90}),
        json!({"click": "[data-swipe-start=\"p1\"]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = run(steps) else { return };
    let frames = out["frames"].as_array().unwrap();
    assert_eq!(count(&frames[3], SELECTORS[4]), 1, "{out}");
    let texts: Vec<&str> = frames[3]["settled"]["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .collect();
    assert!(texts.contains(&"Start p1?"), "{texts:?}");
    let posts: Vec<&Value> = out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["method"] == "POST")
        .collect();
    assert_eq!(posts.len(), 1, "{out}");
    assert_eq!(posts[0]["url"], "/api/projects/alpha/features/p1/runs");
}
