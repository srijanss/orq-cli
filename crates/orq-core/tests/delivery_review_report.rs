//! The delivery review's answer follows a schema: every area judged with one line on what was
//! checked, findings with a place and a reason, the places a person should read, and an overall
//! verdict. An answer outside the schema is refused; a Critical finding always means `hold`.

use orq_core::review_report::{
    attach_delivery_review, parse_delivery_review, render_markdown, DELIVERY_REVIEW_AREAS,
};
use serde_json::{json, Value};

fn areas(flagged: &[&str]) -> Vec<Value> {
    DELIVERY_REVIEW_AREAS
        .iter()
        .map(|area| {
            json!({
                "area": area.id,
                "verdict": if flagged.contains(&area.id) { "findings" } else { "ok" },
                "checked": format!("{}: read the diff", area.title),
            })
        })
        .collect()
}

fn finding(area: &str) -> Value {
    json!({
        "area": area,
        "severity": "low",
        "file": "src/lib.rs",
        "line": 12,
        "problem": "the total ignores refunds",
        "failure_scenario": "a refunded order is counted twice",
        "check": "the refund branch of total()",
    })
}

#[test]
fn a_critical_finding_holds_whatever_verdict_the_reviewer_gave() {
    let text = json!({
        "areas": areas(&["security"]),
        "findings": [finding("security")],
        "where_to_look": [{"file": "src/lib.rs", "line": 12, "why": "permissions change"}],
        "verdict": "ready",
    })
    .to_string();

    let review = parse_delivery_review(&format!("Here it is:\n```json\n{text}\n```\n")).unwrap();

    assert_eq!(review["verdict"], "hold");
    assert_eq!(review["findings"][0]["severity"], "critical");
    assert_eq!(review["areas"].as_array().unwrap().len(), 13);
}

#[test]
fn the_delivery_review_is_kept_with_the_review_rounds_and_rendered() {
    let mut unplaced = finding("maintainability");
    unplaced["file"] = json!("");
    let text = json!({
        "areas": areas(&["testing", "maintainability"]),
        "findings": [finding("testing"), unplaced],
        "where_to_look": [{"file": "db/migrate.sql", "line": 3, "why": "drops a column"}],
        "verdict": "check findings",
    })
    .to_string();
    let review = parse_delivery_review(&text).unwrap();
    assert_eq!(
        review["findings"].as_array().unwrap().len(),
        1,
        "a finding with no place is dropped"
    );
    let mut report = json!({"rounds": [{"text": "Round 1: done"}]});

    attach_delivery_review(
        &mut report,
        &json!({"status": "reviewed", "review": review}),
    );

    assert_eq!(
        report["delivery_review"]["review"]["verdict"],
        "check findings"
    );
    let rounds = report["rounds"].as_array().unwrap();
    assert_eq!(rounds.len(), 2);
    assert_eq!(rounds[1]["delivery"], true);
    let md = render_markdown(&report);
    assert!(md.contains("## Delivery review"), "{md}");
    assert!(md.contains("Verdict: check findings"), "{md}");
    assert!(md.contains("src/lib.rs:12"), "{md}");
    assert!(md.contains("db/migrate.sql:3"), "{md}");
    assert!(md.contains("Testing: findings"), "{md}");
}

#[test]
fn an_unavailable_delivery_review_is_reported_with_its_reason() {
    let mut report = json!({});

    attach_delivery_review(
        &mut report,
        &json!({"status": "unavailable", "reason": "the reviewer timed out"}),
    );

    let md = render_markdown(&report);
    assert!(
        md.contains("delivery review unavailable: the reviewer timed out"),
        "{md}"
    );
    assert!(!md.contains("Verdict:"), "{md}");
    assert_eq!(report["rounds"][0]["delivery"], true);
    assert_eq!(
        report["rounds"][0]["text"],
        "delivery review unavailable: the reviewer timed out"
    );
}
