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

/// An answer in the summary-and-recommendation form, with `findings` and no verdict of its own.
fn recommended(recommendation: &str, flagged: &[&str], findings: Value) -> String {
    json!({
        "summary": "Counts refunds. Safe to keep.",
        "recommendation": recommendation,
        "recommendation_reason": "Nothing blocks it.",
        "areas": areas(flagged),
        "findings": findings,
        "where_to_look": [],
    })
    .to_string()
}

fn acted(area: &str, severity: &str, action: &str) -> Value {
    let mut finding = finding(area);
    finding["severity"] = json!(severity);
    finding["action"] = json!(action);
    finding["why"] = json!(format!("why {action}"));
    finding
}

#[test]
fn a_recommended_answer_keeps_the_reviewers_severity_actions_and_summary() {
    let text = recommended(
        "keep, fix later",
        &["security"],
        json!([acted("security", "medium", "new feature")]),
    );

    let review = parse_delivery_review(&text).unwrap();

    assert_eq!(review["summary"], "Counts refunds. Safe to keep.");
    assert_eq!(review["recommendation"], "keep, fix later");
    assert_eq!(review["recommendation_reason"], "Nothing blocks it.");
    assert_eq!(review["findings"][0]["severity"], "medium");
    assert_eq!(review["findings"][0]["action"], "new feature");
    assert_eq!(review["findings"][0]["why"], "why new feature");
    assert_eq!(review["verdict"], "check findings");
}

#[test]
fn a_recommendation_its_findings_contradict_is_corrected_to_the_strictest_action() {
    let cases = [
        ("keep", vec!["optional", "fix now"], "fix now", "hold"),
        (
            "keep",
            vec!["no action", "new feature"],
            "keep, fix later",
            "check findings",
        ),
        ("fix now", vec!["optional", "no action"], "keep", "ready"),
    ];
    for (said, actions, corrected, verdict) in cases {
        let findings: Vec<Value> = actions
            .iter()
            .map(|action| acted("testing", "medium", action))
            .collect();
        let flagged: &[&str] = if findings.is_empty() {
            &[]
        } else {
            &["testing"]
        };

        let review = parse_delivery_review(&recommended(said, flagged, json!(findings))).unwrap();

        assert_eq!(
            review["recommendation"], corrected,
            "{said} with {actions:?}"
        );
        assert_eq!(review["verdict"], verdict, "{said} with {actions:?}");
        assert_eq!(
            review["reviewer_recommendation"], said,
            "{said} with {actions:?}"
        );
    }
}

#[test]
fn a_problem_from_before_the_run_is_never_to_fix_now_and_any_other_keeps_its_action() {
    let cases = [
        ("already there", "critical", "fix now", "new feature"),
        ("already there", "high", "fix now", "new feature"),
        ("already there", "medium", "fix now", "optional"),
        ("already there", "low", "no action", "no action"),
        ("made worse", "high", "fix now", "fix now"),
        ("this run", "high", "fix now", "fix now"),
        ("cannot tell", "high", "fix now", "fix now"),
        ("long ago", "high", "fix now", "fix now"),
    ];
    for (origin, severity, said, kept) in cases {
        let mut finding = acted("security", severity, said);
        finding["origin"] = json!(origin);

        let text = recommended("fix now", &["security"], json!([finding]));
        let review = parse_delivery_review(&text).unwrap();

        let finding = &review["findings"][0];
        assert_eq!(finding["action"], kept, "{origin}, {severity}");
        let known = (origin != "long ago").then_some(origin);
        assert_eq!(finding["origin"].as_str(), known);
    }
}

#[test]
fn a_recommended_answer_with_no_findings_is_refused_when_an_area_or_the_recommendation_says_it_has_some(
) {
    let lost = [
        (
            "a flagged critical area",
            recommended("keep", &["security"], json!([])),
        ),
        (
            "a flagged area",
            recommended("keep", &["maintainability"], json!([])),
        ),
        (
            "keep, fix later",
            recommended("keep, fix later", &[], json!([])),
        ),
        ("fix now", recommended("fix now", &[], json!([]))),
    ];
    for (what, text) in lost {
        let parsed = parse_delivery_review(&text);
        assert!(
            parsed.is_err(),
            "{what} with no finding is refused, not read as {parsed:?}"
        );
    }

    let clean = parse_delivery_review(&recommended("keep", &[], json!([]))).unwrap();
    assert_eq!(clean["recommendation"], "keep");
    assert_eq!(clean["verdict"], "ready");
}

#[test]
fn a_recommended_answer_with_a_bad_action_or_recommendation_is_refused() {
    let mut no_action = acted("testing", "medium", "fix now");
    no_action.as_object_mut().unwrap().remove("action");
    let mut null_action = acted("testing", "medium", "fix now");
    null_action["action"] = Value::Null;
    let malformed = [
        (
            "a finding with no action beside one with an action",
            recommended(
                "fix now",
                &["testing"],
                json!([acted("testing", "medium", "fix now"), no_action]),
            ),
        ),
        (
            "a null action",
            recommended("fix now", &["testing"], json!([null_action])),
        ),
        (
            "an unknown action",
            recommended(
                "fix now",
                &["testing"],
                json!([acted("testing", "medium", "fix soon")]),
            ),
        ),
        (
            "a finding with no action under a recommendation",
            recommended("keep", &["testing"], json!([finding("testing")])),
        ),
        (
            "an unknown recommendation",
            recommended(
                "ship it",
                &["testing"],
                json!([acted("testing", "medium", "optional")]),
            ),
        ),
    ];
    for (what, text) in malformed {
        let parsed = parse_delivery_review(&text);
        assert!(parsed.is_err(), "{what} is refused, not read as {parsed:?}");
    }

    let mut not_text = serde_json::from_str::<Value>(&recommended(
        "keep",
        &["testing"],
        json!([acted("testing", "medium", "optional")]),
    ))
    .unwrap();
    not_text["recommendation"] = json!(1);
    let parsed = parse_delivery_review(&not_text.to_string());
    assert!(
        parsed.is_err(),
        "a recommendation that is not text is refused, not read as {parsed:?}"
    );
}

#[test]
fn an_answer_with_actions_and_no_recommendation_gets_the_recommendation_of_its_strictest_action() {
    let mut text = serde_json::from_str::<Value>(&recommended(
        "keep",
        &["testing"],
        json!([
            acted("testing", "low", "optional"),
            acted("testing", "medium", "new feature")
        ]),
    ))
    .unwrap();
    text.as_object_mut().unwrap().remove("recommendation");

    let review = parse_delivery_review(&text.to_string()).unwrap();

    assert_eq!(review["recommendation"], "keep, fix later");
    assert_eq!(review["verdict"], "check findings");
    assert!(review.get("reviewer_recommendation").is_none());
}

#[test]
fn a_finding_keeps_its_plain_sentence_and_what_it_puts_at_risk() {
    // What the answer says of the risk, and what is kept of it.
    let cases = [
        (Some("data"), Some("data")),
        (Some("secret"), Some("secret")),
        (Some("access"), Some("access")),
        (Some("money"), Some("money")),
        (Some("none"), Some("none")),
        // Not a known risk and not "none": still a risk.
        (Some("privacy"), Some("other")),
        // Saying nothing usable is not saying there is none.
        (Some(""), Some("other")),
        (None, Some("other")),
    ];
    for (said, kept) in cases {
        let mut finding = acted("testing", "medium", "optional");
        finding["plain"] = json!("Refunds are counted twice.");
        if let Some(said) = said {
            finding["risk"] = json!(said);
        }

        let text = recommended("keep", &["testing"], json!([finding]));
        let review = parse_delivery_review(&text).unwrap();

        let finding = &review["findings"][0];
        assert_eq!(finding["plain"], "Refunds are counted twice.");
        assert_eq!(finding["risk"].as_str(), kept, "{said:?}");
    }
}

/// An answer with one finding, in testing, and the areas without one named in the two lists.
fn findings_only() -> Value {
    let clean: Vec<&str> = DELIVERY_REVIEW_AREAS
        .iter()
        .map(|a| a.id)
        .filter(|id| !["testing", "deployment"].contains(id))
        .collect();
    json!({
        "summary": "Counts refunds.",
        "recommendation": "keep",
        "recommendation_reason": "Nothing blocks it.",
        "ok": clean,
        "not_applicable": ["deployment"],
        "findings": [acted("testing", "low", "optional")],
        "where_to_look": [],
    })
}

#[test]
fn a_findings_only_answer_that_does_not_account_for_each_area_once_is_refused() {
    assert!(parse_delivery_review(&findings_only().to_string()).is_ok());
    let without = |id: &str| {
        let ok = findings_only()["ok"].as_array().unwrap().clone();
        Value::from_iter(ok.into_iter().filter(|area| area != id))
    };
    let with = |id: Value| {
        let mut ok = findings_only()["ok"].as_array().unwrap().clone();
        ok.push(id);
        Value::Array(ok)
    };
    // What is wrong, the field that says it, and what the reviewer is told of.
    let cases = [
        ("an area left out", "ok", without("security"), "security"),
        ("an unknown area", "ok", with(json!("styling")), "styling"),
        ("an entry that is no name", "ok", with(json!(7)), "7"),
        (
            "an ok area with a finding",
            "ok",
            with(json!("testing")),
            "testing",
        ),
        (
            "an area that does not apply with a finding",
            "not_applicable",
            json!(["deployment", "testing"]),
            "testing",
        ),
        (
            "an area in both lists",
            "ok",
            with(json!("deployment")),
            "deployment",
        ),
        (
            "a list that is no list",
            "not_applicable",
            json!("deployment"),
            "not_applicable",
        ),
    ];

    for (what, field, value, named) in cases {
        let mut answer = findings_only();
        answer[field] = value;
        let refused = parse_delivery_review(&answer.to_string()).expect_err(what);
        assert!(refused.contains(named), "{what}: {refused}");
    }
}

#[test]
fn a_findings_only_review_is_reported_with_its_findings_then_one_line_per_list_of_areas() {
    let review = parse_delivery_review(&findings_only().to_string()).unwrap();
    let mut report = json!({});

    attach_delivery_review(
        &mut report,
        &json!({"status": "reviewed", "review": review}),
    );

    let md = render_markdown(&report);
    let line_of = |text: &str| {
        let lines: Vec<usize> = md
            .lines()
            .enumerate()
            .filter(|(_, line)| line.contains(text))
            .map(|(n, _)| n)
            .collect();
        assert_eq!(lines.len(), 1, "{text} is on one line: {md}");
        lines[0]
    };
    let finding = line_of("the total ignores refunds");
    let ok = line_of("Security");
    assert_eq!(line_of("MR hygiene"), ok, "{md}");
    let not_applicable = line_of("Deployment");
    assert!(finding < ok && ok < not_applicable, "{md}");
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
