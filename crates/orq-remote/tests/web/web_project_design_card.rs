//! The Frontend design card of a project's Settings page is built like the rows around it: while editing, each
//! design role is a settings row whose label wraps its controls, the controls sit in a settings block, the reset
//! is a secondary button, and an unset role's suggestion is a settings hint under its controls.

use crate::web_chromium;
use crate::web_deps;

use std::process::Command;

use serde_json::{json, Value};

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";
const URL: &str = "/projects/alpha/settings";
const ROLES: [(&str, &str); 3] = [
    ("design_preparer", "Design preparer"),
    ("design_reviewer", "Design reviewer"),
    ("design_verifier", "Design verifier"),
];

fn page_settings() -> Value {
    json!({"settings": {
        "implementer": {"project": null, "fallback": {"harness": "claude", "model": "opus", "effort": "high", "source": "machine_default"}},
        "reviewer": {"project": null, "fallback": {"harness": "pi", "model": "kimi", "effort": null, "source": "tdd_config"}},
        "design_preparer": null,
        "design_reviewer": {"harness": "pi", "model": "openai/gpt-6.1-terra", "effort": "medium"},
        "design_verifier": null,
        "delivery": "review",
        "revision": 2
    }})
}

fn page_options() -> Value {
    json!({"options": [
        {"harness": "claude", "models": ["opus", "sonnet"], "efforts": ["low", "medium", "high", "xhigh", "max"]},
        {"harness": "pi", "models": ["openai/gpt-6.1-sol", "openai/gpt-6.1-terra"], "efforts": ["off", "low", "medium", "high"]}
    ]})
}

fn machine() -> Value {
    json!({"settings": {"implementer": null, "reviewer": null, "models": [], "remote_actions": true, "version": "v-1"}})
}

/// Opens the project's Settings page in jsdom, reads it, presses Edit and reads it again: frames 1 and 2.
fn edit_page(selectors: &[String]) -> Option<(Value, Value)> {
    if !web_deps::ready() {
        return None;
    }
    let ok = |body: Value| json!({"status": 200, "json": body});
    let projects = json!({"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]});
    let responses = json!([
        ok(page_settings()),
        ok(projects),
        ok(machine()),
        ok(page_options())
    ]);
    let steps = json!([{"submit": TOKEN}, {"click": "[data-project-settings-edit]"}]);
    let dir = env!("CARGO_MANIFEST_DIR");
    let scenario =
        json!({"url": URL, "responses": responses, "steps": steps, "selectors": selectors});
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
    let out: Value = serde_json::from_slice(&output.stdout).unwrap();
    let frames = out["frames"].as_array().unwrap();
    Some((frames[1]["settled"].clone(), frames[2]["settled"].clone()))
}

fn texts(frame: &Value) -> Vec<String> {
    frame["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .map(String::from)
        .collect()
}

fn count(frame: &Value, selector: &str) -> u64 {
    frame["matches"][selector]
        .as_u64()
        .unwrap_or_else(|| panic!("no count for {selector}: {frame}"))
}

#[test]
fn each_design_role_is_a_label_while_editing_with_the_label_text_it_shows_while_reading() {
    let label = |role: &str| {
        format!(
            "label.settings-row.settings-field[data-design-role=\"{role}\"] > [data-setting-label]"
        )
    };
    let read = "[data-design-agents] div.settings-row > [data-setting-label]".to_string();
    let mut selectors = vec![
        "[data-design-agents] [data-design-role]".to_string(),
        "[data-design-agents] label[data-design-role]".to_string(),
        read.clone(),
    ];
    for (role, _) in ROLES {
        selectors.push(label(role));
    }
    let Some((reading, editing)) = edit_page(&selectors) else {
        return;
    };
    assert_eq!(
        count(&reading, &read),
        3,
        "a labelled row per design role while reading: {reading}"
    );
    assert_eq!(
        count(&editing, &selectors[0]),
        3,
        "a row per design role: {editing}"
    );
    assert_eq!(
        count(&editing, &selectors[1]),
        3,
        "each one a label: {editing}"
    );
    let (read_texts, edit_texts) = (texts(&reading), texts(&editing));
    for (role, title) in ROLES {
        assert_eq!(
            count(&editing, &label(role)),
            1,
            "{role}'s label wraps its controls: {editing}"
        );
        assert!(
            read_texts.iter().any(|t| t == title),
            "{title} while reading: {read_texts:?}"
        );
        assert!(
            edit_texts.iter().any(|t| t == title),
            "{title} while editing: {edit_texts:?}"
        );
    }
}

#[test]
fn each_design_roles_harness_select_sits_in_a_settings_block() {
    let block = |role: &str| {
        format!("label[data-design-role=\"{role}\"] .settings-block > select[data-role-harness=\"{role}\"]")
    };
    let selectors: Vec<String> = ROLES.iter().map(|(role, _)| block(role)).collect();
    let Some((_, editing)) = edit_page(&selectors) else {
        return;
    };
    for (role, _) in ROLES {
        assert_eq!(
            count(&editing, &block(role)),
            1,
            "{role}'s selects are in a settings block: {editing}"
        );
    }
}

#[test]
fn a_reset_is_a_secondary_button_reading_unset_for_a_design_role_and_the_implementer_picks_the_machine_default_first(
) {
    let reset = |role: &str| format!("button.secondary-button[data-role-reset=\"{role}\"]");
    let selectors = vec![
        reset("design_preparer"),
        "[data-role-reset=\"implementer\"]".to_string(),
        "[data-role-reset]".to_string(),
        "[data-role-reset]:not(.secondary-button)".to_string(),
        "select[data-role-harness=\"implementer\"] > option:first-child[value=\"\"]".to_string(),
    ];
    let Some((_, editing)) = edit_page(&selectors) else {
        return;
    };
    assert_eq!(
        count(&editing, &selectors[0]),
        1,
        "the design preparer's reset is a secondary button: {editing}"
    );
    assert_eq!(
        count(&editing, &selectors[1]),
        0,
        "the implementer has no reset button: {editing}"
    );
    assert_eq!(
        count(&editing, &selectors[3]),
        0,
        "every reset is styled: {editing}"
    );
    assert_eq!(
        count(&editing, &selectors[4]),
        1,
        "the implementer's first harness choice is the machine default: {editing}"
    );
    let buttons: Vec<&str> = editing["buttons"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b.as_str())
        .collect();
    assert!(
        buttons.iter().filter(|b| b.trim() == "Unset").count() == 3,
        "a design role resets to Unset: {buttons:?}"
    );
    assert!(
        !buttons.iter().any(|b| b.trim() == "Use machine default"),
        "the implementer and reviewer pick the machine default in their selects: {buttons:?}"
    );
}

#[test]
fn an_unset_design_roles_suggestion_is_a_settings_hint_under_its_controls() {
    let hint = |role: &str| {
        format!("label[data-design-role=\"{role}\"] .settings-block + .settings-hint[data-design-suggestion]")
    };
    let selectors = vec![
        hint("design_preparer"),
        hint("design_reviewer"),
        hint("design_verifier"),
        "[data-design-suggestion]:not(.settings-hint)".to_string(),
    ];
    let Some((_, editing)) = edit_page(&selectors) else {
        return;
    };
    assert_eq!(
        count(&editing, &selectors[0]),
        1,
        "the unset preparer's hint follows its controls: {editing}"
    );
    assert_eq!(
        count(&editing, &selectors[1]),
        0,
        "a role that is set suggests nothing: {editing}"
    );
    assert_eq!(
        count(&editing, &selectors[2]),
        1,
        "the unset verifier's hint follows its controls: {editing}"
    );
    assert_eq!(
        count(&editing, &selectors[3]),
        0,
        "every suggestion is a settings hint: {editing}"
    );
    let texts = texts(&editing);
    assert!(
        texts
            .iter()
            .any(|t| t == "Suggested: pi openai/gpt-6.1-sol, effort medium"),
        "{texts:?}"
    );
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    left: i64,
    top: i64,
    right: i64,
    bottom: i64,
}

fn first_box(result: &Value, selector: &str) -> Rect {
    let b = &result["boxes"][selector][0];
    let side = |name: &str| {
        b[name]
            .as_i64()
            .unwrap_or_else(|| panic!("no box for {selector}: {result}"))
    };
    Rect {
        left: side("left"),
        top: side("top"),
        right: side("right"),
        bottom: side("bottom"),
    }
}

#[test]
fn each_design_label_shares_a_row_with_its_control_at_1280_and_sits_above_it_at_390() {
    use web_chromium::get;
    let Some(chromium) = web_chromium::binary() else {
        return;
    };
    let project = json!({"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "max_active_runs": null, "start_blocked": null, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24});
    let replies = [
        get("/api/projects", json!({"projects": [project]})),
        get("/api/projects/alpha/settings", page_settings()),
        get("/api/settings", machine()),
        get("/api/settings/options", page_options()),
    ];
    let label = |role: &str| format!("label[data-design-role=\"{role}\"] > [data-setting-label]");
    let control =
        |role: &str| format!("label[data-design-role=\"{role}\"] > .settings-field-control");
    for width in [1280, 390] {
        let mut steps = vec![
            json!({"wait": "[data-design-agents]"}),
            json!({"click": "[data-project-settings-edit]"}),
            json!({"wait": "[data-design-agents] [data-role-harness]"}),
        ];
        for (role, _) in ROLES {
            steps.push(json!({"boxes": label(role)}));
            steps.push(json!({"boxes": control(role)}));
        }
        let out = web_chromium::measure(&chromium, width, URL, &replies, Value::Array(steps));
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
        for (role, _) in ROLES {
            let (l, c) = (
                first_box(&result, &label(role)),
                first_box(&result, &control(role)),
            );
            if width == 1280 {
                assert!(
                    c.left >= l.right && c.top < l.bottom && l.top < c.bottom,
                    "1280 px: {role}'s control {c:?} is beside its label {l:?}"
                );
            } else {
                assert!(
                    c.top >= l.bottom,
                    "390 px: {role}'s control {c:?} is under its label {l:?}"
                );
            }
        }
    }
}
