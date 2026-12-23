//! The sidebar's project chooser is a compact custom dropdown (not a native select), and the icons
//! sit centred when the sidebar is collapsed to the rail.

use crate::web_deps::{self, two_projects as projects, TOKEN};

use serde_json::{json, Value};

fn run(url: &str, responses: Value, steps: Value, selectors: Value) -> Option<Value> {
    web_deps::run(
        json!({"url": url, "responses": responses, "steps": steps, "selectors": selectors}),
    )
}

#[test]
fn the_project_chooser_is_a_button_with_a_listbox_not_a_native_select() {
    let sel = json!([
        "select",
        "[data-project-switcher][aria-haspopup=\"listbox\"]",
        "[data-project-list][role=\"listbox\"]",
        "[data-project-option][role=\"option\"]"
    ]);
    let Some(out) = run(
        "/dashboard",
        json!([projects()]),
        json!([{"submit": TOKEN}]),
        sel,
    ) else {
        return;
    };
    let m = &out["frames"][1]["settled"]["matches"];
    assert_eq!(m["select"], 0, "{out}");
    assert_eq!(
        m["[data-project-switcher][aria-haspopup=\"listbox\"]"], 1,
        "{out}"
    );
    assert_eq!(m["[data-project-list][role=\"listbox\"]"], 1, "{out}");
    assert_eq!(
        m["[data-project-option][role=\"option\"]"], 1,
        "only All projects before the list loads: {out}"
    );
}

#[test]
fn the_list_opens_on_a_click_marks_the_chosen_project_and_closes_on_a_second_click() {
    let sel = json!([
        "[data-project-list]:not([hidden])",
        "[data-project-option][aria-selected=\"true\"]",
        "[data-project-switcher][aria-expanded=\"true\"]"
    ]);
    let Some(out) = run(
        "/dashboard",
        json!([projects(), projects()]),
        json!([{"submit": TOKEN}, {"nav": "[data-project-switcher]"}, {"nav": "[data-project-switcher]"}]),
        sel,
    ) else {
        return;
    };
    let open = |i: usize, k: &str| out["frames"][i]["settled"]["matches"][k].clone();
    assert_eq!(open(1, "[data-project-list]:not([hidden])"), 0, "{out}");
    assert_eq!(open(2, "[data-project-list]:not([hidden])"), 1, "{out}");
    assert_eq!(
        open(2, "[data-project-switcher][aria-expanded=\"true\"]"),
        1,
        "{out}"
    );
    assert_eq!(
        open(2, "[data-project-option][aria-selected=\"true\"]"),
        1,
        "{out}"
    );
    assert_eq!(open(3, "[data-project-list]:not([hidden])"), 0, "{out}");
}
