//! A run that drafted follow-ups from the findings its escalated review left open shows them under
//! "Follow-ups drafted" on its page, each linking to its feature; a run that drafted none shows no such list.

use crate::web_deps;

use serde_json::{json, Value};
use std::process::Command;

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";

fn projects() -> Value {
    json!({"status": 200, "json": {"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]}})
}

fn open_run(drafted: Option<Value>) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let mut run = json!({"run_id": "run-1", "feature": "login", "target_branch": "main", "state": "merged", "stage": "merge", "delivery": "merge_local", "started_at": "2026-11-16T15:05:49Z", "updated_at": "2026-11-16T15:35:11Z"});
    if let Some(drafted) = drafted {
        run["followups_drafted"] = drafted;
    }
    let events = json!([{"event_id": "e0", "kind": "stage.started", "stage": "implement_and_review", "attempt": 1, "occurred_at": "2026-11-16T15:27:21Z"}]);
    let page = json!({"status": 200, "json": {"run": run, "events": events, "next_cursor": null}});
    let dir = env!("CARGO_MANIFEST_DIR");
    let selectors = ["[data-followups-drafted]", "[data-followup-drafted]", "[data-followup-drafted] a[href='/projects/alpha/features/review-followup-login-a-0123456789ab']"];
    let scenario = json!({"url": "/projects/alpha/orchestrations/run-1", "responses": [page, projects()], "steps": [{"submit": TOKEN}], "selectors": selectors});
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
    Some(out["frames"].as_array().unwrap().last().unwrap().clone())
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

fn count(frame: &Value, selector: &str) -> u64 {
    frame["settled"]["matches"][selector]
        .as_u64()
        .unwrap_or_else(|| panic!("{selector} not counted"))
}

#[test]
fn a_run_lists_each_follow_up_it_drafted_linking_to_its_feature() {
    let Some(frame) = open_run(Some(json!([
        "review-followup-login-a-0123456789ab",
        7,
        "review-followup-login-b-0123456789ac"
    ]))) else {
        return;
    };
    let texts = texts(&frame);
    for line in [
        "Follow-ups drafted",
        "review-followup-login-a-0123456789ab",
        "review-followup-login-b-0123456789ac",
    ] {
        assert!(texts.iter().any(|t| t == line), "{line}: {texts:?}");
    }
    assert_eq!(count(&frame, "[data-followups-drafted]"), 1, "{frame}");
    assert_eq!(count(&frame, "[data-followup-drafted]"), 2, "{frame}");
    assert_eq!(count(&frame, "[data-followup-drafted] a[href='/projects/alpha/features/review-followup-login-a-0123456789ab']"), 1, "{frame}");
}
