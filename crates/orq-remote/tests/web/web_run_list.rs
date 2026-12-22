//! The run list the page draws from the inbox list endpoint, checked by running
//! the page script under node against scripted replies.

use crate::web_deps::{self, texts as frame_texts, TOKEN};

use serde_json::{json, Value};

const STALE_MARKER: &str = "stale, may be out of date";

/// The harness output, or None when the web deps are missing.
fn run(reviews: Value) -> Option<Value> {
    web_deps::run(
        json!({"responses": [{"status": 200, "json": {"reviews": reviews}}], "steps": [{"submit": TOKEN}]}),
    )
}

fn texts(out: &Value) -> Vec<String> {
    frame_texts(&out["frames"][1])
}

fn review(feature: &str, status: &str, stale: bool) -> Value {
    json!({"run_id": "r1", "feature": feature, "project": "p", "current": true, "status": status, "risk": "low", "stale": stale, "link": null})
}

#[test]
fn each_run_shows_its_feature_and_status_in_the_order_given() {
    let Some(out) = run(json!([
        review("first-feature", "approved", false),
        review("second-feature", "needs changes", false)
    ])) else {
        return;
    };
    let shown = texts(&out).join(" | ");
    let first = shown.find("first-feature").expect(&shown);
    let second = shown.find("second-feature").expect(&shown);
    assert!(first < second, "{shown}");
    assert!(
        shown.contains("Approved") && shown.contains("Needs changes"),
        "{shown}"
    );
}

#[test]
fn only_a_stale_report_carries_the_stale_marker() {
    let Some(out) = run(json!([
        review("old-one", "approved", true),
        review("fresh-one", "approved", false)
    ])) else {
        return;
    };
    let marked = texts(&out)
        .iter()
        .filter(|t| t.contains(STALE_MARKER))
        .count();
    assert_eq!(marked, 1, "{out}");
}

#[test]
fn text_from_the_api_stays_text() {
    let nasty = "<img src=x onerror=alert(1)>";
    let Some(out) = run(json!([review(nasty, "<b>ok</b>", false)])) else {
        return;
    };
    let shown = texts(&out).join(" | ");
    assert!(
        shown.contains(nasty) && shown.contains("<b>ok</b>"),
        "{shown}"
    );
}

#[test]
fn an_empty_inbox_says_so() {
    let Some(out) = run(json!([])) else { return };
    assert!(
        texts(&out).join(" ").to_lowercase().contains("no reviews"),
        "{out}"
    );
}

#[test]
fn a_malformed_inbox_keeps_the_token_and_offers_a_retry_instead_of_asking_to_sign_in() {
    let good = review("fine", "approved", false);
    for bad in [
        json!(null),
        json!("text"),
        json!({"status": "approved"}),
        json!({"feature": "no-status"}),
        json!({"feature": 7, "status": "x"}),
    ] {
        let Some(out) = run(json!([good.clone(), bad.clone()])) else {
            return;
        };
        let settled = &out["frames"][1]["settled"];
        assert!(
            settled["inputs"].as_array().unwrap().is_empty(),
            "{bad}: the token field must not come back: {out}"
        );
        assert_eq!(
            settled["buttons"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|b| *b != "All projects")
                .count(),
            1,
            "{bad}: a retry button is offered: {out}"
        );
        let shown = texts(&out).join(" | ");
        assert!(
            !shown.contains("undefined") && !shown.contains("Could not sign in"),
            "{bad}: {shown}"
        );
    }
}

#[test]
fn a_reply_that_is_not_json_keeps_the_token_too() {
    let scenario =
        json!({"responses": [{"status": 200, "badjson": true}], "steps": [{"submit": TOKEN}]});
    let Some(out) = web_deps::run(scenario) else {
        return;
    };
    assert!(
        out["frames"][1]["settled"]["inputs"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{out}"
    );
    assert_eq!(
        out["frames"][1]["settled"]["buttons"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| *b != "All projects")
            .count(),
        1,
        "{out}"
    );
}
