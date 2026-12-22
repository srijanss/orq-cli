//! Once a feature is started from the web, by Start, Start with… or Start N marked, the confirmation links
//! to the new run's orchestration page so it can be opened straight away.

use crate::web_deps::{self, last, links, no_runs as runs, project_card, project_list};

use serde_json::{json, Value};

const SELECTORS: [&str; 2] = ["[data-open-run]", "[data-marked-result]"];

fn run(url: &str, responses: Vec<Value>, steps: Vec<Value>) -> Option<Value> {
    let all = web_deps::with_token(steps);
    web_deps::run(json!({"url": url, "responses": responses, "steps": all, "selectors": SELECTORS}))
}

fn projects() -> Value {
    project_list(vec![project_card("alpha", 2)])
}

fn ledger() -> Value {
    let feature = |name: &str| json!({"name": name, "description": null, "status": "pending", "depends_on": [], "recorded_at": null});
    json!({"status": 200, "json": {"features": [feature("next-one"), feature("other")], "remote_actions": true}})
}

fn profiles() -> Value {
    json!({"status": 200, "json": {"profiles": ["opus"], "implementer": "opus", "reviewer": "opus"}})
}

fn started(run: &str) -> Value {
    json!({"status": 202, "json": {"run": run}})
}

fn run_links(frame: &Value) -> Vec<(String, String)> {
    links(frame)
        .into_iter()
        .filter(|(href, _)| href.contains("/orchestrations/"))
        .collect()
}

#[test]
fn start_on_a_feature_page_links_to_the_new_runs_orchestration() {
    let steps = vec![
        json!({"click": "[data-start]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = run(
        "/projects/alpha/features/next-one",
        vec![ledger(), runs(), projects(), started("run-7")],
        steps,
    ) else {
        return;
    };
    assert_eq!(
        run_links(last(&out)),
        [(
            "/projects/alpha/orchestrations/run-7".to_string(),
            "Open run".to_string()
        )],
        "{out}"
    );
    assert_eq!(
        last(&out)["settled"]["matches"]["[data-open-run]"],
        1,
        "{out}"
    );
}

#[test]
fn start_with_links_to_the_new_runs_orchestration() {
    let steps = vec![
        json!({"click": "[data-start-with]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = run(
        "/projects/alpha/features/next-one",
        vec![ledger(), runs(), projects(), profiles(), started("run-8")],
        steps,
    ) else {
        return;
    };
    assert_eq!(
        run_links(last(&out)),
        [(
            "/projects/alpha/orchestrations/run-8".to_string(),
            "Open run".to_string()
        )],
        "{out}"
    );
}

#[test]
fn start_marked_links_the_started_group_run() {
    let steps = vec![
        json!({"click": "[data-mark=\"next-one\"]"}),
        json!({"click": "[data-mark=\"other\"]"}),
        json!({"click": "[data-start-marked]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = run(
        "/projects/alpha/features",
        vec![ledger(), projects(), profiles(), started("run-9")],
        steps,
    ) else {
        return;
    };
    assert_eq!(
        last(&out)["settled"]["matches"]["[data-marked-result]"],
        1,
        "{out}"
    );
    assert_eq!(
        run_links(last(&out)),
        [(
            "/projects/alpha/orchestrations/run-9".to_string(),
            "Open run".to_string()
        )],
        "{out}"
    );
}

#[test]
fn a_refused_group_start_links_no_run() {
    let refused = json!({"status": 409, "json": {"error": "no"}});
    let steps = vec![
        json!({"click": "[data-mark=\"next-one\"]"}),
        json!({"click": "[data-mark=\"other\"]"}),
        json!({"click": "[data-start-marked]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = run(
        "/projects/alpha/features",
        vec![ledger(), projects(), profiles(), refused],
        steps,
    ) else {
        return;
    };
    assert_eq!(
        last(&out)["settled"]["matches"]["[data-marked-result]"],
        1,
        "{out}"
    );
    assert!(run_links(last(&out)).is_empty(), "{out}");
}

/// A run id the page could not route to is reported but not linked.
#[test]
fn a_run_id_that_is_not_a_run_id_is_not_linked() {
    let steps = vec![
        json!({"click": "[data-start]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = run(
        "/projects/alpha/features/next-one",
        vec![ledger(), runs(), projects(), started("../settings")],
        steps,
    ) else {
        return;
    };
    assert!(run_links(last(&out)).is_empty(), "{out}");
    assert_eq!(
        last(&out)["settled"]["matches"]["[data-open-run]"],
        0,
        "{out}"
    );
}

/// A plain click on the link opens the run's orchestration page within the app.
#[test]
fn the_link_opens_the_orchestration_page() {
    let steps = vec![
        json!({"click": "[data-start]"}),
        json!({"click": "[data-confirm]"}),
        json!({"nav": "[data-open-run]"}),
    ];
    let Some(out) = run(
        "/projects/alpha/features/next-one",
        vec![ledger(), runs(), projects(), started("run-7")],
        steps,
    ) else {
        return;
    };
    assert_eq!(
        last(&out)["settled"]["path"],
        "/projects/alpha/orchestrations/run-7",
        "{out}"
    );
}
