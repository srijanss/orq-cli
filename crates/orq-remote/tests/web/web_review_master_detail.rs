//! A project's Reviews page: with a report open, the list stays beside it on a wide screen and a
//! phone shows the report alone with a Back button. One report component draws it either way.

use crate::web_cascade::{css, parse};
use crate::web_deps::{self, joined_texts as shown, projects, TOKEN};

use serde_json::{json, Value};

fn run(url: &str, responses: Value, steps: Value) -> Option<Value> {
    run_with(url, responses, steps, json!([]))
}

fn run_with(url: &str, responses: Value, steps: Value, selectors: Value) -> Option<Value> {
    web_deps::run(
        json!({"url": url, "responses": responses, "steps": steps, "selectors": selectors}),
    )
}

fn list() -> Value {
    json!({"status": 200, "json": {"reviews": [
        {"run_id": "run-1", "feature": "first-feature", "status": "approved", "risk": "low", "stale": false},
        {"run_id": "run-2", "feature": "second-feature", "status": "needs changes", "stale": false}
    ]}})
}

fn detail(summary: &str) -> Value {
    json!({"status": 200, "json": {"stale": false, "link": null, "summary": [summary], "risks": [], "files": ["a.rs"], "tests": ["t"], "rounds": []}})
}

#[test]
fn an_open_report_is_drawn_next_to_the_list_which_stays_and_is_not_asked_for_again() {
    let Some(out) = run(
        "/projects/alpha/reviews",
        json!([
            list(),
            projects(),
            detail("adds the thing"),
            detail("adds the other")
        ]),
        json!([{"submit": TOKEN}, {"click": "[data-open-run=run-1]"}, {"click": "[data-open-run=run-2]"}]),
    ) else {
        return;
    };
    let opened = shown(&out["frames"][2]);
    assert!(
        opened.contains("adds the thing")
            && opened.contains("first-feature")
            && opened.contains("second-feature"),
        "{opened}"
    );
    assert_eq!(
        out["requests"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["url"] == "/api/projects/alpha/reviews")
            .count(),
        1,
        "the list is not fetched again: {out}"
    );
    let second = shown(&out["frames"][3]);
    assert!(
        second.contains("adds the other")
            && !second.contains("adds the thing")
            && second.contains("first-feature"),
        "{second}"
    );
    assert_eq!(
        out["frames"][3]["settled"]["path"], "/projects/alpha/reviews/run-2",
        "{out}"
    );
}

#[test]
fn every_layout_rule_matches_the_rendered_elements_it_is_meant_for() {
    // The layout selectors, as the stylesheet writes them (comments stripped, media ignored).
    let layout: Vec<String> = parse(&css(), None)
        .into_iter()
        .flat_map(|r| r.selectors)
        .filter(|s| {
            s.contains("master-") || s.contains("back-to-list") || s.contains("detail-pane")
        })
        .collect();
    assert!(layout.len() >= 4, "the layout rules are found: {layout:?}");
    let Some(out) = run_with(
        "/projects/alpha/reviews/run-1",
        json!([list(), detail("adds the thing"), projects()]),
        json!([{"submit": TOKEN}]),
        json!(layout),
    ) else {
        return;
    };
    let page = &out["frames"][1]["settled"];
    assert_eq!(page["selected"], json!(["run-1"]), "{out}");
    for selector in &layout {
        assert!(
            page["matches"][selector].as_u64().unwrap() >= 1,
            "`{selector}` matches nothing on a page with a report open: {}",
            page["matches"]
        );
    }
    // The hidden pane holds the list and the shown pane holds the report and its Back button.
    let both = [
        ".master-detail.has-report > .master-pane [data-open-run]",
        ".master-detail.has-report > .detail-pane .back-to-list",
        ".master-detail.has-report > .detail-pane section",
    ];
    let Some(out) = run_with(
        "/projects/alpha/reviews/run-1",
        json!([list(), detail("adds the thing"), projects()]),
        json!([{"submit": TOKEN}]),
        json!(both),
    ) else {
        return;
    };
    for selector in both {
        assert!(
            out["frames"][1]["settled"]["matches"][selector]
                .as_u64()
                .unwrap()
                >= 1,
            "{selector}: {out}"
        );
    }
    let page = shown(&out["frames"][1]);
    assert!(
        page.contains("adds the thing") && page.contains("Back to the list"),
        "{page}"
    );
}
