//! A features list opens on the work still to do: in-progress features first, then pending, then drafts,
//! and only then the finished ones (completed, abandoned, anything else). Within a state the ledger's own
//! order holds.

use crate::web_deps::{last, ledger_feature as feature, project_card, project_list, run, TOKEN};

use serde_json::json;

#[test]
fn unfinished_features_come_before_finished_ones() {
    let ledger = json!({"status": 200, "json": {"features": [
        feature("done-a", "completed"),
        feature("sketch-a", "draft"),
        feature("gone-a", "abandoned"),
        feature("next-a", "pending"),
        feature("busy-a", "in_progress"),
        feature("done-b", "completed"),
        feature("sketch-b", "draft"),
        feature("busy-b", "in_progress"),
        feature("next-b", "pending")
    ]}});
    let projects = project_list(vec![project_card("alpha", 9)]);
    let scenario = json!({"url": "/projects/alpha/features", "responses": [ledger, projects], "steps": [{"submit": TOKEN}]});
    let Some(out) = run(scenario) else { return };
    let last = last(&out);
    let names = [
        "busy-a", "busy-b", "next-a", "next-b", "sketch-a", "sketch-b", "done-a", "done-b",
        "gone-a",
    ];
    let texts: Vec<&str> = last["settled"]["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .filter(|t| names.contains(t))
        .collect();
    assert_eq!(texts, names, "{out}");
}
