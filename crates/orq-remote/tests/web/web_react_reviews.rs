//! The React page behaves like the page it replaces: the built bundle runs in jsdom against scripted replies.

use crate::web_deps;

use serde_json::{json, Value};

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";

/// The harness output, or None when node or the web-src dependencies are not installed.
fn run(responses: Value, steps: Value) -> Option<Value> {
    let dir = env!("CARGO_MANIFEST_DIR");
    if !web_deps::ready() {
        return None;
    }
    let scenario = json!({"responses": responses, "steps": steps});
    match crate::web_deps::react_harness(format!("{dir}/web/app.react.js"), scenario.to_string()) {
        Ok(output) => {
            assert!(
                output.status.success(),
                "the harness failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            Some(serde_json::from_slice(&output.stdout).expect("the harness prints JSON"))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skipped: node is not installed");
            None
        }
        Err(error) => panic!("cannot run node: {error}"),
    }
}

fn page(out: &Value, frame: usize) -> String {
    out["frames"][frame]["settled"]["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .collect::<Vec<_>>()
        .join(" | ")
}

fn review(id: &str, feature: &str, status: &str, stale: bool) -> Value {
    json!({"run_id": id, "feature": feature, "project": "p", "current": true, "status": status, "risk": "low", "stale": stale, "link": null})
}

fn list() -> Value {
    json!({"status": 200, "json": {"reviews": [review("run-1", "first-feature", "approved", false), review("run-2", "second-feature", "needs changes", true)]}})
}

fn detail(stale: bool, link: Value) -> Value {
    let freshness = if stale { "stale" } else { "current" };
    json!({"status": 200, "json": {"stale": stale, "freshness": freshness, "link_allowed": !stale, "link": link, "summary": ["adds the thing"], "risks": [], "files": ["a.rs"], "tests": ["t"], "rounds": []}})
}

#[test]
fn a_slow_answer_for_an_earlier_page_never_draws_over_the_current_one() {
    let slow =
        json!({"status": 200, "hold": "json", "json": detail(false, Value::Null)["json"].clone()});
    let Some(out) = run(
        json!([list(), slow, list()]),
        json!([{"submit": TOKEN}, {"click": "button[data-open-run]", "index": 0}, {"back": true}, {"release": 1}]),
    ) else {
        return;
    };
    let shown = page(&out, 4);
    assert!(
        shown.contains("first-feature") && !shown.contains("adds the thing"),
        "{shown}"
    );
}

fn linked(link: &str, allowed: bool, merged_locally: Value) -> Value {
    let mut row = review("run-1", "linked-feature", "approved", false);
    row["link"] = json!(link);
    row["link_allowed"] = json!(allowed);
    row["merged_locally"] = merged_locally;
    json!({"status": 200, "json": {"reviews": [row]}})
}

#[test]
fn a_row_with_a_gitlab_link_offers_open_mr_in_a_new_tab_without_opening_the_row() {
    let href = "https://gitlab.example.com/g/r/-/merge_requests/9";
    let Some(out) = run(
        json!([linked(href, true, Value::Null)]),
        json!([{"submit": TOKEN}, {"nav": "a[data-row-link]"}]),
    ) else {
        return;
    };
    let links = report_links(&out["frames"][1]);
    assert_eq!(links.len(), 1, "{:?}", links);
    assert_eq!(
        (links[0]["text"].as_str(), links[0]["href"].as_str()),
        (Some("Open MR"), Some(href))
    );
    assert_eq!(
        (links[0]["target"].as_str(), links[0]["rel"].as_str()),
        (Some("_blank"), Some("noopener noreferrer"))
    );
    assert_eq!(
        out["frames"][2]["settled"]["path"], "/reviews",
        "tapping the link does not open the row"
    );
    assert_eq!(
        out["requests"].as_array().unwrap().len(),
        1,
        "no report was asked for"
    );
}

#[test]
fn a_row_with_a_github_link_says_open_pr_and_a_row_without_a_usable_link_shows_none() {
    let href = "https://github.com/o/r/pull/7";
    let Some(out) = run(
        json!([linked(href, true, Value::Null)]),
        json!([{"submit": TOKEN}]),
    ) else {
        return;
    };
    let links = report_links(&out["frames"][1]);
    assert_eq!(
        (
            links.len(),
            links[0]["text"].as_str(),
            links[0]["href"].as_str()
        ),
        (1, Some("Open PR"), Some(href)),
        "{:?}",
        links
    );
    for (link, allowed, merged) in [
        (href, false, Value::Null),
        ("http://github.com/o/r/pull/7", true, Value::Null),
        (href, true, json!("abc1234")),
    ] {
        let Some(out) = run(
            json!([linked(link, allowed, merged.clone())]),
            json!([{"submit": TOKEN}]),
        ) else {
            return;
        };
        assert!(
            report_links(&out["frames"][1]).is_empty(),
            "{link} {allowed} {merged}"
        );
        assert!(
            page(&out, 1).contains("linked-feature"),
            "the row is still listed"
        );
    }
}

/// A stale run's row and its detail, both allowed `href` and carrying `change`.
fn stale_with(href: &str, change: Value) -> (Value, Value) {
    let mut row = review("run-1", "stale-feature", "approved", true);
    row["freshness"] = json!("stale");
    row["link"] = json!(href);
    row["link_allowed"] = json!(true);
    row["change_since_review"] = change.clone();
    let mut report = detail(true, json!(href));
    report["json"]["link_allowed"] = json!(true);
    report["json"]["change_since_review"] = change;
    (json!({"status": 200, "json": {"reviews": [row]}}), report)
}

#[test]
fn a_stale_review_offers_its_link_as_changed_since_review_and_says_what_changed_in_the_list_and_the_detail(
) {
    let href = "https://gitlab.example.com/g/r/-/merge_requests/9";
    let change = json!({"kind": "merge", "summary": "Updated with main (merge)", "reviewed": "1111111", "head": "2222222", "target": "main", "files": [{"path": "models.py", "added": 1, "removed": 5}]});
    let (rows, report) = stale_with(href, change);
    let Some(out) = run(
        json!([rows, report]),
        json!([{"submit": TOKEN}, {"click": "button[data-open-run]", "index": 0}]),
    ) else {
        return;
    };
    for frame in [1, 2] {
        let links = report_links(&out["frames"][frame]);
        assert!(!links.is_empty(), "frame {frame}: {out}");
        for link in links {
            assert_eq!(
                (link["text"].as_str(), link["href"].as_str()),
                (Some("Open MR (changed since review)"), Some(href)),
                "frame {frame}: {out}"
            );
        }
    }
    assert!(
        page(&out, 1).contains("Updated with main (merge)"),
        "{}",
        page(&out, 1)
    );
    let shown = page(&out, 2);
    assert!(
        shown.contains("Updated with main (merge)") && shown.contains("models.py (+1 -5)"),
        "{shown}"
    );
    assert!(
        !shown.to_lowercase().contains("approve this") && !shown.contains("Merge now"),
        "nothing is approved or merged from here: {shown}"
    );
}

#[test]
fn the_detail_says_which_commits_came_after_the_review_or_that_a_merge_changed_nothing_or_names_the_heads(
) {
    let href = "https://github.com/o/r/pull/7";
    for (change, expected) in [
        (
            json!({"kind": "commits", "summary": "2 new commits since review", "reviewed": "1111111", "head": "2222222", "count": 2, "commits": ["second change", "first change"], "files_changed": 3}),
            vec![
                "2 new commits since review",
                "second change",
                "first change",
                "3 files changed",
            ],
        ),
        (
            json!({"kind": "merge", "summary": "Updated with main (merge)", "reviewed": "1111111", "head": "2222222", "files": []}),
            vec!["Updated with main (merge)", "no conflict changes"],
        ),
        (
            json!({"kind": "unknown", "summary": "Changed since review", "reviewed": "1111111", "head": "2222222"}),
            vec!["Changed since review", "1111111", "2222222"],
        ),
        (
            json!({"kind": "rewritten", "summary": "Branch rewritten since review (force push)", "reviewed": "1111111", "head": "2222222"}),
            vec!["Branch rewritten since review (force push)"],
        ),
    ] {
        let (rows, report) = stale_with(href, change.clone());
        let Some(out) = run(
            json!([rows, report]),
            json!([{"submit": TOKEN}, {"click": "button[data-open-run]", "index": 0}]),
        ) else {
            return;
        };
        let shown = page(&out, 2);
        for text in expected {
            assert!(shown.contains(text), "{text} for {change}: {shown}");
        }
        let links = report_links(&out["frames"][2]);
        assert!(
            links
                .iter()
                .any(|l| l["text"] == "Open PR (changed since review)"),
            "{out}"
        );
    }
}

#[test]
fn a_reviews_row_shows_the_recommendation_and_its_report_the_summary_an_old_review_the_verdict() {
    let mut recommended = review("run-1", "new-feature", "approved", false);
    recommended["delivery_verdict"] = json!("check findings");
    recommended["delivery_recommendation"] = json!("keep, fix later");
    recommended["delivery_summary"] = json!("Adds the export screen.");
    recommended["delivery_recommendation_reason"] = json!("The retry is still missing.");
    let mut old = review("run-2", "old-feature", "approved", false);
    old["delivery_verdict"] = json!("hold");
    let selectors = [
        "[data-open-run=\"run-1\"] [data-delivery-recommendation=\"keep, fix later\"]",
        "[data-open-run=\"run-1\"] [data-delivery-verdict]",
        "[data-open-run=\"run-2\"] [data-delivery-verdict=\"hold\"]",
        "article [data-delivery-summary]",
    ];
    if !web_deps::ready() {
        return;
    }
    let scenario = json!({
        "url": "/reviews",
        "responses": [
            {"status": 200, "json": {"reviews": [recommended, old]}},
            detail(false, Value::Null),
        ],
        "steps": [{"submit": TOKEN}, {"click": "[data-open-run=\"run-1\"]"}],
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
    let out: Value = serde_json::from_slice(&output.stdout).unwrap();
    let count = |selector: &str| out["frames"][2]["settled"]["matches"][selector].as_u64();

    assert_eq!(count(selectors[0]), Some(1));
    assert_eq!(count(selectors[1]), Some(0));
    assert_eq!(count(selectors[2]), Some(1));
    assert_eq!(count(selectors[3]), Some(1));
    let shown = page(&out, 2);
    assert!(
        shown.contains("Adds the export screen.") && shown.contains("The retry is still missing."),
        "{shown}"
    );
}

/// The links the report offers: every link on the page but the settings cog beside the project picker.
fn report_links(frame: &Value) -> Vec<&Value> {
    frame["settled"]["links"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["settings"] != true)
        .collect()
}
