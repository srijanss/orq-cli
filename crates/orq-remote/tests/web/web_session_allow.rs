//! The commands a project lets its runs' sessions run (`[session] allow` in its run.toml): the run
//! page lists them from the run's settings event, and the project's Settings page shows them and,
//! while editing, takes one form per line and sends the list only when it changed.

use crate::web_deps;

use serde_json::{json, Value};
use std::process::Command;

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";
const SELECTORS: [&str; 2] = ["[data-session-allow]", "[data-session-allow-input]"];

fn run(url: &str, responses: Value, steps: Value) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let mut all = vec![json!({"submit": TOKEN})];
    all.extend(steps.as_array().unwrap().iter().cloned());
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

fn projects() -> Value {
    json!({"status": 200, "json": {"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]}})
}

fn texts(frame: &Value) -> String {
    frame["settled"]["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .collect::<Vec<_>>()
        .join(" | ")
}

fn last(out: &Value) -> &Value {
    out["frames"].as_array().unwrap().last().unwrap()
}

fn project_settings(allow: Value, revision: u64) -> Value {
    json!({"status": 200, "json": {"settings": {
        "implementer": {"project": null, "fallback": {"harness": "claude", "model": "opus", "effort": null, "source": "machine_default"}},
        "reviewer": {"project": null, "fallback": {"harness": "pi", "model": "kimi", "effort": null, "source": "tdd_config"}},
        "delivery": "review",
        "session_allow": allow,
        "revision": revision
    }}})
}

fn machine_settings() -> Value {
    json!({"status": 200, "json": {"settings": {"implementer": null, "reviewer": null, "models": [], "remote_actions": true, "version": "v-1"}}})
}

fn options() -> Value {
    json!({"status": 200, "json": {"options": [{"harness": "claude", "models": ["opus", "sonnet"], "efforts": ["low", "medium", "high"]}]}})
}

fn posted(out: &Value) -> Vec<Value> {
    out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["method"] == "POST")
        .map(|r| serde_json::from_str(r["body"].as_str().unwrap()).unwrap())
        .collect()
}

#[test]
fn the_run_page_lists_the_commands_its_project_allowed_from_the_runs_settings_event() {
    let header = json!({"run_id": "run-1", "feature": "login", "target_branch": "main", "state": "running", "stage": "implement", "started_at": "2026-11-02T10:00:00Z", "updated_at": "2026-11-02T11:00:00Z"});
    let settings = json!({"event_id": "e0", "kind": "run.settings", "stage": null, "attempt": 1, "occurred_at": "2026-11-02T10:00:00Z", "session_allow": ["npm run webpack", "uv lock *"]});
    let page =
        json!({"status": 200, "json": {"run": header, "events": [settings], "next_cursor": null}});
    let Some(out) = run(
        "/projects/alpha/orchestrations/run-1",
        json!([page, projects()]),
        json!([]),
    ) else {
        return;
    };
    let all = texts(last(&out));
    for shown in [
        "Commands this project allows",
        "npm run webpack",
        "uv lock *",
    ] {
        assert!(all.contains(shown), "{shown}: {all}");
    }
}

#[test]
fn the_settings_page_shows_the_allowed_commands_and_a_changed_list_is_sent_one_form_per_line() {
    let ok = json!({"status": 200, "json": {"settings": {}}});
    let steps = json!([
        {"click": "[data-project-settings-edit]"},
        {"set": "[data-session-allow-input]", "value": "npm run webpack\n\n  uv lock  \n"},
        {"click": "[data-project-settings-save]"},
        {"click": "[data-confirm]"},
    ]);
    let responses = json!([
        project_settings(json!(["npm run webpack"]), 3),
        projects(),
        machine_settings(),
        options(),
        ok,
        project_settings(json!(["npm run webpack", "uv lock"]), 4)
    ]);
    let Some(out) = run("/projects/alpha/settings", responses, steps) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    assert_eq!(
        frames[1]["settled"]["matches"]["[data-session-allow]"], 1,
        "{out}"
    );
    assert!(texts(&frames[1]).contains("npm run webpack"), "{out}");
    assert_eq!(
        frames[2]["settled"]["matches"]["[data-session-allow-input]"], 1,
        "Edit offers the list: {out}"
    );
    let sent = posted(&out);
    assert_eq!(sent.len(), 1, "{out}");
    assert_eq!(
        sent[0]["session_allow"],
        json!(["npm run webpack", "uv lock"]),
        "{out}"
    );
    assert!(texts(last(&out)).contains("uv lock"), "{out}");
}

#[test]
fn an_unchanged_list_is_not_sent_and_an_empty_one_says_none() {
    let ok = json!({"status": 200, "json": {"settings": {}}});
    let steps = json!([
        {"click": "[data-project-settings-edit]"},
        {"set": "[data-delivery]", "value": "merge_local"},
        {"click": "[data-project-settings-save]"},
        {"click": "[data-confirm]"},
    ]);
    let responses = json!([
        project_settings(json!([]), 3),
        projects(),
        machine_settings(),
        options(),
        ok,
        project_settings(json!([]), 4)
    ]);
    let Some(out) = run("/projects/alpha/settings", responses, steps) else {
        return;
    };
    assert!(texts(&out["frames"][1]).contains("None"), "{out}");
    let sent = posted(&out);
    assert_eq!(sent.len(), 1, "{out}");
    assert!(sent[0].get("session_allow").is_none(), "{out}");
}
