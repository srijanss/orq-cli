//! Project cards show compact stats, and the project last opened is marked on the Dashboard.

use crate::web_deps::{self, project_list, texts, TOKEN};

use serde_json::{json, Value};

fn run(url: &str, responses: Value, steps: Value) -> Option<Value> {
    web_deps::run(json!({"url": url, "responses": responses, "steps": steps}))
}

fn projects() -> Value {
    let project = |id: &str, active: u64| json!({"id": id, "name": id, "available": true, "features": 3, "active_runs": active, "reviews_waiting": 1, "failed_runs": 4, "failed_window_hours": 24});
    project_list(vec![project("alpha", 2), project("beta", 7)])
}

#[test]
fn a_card_shows_each_count_as_a_value_above_its_short_label() {
    let Some(out) = run(
        "/dashboard",
        json!([projects()]),
        json!([{"submit": TOKEN}]),
    ) else {
        return;
    };
    let texts = texts(&out["frames"][1]);
    let start = texts.iter().position(|t| t == "alpha").unwrap();
    assert_eq!(
        texts[start + 1..start + 8],
        ["1", "3", "Features", "2", "Active runs", "0", "Queued"],
        "the reviews waiting badge, then each value above its label: {texts:?}"
    );
}

#[test]
fn the_project_last_opened_is_marked_on_the_dashboard() {
    let reviews = json!({"status": 200, "json": {"reviews": []}});
    let Some(out) = run(
        "/projects/beta/reviews",
        json!([reviews, projects(), projects()]),
        json!([{"submit": TOKEN}, {"go": "/dashboard"}]),
    ) else {
        return;
    };
    assert_eq!(
        out["frames"][2]["settled"]["selected"],
        json!(["beta"]),
        "{out}"
    );
    let Some(fresh) = run(
        "/dashboard",
        json!([projects()]),
        json!([{"submit": TOKEN}]),
    ) else {
        return;
    };
    assert_eq!(
        fresh["frames"][1]["settled"]["selected"],
        json!([]),
        "nothing is marked before a project was opened: {fresh}"
    );
}
