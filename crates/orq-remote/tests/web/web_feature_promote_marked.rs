//! With remote actions on, the Features list puts a checkbox on each draft (and pending) row and, once any are marked,
//! one "Promote N" button. It asks first, then sends one promote request per marked feature in ledger order
//! (there is no bulk route, so each is audited on its own) and reports each result.

use crate::web_deps::{
    count, last, ledger_feature as feature, posts, project_card, project_list, run, texts,
    with_token, TOKEN,
};

use serde_json::{json, Value};

const SELECTORS: [&str; 5] = [
    "[data-mark]",
    "[data-promote-marked]",
    "[data-confirm]",
    "[data-cancel]",
    "[data-marked-result]",
];

fn projects() -> Value {
    project_list(vec![project_card("alpha", 4)])
}

fn ledger(actions: bool, a_status: &str) -> Value {
    json!({"status": 200, "json": {"features": [feature("a-draft", a_status), feature("b-pending", "pending"), feature("c-draft", "draft"), feature("d-draft", "draft")], "remote_actions": actions}})
}

fn list(actions: bool, extra: Vec<Value>, steps: Vec<Value>) -> Option<Value> {
    let mut responses = vec![ledger(actions, "draft"), projects()];
    responses.extend(extra);
    run(
        json!({"url": "/projects/alpha/features", "responses": responses, "steps": with_token(steps), "selectors": SELECTORS}),
    )
}

fn mark(name: &str) -> Value {
    json!({"click": format!("[data-mark=\"{name}\"]")})
}

#[test]
fn rows_can_be_marked_only_with_actions_on_and_promote_counts_the_marked_drafts() {
    let Some(out) = list(false, vec![], vec![]) else {
        return;
    };
    assert_eq!(count(last(&out), "[data-mark]"), 0, "{out}");
    let Some(out) = list(
        true,
        vec![],
        vec![mark("d-draft"), mark("a-draft"), mark("d-draft")],
    ) else {
        return;
    };
    assert_eq!(
        count(&out["frames"][1], "[data-mark]"),
        4,
        "a checkbox on each draft and the pending row: {out}"
    );
    assert_eq!(
        count(&out["frames"][1], "[data-promote-marked]"),
        0,
        "nothing marked, no button: {out}"
    );
    assert!(
        texts(&out["frames"][2]).iter().any(|t| t == "Promote 1"),
        "{out}"
    );
    assert!(
        texts(&out["frames"][3]).iter().any(|t| t == "Promote 2"),
        "{out}"
    );
    assert!(
        texts(&out["frames"][4]).iter().any(|t| t == "Promote 1"),
        "unmarking counts down: {out}"
    );
    assert!(posts(&out).is_empty(), "marking sends nothing: {out}");
}

#[test]
fn a_confirmed_promote_marked_posts_once_per_feature_in_ledger_order_and_reports_each_result() {
    let ok = json!({"status": 200, "json": {"feature": "a-draft", "status": "pending"}});
    let refused = json!({"status": 409, "json": {"error": "feature d-draft: Pending to Pending is not allowed"}});
    let steps = vec![
        mark("d-draft"),
        mark("a-draft"),
        json!({"click": "[data-promote-marked]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = list(
        true,
        vec![ok, refused, ledger(true, "pending"), projects()],
        steps,
    ) else {
        return;
    };
    let asked = texts(&out["frames"][4]);
    assert!(
        asked
            .iter()
            .any(|t| t == "Promote 2 features: a-draft, d-draft?"),
        "{asked:?}"
    );
    assert!(asked.iter().any(|t| t == "Yes, promote"), "{asked:?}");
    let sent = posts(&out);
    let urls: Vec<&str> = sent.iter().map(|r| r["url"].as_str().unwrap()).collect();
    assert_eq!(
        urls,
        [
            "/api/projects/alpha/features/a-draft/promote",
            "/api/projects/alpha/features/d-draft/promote"
        ],
        "ledger order, one each: {out}"
    );
    for request in &sent {
        assert_eq!(request["body"], "{}");
        assert_eq!(
            request["headers"]["Authorization"],
            format!("Bearer {TOKEN}")
        );
    }
    let shown = texts(last(&out));
    assert!(
        shown
            .iter()
            .any(|t| t == "Promoted a-draft; it is pending."),
        "{shown:?}"
    );
    assert!(
        shown
            .iter()
            .any(|t| t == "d-draft: feature d-draft: Pending to Pending is not allowed"),
        "{shown:?}"
    );
    assert_eq!(count(last(&out), "[data-marked-result]"), 2, "{out}");
    assert_eq!(
        count(last(&out), "[data-promote-marked]"),
        0,
        "the marks are cleared: {out}"
    );
}

#[test]
fn cancelling_sends_nothing_and_a_refused_sign_in_stops_the_rest() {
    let steps = vec![
        mark("a-draft"),
        json!({"click": "[data-promote-marked]"}),
        json!({"click": "[data-cancel]"}),
    ];
    let Some(out) = list(true, vec![], steps) else {
        return;
    };
    assert!(posts(&out).is_empty(), "{out}");
    assert_eq!(
        count(last(&out), "[data-promote-marked]"),
        1,
        "the marks stay after a cancel: {out}"
    );

    let steps = vec![
        mark("a-draft"),
        mark("c-draft"),
        json!({"click": "[data-promote-marked]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = list(true, vec![json!({"status": 401})], steps) else {
        return;
    };
    assert_eq!(
        posts(&out).len(),
        1,
        "nothing more is sent once signed out: {out}"
    );
}
