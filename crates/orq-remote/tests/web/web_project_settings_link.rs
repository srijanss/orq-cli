//! A cog beside the "Project:" picker opens the chosen project's Settings page, or this machine's
//! Settings page while All projects is chosen. The Settings page itself has no cog: it is already there.

use crate::web_deps::{self, count, ledger_feature, two_projects as projects, with_token};

use serde_json::{json, Value};

const SELECTORS: [&str; 4] = [
    "[data-project-select]",
    "[data-settings-link]",
    "a[data-settings-link][href=\"/projects/alpha/settings\"][aria-label=\"Project settings\"]",
    "a[data-settings-link][href=\"/settings\"][aria-label=\"Settings\"]",
];

fn features() -> Value {
    json!({"status": 200, "json": {"features": [ledger_feature("f1", "pending")]}})
}

fn page(url: &str, responses: Value, steps: Value) -> Option<Value> {
    web_deps::run(
        json!({"url": url, "responses": responses, "steps": with_token(steps), "selectors": SELECTORS}),
    )
}

#[test]
fn a_projects_page_has_a_cog_that_opens_the_projects_settings() {
    let Some(out) = page(
        "/projects/alpha/features",
        json!([features(), projects(), {"status": 500}]),
        json!([{"nav": "[data-settings-link]"}]),
    ) else {
        return;
    };
    let frame = &out["frames"][1];
    assert_eq!(count(frame, "[data-settings-link]"), 1, "{out}");
    assert_eq!(count(frame, SELECTORS[2]), 1, "{out}");
    assert_eq!(
        out["frames"][2]["settled"]["path"], "/projects/alpha/settings",
        "{out}"
    );
}

#[test]
fn all_projects_has_a_cog_that_opens_this_machines_settings() {
    let empty = json!({"status": 200, "json": {"features": []}});
    let Some(out) = page(
        "/features",
        json!([projects(), empty.clone(), empty, {"status": 500}]),
        json!([{"nav": "[data-settings-link]"}]),
    ) else {
        return;
    };
    let frame = &out["frames"][1];
    assert_eq!(count(frame, "[data-settings-link]"), 1, "{out}");
    assert_eq!(count(frame, SELECTORS[3]), 1, "{out}");
    assert_eq!(out["frames"][2]["settled"]["path"], "/settings", "{out}");
}

#[test]
fn the_settings_page_itself_has_no_cog() {
    let agent = json!({"project": null, "fallback": {"harness": "claude", "model": "opus", "effort": null, "source": "machine_default"}});
    let settings = json!({"status": 200, "json": {"settings": {"implementer": agent, "reviewer": agent, "delivery": "open_review", "revision": 1}}});
    let Some(out) = page(
        "/projects/alpha/settings",
        json!([settings, projects()]),
        json!([]),
    ) else {
        return;
    };
    let frame = &out["frames"][1];
    assert_eq!(
        count(frame, "[data-project-select]"),
        1,
        "the picker is there: {out}"
    );
    assert_eq!(count(frame, "[data-settings-link]"), 0, "{out}");
}
