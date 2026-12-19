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
fn a_verdict_stricter_than_the_findings_is_kept_not_refused() {
    let answer = |flagged: &[&str], verdict: &str, area: &str| {
        json!({
            "areas": areas(flagged),
            "findings": [finding(area)],
            "where_to_look": [],
            "verdict": verdict,
        })
        .to_string()
    };

    let hold = parse_delivery_review(&answer(&["testing"], "hold", "testing")).unwrap();
    assert_eq!(hold["verdict"], "check findings");
    assert_eq!(hold["reviewer_verdict"], "hold");
    assert_eq!(hold["findings"].as_array().unwrap().len(), 1);

    let flagged = parse_delivery_review(&answer(
        &["security", "maintainability"],
        "check findings",
        "maintainability",
    ))
    .unwrap();
    assert_eq!(flagged["verdict"], "check findings");
    assert!(flagged.get("reviewer_verdict").is_none());

    let empty =
        json!({"areas": areas(&[]), "findings": [], "where_to_look": [], "verdict": "hold"});
    assert!(parse_delivery_review(&empty.to_string()).is_err());
}

#[test]
fn an_answer_whose_findings_are_malformed_is_refused_rather_than_read_as_ready() {
    let answer = |areas: Vec<Value>, findings: Value, verdict: &str| {
        json!({
            "areas": areas,
            "findings": findings,
            "where_to_look": [{"file": "src/lib.rs", "line": 12, "why": "permissions change"}],
            "verdict": verdict,
        })
        .to_string()
    };
    let mut no_line = finding("security");
    no_line.as_object_mut().unwrap().remove("line");
    let no_findings = json!({
        "areas": areas(&["security"]),
        "where_to_look": [],
        "verdict": "hold",
    })
    .to_string();
    let malformed = [
        ("no findings list", no_findings),
        (
            "findings not a list",
            answer(areas(&["security"]), json!("see above"), "hold"),
        ),
        (
            "a finding not an object",
            answer(areas(&["security"]), json!(["src/lib.rs:12"]), "hold"),
        ),
        (
            "a hold whose critical finding has no line",
            answer(areas(&["security"]), json!([no_line]), "hold"),
        ),
        (
            "a critical area with findings it does not name",
            answer(areas(&["security"]), json!([]), "ready"),
        ),
        (
            "an area with findings and no finding at all",
            answer(areas(&["maintainability"]), json!([]), "ready"),
        ),
        (
            "check findings with no finding",
            answer(areas(&[]), json!([]), "check findings"),
        ),
    ];

    for (what, text) in malformed {
        let parsed = parse_delivery_review(&text);
        assert!(parsed.is_err(), "{what} is refused, not read as {parsed:?}");
    }
}

#[test]
fn a_finding_missing_a_required_field_is_refused_even_in_an_all_ok_ready_answer() {
    let required = ["file", "line", "problem", "failure_scenario"];
    for field in required {
        let mut incomplete = finding("security");
        incomplete.as_object_mut().unwrap().remove(field);
        let mut mistyped = finding("security");
        mistyped[field] = if field == "line" {
            json!("12")
        } else {
            json!(12)
        };
        let mut blank = finding("security");
        blank[field] = if field == "line" {
            json!(0)
        } else {
            json!("  ")
        };
        for (what, bad) in [
            ("missing", incomplete),
            ("mistyped", mistyped),
            ("blank", blank),
        ] {
            let text = json!({
                "areas": areas(&[]),
                "findings": [bad],
                "where_to_look": [],
                "verdict": "ready",
            })
            .to_string();

            let parsed = parse_delivery_review(&text);

            assert!(
                parsed.is_err(),
                "a finding with its {field} {what} is refused, not read as {parsed:?}"
            );
        }
    }
}

#[test]
fn the_delivery_review_is_kept_with_the_review_rounds_and_rendered() {
    let text = json!({
        "areas": areas(&["testing"]),
        "findings": [finding("testing")],
        "where_to_look": [{"file": "db/migrate.sql", "line": 3, "why": "drops a column"}],
        "verdict": "check findings",
    })
    .to_string();
    let review = parse_delivery_review(&text).unwrap();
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
