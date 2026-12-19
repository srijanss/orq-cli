//! The Frontend design card's help line has room around it: 0.75rem between the card head's border and its
//! first line, 0.75rem between its last line and the first design row, and the card's 1rem side insets. Other
//! settings hints keep the spacing they had.

use crate::web_chromium;

use serde_json::{json, Value};
use web_chromium::get;

/// The content box (inside padding) of the first match of `selector`, the bottom of the card head before it,
/// and the card around it, all in px.
fn content_box(selector: &str, next: &str) -> String {
    format!(
        r#"var el = document.querySelector({selector:?});
if (el === null) return null;
var card = el.closest(".settings-card");
var head = card.querySelector(".settings-card-head");
var after = card.querySelector({next:?});
var cs = getComputedStyle(el);
var r = el.getBoundingClientRect();
var c = card.getBoundingClientRect();
var range = document.createRange();
range.selectNodeContents(el);
var tops = {{}};
Array.prototype.forEach.call(range.getClientRects(), function (line) {{ tops[Math.round(line.top)] = true; }});
return {{
  left: r.left + parseFloat(cs.paddingLeft), top: r.top + parseFloat(cs.paddingTop),
  right: r.right - parseFloat(cs.paddingRight), bottom: r.bottom - parseFloat(cs.paddingBottom),
  headBottom: head.getBoundingClientRect().bottom, nextTop: after === null ? null : after.getBoundingClientRect().top,
  cardLeft: c.left, cardTop: c.top, cardRight: c.right, cardBottom: c.bottom, lines: Object.keys(tops).length
}};"#
    )
}

const HELP: &str = "[data-design-agents] > [data-design-help]";
const FIRST_ROW: &str = ".settings-row";

fn num(value: &Value, key: &str) -> f64 {
    value[key]
        .as_f64()
        .unwrap_or_else(|| panic!("no {key}: {value}"))
}

fn project_replies() -> Vec<web_chromium::Reply> {
    let project = json!({"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "max_active_runs": null, "start_blocked": null, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24});
    let settings = json!({"settings": {
        "implementer": {"project": null, "fallback": {"harness": "claude", "model": "opus", "effort": "high", "source": "machine_default"}},
        "reviewer": {"project": null, "fallback": {"harness": "pi", "model": "kimi", "effort": null, "source": "tdd_config"}},
        "design_preparer": null,
        "design_reviewer": {"harness": "pi", "model": "openai/gpt-6.1-terra", "effort": "medium"},
        "design_verifier": null,
        "delivery": "review",
        "revision": 2
    }});
    vec![
        get("/api/projects", json!({"projects": [project]})),
        get("/api/projects/alpha/settings", settings),
        get(
            "/api/settings",
            json!({"settings": {"implementer": null, "reviewer": null, "models": [], "remote_actions": true, "version": "v-1"}}),
        ),
        get("/api/settings/options", json!({"options": []})),
    ]
}

/// The help line's box on the project's Settings page at `width`, with the page's scroll widths.
fn help_line(width: u32) -> Option<(Value, Value)> {
    let chromium = web_chromium::binary()?;
    let steps = json!([{"wait": "[data-design-agents] [data-project-design-role]"}, {"eval": "help", "js": content_box(HELP, FIRST_ROW)}]);
    let out = web_chromium::measure(
        &chromium,
        width,
        "/projects/alpha/settings",
        &project_replies(),
        steps,
    );
    let result = out.result;
    assert!(
        result.get("error").is_none(),
        "{width} px: {result}\nunanswered: {:?}",
        out.unanswered
    );
    Some((result["evals"]["help"].clone(), result))
}

#[test]
fn at_1280_the_design_help_line_starts_at_least_12px_below_the_card_heads_border_inset_like_the_cards_text(
) {
    let Some((help, _)) = help_line(1280) else {
        return;
    };
    assert!(
        num(&help, "top") - num(&help, "headBottom") >= 12.0,
        "the help line's first line sits against the head: {help}"
    );
    assert_eq!(
        num(&help, "left") - num(&help, "cardLeft"),
        17.0,
        "1px border and a 1rem inset on the left: {help}"
    );
    assert_eq!(
        num(&help, "cardRight") - num(&help, "right"),
        17.0,
        "1px border and a 1rem inset on the right: {help}"
    );
}

#[test]
fn at_1280_the_design_help_line_ends_at_least_12px_above_the_first_design_row() {
    let Some((help, _)) = help_line(1280) else {
        return;
    };
    assert!(
        num(&help, "nextTop") - num(&help, "bottom") >= 12.0,
        "the first design row crowds the help line: {help}"
    );
}

/// The Implementer card's hint on the machine Settings page with remote actions off, relative to its card:
/// left inset, right inset, top, bottom, and the card's bottom below it, as measured before this change.
const OTHER_HINT_BASELINE: [f64; 5] = [17.0, 17.0, 176.0, 192.0, 13.0];

#[test]
fn a_settings_hint_in_another_card_keeps_its_box() {
    let Some(chromium) = web_chromium::binary() else {
        return;
    };
    let machine = json!({"settings": {"implementer": null, "reviewer": null, "models": [], "remote_actions": false, "version": "v-1"}});
    let steps = json!([{"wait": "[data-actions-off-hint]"}, {"eval": "hint", "js": content_box("[data-machine-defaults] + .settings-card > [data-actions-off-hint]", FIRST_ROW)}]);
    let out = web_chromium::measure(
        &chromium,
        1280,
        "/settings",
        &[get("/api/settings", machine)],
        steps,
    );
    let result = out.result;
    assert!(
        result.get("error").is_none(),
        "{result}\nunanswered: {:?}",
        out.unanswered
    );
    let hint = &result["evals"]["hint"];
    let (top, left) = (num(hint, "cardTop"), num(hint, "cardLeft"));
    let measured = [
        num(hint, "left") - left,
        num(hint, "cardRight") - num(hint, "right"),
        num(hint, "top") - top,
        num(hint, "bottom") - top,
        num(hint, "cardBottom") - num(hint, "bottom"),
    ];
    assert_eq!(
        measured, OTHER_HINT_BASELINE,
        "the Implementer card's hint moved: {hint}"
    );
}

#[test]
fn at_390_the_design_help_line_wraps_inside_the_card_without_scrolling_sideways() {
    let Some((help, result)) = help_line(390) else {
        return;
    };
    assert!(num(&help, "lines") >= 2.0, "the help line wraps: {help}");
    assert!(
        num(&help, "left") >= num(&help, "cardLeft")
            && num(&help, "right") <= num(&help, "cardRight"),
        "the help line stays in its card: {help}"
    );
    assert!(
        num(&help, "top") - num(&help, "headBottom") >= 12.0,
        "room under the head on a phone too: {help}"
    );
    assert!(
        result["scrollWidth"].as_u64() <= result["clientWidth"].as_u64(),
        "the page scrolls sideways: {result}"
    );
}
