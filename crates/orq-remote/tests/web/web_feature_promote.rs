//! With remote actions on, a draft feature's page offers Promote, as the popup does. It asks "Promote {name}?"
//! first; Yes posts to the promote route and says the feature is pending, and a refusal shows the reason.

use crate::web_deps::{
    count, last, ledger_feature, no_runs as runs, posts, project_card, project_list, run, texts,
    with_token, TOKEN,
};

use serde_json::{json, Value};

const SELECTORS: [&str; 4] = [
    "[data-promote]",
    "[data-start]",
    "[data-confirm]",
    "[data-cancel]",
];

fn projects() -> Value {
    project_list(vec![project_card("alpha", 2)])
}

fn ledger(actions: bool) -> Value {
    json!({"status": 200, "json": {"features": [ledger_feature("sketch", "draft"), ledger_feature("next-one", "pending"), ledger_feature("done-one", "completed")], "remote_actions": actions}})
}

fn page(feature: &str, actions: bool, extra: Vec<Value>, steps: Vec<Value>) -> Option<Value> {
    let mut responses = vec![ledger(actions), runs(), projects()];
    responses.extend(extra);
    run(
        json!({"url": format!("/projects/alpha/features/{feature}"), "responses": responses, "steps": with_token(steps), "selectors": SELECTORS}),
    )
}

#[test]
fn only_a_draft_offers_promote_and_only_with_actions_on() {
    let Some(out) = page("sketch", false, vec![], vec![]) else {
        return;
    };
    assert_eq!(count(last(&out), "[data-promote]"), 0, "{out}");
    let Some(out) = page("sketch", true, vec![], vec![]) else {
        return;
    };
    assert_eq!(count(last(&out), "[data-promote]"), 1, "{out}");
    assert_eq!(
        count(last(&out), "[data-start]"),
        0,
        "a draft cannot be started yet: {out}"
    );
    assert!(texts(last(&out)).iter().any(|t| t == "Promote"), "{out}");
    for feature in ["next-one", "done-one"] {
        let Some(out) = page(feature, true, vec![], vec![]) else {
            return;
        };
        assert_eq!(count(last(&out), "[data-promote]"), 0, "{feature}: {out}");
    }
}

#[test]
fn a_confirmed_promote_posts_and_says_the_feature_is_pending_and_a_refusal_shows_the_reason() {
    let ok = json!({"status": 200, "json": {"feature": "sketch", "status": "pending"}});
    let Some(out) = page(
        "sketch",
        true,
        vec![ok],
        vec![
            json!({"click": "[data-promote]"}),
            json!({"click": "[data-confirm]"}),
        ],
    ) else {
        return;
    };
    let asked = texts(&out["frames"][2]);
    assert!(asked.iter().any(|t| t == "Promote sketch?"), "{asked:?}");
    assert!(asked.iter().any(|t| t == "Yes, promote"), "{asked:?}");
    let sent = posts(&out);
    assert_eq!(sent.len(), 1, "{out}");
    assert_eq!(
        sent[0]["url"],
        "/api/projects/alpha/features/sketch/promote"
    );
    assert_eq!(sent[0]["body"], "{}");
    assert_eq!(
        sent[0]["headers"]["Authorization"],
        format!("Bearer {TOKEN}")
    );
    assert!(
        texts(&out["frames"][3])
            .iter()
            .any(|t| t == "Promoted sketch; it is pending."),
        "{out}"
    );

    let refused = json!({"status": 409, "json": {"error": "ledger is locked by another writer; nothing was written, try again"}});
    let Some(out) = page(
        "sketch",
        true,
        vec![refused],
        vec![
            json!({"click": "[data-promote]"}),
            json!({"click": "[data-confirm]"}),
        ],
    ) else {
        return;
    };
    assert!(
        texts(last(&out))
            .iter()
            .any(|t| t == "ledger is locked by another writer; nothing was written, try again"),
        "{out}"
    );
    assert_eq!(
        count(last(&out), "[data-promote]"),
        1,
        "the control is offered again: {out}"
    );

    let Some(out) = page(
        "sketch",
        true,
        vec![],
        vec![
            json!({"click": "[data-promote]"}),
            json!({"click": "[data-cancel]"}),
        ],
    ) else {
        return;
    };
    assert!(posts(&out).is_empty(), "cancelling sends nothing: {out}");
}

/// Once promoted, the page read again shows the pending feature's Start beside Start with straight away,
/// as it does when the page is loaded afresh.
#[test]
fn a_promoted_draft_offers_start_once_the_page_is_read_again() {
    let ok = json!({"status": 200, "json": {"feature": "sketch", "status": "pending"}});
    let promoted = json!({"status": 200, "json": {"features": [ledger_feature("sketch", "pending"), ledger_feature("next-one", "pending"), ledger_feature("done-one", "completed")], "remote_actions": true}});
    let Some(out) = page(
        "sketch",
        true,
        vec![ok, promoted, runs()],
        vec![
            json!({"click": "[data-promote]"}),
            json!({"click": "[data-confirm]"}),
        ],
    ) else {
        return;
    };
    let end = last(&out);
    assert_eq!(count(end, "[data-promote]"), 0, "{out}");
    assert_eq!(
        count(end, "[data-start]"),
        1,
        "Start is offered at once: {out}"
    );
}

/// The Start a promoted draft offers is the pending feature's own: it asks to start that feature.
#[test]
fn the_start_a_promoted_draft_offers_asks_to_start_it() {
    let ok = json!({"status": 200, "json": {"feature": "sketch", "status": "pending"}});
    let promoted = json!({"status": 200, "json": {"features": [ledger_feature("sketch", "pending")], "remote_actions": true}});
    let steps = vec![
        json!({"click": "[data-promote]"}),
        json!({"click": "[data-confirm]"}),
        json!({"click": "[data-start]"}),
    ];
    let Some(out) = page("sketch", true, vec![ok, promoted, runs()], steps) else {
        return;
    };
    assert!(
        texts(last(&out)).iter().any(|t| t == "Start sketch?"),
        "{out}"
    );
}
