//! The pages follow the reference look: dark by default, spec tokens, cards, pills, ticket-ID line.

use crate::web_cascade::css;
use crate::web_deps::{self, TOKEN};

use serde_json::{json, Value};

/// The text of the first rule block that starts with `selector`.
fn block<'a>(css: &'a str, selector: &str) -> &'a str {
    let start = css
        .find(selector)
        .unwrap_or_else(|| panic!("no rule for {selector}"));
    let rest = &css[start..];
    &rest[..rest.find('}').unwrap()]
}

#[test]
fn an_explicit_theme_on_the_page_overrides_the_device_setting_both_ways() {
    let css = css();
    assert!(block(&css, ":root[data-theme=\"light\"] {").contains("--bg: #ffffff"));
    assert!(block(&css, ":root[data-theme=\"dark\"] {").contains("--bg: #0d1117"));
    let media = &css[css.find("@media (prefers-color-scheme: light)").unwrap()..];
    assert!(
        media[..media.find("}\n}").unwrap()].contains(":root:not([data-theme=\"dark\"])"),
        "the device's light setting must not beat an explicit dark choice"
    );
}

fn harness(steps: Value) -> Value {
    let first = json!({"status": 200, "json": {"reviews": []}});
    let review = json!({"run_id": "r9", "feature": "after-refresh", "project": "p", "current": true, "status": "waiting", "risk": "low", "stale": false, "link": null});
    let second = json!({"status": 200, "json": {"reviews": [review]}});
    let scenario = json!({"responses": [first, second], "steps": steps});
    web_deps::run(scenario).unwrap()
}

#[test]
fn the_inbox_has_a_page_header_with_title_subtitle_and_a_refresh_that_reloads() {
    if !web_deps::ready() {
        return;
    }
    let out = harness(json!([{"submit": TOKEN}, {"nav": "[data-refresh]"}]));
    let settled = &out["frames"][1]["settled"];
    let texts: Vec<&str> = settled["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .collect();
    assert!(
        texts.contains(&"Reviews") && texts.contains(&"Code reviews and agent reports"),
        "{texts:?}"
    );
    assert_eq!(settled["refreshButtons"], 1, "{out}");
    assert_eq!(out["frames"][2]["settled"]["refreshButtons"], 1, "{out}");
    let after: Vec<&str> = out["frames"][2]["settled"]["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .collect();
    assert!(
        after.contains(&"after-refresh") && !after.contains(&"No reviews in the inbox."),
        "the second answer replaces the list: {after:?}"
    );
}
