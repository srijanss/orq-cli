//! The run page's Send back of a delivery review: a checkbox per finding, an optional note, and the chosen
//! findings (by their place in the review, whatever order the page shows them in) sent back; once a run was
//! sent back twice the page offers only merge or stop.

use crate::web_deps;

use serde_json::{json, Value};

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";

/// The page of held run `r-rev` whose delivery review is `review`, after `steps`, with `selectors` counted;
/// `None` when the web dependencies are not installed.
fn page(review: Value, steps: Vec<Value>, selectors: &[&str]) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let run = json!({"run_id": "r-rev", "feature": "f-r-rev", "state": "blocked", "stage": null, "started_at": null,
        "updated_at": null, "target_branch": "main", "delivery_review": review});
    let projects = json!({"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]});
    let mut all = vec![json!({"submit": TOKEN})];
    all.extend(steps);
    let scenario = json!({
        "url": "/projects/alpha/orchestrations/r-rev",
        "responses": [
            {"status": 200, "json": {"run": run, "events": [], "next_cursor": null, "remote_actions": true}},
            {"status": 200, "json": projects},
            {"status": 200, "stream": [], "end": "hold"},
            {"status": 202, "json": {"run": "r-rev-2"}},
        ],
        "steps": all,
        "selectors": selectors,
    });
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

fn count(out: &Value, selector: &str) -> u64 {
    out["frames"].as_array().unwrap().last().unwrap()["settled"]["matches"][selector]
        .as_u64()
        .unwrap()
}

fn posts(out: &Value) -> Vec<(String, Value)> {
    out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["method"] == "POST")
        .map(|r| {
            let body = r["body"]
                .as_str()
                .map_or(Value::Null, |body| serde_json::from_str(body).unwrap());
            (r["url"].as_str().unwrap().to_string(), body)
        })
        .collect()
}

/// A held review whose findings are, in the review's order, medium, critical and high.
fn held(left: u64) -> Value {
    let finding = |severity: &str, problem: &str| {
        json!({"area": "correctness", "severity": severity, "file": "src/a.rs", "line": 3, "problem": problem,
            "failure_scenario": "f", "check": "c"})
    };
    json!({"status": "reviewed", "verdict": "hold", "held": true, "send_back": {"left": left},
        "areas": [{"area": "correctness", "title": "Correctness", "severity": "critical", "verdict": "findings", "checked": "c"}],
        "findings": [finding("medium", "a name"), finding("critical", "drops the tax"), finding("high", "rounds down")],
        "where_to_look": []})
}

#[test]
fn the_chosen_findings_and_the_note_are_sent_back_by_their_place_in_the_review() {
    let steps = vec![
        json!({"click": "[data-send-back-finding=\"2\"]"}),
        json!({"click": "[data-send-back-finding=\"1\"]"}),
        json!({"set": "[data-send-back-note]", "value": "keep the rounding rule"}),
        json!({"click": "[data-send-back]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = page(
        held(2),
        steps,
        &["[data-send-back-finding]", "[data-send-back-left=\"2\"]"],
    ) else {
        return;
    };

    assert_eq!(
        out["frames"][1]["settled"]["matches"]["[data-send-back-finding]"], 3,
        "{out}"
    );
    assert_eq!(
        out["frames"][1]["settled"]["matches"]["[data-send-back-left=\"2\"]"], 1,
        "{out}"
    );
    assert_eq!(
        posts(&out),
        [(
            "/api/projects/alpha/runs/r-rev/send-back".to_string(),
            json!({"findings": [1, 2], "note": "keep the rounding rule"})
        )],
        "{out}"
    );
}

#[test]
fn a_run_sent_back_twice_offers_only_merge_or_stop() {
    let Some(out) = page(
        held(0),
        vec![],
        &[
            "[data-send-back-finding]",
            "[data-send-back]",
            "[data-send-back-spent]",
            "[data-merge-anyway]",
        ],
    ) else {
        return;
    };

    assert_eq!(count(&out, "[data-send-back-finding]"), 0, "{out}");
    assert_eq!(count(&out, "[data-send-back]"), 0, "{out}");
    assert_eq!(count(&out, "[data-send-back-spent]"), 1, "{out}");
    assert_eq!(count(&out, "[data-merge-anyway]"), 1, "{out}");
}
