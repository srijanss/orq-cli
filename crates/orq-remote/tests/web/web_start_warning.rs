//! A start the server warns about, such as the local target branch having commits its remote does not,
//! shows the warning beside the confirmation, by Start, Start with… or Start N marked.

use crate::web_deps::{self, last, ledger_feature, no_runs as runs, project_card, project_list};

use serde_json::{json, Value};

const WARNING: &str = "main has 2 commits origin/main does not; the run starts from main with them, and its review carries them too";

fn run(url: &str, responses: Vec<Value>, steps: Vec<Value>) -> Option<Value> {
    let all = web_deps::with_token(steps);
    web_deps::run(
        json!({"url": url, "responses": responses, "steps": all, "selectors": ["[data-marked-result]"]}),
    )
}

fn projects() -> Value {
    project_list(vec![project_card("alpha", 2)])
}

fn ledger() -> Value {
    let feature = |name: &str| ledger_feature(name, "pending");
    json!({"status": 200, "json": {"features": [feature("next-one"), feature("other")], "remote_actions": true}})
}

fn profiles() -> Value {
    json!({"status": 200, "json": {"profiles": ["opus"], "implementer": "opus", "reviewer": "opus"}})
}

fn warned(run: &str) -> Value {
    json!({"status": 202, "json": {"run": run, "warning": WARNING}})
}

fn texts(out: &Value) -> Vec<String> {
    web_deps::texts(last(out))
}

#[test]
fn start_shows_the_servers_warning_with_the_started_run() {
    let steps = vec![
        json!({"click": "[data-start]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = run(
        "/projects/alpha/features/next-one",
        vec![ledger(), runs(), projects(), warned("run-7")],
        steps,
    ) else {
        return;
    };
    let expected = format!("Started run run-7. Warning: {WARNING}.");
    assert!(texts(&out).contains(&expected), "{out}");
}

#[test]
fn start_with_shows_the_servers_warning_with_the_started_run() {
    let steps = vec![
        json!({"click": "[data-start-with]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = run(
        "/projects/alpha/features/next-one",
        vec![ledger(), runs(), projects(), profiles(), warned("run-8")],
        steps,
    ) else {
        return;
    };
    let expected = format!("Started run run-8. Warning: {WARNING}.");
    assert!(texts(&out).contains(&expected), "{out}");
}

#[test]
fn start_marked_shows_the_group_runs_warning() {
    let steps = vec![
        json!({"click": "[data-mark=\"next-one\"]"}),
        json!({"click": "[data-mark=\"other\"]"}),
        json!({"click": "[data-start-marked]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = run(
        "/projects/alpha/features",
        vec![ledger(), projects(), profiles(), warned("run-9")],
        steps,
    ) else {
        return;
    };
    let shown = texts(&out);
    assert!(
        shown
            .iter()
            .any(|t| t.starts_with("Started group run run-9 for ")
                && t.ends_with(&format!(". Warning: {WARNING}."))),
        "{shown:?}"
    );
}
