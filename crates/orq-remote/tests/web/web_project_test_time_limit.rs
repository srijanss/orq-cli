//! A project's Settings show its test time limit, how long one run_tests call may run, in minutes; Edit takes
//! a whole number of minutes from 10 to 120 and holds Save back for any other, and Save sends it only when it
//! changed. A project without a .tdd-config.json has none to show or edit.

use crate::web_deps;

use serde_json::{json, Value};
use std::process::Command;

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";
const SELECTORS: [&str; 5] = [
    "[data-test-time-limit]",
    "[data-test-time-limit-invalid]",
    "[data-project-test-time-limit]",
    "[data-project-settings-save][disabled]",
    "[data-confirm]",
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

fn count(frame: &Value, selector: &str) -> u64 {
    frame["settled"]["matches"][selector].as_u64().unwrap()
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

fn last(out: &Value) -> &Value {
    out["frames"].as_array().unwrap().last().unwrap()
}

fn posts(out: &Value) -> Vec<Value> {
    out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["method"] == "POST")
        .cloned()
        .collect()
}

fn project_settings(limit: Value, revision: u64) -> Value {
    json!({"status": 200, "json": {"settings": {
        "implementer": {"project": null, "fallback": null},
        "reviewer": {"project": null, "fallback": null},
        "delivery": "review",
        "max_active_runs": null,
        "min_free_disk_gb": null,
        "test_time_limit_minutes": limit,
        "revision": revision
    }}})
}

fn responses(limit: Value, after: Value) -> Vec<Value> {
    let listing = json!({"status": 200, "json": {"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 0, "active_runs": 0, "max_active_runs": null, "start_blocked": null, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]}});
    let machine = json!({"status": 200, "json": {"settings": {"implementer": null, "reviewer": null, "models": [], "remote_actions": true, "version": "v-1"}}});
    let options =
        json!({"status": 200, "json": {"options": [{"harness": "claude", "models": ["opus"]}]}});
    let ok = json!({"status": 200, "json": {"settings": {}}});
    vec![
        project_settings(limit, 3),
        listing,
        machine,
        options,
        ok,
        project_settings(after, 4),
    ]
}

fn sent_body(out: &Value) -> Value {
    let sent = posts(out);
    assert_eq!(sent.len(), 1, "{out}");
    serde_json::from_str(sent[0]["body"].as_str().unwrap()).unwrap()
}

#[test]
fn settings_show_the_test_time_limit_refuse_one_outside_10_to_120_minutes_and_save_sends_it() {
    let steps = vec![
        json!({"click": "[data-project-settings-edit]"}),
        json!({"set": "[data-test-time-limit]", "value": "121"}),
        json!({"set": "[data-test-time-limit]", "value": "9"}),
        json!({"set": "[data-test-time-limit]", "value": "45"}),
        json!({"click": "[data-project-settings-save]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = run(
        "/projects/alpha/settings",
        responses(json!(30), json!(45)),
        steps,
    ) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    let first = texts(&frames[1]);
    for expected in ["Test time limit (minutes)", "30 minutes"] {
        assert!(first.iter().any(|t| t == expected), "{expected}: {first:?}");
    }
    assert_eq!(count(&frames[2], "[data-test-time-limit]"), 1, "{out}");
    for (frame, typed) in [(&frames[3], "121"), (&frames[4], "9")] {
        assert_eq!(
            (
                count(frame, "[data-test-time-limit-invalid]"),
                count(frame, "[data-project-settings-save][disabled]")
            ),
            (1, 1),
            "{typed} is refused before Save: {out}"
        );
    }
    assert_eq!(
        (
            count(&frames[5], "[data-test-time-limit-invalid]"),
            count(&frames[5], "[data-project-settings-save][disabled]")
        ),
        (0, 0),
        "{out}"
    );
    assert_eq!(sent_body(&out)["test_time_limit_minutes"], 45, "{out}");
    assert!(
        texts(last(&out)).iter().any(|t| t == "45 minutes"),
        "{:?}",
        texts(last(&out))
    );
}

#[test]
fn an_unchanged_limit_is_not_sent_and_a_project_without_a_config_shows_none() {
    let steps = vec![
        json!({"click": "[data-project-settings-edit]"}),
        json!({"click": "[data-project-settings-save]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = run(
        "/projects/alpha/settings",
        responses(json!(30), json!(30)),
        steps.clone(),
    ) else {
        return;
    };
    assert!(
        sent_body(&out).get("test_time_limit_minutes").is_none(),
        "{out}"
    );

    let Some(out) = run(
        "/projects/alpha/settings",
        responses(Value::Null, Value::Null),
        steps,
    ) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    assert_eq!(
        (
            count(&frames[1], "[data-project-test-time-limit]"),
            count(&frames[2], "[data-test-time-limit]")
        ),
        (0, 0),
        "{out}"
    );
    assert!(
        sent_body(&out).get("test_time_limit_minutes").is_none(),
        "{out}"
    );
}
