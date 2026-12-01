//! The Frontend control is the design system's toggle switch, not a bare checkbox: in the feature editor and on
//! a feature's page it is a `button[role=switch]` (`.follow-switch`) with `aria-checked`, a `.switch-track` and
//! a `.switch-thumb`, the track accent-coloured when on and the switch-off colour when off. The "Frontend" text
//! is part of the control, so clicking it toggles it; unticking it in the editor still clears the package
//! choice, and on a feature's page the switch is disabled while a kind change is in progress.

use crate::web_chromium;
use crate::web_deps;

use serde_json::{json, Value};
use std::process::Command;
use web_chromium::{get, measure, Reply};

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";
const EDITOR_SWITCH: &str = "button[role=switch].follow-switch[data-editor-frontend]";
const EDITOR_CHECKBOX: &str = "[data-editor-frontend-row] input[type=checkbox]";
const DETAIL_SWITCH: &str = "button[role=switch].follow-switch[data-frontend-switch]";
const DETAIL_OFF: &str = "[data-frontend-switch][aria-checked=\"false\"]";
const DETAIL_BUSY: &str = "[data-frontend-switch]:disabled";
const DETAIL_CHECKBOX: &str = "input[type=checkbox][data-frontend-switch]";
const SELECTORS: [&str; 7] = [
    EDITOR_SWITCH,
    EDITOR_CHECKBOX,
    DETAIL_SWITCH,
    DETAIL_OFF,
    DETAIL_BUSY,
    DETAIL_CHECKBOX,
    "[data-editor-frontend][aria-checked=\"false\"]",
];

fn run(url: &str, responses: Vec<Value>, steps: Vec<Value>) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let dir = env!("CARGO_MANIFEST_DIR");
    let mut all = vec![json!({"submit": TOKEN})];
    all.extend(steps);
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

fn feature(name: &str, kind: &str) -> Value {
    json!({"name": name, "description": null, "status": "pending", "depends_on": [], "recorded_at": null, "kind": kind})
}

fn ledger() -> Value {
    json!({"status": 200, "json": {"features": [feature("page", "frontend"), feature("engine", "standard")], "remote_actions": true}})
}

fn projects() -> Value {
    json!({"status": 200, "json": {"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 2, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]}})
}

fn no_runs() -> Value {
    json!({"status": 200, "json": {"runs": [], "next_cursor": null, "total": 0, "running": 0}})
}

fn last(out: &Value) -> &Value {
    out["frames"].as_array().unwrap().last().unwrap()
}

fn count(frame: &Value, selector: &str) -> u64 {
    frame["settled"]["matches"][selector].as_u64().unwrap()
}

#[test]
fn the_editors_frontend_control_is_a_switch_button_with_aria_checked_and_no_checkbox() {
    let Some(out) = run(
        "/projects/alpha/features",
        vec![ledger(), projects()],
        vec![json!({"click": "[data-feature-add]"})],
    ) else {
        return;
    };
    let end = last(&out);
    assert_eq!(count(end, EDITOR_SWITCH), 1, "{out}");
    assert_eq!(
        count(end, "[data-editor-frontend][aria-checked=\"false\"]"),
        1,
        "off to begin with: {out}"
    );
    assert_eq!(count(end, EDITOR_CHECKBOX), 0, "no checkbox remains: {out}");
}

#[test]
fn the_feature_pages_switch_is_a_button_with_aria_checked_and_is_disabled_while_the_change_is_in_progress(
) {
    let held =
        json!({"status": 200, "json": {"feature": "engine", "kind": "frontend"}, "hold": "fetch"});
    let responses = vec![ledger(), no_runs(), projects(), held];
    let Some(out) = run("/projects/alpha/features/engine", responses, vec![]) else {
        return;
    };
    let end = last(&out);
    assert_eq!(count(end, DETAIL_SWITCH), 1, "{out}");
    assert_eq!(count(end, DETAIL_OFF), 1, "{out}");
    assert_eq!(count(end, DETAIL_CHECKBOX), 0, "{out}");
    assert_eq!(count(end, DETAIL_BUSY), 0, "{out}");

    let held =
        json!({"status": 200, "json": {"feature": "engine", "kind": "frontend"}, "hold": "fetch"});
    let Some(out) = run(
        "/projects/alpha/features/engine",
        vec![ledger(), no_runs(), projects(), held],
        vec![json!({"click": "[data-frontend-switch]"})],
    ) else {
        return;
    };
    let end = last(&out);
    assert_eq!(
        count(end, DETAIL_BUSY),
        1,
        "disabled while the change is out: {out}"
    );
    assert_eq!(count(end, DETAIL_SWITCH), 1, "{out}");
}

fn replies() -> Vec<Reply> {
    vec![
        get(
            "/api/projects",
            json!({"projects": [{"id": "demo", "name": "demo", "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]}),
        ),
        get(
            "/api/projects/demo/features",
            json!({"features": [{"name": "other", "description": null, "status": "pending", "depends_on": [], "recorded_at": null, "kind": "standard"}], "remote_actions": true}),
        ),
        get(
            "/api/projects/demo/runs*",
            json!({"runs": [], "next_cursor": null, "total": 0, "running": 0}),
        ),
    ]
}

const TRACK: &str = "[data-editor-frontend] .switch-track";
const THUMB: &str = "[data-editor-frontend] .switch-thumb";

/// Opens Add feature, names it `home`, runs `more`, then measures the switch's track and thumb.
fn editor(more: Vec<Value>) -> Option<Value> {
    let chromium = web_chromium::binary()?;
    let mut steps = vec![
        json!({"click": "[data-feature-add]"}),
        json!({"type": "[data-field-name]", "value": "home"}),
    ];
    steps.extend(more);
    steps.push(json!({"tokens": ["--accent", "--switch-off"]}));
    // The track and thumb animate; transitions are cancelled first so a slow machine reads where they end.
    steps.push(json!({"eval": "track", "js": format!("var track = document.querySelector('{TRACK}'), thumb = document.querySelector('{THUMB}'); if (track === null || thumb === null) return null; track.style.transition = 'none'; thumb.style.transition = 'none'; return {{colour: getComputedStyle(track).backgroundColor, thumb: Math.round(thumb.getBoundingClientRect().left)}};")}));
    steps.push(json!({"eval": "checked", "js": "var el = document.querySelector('[data-editor-frontend]'); return el === null ? null : el.getAttribute('aria-checked');"}));
    steps.push(json!({"eval": "package", "js": "var el = document.querySelector('[data-package-name]'); return el === null ? null : el.value;"}));
    steps.push(json!({"eval": "from", "js": "var el = document.querySelector('[data-package-name-from]'); return el === null ? null : el.getAttribute('data-package-name-from');"}));
    let out = measure(
        &chromium,
        1280,
        "/projects/demo/features",
        &replies(),
        Value::Array(steps),
    );
    assert!(
        out.result.get("error").is_none(),
        "{}\nunanswered: {:?}",
        out.result,
        out.unanswered
    );
    Some(out.result)
}

const CLICK_TEXT: &str = "[data-editor-frontend] span";

#[test]
fn the_editors_switch_has_a_track_and_thumb_coloured_switch_off_when_off_and_accent_when_on() {
    let Some(off) = editor(vec![]) else { return };
    assert_eq!(off["evals"]["checked"], "false", "{off}");
    assert!(
        off["evals"]["track"].is_object(),
        "a track holding a thumb: {off}"
    );
    assert_eq!(
        off["evals"]["track"]["colour"], off["tokens"]["--switch-off"],
        "{off}"
    );

    let Some(on) = editor(vec![
        json!({"click": CLICK_TEXT, "text": "Frontend"}),
        json!({"wait": "[data-package-field]"}),
    ]) else {
        return;
    };
    assert_eq!(
        on["evals"]["checked"], "true",
        "clicking the Frontend text turns it on: {on}"
    );
    assert_eq!(
        on["evals"]["track"]["colour"], on["tokens"]["--accent"],
        "{on}"
    );
    assert_ne!(
        on["tokens"]["--accent"], on["tokens"]["--switch-off"],
        "{on}"
    );
    let thumb_off = off["evals"]["track"]["thumb"].as_i64().unwrap();
    let thumb_on = on["evals"]["track"]["thumb"].as_i64().unwrap();
    assert!(
        thumb_on > thumb_off,
        "the thumb moves across when on: {off} {on}"
    );
}

#[test]
fn unticking_the_editors_switch_clears_the_package_choice() {
    let steps = vec![
        json!({"click": CLICK_TEXT, "text": "Frontend"}),
        json!({"type": "[data-package-name]", "value": "custom"}),
        json!({"wait": "[data-package-name-from=typed]"}),
        json!({"click": "[data-editor-frontend]"}),
        json!({"click": CLICK_TEXT, "text": "Frontend"}),
        json!({"wait": "[data-package-field]"}),
    ];
    let Some(result) = editor(steps) else { return };
    assert_eq!(result["evals"]["checked"], "true", "{result}");
    assert_eq!(
        result["evals"]["package"], "home",
        "the typed name is gone; the feature's name is back: {result}"
    );
    assert_eq!(result["evals"]["from"], Value::Null, "{result}");
}
