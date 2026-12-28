//! The run page's Delivery review section: the verdict and a row per area, areas with findings first and
//! by severity, the ones that do not apply collapsed.

use crate::web_chromium;
use crate::web_deps::{self, last, projects, with_token, TOKEN};

use serde_json::{json, Value};

/// The page of a run whose delivery review is `review` (none when null) after `steps`, with
/// `selectors` counted; `None` when the web dependencies are not installed.
fn page(review: Value, steps: Vec<Value>, selectors: &[&str]) -> Option<Value> {
    let mut run = json!({"run_id": "r-rev", "feature": "f-r-rev", "state": "needs_review", "stage": null, "started_at": null, "updated_at": null, "target_branch": "main"});
    if !review.is_null() {
        run["delivery_review"] = review;
    }
    let scenario = json!({
        "url": "/projects/alpha/orchestrations/r-rev",
        "responses": [
            {"status": 200, "json": {"run": run, "events": [], "next_cursor": null, "remote_actions": true}},
            projects(),
            {"status": 200, "stream": [], "end": "hold"},
            {"status": 202, "json": {"run": "r-rev"}},
        ],
        "steps": with_token(steps),
        "selectors": selectors,
    });
    web_deps::run(scenario)
}

fn count(out: &Value, selector: &str) -> u64 {
    web_deps::count(last(out), selector)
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
        "findings": [local, linked], "where_to_look": []});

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
    // What is wrong comes first, its place and the rest under it.
    let shown = [
        "logs the token",
        "src/a.rs:3",
        "scenario of logs the token",
        "check of logs the token",
        "an unused trait",
        "src/b.rs:8",
        "@@ -8 +8 @@\n+trait Unused {}",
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

fn acted(severity: &str, action: &str, problem: &str, why: &str) -> Value {
    let mut found = finding(severity, "testing", "src/a.rs", 3, problem);
    found["action"] = json!(action);
    found["why"] = json!(why);
    found
}

#[test]
fn the_summary_and_recommendation_come_first_then_the_findings_grouped_by_action() {
    let review = json!({"status": "reviewed", "verdict": "hold",
        "summary": "Adds the export. One real 500 to fix.",
        "recommendation": "fix now", "recommendation_reason": "A user meets the 500.",
        "areas": [area("Testing", "high", "findings")],
        "findings": [
            acted("low", "optional", "a tidier name", "only reads better"),
            acted("medium", "new feature", "no paging", "only past 1000 rows"),
            acted("high", "fix now", "a 500 on export", "every export fails"),
            acted("low", "no action", "a long line", "the formatter keeps it"),
        ],
        "where_to_look": []});

    let Some(out) = page(
        review,
        vec![],
        &[
            "[data-delivery-summary]",
            "[data-delivery-recommendation=\"fix now\"]",
            "[data-delivery-action-group]",
            "[data-delivery-action-group=\"fix now\"] [data-delivery-finding]",
            "[data-delivery-action-group=\"optional\"] [data-delivery-finding]",
        ],
    ) else {
        return;
    };

    assert_eq!(count(&out, "[data-delivery-summary]"), 1);
    assert_eq!(count(&out, "[data-delivery-recommendation=\"fix now\"]"), 1);
    assert_eq!(count(&out, "[data-delivery-action-group]"), 4);
    assert_eq!(
        count(
            &out,
            "[data-delivery-action-group=\"fix now\"] [data-delivery-finding]"
        ),
        1
    );
    assert_eq!(
        count(
            &out,
            "[data-delivery-action-group=\"optional\"] [data-delivery-finding]"
        ),
        1
    );
    let shown = [
        "Adds the export. One real 500 to fix.",
        "A user meets the 500.",
        "a 500 on export",
        "every export fails",
        "no paging",
        "only past 1000 rows",
        "a tidier name",
        "only reads better",
        "a long line",
        "the formatter keeps it",
    ];
    assert_eq!(in_page_order(&out, &shown), shown);
}

#[test]
fn a_findings_only_review_shows_its_findings_then_one_line_per_list_of_areas() {
    let mut areas = [
        area("Testing", "high", "findings"),
        area("Security", "critical", "ok"),
        area("Architecture", "high", "ok"),
        area("Deployment", "medium", "not applicable"),
    ];
    for area in &mut areas {
        area.as_object_mut().unwrap().remove("checked");
    }
    let review = json!({"status": "reviewed", "verdict": "hold",
        "summary": "Adds the export.", "recommendation": "fix now", "recommendation_reason": "A 500.",
        "areas": areas,
        "findings": [acted("high", "fix now", "a 500 on export", "every export fails")],
        "where_to_look": [{"file": "src/a.rs", "line": 9, "why": "permissions"}]});

    let Some(out) = page(
        review,
        vec![],
        &[
            "[data-delivery-area]",
            "[data-delivery-not-applicable]",
            "[data-delivery-areas]",
        ],
    ) else {
        return;
    };

    assert_eq!(count(&out, "[data-delivery-area]"), 0);
    assert_eq!(count(&out, "[data-delivery-not-applicable]"), 0);
    assert_eq!(count(&out, "[data-delivery-areas]"), 2);
    let texts = last(&out)["settled"]["texts"].as_array().unwrap();
    let naming = |wanted: &str| {
        texts
            .iter()
            .position(|text| text.as_str().unwrap().contains(wanted))
            .unwrap_or_else(|| panic!("{wanted} is not shown: {texts:?}"))
    };
    let order = [
        naming("a 500 on export"),
        naming("Security"),
        naming("Deployment"),
        naming("permissions"),
    ];
    assert!(order.is_sorted(), "{order:?}: {texts:?}");
    assert_eq!(naming("Architecture"), naming("Security"), "{texts:?}");
}

#[test]
fn the_tokens_a_review_used_show_in_one_line_and_a_review_without_numbers_has_none() {
    let used = |usage: Value| {
        let review = json!({"status": "reviewed", "verdict": "ready", "areas": [], "findings": [],
            "where_to_look": [], "usage": usage});
        page(review, vec![], &["[data-delivery-usage]"])
    };
    let Some(priced) =
        used(json!({"input": 1234, "cached_input": 56789, "output": 321, "cost_usd": 0.25}))
    else {
        return;
    };
    let unpriced = used(json!({"input": 1234, "cached_input": 0, "output": 321})).unwrap();
    let none = used(Value::Null).unwrap();

    let line = |out: &Value| {
        let texts = last(out)["settled"]["texts"].as_array().unwrap().clone();
        let mut lines = texts
            .iter()
            .filter_map(Value::as_str)
            .filter(|text| text.contains("1,234"));
        let line = lines.next().unwrap_or_default().to_string();
        assert_eq!(lines.next(), None, "one line: {texts:?}");
        line
    };
    for number in ["56,789", "321", "0.25"] {
        assert!(line(&priced).contains(number), "{}", line(&priced));
    }
    assert!(line(&unpriced).contains("321"), "{}", line(&unpriced));
    assert!(!line(&unpriced).contains('$'), "{}", line(&unpriced));
    assert_eq!(count(&none, "[data-delivery-usage]"), 0);
}

#[test]
fn send_back_starts_with_the_fix_now_findings_chosen() {
    let review = json!({"status": "reviewed", "verdict": "hold", "send_back": {"left": 2},
        "summary": "Adds the export.", "recommendation": "fix now", "recommendation_reason": "A 500.",
        "areas": [area("Testing", "high", "findings")],
        "findings": [
            acted("medium", "new feature", "no paging", "only past 1000 rows"),
            acted("high", "fix now", "a 500 on export", "every export fails"),
        ],
        "preselected": [1], "where_to_look": []});
    let steps = vec![
        json!({"click": "[data-send-back]"}),
        json!({"click": "[data-confirm]"}),
    ];

    let Some(out) = page(review, steps, &["[data-send-back-finding]"]) else {
        return;
    };

    let sent: Vec<(String, Value)> = out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|request| request["method"] == "POST")
        .map(|request| {
            let body = serde_json::from_str(request["body"].as_str().unwrap()).unwrap();
            (request["url"].as_str().unwrap().to_string(), body)
        })
        .collect();
    assert_eq!(
        sent,
        [(
            "/api/projects/alpha/runs/r-rev/send-back".to_string(),
            json!({"findings": [1], "note": ""})
        )],
        "{out}"
    );
}

#[test]
fn what_can_wait_is_folded_with_its_count_until_it_is_ticked() {
    let found = |action: &str, problem: &str, plain: Option<&str>, fold: Option<&str>| {
        let mut found = acted("medium", action, problem, "a reason");
        if let Some(plain) = plain {
            found["plain"] = json!(plain);
        }
        if let Some(fold) = fold {
            found["fold"] = json!(fold);
        }
        found
    };
    let review = json!({"status": "reviewed", "verdict": "hold", "send_back": {"left": 2},
        "summary": "Adds the export.", "recommendation": "fix now", "recommendation_reason": "A 500.",
        "areas": [area("Testing", "high", "findings")],
        "findings": [
            found("fix now", "handler unwraps", Some("Export fails."), None),
            found("fix now", "a stale cache", None, Some("skipped")),
            found("optional", "a tidier name", None, Some("optional")),
            found("fix now", "rows are dropped", Some("Rows can be lost."), None),
        ],
        "preselected": [0], "where_to_look": []});
    let selectors = [
        "[data-delivery-action-group] [data-delivery-finding]",
        "details[data-delivery-folded=\"skipped\"] [data-delivery-finding]",
        "details[data-delivery-folded=\"optional\"] [data-delivery-finding]",
        "[data-delivery-finding] > details[data-delivery-details]",
        "details[data-delivery-folded][open]",
        "details[data-delivery-folded=\"skipped\"][open]",
    ];
    let tick = vec![json!({"click": "[data-send-back-finding=\"1\"]"})];

    let Some(out) = page(review, tick, &selectors) else {
        return;
    };

    let before = |selector: &str| out["frames"][1]["settled"]["matches"][selector].clone();
    assert_eq!(selectors.map(before), [2, 1, 1, 4, 0, 0].map(Value::from));
    assert_eq!(
        count(&out, "details[data-delivery-folded=\"skipped\"][open]"),
        1,
        "a ticked finding is not hidden"
    );
    assert_eq!(count(&out, "details[data-delivery-folded][open]"), 1);
    // The plain sentence comes before the problem; a finding without one shows its problem once.
    let shown = [
        "Export fails.",
        "handler unwraps",
        "Rows can be lost.",
        "rows are dropped",
        "a stale cache",
        "a tidier name",
    ];
    assert_eq!(in_page_order(&out, &shown), shown);
    let texts = last(&out)["settled"]["texts"].as_array().unwrap();
    let counted = texts
        .iter()
        .filter(|text| text.as_str().unwrap().contains("(1)"));
    assert_eq!(counted.count(), 2, "{texts:?}");
}

/// The texts of the page of a review with a "fix now" finding for each of `judged` (what the second
/// look said of it, if anything) and `second_look`, with `selectors` counted.
fn second_looked(
    judged: &[Value],
    second_look: Value,
    selectors: &[&str],
) -> Option<(Value, Vec<String>)> {
    let findings: Vec<Value> = judged
        .iter()
        .map(|judged| {
            let mut found = acted("high", "fix now", "a 500 on export", "every export fails");
            if !judged.is_null() {
                found["second_look"] = judged.clone();
            }
            found
        })
        .collect();
    let review = json!({"status": "reviewed", "verdict": "hold", "summary": "Adds the export.",
        "recommendation": "fix now", "recommendation_reason": "A 500.",
        "areas": [area("Testing", "high", "findings")], "findings": findings, "where_to_look": [],
        "usage": {"input": 1234, "cached_input": 0, "output": 321}, "second_look": second_look});
    let out = page(review, vec![], selectors)?;
    let texts = last(&out)["settled"]["texts"].as_array().unwrap().iter();
    let texts = texts.filter_map(Value::as_str).map(str::to_string);
    let texts = texts.collect();
    Some((out, texts))
}

#[test]
fn the_second_look_shows_beside_its_findings_with_its_count_and_its_tokens_apart() {
    let judged = [
        json!({"answer": "skip", "reason": "the caller checks it"}),
        json!({"answer": "worth fixing", "reason": "nothing catches it"}),
        Value::Null,
    ];
    let looked = json!({"status": "answered", "reason": null,
        "worth_fixing": "1 of 3 worth fixing, 1 not judged",
        "usage": {"input": 5678, "cached_input": 0, "output": 90}});
    let selectors = [
        "[data-delivery-finding]",
        "[data-second-look=\"skip\"]",
        "[data-second-look=\"worth fixing\"]",
        "[data-second-look]",
        "[data-second-look-missing]",
    ];

    let Some((out, texts)) = second_looked(&judged, looked, &selectors) else {
        return;
    };

    let counts = selectors.map(|selector| count(&out, selector));
    assert_eq!(counts, [3, 1, 1, 2, 0], "{texts:?}");
    let said = |wanted: &[&str]| {
        let holds = |text: &&String| wanted.iter().all(|word| text.contains(word));
        texts.iter().filter(holds).count()
    };
    assert_eq!(said(&["skip", "the caller checks it"]), 1, "{texts:?}");
    assert_eq!(
        said(&["worth fixing", "nothing catches it"]),
        1,
        "{texts:?}"
    );
    assert_eq!(said(&["Fix now", "1 of 3 worth fixing"]), 1, "{texts:?}");
    assert_eq!(said(&["1,234"]), 1, "{texts:?}");
    assert_eq!(said(&["5,678"]), 1, "{texts:?}");
    assert_eq!(said(&["1,234", "5,678"]), 0, "{texts:?}");
}

#[test]
fn a_finding_that_needs_its_owners_decision_says_which_beside_it() {
    let judged = [
        json!({"answer": "needs a decision", "reason": "the totals are not stored",
        "decision": "Add a migration for the totals?"}),
    ];
    let looked =
        json!({"status": "answered", "reason": null, "worth_fixing": "0 of 1 worth fixing"});

    let Some((_, texts)) = second_looked(&judged, looked, &[]) else {
        return;
    };

    let holds = |text: &String| {
        [
            "the totals are not stored",
            "Add a migration for the totals?",
        ]
        .iter()
        .all(|said| text.contains(said))
    };
    assert!(texts.iter().any(holds), "{texts:?}");
}

#[test]
fn a_run_orq_sent_back_by_itself_says_so_with_the_findings_it_was_sent_back_with() {
    let findings = ["a 500 on export", "a slow query", "a lost order"]
        .map(|problem| acted("high", "fix now", problem, "it breaks"));
    let review = json!({"status": "reviewed", "verdict": "hold", "summary": "Adds the export.",
        "recommendation": "fix now", "recommendation_reason": "A 500.",
        "areas": [area("Testing", "high", "findings")], "findings": findings, "where_to_look": [],
        "sent_back_by_orq": [0, 2]});

    let Some(out) = page(review, vec![], &["[data-sent-back-by-orq] li"]) else {
        return;
    };

    assert_eq!(count(&out, "[data-sent-back-by-orq] li"), 2, "{out}");
    let texts = last(&out)["settled"]["texts"].as_array().unwrap().iter();
    let texts: Vec<&str> = texts.filter_map(Value::as_str).collect();
    let said = |problem: &str| texts.iter().filter(|text| **text == problem).count();
    // Each is said once in the list of findings, and those it was sent back with once more.
    let times = ["a 500 on export", "a slow query", "a lost order"].map(said);
    assert_eq!(times, [2, 1, 2], "{texts:?}");
}

#[test]
fn a_missing_second_look_is_said_in_one_line() {
    let missing = json!({"status": "missing", "reason": "it ran out of time", "worth_fixing": null, "usage": null});
    let selectors = ["[data-second-look-missing]", "[data-second-look]"];

    let Some((out, texts)) = second_looked(&[Value::Null], missing, &selectors) else {
        return;
    };

    let counts = selectors.map(|selector| count(&out, selector));
    assert_eq!(counts, [1, 0], "{texts:?}");
    let said = texts
        .iter()
        .filter(|text| text.contains("it ran out of time"));
    assert_eq!(said.count(), 1, "{texts:?}");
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
            {"sha": "d".repeat(40), "stage": "ci_fix", "subject": "fix the pipeline"}]});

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

#[test]
fn an_unavailable_review_says_why_and_a_run_without_one_shows_nothing_of_it() {
    let selectors = [
        "[data-delivery-review]",
        "[data-delivery-unavailable]",
        "[data-delivery-verdict]",
    ];
    let unavailable = json!({"status": "unavailable", "reason": "the reviewer timed out"});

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
    let Some(out) = web_deps::run(scenario) else {
        return;
    };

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
        "where_to_look": [place], "fix_commits": [{"sha": "c".repeat(40), "stage": "gate_fix", "subject": word}]});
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
        let steps = json!([{"click": "[data-delivery-hunk-toggle]"}]);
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
        "findings": [], "where_to_look": [], "fix_commits": null});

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
