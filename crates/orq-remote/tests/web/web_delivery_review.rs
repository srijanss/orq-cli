//! The run page's Delivery review section: the verdict and a row per area, areas with findings first and
//! by severity, the ones that do not apply collapsed.

use crate::web_chromium;
use crate::web_deps;

use serde_json::{json, Value};
use std::process::Command;

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";

/// The page of a run whose delivery review is `review` (none when null) after `steps`, with
/// `selectors` counted; `None` when the web dependencies are not installed.
fn page(review: Value, steps: Vec<Value>, selectors: &[&str]) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let mut run = json!({"run_id": "r-rev", "feature": "f-r-rev", "state": "needs_review", "stage": null, "started_at": null, "updated_at": null, "target_branch": "main"});
    if !review.is_null() {
        run["delivery_review"] = review;
    }
    let projects = json!({"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]});
    let mut all = vec![json!({"submit": TOKEN})];
    all.extend(steps);
    let scenario = json!({
        "url": "/projects/alpha/orchestrations/r-rev",
        "responses": [
            {"status": 200, "json": {"run": run, "events": [], "next_cursor": null, "remote_actions": true}},
            {"status": 200, "json": projects},
            {"status": 200, "stream": [], "end": "hold"},
            {"status": 202, "json": {"run": "r-rev"}},
        ],
        "steps": all,
        "selectors": selectors,
    });
    let dir = env!("CARGO_MANIFEST_DIR");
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

fn last(out: &Value) -> &Value {
    out["frames"].as_array().unwrap().last().unwrap()
}

fn count(out: &Value, selector: &str) -> u64 {
    last(out)["settled"]["matches"][selector].as_u64().unwrap()
}

/// The page's texts that are one of `wanted`, in page order.
fn in_page_order<'a>(out: &'a Value, wanted: &[&str]) -> Vec<&'a str> {
    last(out)["settled"]["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .filter(|text| wanted.contains(text))
        .collect()
}

fn area(title: &str, severity: &str, verdict: &str) -> Value {
    let id = title.to_lowercase().replace(' ', "_");
    json!({"area": id, "title": title, "severity": severity, "verdict": verdict, "checked": format!("checked {id}")})
}

fn finding(severity: &str, area: &str, file: &str, line: u64, problem: &str) -> Value {
    json!({"area": area, "severity": severity, "file": file, "line": line, "problem": problem,
        "failure_scenario": format!("scenario of {problem}"), "check": format!("check of {problem}")})
}

#[test]
fn each_finding_shows_what_is_wrong_and_points_at_the_review_request_line_or_opens_its_hunk() {
    let mut linked = finding("critical", "security", "src/a.rs", 3, "logs the token");
    linked["link"] = json!("https://gitlab.example/g/a/-/blob/bbb/src/a.rs#L3");
    let mut local = finding("medium", "complexity", "src/b.rs", 8, "an unused trait");
    local["hunk"] = json!("@@ -8 +8 @@\n+trait Unused {}");
    let review = json!({"status": "reviewed", "verdict": "hold",
        "areas": [area("Security", "critical", "findings"), area("Complexity", "medium", "findings")],
        "findings": [local, linked], "where_to_look": [], "held": false});

    let Some(out) = page(
        review,
        vec![json!({"click": "[data-delivery-hunk-toggle]"})],
        &[
            "[data-delivery-finding]",
            "a[data-delivery-place][href=\"https://gitlab.example/g/a/-/blob/bbb/src/a.rs#L3\"]",
            "button[data-delivery-hunk-toggle][aria-expanded=\"true\"]",
            "[data-delivery-hunk]",
        ],
    ) else {
        return;
    };

    assert_eq!(count(&out, "[data-delivery-finding]"), 2);
    assert_eq!(
        count(
            &out,
            "a[data-delivery-place][href=\"https://gitlab.example/g/a/-/blob/bbb/src/a.rs#L3\"]"
        ),
        1
    );
    let shown = [
        "src/a.rs:3",
        "logs the token",
        "scenario of logs the token",
        "check of logs the token",
        "src/b.rs:8",
        "@@ -8 +8 @@\n+trait Unused {}",
        "an unused trait",
    ];
    assert_eq!(in_page_order(&out, &shown), shown);
    assert_eq!(
        count(
            &out,
            "button[data-delivery-hunk-toggle][aria-expanded=\"true\"]"
        ),
        1
    );
    assert_eq!(count(&out, "[data-delivery-hunk]"), 1);
    let opened = out["frames"][1]["settled"]["matches"]["[data-delivery-hunk]"].clone();
    assert_eq!(opened, 0, "the hunk is closed until its place is clicked");
}

#[test]
fn a_review_that_could_not_be_posted_says_so_with_why() {
    let review = json!({"status": "reviewed", "verdict": "ready", "areas": [], "findings": [],
        "where_to_look": [], "not_posted": "OrqReviews: glab exited with 1"});

    let Some(out) = page(review, Vec::new(), &["[data-delivery-not-posted]"]) else {
        return;
    };

    assert_eq!(count(&out, "[data-delivery-not-posted]"), 1);
    let said = ["Not posted to the MR: OrqReviews: glab exited with 1"];
    assert_eq!(in_page_order(&out, &said), said);
}

#[test]
fn where_to_look_names_each_place_with_why_and_marks_the_commits_made_after_the_in_run_review() {
    let link = "https://github.com/o/a/blob/bbb/migrations/1.sql#L1";
    let review = json!({"status": "reviewed", "verdict": "ready", "areas": [], "findings": [],
        "where_to_look": [{"file": "migrations/1.sql", "line": 1, "why": "a new table", "link": link},
            {"file": "src/a.rs", "line": 9, "why": "permissions"}],
        "fix_commits": [{"sha": "c".repeat(40), "stage": "gate_fix", "subject": "fix the gate"},
            {"sha": "d".repeat(40), "stage": "ci_fix", "subject": "fix the pipeline"}],
        "held": false});

    let Some(out) = page(
        review,
        vec![],
        &[
            "[data-delivery-look] a[href=\"https://github.com/o/a/blob/bbb/migrations/1.sql#L1\"]",
            "[data-delivery-look]",
            "[data-delivery-fix-commit]",
        ],
    ) else {
        return;
    };

    assert_eq!(
        count(
            &out,
            "[data-delivery-look] a[href=\"https://github.com/o/a/blob/bbb/migrations/1.sql#L1\"]"
        ),
        1
    );
    assert_eq!(count(&out, "[data-delivery-look]"), 2);
    assert_eq!(count(&out, "[data-delivery-fix-commit]"), 2);
    let shown = [
        "migrations/1.sql:1",
        "a new table",
        "src/a.rs:9",
        "permissions",
        "gate-fix",
        "cccccccc",
        "fix the gate",
        "ci-fix",
        "dddddddd",
        "fix the pipeline",
    ];
    assert_eq!(in_page_order(&out, &shown), shown);
}

fn posts(out: &Value) -> Vec<&Value> {
    out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["method"] == "POST")
        .map(|r| &r["url"])
        .collect()
}

#[test]
fn a_held_run_is_merged_anyway_after_asking_or_kept_held() {
    let review = |held: bool| json!({"status": "reviewed", "verdict": "hold", "areas": [], "findings": [], "where_to_look": [], "held": held});
    let buttons = [
        "[data-merge-anyway]",
        "[data-keep-held]",
        "[data-delivery-kept]",
    ];

    let merge = vec![
        json!({"click": "[data-merge-anyway]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(merged) = page(review(true), merge, &buttons) else {
        return;
    };
    let kept = page(
        review(true),
        vec![json!({"click": "[data-keep-held]"})],
        &buttons,
    )
    .unwrap();
    let not_held = page(review(false), vec![], &buttons).unwrap();

    let offered = &merged["frames"][1]["settled"]["matches"];
    assert_eq!(offered["[data-merge-anyway]"], 1);
    assert_eq!(offered["[data-keep-held]"], 1);
    assert_eq!(
        posts(&merged),
        ["/api/projects/alpha/runs/r-rev/merge-anyway"]
    );
    assert_eq!(count(&kept, "[data-merge-anyway]"), 0);
    assert_eq!(count(&kept, "[data-keep-held]"), 0);
    assert_eq!(count(&kept, "[data-delivery-kept]"), 1);
    assert!(posts(&kept).is_empty());
    assert_eq!(count(&not_held, "[data-merge-anyway]"), 0);
    assert_eq!(count(&not_held, "[data-keep-held]"), 0);
}

#[test]
fn an_unavailable_review_says_why_and_a_run_without_one_shows_nothing_of_it() {
    let selectors = [
        "[data-delivery-review]",
        "[data-delivery-unavailable]",
        "[data-delivery-verdict]",
    ];
    let unavailable =
        json!({"status": "unavailable", "reason": "the reviewer timed out", "held": false});

    let Some(failed) = page(unavailable, vec![], &selectors) else {
        return;
    };
    let off = page(Value::Null, vec![], &selectors).unwrap();

    let sentence = "Delivery review unavailable: the reviewer timed out";
    assert_eq!(in_page_order(&failed, &[sentence]), [sentence]);
    assert_eq!(count(&failed, "[data-delivery-unavailable]"), 1);
    assert_eq!(count(&failed, "[data-delivery-verdict]"), 0);
    assert_eq!(count(&off, "[data-delivery-review]"), 0);
}

#[test]
fn each_review_row_names_the_verdict_of_its_delivery_review_and_a_row_without_one_none() {
    if !web_deps::ready() {
        return;
    }
    let verdicts = [
        json!("hold"),
        json!("check findings"),
        json!("ready"),
        json!("unavailable"),
        Value::Null,
    ];
    let rows: Vec<Value> = verdicts
        .iter()
        .enumerate()
        .map(|(n, verdict)| {
            json!({"run_id": format!("run-{n}"), "feature": format!("f-{n}"), "status": "open", "risk": "low", "stale": false, "freshness": "current",
                "generated_at": format!("2026-10-0{}T10:00:00Z", 9 - n), "delivery_verdict": verdict})
        })
        .collect();
    let selectors = [
        ".review-row .review-tags [data-delivery-verdict]",
        ".review-row:first-child .review-tags [data-delivery-verdict=\"hold\"]",
    ];
    let scenario = json!({"url": "/reviews", "responses": [{"status": 200, "json": {"reviews": rows}}],
        "steps": [{"submit": TOKEN}], "selectors": selectors});
    let dir = env!("CARGO_MANIFEST_DIR");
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

    assert_eq!(count(&out, selectors[0]), 4);
    assert_eq!(count(&out, selectors[1]), 1);
    let shown = [
        "Delivery: Hold",
        "Delivery: Check findings",
        "Delivery: Ready",
        "Delivery: Unavailable",
    ];
    assert_eq!(in_page_order(&out, &shown), shown);
}

#[test]
fn the_delivery_review_fits_a_phone_with_a_hunk_open() {
    let Some(chromium) = web_chromium::binary() else {
        return;
    };
    let word = "w".repeat(160);
    let path = format!("crates/{}.rs", "p".repeat(111));
    let place =
        json!({"file": path, "line": 1234, "why": word, "hunk": format!("@@ -1 +1 @@\n+{word}")});
    let mut found = finding("critical", "security", &path, 1234, &word);
    found["hunk"] = place["hunk"].clone();
    let mut wide = area("Security", "critical", "findings");
    wide["checked"] = json!(word);
    let review = json!({"status": "reviewed", "verdict": "hold", "areas": [wide], "findings": [found],
        "where_to_look": [place], "fix_commits": [{"sha": "c".repeat(40), "stage": "gate_fix", "subject": word}], "held": true});
    let run = json!({"run_id": "r-rev", "feature": "f-r-rev", "state": "blocked", "stage": null, "started_at": null, "updated_at": null, "target_branch": "main", "delivery_review": review});
    let replies = [
        web_chromium::get(
            "/api/projects",
            json!({"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]}),
        ),
        web_chromium::get(
            "/api/projects/alpha/runs/r-rev",
            json!({"run": run, "events": [], "next_cursor": null, "remote_actions": true}),
        ),
    ];

    for width in [360, 390] {
        for steps in [
            json!([{"click": "[data-delivery-hunk-toggle]"}]),
            json!([{"click": "[data-merge-anyway]"}]),
        ] {
            let out = web_chromium::measure(
                &chromium,
                width,
                "/projects/alpha/orchestrations/r-rev",
                &replies,
                steps.clone(),
            );
            let result = &out.result;
            assert!(
                result.get("error").is_none(),
                "{width} px, {steps}: {result}"
            );
            assert!(
                result["scrollWidth"].as_u64() <= result["clientWidth"].as_u64(),
                "{width} px, {steps}: the page scrolls sideways: {result}"
            );
            assert_eq!(result["offenders"], json!([]), "{width} px, {steps}");
        }
    }
}

#[test]
fn the_verdict_and_the_areas_show_with_findings_first_by_severity_and_the_rest_collapsed() {
    let areas = [
        area("Specification compliance", "critical", "ok"),
        area("Maintainability", "medium", "findings"),
        area("Testing", "high", "findings"),
        area("Complexity", "medium", "not applicable"),
        area("Security", "critical", "findings"),
        area("Architecture", "high", "ok"),
    ];
    let review = json!({"status": "reviewed", "verdict": "check findings", "areas": areas,
        "findings": [], "where_to_look": [], "fix_commits": null, "held": false});

    let Some(out) = page(
        review,
        vec![],
        &[
            "[data-delivery-review] [data-delivery-verdict=\"check findings\"]",
            "[data-delivery-area]",
            "details[data-delivery-not-applicable] [data-delivery-area]",
            "details[data-delivery-not-applicable][open]",
        ],
    ) else {
        return;
    };

    assert_eq!(
        count(
            &out,
            "[data-delivery-review] [data-delivery-verdict=\"check findings\"]"
        ),
        1
    );
    assert_eq!(count(&out, "[data-delivery-area]"), 6);
    assert_eq!(
        count(
            &out,
            "details[data-delivery-not-applicable] [data-delivery-area]"
        ),
        1
    );
    assert_eq!(
        count(&out, "details[data-delivery-not-applicable][open]"),
        0
    );
    let titles = [
        "Security",
        "Testing",
        "Maintainability",
        "Specification compliance",
        "Architecture",
        "Complexity",
    ];
    assert_eq!(in_page_order(&out, &titles), titles);
    assert_eq!(
        in_page_order(&out, &["Check findings", "Critical", "checked security"]),
        ["Check findings", "Critical", "checked security", "Critical"]
    );
}
