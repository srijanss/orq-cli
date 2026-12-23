//! The feature editor follows the design system. Add feature is a primary button with its plus in the list's
//! toolbar. The form is a grid of labelled fields, each label above its full-width input, with Save as a primary
//! button and its question a primary confirm. "Depends on" stays usable with a large ledger: the chosen features
//! first, then at most eight more that match a search field, never the whole ledger at once.

use crate::web_deps::{self, count, last, ledger_feature, projects, with_token};

use serde_json::{json, Value};

const SELECTORS: [&str; 8] = [
    ".feature-filters > .feature-editor > button.primary-button[data-feature-add] svg",
    ".feature-editor-fields .description-field > .description-head > label.field-label",
    ".feature-editor-actions button.primary-button[data-feature-save]",
    ".confirm .confirm-question + .confirm-actions button.primary-button[data-confirm]",
    "[data-field-depends]",
    "[data-depends-search]",
    "[data-field-depends]:checked",
    "[data-field-depends=\"f12\"]",
];

fn ledger(count: u32) -> Value {
    let feature = |n: u32| ledger_feature(&format!("f{n:02}"), "pending");
    json!({"status": 200, "json": {"features": (1..=count).map(feature).collect::<Vec<_>>(), "remote_actions": true}})
}

fn run(count: u32, steps: Vec<Value>) -> Option<Value> {
    let scenario = json!({"url": "/projects/alpha/features", "responses": [ledger(count), projects()], "steps": with_token(steps), "selectors": SELECTORS});
    web_deps::run(scenario)
}

#[test]
fn add_is_a_primary_button_in_the_toolbar_and_the_form_is_labelled_fields_with_a_primary_save() {
    let steps = vec![
        json!({"click": "[data-feature-add]"}),
        json!({"set": "[data-field-name]", "value": "new-one"}),
        json!({"click": "[data-feature-save]"}),
    ];
    let Some(out) = run(3, steps) else { return };
    let frames = out["frames"].as_array().unwrap();
    assert_eq!(count(&frames[1], SELECTORS[0]), 1, "{out}");
    assert_eq!(count(&frames[2], SELECTORS[1]), 1, "{out}");
    assert_eq!(count(&frames[2], SELECTORS[2]), 1, "{out}");
    assert_eq!(
        count(&frames[2], SELECTORS[4]),
        3,
        "a small ledger shows every feature: {out}"
    );
    assert_eq!(
        count(&frames[2], SELECTORS[5]),
        0,
        "and needs no search: {out}"
    );
    assert_eq!(count(last(&out), SELECTORS[3]), 1, "{out}");
}

#[test]
fn a_large_ledger_offers_eight_matches_of_a_search_and_keeps_the_chosen_ones_first() {
    let steps = vec![
        json!({"click": "[data-feature-add]"}),
        json!({"set": "[data-depends-search]", "value": "2"}),
        json!({"click": "[data-field-depends=\"f12\"]"}),
        json!({"set": "[data-depends-search]", "value": "f0"}),
    ];
    let Some(out) = run(20, steps) else { return };
    let frames = out["frames"].as_array().unwrap();
    assert_eq!(
        count(&frames[2], SELECTORS[4]),
        8,
        "at most eight before a search: {out}"
    );
    assert_eq!(count(&frames[2], SELECTORS[5]), 1, "{out}");
    assert_eq!(
        count(&frames[3], SELECTORS[4]),
        3,
        "f02, f12 and f20 match 2: {out}"
    );
    let after = last(&out);
    assert_eq!(count(after, SELECTORS[6]), 1, "{out}");
    assert_eq!(
        count(after, SELECTORS[7]),
        1,
        "the chosen one stays while the search moves on: {out}"
    );
    assert_eq!(
        count(after, SELECTORS[4]),
        9,
        "it and eight of f01..f09: {out}"
    );
}
