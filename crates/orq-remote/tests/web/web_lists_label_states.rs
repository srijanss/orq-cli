//! The lists' filters name every state in words and the every-project lists say which project a row is
//! from: the runs State filter offers Design files needed after Blocked; feature states and the review
//! filters read as labels ("On hold", "Status: Merged", "Risk: High"); every-project feature rows show
//! their project under the name and an empty list says "No features in any project yet."; with no project
//! readable, Orchestrations shows only the banner; a queue group counts only the entries still waiting.

use crate::web_deps;

use serde_json::{json, Value};
use std::process::Command;

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";

const SELECTORS: &[&str] = &[
    "[data-feature-row=\"a1\"] [data-feature-project=\"alpha\"]",
    "[data-feature-row=\"b1\"] [data-feature-project=\"beta\"]",
    "[data-feature-project]",
    "[data-running-count]",
];

fn run(url: &str, responses: Vec<Value>, steps: Vec<Value>) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let mut all = vec![json!({"submit": TOKEN})];
    all.extend(steps);
    let dir = env!("CARGO_MANIFEST_DIR");
    let scenario =
        json!({"url": url, "responses": responses, "steps": all, "selectors": SELECTORS});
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

fn project(id: &str) -> Value {
    json!({"id": id, "name": id, "available": true, "features": 2, "active_runs": 0, "max_active_runs": null, "start_blocked": null, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24, "queue": null})
}

fn projects(ids: &[&str]) -> Value {
    json!({"status": 200, "json": {"projects": ids.iter().map(|id| project(id)).collect::<Vec<_>>()}})
}

fn feature(name: &str, status: &str) -> Value {
    json!({"name": name, "description": null, "status": status, "depends_on": [], "recorded_at": null})
}

fn ledger(features: Vec<Value>) -> Value {
    json!({"status": 200, "json": {"features": features}})
}

fn runs(rows: Vec<Value>) -> Value {
    json!({"status": 200, "json": {"runs": rows}})
}

fn a_run(id: &str, feature: &str, state: &str) -> Value {
    json!({"run_id": id, "feature": feature, "state": state, "stage": null, "started_at": null, "updated_at": "2026-11-02T10:00:00Z", "target_branch": null})
}

fn unreadable() -> Value {
    json!({"status": 500, "json": {}})
}

fn last(out: &Value) -> &Value {
    out["frames"].as_array().unwrap().last().unwrap()
}

fn count(frame: &Value, selector: &str) -> u64 {
    frame["settled"]["matches"][selector]
        .as_u64()
        .unwrap_or_else(|| panic!("{selector} is not measured"))
}

fn texts(frame: &Value) -> Vec<String> {
    frame["settled"]["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .map(String::from)
        .collect()
}

fn shows(frame: &Value, wanted: &str) -> bool {
    texts(frame).iter().any(|t| t == wanted)
}

#[test]
fn the_runs_state_filter_offers_design_files_needed_after_blocked_and_filters_by_it() {
    let list = runs(vec![
        a_run("run-1", "f-design", "design_files_needed"),
        a_run("run-2", "f-running", "running"),
    ]);
    let steps = vec![json!({"set": "select[data-run-state]", "value": "design_files_needed"})];
    let Some(out) = run(
        "/projects/alpha/orchestrations",
        vec![list, projects(&["alpha"])],
        steps,
    ) else {
        return;
    };
    let listed = &out["frames"][1];
    let all = texts(listed);
    let blocked = all
        .iter()
        .position(|t| t == "Blocked")
        .unwrap_or_else(|| panic!("{all:?}"));
    assert_eq!(
        all[blocked + 1],
        "Design files needed",
        "the option follows Blocked: {all:?}"
    );
    let filtered = last(&out);
    assert!(shows(filtered, "f-design"), "{:?}", texts(filtered));
    assert!(!shows(filtered, "f-running"), "{:?}", texts(filtered));
}

#[test]
fn the_feature_state_filter_names_every_state_in_words() {
    let features = ledger(vec![
        feature("f1", "in_progress"),
        feature("f2", "draft"),
        feature("f3", "on_hold"),
    ]);
    let Some(out) = run(
        "/projects/alpha/features",
        vec![features, projects(&["alpha"])],
        vec![],
    ) else {
        return;
    };
    let all = texts(last(&out));
    for word in ["In progress", "Draft", "On hold"] {
        assert!(all.iter().any(|t| t == word), "{word}: {all:?}");
    }
    for raw in ["in_progress", "draft", "on_hold"] {
        assert!(!all.iter().any(|t| t == raw), "{raw}: {all:?}");
    }
}

#[test]
fn the_review_filter_options_name_their_filter_even_once_picked() {
    let reviews = json!({"status": 200, "json": {"reviews": [
        {"run_id": "run-1", "feature": "f-merged", "status": "merged", "risk": "high", "stale": true, "freshness": "stale", "generated_at": "2026-11-05T10:00:00Z"},
        {"run_id": "run-2", "feature": "f-open", "status": "open", "risk": "low", "stale": false, "freshness": "current", "generated_at": "2026-11-04T10:00:00Z"}
    ]}});
    let steps = vec![
        json!({"set": "select[data-filter=status]", "value": "merged"}),
        json!({"set": "select[data-filter=risk]", "value": "high"}),
    ];
    let Some(out) = run("/reviews", vec![reviews], steps) else {
        return;
    };
    let picked = last(&out);
    for option in [
        "Status: Merged",
        "Status: Open",
        "Risk: High",
        "Risk: Low",
        "Freshness: Stale",
        "Freshness: Current",
    ] {
        assert!(shows(picked, option), "{option}: {:?}", texts(picked));
    }
    assert!(shows(picked, "f-merged"), "{:?}", texts(picked));
}

#[test]
fn every_project_feature_rows_show_their_project_under_the_name() {
    let replies = vec![
        projects(&["alpha", "beta"]),
        ledger(vec![feature("a1", "pending")]),
        ledger(vec![feature("b1", "draft")]),
    ];
    let Some(out) = run("/features", replies, vec![]) else {
        return;
    };
    let frame = last(&out);
    assert_eq!(count(frame, SELECTORS[0]), 1, "{out}");
    assert_eq!(count(frame, SELECTORS[1]), 1, "{out}");

    let Some(out) = run(
        "/projects/alpha/features",
        vec![ledger(vec![feature("a1", "pending")]), projects(&["alpha"])],
        vec![],
    ) else {
        return;
    };
    assert_eq!(
        count(last(&out), "[data-feature-project]"),
        0,
        "a project's own list names no project: {out}"
    );
}

#[test]
fn the_every_project_lists_say_none_in_any_project_when_empty() {
    let Some(out) = run(
        "/features",
        vec![projects(&["alpha", "beta"]), ledger(vec![]), ledger(vec![])],
        vec![],
    ) else {
        return;
    };
    let frame = last(&out);
    assert!(
        shows(frame, "No features in any project yet."),
        "{:?}",
        texts(frame)
    );
    assert!(
        !shows(frame, "No features in this project's ledger."),
        "{:?}",
        texts(frame)
    );

    let Some(out) = run(
        "/projects/alpha/features",
        vec![ledger(vec![]), projects(&["alpha"])],
        vec![],
    ) else {
        return;
    };
    assert!(
        shows(last(&out), "No features in this project's ledger."),
        "{:?}",
        texts(last(&out))
    );

    let Some(out) = run(
        "/orchestrations",
        vec![projects(&["alpha", "beta"]), runs(vec![]), runs(vec![])],
        vec![],
    ) else {
        return;
    };
    assert!(
        shows(last(&out), "No runs in any project yet."),
        "{:?}",
        texts(last(&out))
    );
}

#[test]
fn with_every_project_unreadable_the_lists_show_only_the_banner() {
    let Some(out) = run(
        "/orchestrations",
        vec![projects(&["alpha", "beta"]), unreadable(), unreadable()],
        vec![],
    ) else {
        return;
    };
    let frame = last(&out);
    assert!(
        shows(frame, "2 projects could not be read."),
        "{:?}",
        texts(frame)
    );
    assert_eq!(
        count(frame, "[data-running-count]"),
        0,
        "no running count: {out}"
    );
    assert!(
        !texts(frame).iter().any(|t| t.contains("running")),
        "{:?}",
        texts(frame)
    );
    assert!(
        !texts(frame).iter().any(|t| t.contains("No runs")),
        "{:?}",
        texts(frame)
    );

    let Some(out) = run(
        "/features",
        vec![projects(&["alpha", "beta"]), unreadable(), unreadable()],
        vec![],
    ) else {
        return;
    };
    let frame = last(&out);
    assert!(
        shows(frame, "2 projects could not be read."),
        "{:?}",
        texts(frame)
    );
    assert!(
        !texts(frame).iter().any(|t| t.starts_with("No features")),
        "{:?}",
        texts(frame)
    );
}

fn entry(feature: &str, state: &str) -> Value {
    json!({"feature": feature, "state": state, "run": null, "reason": null, "added_at": 1, "added_by": "web", "implementer": null, "reviewer": null})
}

fn queue(entries: Vec<Value>) -> Value {
    json!({"status": 200, "json": {"queue": {"entries": entries, "count": entries.len(), "paused": null}, "remote_actions": true}})
}

#[test]
fn a_queue_group_counts_only_the_entries_still_waiting_to_start() {
    let three = queue(vec![
        entry("COM-01", "running"),
        entry("COM-02", "next"),
        entry("COM-03", "queued"),
    ]);
    let Some(out) = run("/queue", vec![projects(&["alpha"]), three], vec![]) else {
        return;
    };
    let frame = last(&out);
    assert!(shows(frame, "2 queued"), "{:?}", texts(frame));
    assert!(!shows(frame, "3 queued"), "{:?}", texts(frame));

    let held = queue(vec![
        entry("COM-01", "running"),
        entry("COM-02", "failed"),
        entry("COM-03", "review"),
    ]);
    let Some(out) = run("/queue", vec![projects(&["alpha"]), held], vec![]) else {
        return;
    };
    let frame = last(&out);
    assert!(
        shows(frame, "3 entries"),
        "nothing waits, so the group counts its entries: {:?}",
        texts(frame)
    );
    assert!(
        !texts(frame).iter().any(|t| t.ends_with(" queued")),
        "{:?}",
        texts(frame)
    );
}
