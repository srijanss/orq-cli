//! A start by hand of a feature that waits in the project's queue counts as its queue entry: the Start
//! question on the feature's page says so before it starts, and says nothing of the queue for a feature
//! that is not queued.

use crate::web_deps;

use serde_json::{json, Value};

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";
const SAID: &str = "This feature is in the queue; this run will count as its queue entry.";
const DETAIL: &str = ".confirm .confirm-detail";

fn ledger() -> Value {
    let feature = |name: &str, queued: bool| json!({"name": name, "description": null, "status": "pending", "depends_on": [], "recorded_at": null, "queued": queued});
    json!({"status": 200, "json": {"features": [feature("waiting", true), feature("free", false)], "remote_actions": true}})
}

fn runs() -> Value {
    json!({"status": 200, "json": {"runs": [], "next_cursor": null, "total": 0, "running": 0, "remote_actions": true}})
}

fn projects() -> Value {
    json!({"status": 200, "json": {"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 2, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]}})
}

/// The confirm details shown once Start on `feature`'s page is pressed.
fn asked(feature: &str) -> Option<Vec<String>> {
    if !web_deps::ready() {
        return None;
    }
    let dir = env!("CARGO_MANIFEST_DIR");
    let scenario = json!({
        "url": format!("/projects/alpha/features/{feature}"),
        "responses": [ledger(), runs(), projects()],
        "steps": [{"submit": TOKEN}, {"click": "[data-start]"}],
        "selectors": [DETAIL, ".confirm"],
    });
    let output =
        crate::web_deps::react_harness(format!("{dir}/web/app.react.js"), scenario.to_string())
            .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let out: Value = serde_json::from_slice(&output.stdout).unwrap();
    let last = out["frames"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(
        last["settled"]["matches"][".confirm"], 1,
        "Start asks first: {out}"
    );
    Some(
        last["settled"]["texts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.as_str())
            .filter(|t| t.contains("queue"))
            .map(String::from)
            .collect(),
    )
}

#[test]
fn starting_a_queued_feature_says_the_run_will_count_as_its_queue_entry() {
    let Some(texts) = asked("waiting") else {
        return;
    };
    assert!(
        texts.iter().any(|t| t.contains(SAID)),
        "the question names the queue entry: {texts:?}"
    );
}

#[test]
fn starting_a_feature_not_in_the_queue_says_nothing_of_the_queue() {
    let Some(texts) = asked("free") else {
        return;
    };
    assert!(
        !texts.iter().any(|t| t.contains(SAID)),
        "nothing of the queue: {texts:?}"
    );
}
