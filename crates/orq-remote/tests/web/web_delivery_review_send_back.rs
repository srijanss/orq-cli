//! The run page's Send back of a delivery review: a checkbox per finding, an optional note, and the chosen
//! findings (by their place in the review, whatever order the page shows them in) sent back; once a run was
//! sent back twice the page offers no more send back.

use crate::web_deps::{self, posted as posts, projects, with_token};

use serde_json::{json, Value};

/// The page of held run `r-rev` whose delivery review is `review`, after `steps`, with `selectors` counted;
/// `None` when the web dependencies are not installed.
fn page(review: Value, steps: Vec<Value>, selectors: &[&str]) -> Option<Value> {
    let run = json!({"run_id": "r-rev", "feature": "f-r-rev", "state": "blocked", "stage": null, "started_at": null,
        "updated_at": null, "target_branch": "main", "delivery_review": review});
    let scenario = json!({
        "url": "/projects/alpha/orchestrations/r-rev",
        "responses": [
            {"status": 200, "json": {"run": run, "events": [], "next_cursor": null, "remote_actions": true}},
            projects(),
            {"status": 200, "stream": [], "end": "hold"},
            {"status": 202, "json": {"run": "r-rev-2"}},
        ],
        "steps": with_token(steps),
        "selectors": selectors,
    });
    web_deps::run(scenario)
}

fn count(out: &Value, selector: &str) -> u64 {
    web_deps::count(web_deps::last(out), selector)
}

/// A held review whose findings are, in the review's order, medium, critical and high.
fn held(left: u64) -> Value {
    let finding = |severity: &str, problem: &str| {
        json!({"area": "correctness", "severity": severity, "file": "src/a.rs", "line": 3, "problem": problem,
            "failure_scenario": "f", "check": "c"})
    };
    json!({"status": "reviewed", "verdict": "hold", "send_back": {"left": left},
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
fn a_run_sent_back_twice_offers_no_more_send_back() {
    let Some(out) = page(
        held(0),
        vec![],
        &[
            "[data-send-back-finding]",
            "[data-send-back]",
            "[data-send-back-spent]",
        ],
    ) else {
        return;
    };

    assert_eq!(count(&out, "[data-send-back-finding]"), 0, "{out}");
    assert_eq!(count(&out, "[data-send-back]"), 0, "{out}");
    assert_eq!(count(&out, "[data-send-back-spent]"), 1, "{out}");
}
