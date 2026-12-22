//! The commands a project lets its runs' sessions run (`[session] allow` in its run.toml): the run
//! page lists them from the run's settings event, and the project's Settings page shows them and,
//! while editing, takes one form per line and sends the list only when it changed.

use crate::web_deps::{self, joined_texts as texts, last, machine_settings, posts, projects};

use serde_json::{json, Value};

const SELECTORS: [&str; 2] = ["[data-session-allow]", "[data-session-allow-input]"];

fn run(url: &str, responses: Value, steps: Value) -> Option<Value> {
    let steps = web_deps::with_token(steps);
    web_deps::run(
        json!({"url": url, "responses": responses, "steps": steps, "selectors": SELECTORS}),
    )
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

fn options() -> Value {
    json!({"status": 200, "json": {"options": [{"harness": "claude", "models": ["opus", "sonnet"], "efforts": ["low", "medium", "high"]}]}})
}

fn posted(out: &Value) -> Vec<Value> {
    let body = |r: &Value| serde_json::from_str(r["body"].as_str().unwrap()).unwrap();
    posts(out).iter().map(body).collect()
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
        machine_settings(true),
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
        machine_settings(true),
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
