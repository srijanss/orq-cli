//! Both Settings pages build every setting the same way: a settings row with its label on the left and its
//! value (or, while editing, its control) on the right, the control under its label on a phone. A project's
//! implementer and reviewer show Harness, Model and Effort rows as the machine defaults do, the labels stay
//! the same while editing, Edit sits in the page header and Save and Cancel at the bottom of the last card.
//! Passkey rows use the same buttons as the other rows, and their name field is a `.field` with its label.

use crate::web_chromium;
use crate::web_deps;

use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";

fn harness(scenario: Value) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let dir = env!("CARGO_MANIFEST_DIR");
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
    frame["settled"]["matches"][selector]
        .as_u64()
        .unwrap_or_else(|| panic!("no count for {selector}"))
}

fn project_settings_json() -> Value {
    json!({"settings": {
        "implementer": {
            "project": {"harness": "claude", "model": "sonnet", "effort": "medium"},
            "fallback": {"harness": "claude", "model": "opus", "effort": "high", "source": "machine_default"}
        },
        "reviewer": {"project": null, "fallback": {"harness": "pi", "model": "kimi", "effort": null, "source": "tdd_config"}},
        "delivery": "review",
        "revision": 3
    }})
}

fn projects_json() -> Value {
    json!({"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]})
}

fn machine_json() -> Value {
    json!({"settings": {"implementer": null, "reviewer": null, "models": [], "remote_actions": true, "version": "v-1"}})
}

fn options_json() -> Value {
    json!({"options": [
        {"harness": "claude", "models": ["opus", "sonnet"], "efforts": ["low", "medium", "high"]},
        {"harness": "pi", "models": ["kimi", "glm"]}
    ]})
}

/// The labels both modes show, each the label of exactly one row.
const ROLE_LABELS: [&str; 3] = ["Harness", "Model", "Effort"];
const OTHER_LABELS: [&str; 6] = [
    "Delivery",
    "At most N active runs",
    "Free disk needed to start (GB)",
    "Hours the queue starts runs",
    "When a run fails",
    "After an MR merges",
];

fn row(scope: &str, label: &str) -> String {
    format!("{scope} [data-setting-row=\"{label}\"] [data-setting-label]")
}

fn project_selectors() -> Vec<String> {
    let mut all = Vec::new();
    for role in ["implementer", "reviewer"] {
        for label in ROLE_LABELS {
            all.push(row(&format!("[data-project-role=\"{role}\"]"), label));
        }
    }
    for label in OTHER_LABELS {
        all.push(row(".project-settings", label));
    }
    all.extend(
        [
            "label[data-setting-row=\"Harness\"] select[data-role-harness=\"implementer\"]:not([aria-label])",
            "label[data-setting-row=\"Model\"] select[data-role-model=\"implementer\"]:not([aria-label])",
            "label[data-setting-row=\"Effort\"] select[data-role-effort=\"implementer\"]:not([aria-label])",
            "label[data-setting-row=\"Harness\"] select[data-role-harness=\"reviewer\"] > option:first-child[value=\"\"]",
            ".project-settings .settings-check",
            ".project-settings .settings-block",
            ".page-header button.secondary-button[data-project-settings-edit] > svg[data-icon=\"pencil\"]",
            "[data-queue-settings] .settings-actions button.primary-button[data-project-settings-save] > svg[data-icon=\"check\"]",
            "[data-queue-settings] .settings-actions button.secondary-button[data-cancel]",
            "[data-project-role=\"implementer\"] .settings-card-head > svg[data-icon=\"code\"]",
            "[data-project-role=\"reviewer\"] .settings-card-head > svg[data-icon=\"eye\"]",
        ]
        .map(String::from),
    );
    all
}

fn project_page(steps: Value) -> Option<Value> {
    let mut all = vec![json!({"submit": TOKEN})];
    all.extend(steps.as_array().unwrap().iter().cloned());
    let reply = |body: Value| json!({"status": 200, "json": body});
    let responses = json!([
        reply(project_settings_json()),
        reply(projects_json()),
        reply(machine_json()),
        reply(options_json())
    ]);
    harness(
        json!({"url": "/projects/alpha/settings", "responses": responses, "steps": all, "selectors": project_selectors()}),
    )
}

#[test]
fn project_settings_shows_the_same_labelled_rows_while_reading_and_while_editing() {
    let Some(out) = project_page(json!([{"click": "[data-project-settings-edit]"}])) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    let (reading, editing) = (&frames[1], &frames[2]);
    for selector in project_selectors()
        .iter()
        .take(2 * ROLE_LABELS.len() + OTHER_LABELS.len())
    {
        assert_eq!(count(reading, selector), 1, "reading: one row {selector}");
        assert_eq!(count(editing, selector), 1, "editing: one row {selector}");
    }
    for selector in project_selectors()
        .iter()
        .skip(2 * ROLE_LABELS.len() + OTHER_LABELS.len())
        .take(4)
    {
        assert_eq!(count(editing, selector), 1, "editing: {selector}");
    }
    for selector in [
        ".project-settings .settings-check",
        ".project-settings .settings-block",
    ] {
        assert_eq!(
            count(reading, selector) + count(editing, selector),
            0,
            "{selector} is not used"
        );
    }
}

/// Edits the project's roles with `changes`, saves and confirms, and returns the implementer and reviewer it sent.
fn saved_roles(implementer: Value, changes: Value) -> Option<(Value, Value)> {
    let mut settings = project_settings_json();
    settings["settings"]["implementer"]["project"] = implementer;
    let mut steps = vec![
        json!({"submit": TOKEN}),
        json!({"click": "[data-project-settings-edit]"}),
    ];
    steps.extend(changes.as_array().unwrap().iter().cloned());
    steps.extend([
        json!({"click": "[data-project-settings-save]"}),
        json!({"click": "[data-confirm]"}),
    ]);
    let reply = |body: Value| json!({"status": 200, "json": body});
    let responses = json!([
        reply(settings.clone()),
        reply(projects_json()),
        reply(machine_json()),
        reply(options_json()),
        reply(json!({"settings": {}})),
        reply(settings)
    ]);
    let out = harness(
        json!({"url": "/projects/alpha/settings", "responses": responses, "steps": steps, "selectors": []}),
    )?;
    let posts: Vec<&Value> = out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["method"] == "POST")
        .collect();
    assert_eq!(posts.len(), 1, "one save for {changes}");
    let body: Value = serde_json::from_str(posts[0]["body"].as_str().unwrap()).unwrap();
    Some((body["implementer"].clone(), body["reviewer"].clone()))
}

#[test]
fn changing_a_roles_model_and_effort_saves_the_whole_agent_not_set_saves_no_effort_and_the_machine_default_clears_it(
) {
    let own = json!({"harness": "claude", "model": "sonnet", "effort": "medium"});
    let model = "[data-role-model=\"implementer\"]";
    let effort = "[data-role-effort=\"implementer\"]";
    let Some((inherited, reviewer)) = saved_roles(
        Value::Null,
        json!([{"set": model, "value": "sonnet"}, {"set": effort, "value": "low"}]),
    ) else {
        return;
    };
    assert_eq!(inherited, json!({"harness": "claude", "model": "sonnet", "effort": "low"}), "an inherited role keeps the machine default's harness and takes the picked model and effort");
    assert_eq!(
        reviewer,
        Value::Null,
        "the reviewer left alone stays on the machine default"
    );
    let (not_set, _) =
        saved_roles(own.clone(), json!([{"set": effort, "value": "(not set)"}])).unwrap();
    assert_eq!(
        not_set,
        json!({"harness": "claude", "model": "sonnet", "effort": null}),
        "Not set keeps the role and sends no effort"
    );
    let (machine, _) = saved_roles(
        own,
        json!([{"set": model, "value": "sonnet"}, {"set": model, "value": ""}]),
    )
    .unwrap();
    assert_eq!(
        machine,
        Value::Null,
        "picking the machine default after an override clears the role"
    );
}

#[test]
fn project_settings_has_one_edit_in_the_header_and_save_and_cancel_in_the_last_card() {
    let Some(out) = project_page(json!([{"click": "[data-project-settings-edit]"}])) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    let (reading, editing) = (&frames[1], &frames[2]);
    assert_eq!(count(reading, ".page-header button.secondary-button[data-project-settings-edit] > svg[data-icon=\"pencil\"]"), 1, "Edit is secondary with a pencil in the page header");
    assert_eq!(count(editing, "[data-queue-settings] .settings-actions button.primary-button[data-project-settings-save] > svg[data-icon=\"check\"]"), 1, "Save is primary with a check in the last card");
    assert_eq!(
        count(
            editing,
            "[data-queue-settings] .settings-actions button.secondary-button[data-cancel]"
        ),
        1,
        "Cancel is secondary in the last card"
    );
    assert_eq!(
        count(
            reading,
            "[data-project-role=\"implementer\"] .settings-card-head > svg[data-icon=\"code\"]"
        ),
        1,
        "Implementer uses the code icon"
    );
    assert_eq!(
        count(
            reading,
            "[data-project-role=\"reviewer\"] .settings-card-head > svg[data-icon=\"eye\"]"
        ),
        1,
        "Reviewer uses the eye icon"
    );
}

const PASSKEY_SELECTORS: [&str; 5] = [
    "li button.secondary-button[data-passkey-rename] > svg[data-icon=\"pencil\"]",
    "li button.danger-button[data-passkey-remove] > svg[data-icon=\"trash\"]",
    "li button.primary-button[data-passkey-save] > svg[data-icon=\"check\"]",
    "li label.field > span.field-label + input[data-passkey-label]",
    ".settings-account .settings-row > button.secondary-button[data-sign-out] > svg[data-icon=\"logout\"]",
];

#[test]
fn a_passkey_row_uses_the_same_buttons_as_other_rows_and_its_name_is_a_field() {
    let settings = json!({"status": 200, "json": {"settings": {"implementer": null, "reviewer": null, "models": [], "remote_actions": false, "version": "v-1"}}});
    let Some(out) = harness(json!({
        "url": "/settings", "auth": {"passkeys": true, "signed_in": true, "csrf": "c-1"},
        "auth_replies": {"/auth/passkeys": {"passkeys": [{"label": "phone", "id": "AAAAphoneID"}, {"label": "laptop", "id": "BBBBlaptopID"}]}},
        "responses": [settings], "steps": [{"click": "[data-passkey-rename=\"BBBBlaptopID\"]"}], "selectors": PASSKEY_SELECTORS
    })) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    assert_eq!(
        count(&frames[0], PASSKEY_SELECTORS[0]),
        2,
        "Rename is secondary with a pencil: {out}"
    );
    assert_eq!(
        count(&frames[0], PASSKEY_SELECTORS[1]),
        2,
        "Remove is danger with a trash can: {out}"
    );
    assert_eq!(
        count(&frames[0], PASSKEY_SELECTORS[4]),
        1,
        "Sign out is secondary with its icon: {out}"
    );
    assert_eq!(
        count(&frames[1], PASSKEY_SELECTORS[2]),
        1,
        "Save is primary with a check: {out}"
    );
    assert_eq!(
        count(&frames[1], PASSKEY_SELECTORS[3]),
        1,
        "the name is a field with its label: {out}"
    );
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    left: i64,
    top: i64,
    right: i64,
    bottom: i64,
}

fn rects(result: &Value, selector: &str) -> Vec<Rect> {
    result["boxes"][selector]
        .as_array()
        .unwrap_or_else(|| panic!("no boxes for {selector}: {result}"))
        .iter()
        .map(|b| Rect {
            left: b["left"].as_i64().unwrap(),
            top: b["top"].as_i64().unwrap(),
            right: b["right"].as_i64().unwrap(),
            bottom: b["bottom"].as_i64().unwrap(),
        })
        .collect()
}

const LABELS: &str = "[data-project-role=\"implementer\"] [data-setting-label]";
const CONTROLS: &str = "[data-project-role=\"implementer\"] .settings-field-control";

fn editing_boxes(chromium: &Path, width: u32) -> (Vec<Rect>, Vec<Rect>) {
    use web_chromium::get;
    let replies = vec![
        get("/api/projects", projects_json()),
        get("/api/projects/alpha/settings", project_settings_json()),
        get("/api/settings", machine_json()),
        get("/api/settings/options", options_json()),
    ];
    let steps = json!([{"wait": "[data-project-settings-edit]"}, {"click": "[data-project-settings-edit]"}, {"wait": "[data-role-harness]"}, {"boxes": LABELS}, {"boxes": CONTROLS}]);
    let out = web_chromium::measure(chromium, width, "/projects/alpha/settings", &replies, steps);
    let result = out.result;
    assert!(
        result.get("error").is_none(),
        "{width} px: {result}\nunanswered: {:?}",
        out.unanswered
    );
    assert!(
        result["scrollWidth"].as_u64() <= result["clientWidth"].as_u64(),
        "{width} px: the page scrolls sideways: {result}"
    );
    let (labels, controls) = (rects(&result, LABELS), rects(&result, CONTROLS));
    assert_eq!(
        (labels.len(), controls.len()),
        (3, 3),
        "{width} px: Harness, Model and Effort each have a label and a control: {result}"
    );
    (labels, controls)
}

/// Scrolls the Queue card's top to the top of the screen and reports where Save and Cancel are, the card's
/// bottom, the screen's height and every ancestor of the bar (below the body) that clips or scrolls, which
/// would hold a sticky bar inside it.
const SAVE_BAR_PROBE: &str = "const card = document.querySelector('[data-queue-settings]'); \
    const bar = document.querySelector('[data-project-settings-actions]'); \
    card.scrollIntoView({block: 'start'}); \
    const clipping = []; \
    for (let node = bar.parentElement; node && node !== document.body; node = node.parentElement) { \
      const style = getComputedStyle(node); \
      if ([style.overflowX, style.overflowY].some((v) => v === 'hidden' || v === 'auto' || v === 'scroll')) clipping.push(node.className || node.tagName); \
    } \
    return {bar: Math.round(bar.getBoundingClientRect().bottom), card: Math.round(card.getBoundingClientRect().bottom), height: innerHeight, clipping};";

#[test]
fn on_a_phone_save_and_cancel_stay_on_screen_while_the_last_card_runs_below_it() {
    use web_chromium::get;
    let Some(chromium) = web_chromium::binary() else {
        return;
    };
    let replies = vec![
        get("/api/projects", projects_json()),
        get("/api/projects/alpha/settings", project_settings_json()),
        get("/api/settings", machine_json()),
        get("/api/settings/options", options_json()),
    ];
    let steps = json!([{"wait": "[data-project-settings-edit]"}, {"click": "[data-project-settings-edit]"}, {"wait": "[data-project-settings-actions]"}, {"eval": "bar", "js": SAVE_BAR_PROBE}]);
    let out = web_chromium::measure(&chromium, 390, "/projects/alpha/settings", &replies, steps);
    let result = out.result;
    assert!(
        result.get("error").is_none(),
        "{result}\nunanswered: {:?}",
        out.unanswered
    );
    let bar = &result["evals"]["bar"];
    assert_eq!(
        bar["clipping"],
        json!([]),
        "no ancestor of the save bar clips or scrolls, so it sticks to the screen: {bar}"
    );
    let (bottom, card, height) = (
        bar["bar"].as_i64().unwrap(),
        bar["card"].as_i64().unwrap(),
        bar["height"].as_i64().unwrap(),
    );
    if card > height {
        assert!(
            bottom <= height,
            "the bar {bottom} is on screen ({height} high) while the card runs on to {card}: {bar}"
        );
    }
}

#[test]
fn while_editing_each_label_shares_a_row_with_its_control_wide_and_sits_above_it_on_a_phone() {
    let Some(chromium) = web_chromium::binary() else {
        return;
    };
    let (labels, controls) = editing_boxes(&chromium, 1280);
    for (label, control) in labels.iter().zip(&controls) {
        let middle = (label.top + label.bottom) / 2;
        assert!(
            label.right <= control.left,
            "1280 px: the label {label:?} is left of its control {control:?}"
        );
        assert!(
            middle >= control.top && middle <= control.bottom,
            "1280 px: the label {label:?} is on its control's row {control:?}"
        );
    }
    let (labels, controls) = editing_boxes(&chromium, 390);
    for (label, control) in labels.iter().zip(&controls) {
        assert!(
            control.top >= label.bottom,
            "390 px: the control {control:?} is under its label {label:?}"
        );
    }
}
