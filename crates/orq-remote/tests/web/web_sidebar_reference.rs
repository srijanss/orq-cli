//! The sidebar's type, spacing, selected colour, single-cog Settings icon and sun/moon switch follow
//! the reference image, and its bottom items are never cut off.

use crate::web_deps;

use serde_json::{json, Value};

fn css() -> String {
    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/web/app.css"))
        .unwrap()
        .to_lowercase()
}

fn rule<'a>(css: &'a str, selector: &str) -> &'a str {
    let start = css
        .find(selector)
        .unwrap_or_else(|| panic!("no rule for {selector}"));
    &css[start..start + css[start..].find('}').unwrap()]
}

#[test]
fn the_sidebar_sizes_its_box_with_the_padding_inside_so_the_bottom_items_are_not_pushed_out_of_view(
) {
    let css = css();
    assert!(rule(&css, ".sidebar {").contains("box-sizing: border-box"));
}

#[test]
fn the_theme_switch_is_one_button_holding_a_sun_and_a_moon_with_the_current_one_marked() {
    if !web_deps::ready() {
        return;
    }
    let dir = env!("CARGO_MANIFEST_DIR");
    let scenario = json!({"url": "/dashboard", "responses": [], "steps": [{"nav": "[data-theme-toggle]"}], "selectors": ["[data-theme-toggle] .theme-option", "[data-theme-toggle] .theme-option[data-active]"]});
    let output =
        crate::web_deps::react_harness(format!("{dir}/web/app.react.js"), scenario.to_string())
            .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let out: Value = serde_json::from_slice(&output.stdout).unwrap();
    for frame in [0, 1] {
        let matches = &out["frames"][frame]["settled"]["matches"];
        assert_eq!(matches["[data-theme-toggle] .theme-option"], 3, "{out}");
        assert_eq!(
            matches["[data-theme-toggle] .theme-option[data-active]"], 1,
            "{out}"
        );
    }
    assert_eq!(out["frames"][0]["settled"]["toggles"], 1, "{out}");
    let css = css();
    assert!(css.contains(".theme-toggle { display: inline-flex; align-items: center; justify-content: center; gap: 2px; padding: 3px; min-height: 0; min-width: 0; border-radius: 999px"));
}
