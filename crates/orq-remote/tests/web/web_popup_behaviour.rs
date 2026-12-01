//! Every popup behaves the same. A question disables its answer while it is sent; the answer comes first and
//! Cancel second, the update dialog included (Reload, then Later). The feature editor is a dialog for Add and
//! Edit: labelled by its head, focus in its first field, Tab kept inside, Escape and a backdrop press close it
//! (asking first when something changed), focus back on the button that opened it; on a phone a full-height
//! sheet. The ⋯ menu is a menu of plain rows that the arrow keys move through, and a question one of its items
//! asks floats at the ⋯ button. The project pickers are listboxes the keyboard can drive.

use crate::web_chromium;
use crate::web_deps;

use serde_json::{json, Value};
use std::process::Command;

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";

fn run(scenario: Value) -> Option<Value> {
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

fn project(id: &str) -> Value {
    json!({"id": id, "name": id, "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24})
}

fn projects() -> Value {
    json!({"status": 200, "json": {"projects": [project("alpha"), project("beta")]}})
}

fn ledger() -> Value {
    let feature = |name: &str, status: &str| json!({"name": name, "description": null, "status": status, "depends_on": [], "recorded_at": null});
    json!({"status": 200, "json": {"features": [feature("sketch", "draft"), feature("next-one", "pending")], "remote_actions": true}})
}

fn no_runs() -> Value {
    json!({"status": 200, "json": {"runs": [], "next_cursor": null, "total": 0, "running": 0}})
}

fn fields() -> Value {
    json!({"status": 200, "json": {"fields": {"name": "next-one", "description": "One thing", "depends_on": [], "parallelizable": null, "test_file": "tests/one.rs", "target_files": ["src/one.rs"]}, "version": "v1"}})
}

fn one(id: &str, state: &str) -> Value {
    json!({"run_id": id, "feature": "f-".to_string() + id, "state": state, "stage": null, "started_at": null, "updated_at": null, "target_branch": "main"})
}

fn held() -> Value {
    json!({"status": 200, "json": {}, "hold": "fetch"})
}

fn with_token(steps: Vec<Value>) -> Vec<Value> {
    let mut all = vec![json!({"submit": TOKEN})];
    all.extend(steps);
    all
}

fn detail(extra: Vec<Value>, steps: Vec<Value>, selectors: &[&str]) -> Option<Value> {
    let mut responses = vec![ledger(), no_runs(), projects()];
    responses.extend(extra);
    run(
        json!({"url": "/projects/alpha/features/next-one", "responses": responses, "steps": with_token(steps), "selectors": selectors}),
    )
}

fn runs_page(
    rows: &[(&str, &str)],
    extra: Vec<Value>,
    steps: Vec<Value>,
    selectors: &[&str],
    phone: bool,
) -> Option<Value> {
    let body = json!({"runs": rows.iter().map(|(id, state)| one(id, state)).collect::<Vec<_>>(), "next_cursor": null, "total": rows.len(), "running": 0, "remote_actions": true});
    let mut responses = vec![json!({"status": 200, "json": body}), projects()];
    responses.extend(extra);
    run(
        json!({"url": "/projects/alpha/orchestrations", "responses": responses, "steps": with_token(steps), "selectors": selectors, "phone": phone}),
    )
}

fn last(out: &Value) -> &Value {
    out["frames"].as_array().unwrap().last().unwrap()
}

fn count(frame: &Value, selector: &str) -> u64 {
    frame["settled"]["matches"][selector]
        .as_u64()
        .unwrap_or_else(|| panic!("{selector} is not measured"))
}

fn focused(frame: &Value, selector: &str) -> bool {
    frame["settled"]["focusMatches"][selector]
        .as_bool()
        .unwrap_or_else(|| panic!("{selector} is not measured"))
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

fn css() -> String {
    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/web/app.css")).unwrap()
}

const SENDING: [&str; 3] = [
    "[data-confirm][disabled][aria-busy=true]",
    "[data-cancel][disabled]",
    "[data-confirm]",
];

#[test]
fn a_questions_answer_is_disabled_while_its_request_is_out() {
    // The feature editor's save.
    let steps = vec![
        json!({"click": "[data-feature-edit]"}),
        json!({"click": "[data-feature-save]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = detail(vec![fields(), held()], steps, &SENDING) else {
        return;
    };
    assert_eq!(
        count(last(&out), SENDING[0]),
        1,
        "the save's answer waits for the reply: {out}"
    );
    assert_eq!(count(last(&out), SENDING[1]), 1, "{out}");

    // A run action asked in place (a phone's row).
    let steps = vec![
        json!({"click": "[data-resume]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let checked = json!({"status": 200, "json": {"run": "r-fail", "next": "implement"}});
    let Some(out) = runs_page(
        &[("r-fail", "failed")],
        vec![checked, held()],
        steps,
        &SENDING,
        true,
    ) else {
        return;
    };
    assert_eq!(
        count(last(&out), SENDING[0]),
        1,
        "resume's answer waits for the reply: {out}"
    );

    // Switch model on a paused run (a phone's row).
    let steps = vec![
        json!({"click": "[data-model]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let offer =
        json!({"status": 200, "json": {"profiles": ["fast", "slow"], "implementer": "fast"}});
    let Some(out) = runs_page(
        &[("r-paused", "paused")],
        vec![offer, held()],
        steps,
        &SENDING,
        true,
    ) else {
        return;
    };
    assert_eq!(
        count(last(&out), SENDING[0]),
        1,
        "the switch's answer waits for the reply: {out}"
    );
}

#[test]
fn the_update_dialog_puts_reload_first_and_left_aligned() {
    let selectors = [
        ".update-buttons > button:first-child[data-update-reload]",
        ".update-buttons > button:last-child[data-update-later]",
    ];
    let Some(out) = run(
        json!({"responses": [], "steps": [], "selectors": selectors, "service_worker": {"secure": true, "waiting": true}}),
    ) else {
        return;
    };
    let frame = &out["frames"][0];
    assert_eq!(count(frame, selectors[0]), 1, "{out}");
    assert_eq!(count(frame, selectors[1]), 1, "{out}");
    assert!(
        css().contains(".update-buttons { display: flex; justify-content: flex-start;"),
        "left-aligned as every question"
    );
}

#[test]
fn storage_cleanups_preview_dismisses_with_cancel() {
    let source =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/web-src/src/main.jsx"))
            .unwrap();
    assert!(
        !source.contains("setPhase(\"idle\"); }}>Close</button>"),
        "every dismiss reads Cancel"
    );
    assert!(
        !source.contains("kept-confirm") && !source.contains("swipe-confirm"),
        "one wrapper for every question"
    );
}

const DIALOG: [&str; 9] = [
    ".feature-modal > .feature-modal-box[role=dialog][aria-modal=true][aria-labelledby=feature-modal-title]",
    "[data-field-description]",
    "[data-modal-close]",
    ".feature-editor-actions [data-cancel]",
    "[data-feature-edit]",
    ".feature-modal",
    ".feature-modal-box .confirm [data-confirm]",
    "[data-field-name]",
    "[data-feature-add]",
];

#[test]
fn edit_opens_a_dialog_titled_with_the_feature_and_focus_in_its_first_field() {
    let Some(out) = detail(
        vec![fields()],
        vec![json!({"click": "[data-feature-edit]"})],
        &DIALOG,
    ) else {
        return;
    };
    let frame = last(&out);
    assert_eq!(count(frame, DIALOG[0]), 1, "{out}");
    assert!(
        texts(frame).iter().any(|t| t == "Edit next-one"),
        "{:?}",
        texts(frame)
    );
    assert!(
        focused(frame, DIALOG[1]),
        "focus is in the first field: {out}"
    );
}

#[test]
fn tab_stays_inside_the_dialog_and_escape_returns_focus_to_edit() {
    let steps = vec![
        json!({"click": "[data-feature-edit]"}),
        json!({"focus": ".feature-editor-actions [data-cancel]"}),
        json!({"keydown": "Tab"}),
        json!({"keydown": "Tab", "shift": true}),
        json!({"keydown": "Escape"}),
    ];
    let Some(out) = detail(vec![fields()], steps, &DIALOG) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    // Frames: the start, the token, then one per step.
    assert!(
        focused(&frames[4], DIALOG[2]),
        "Tab from the last control lands on the first: {out}"
    );
    assert!(
        focused(&frames[5], DIALOG[3]),
        "Shift+Tab from the first lands on the last: {out}"
    );
    assert_eq!(count(last(&out), DIALOG[5]), 0, "Escape closes it: {out}");
    assert!(
        focused(last(&out), DIALOG[4]),
        "focus is back on Edit: {out}"
    );
}

#[test]
fn escape_or_a_backdrop_press_asks_first_when_something_changed() {
    let steps = vec![
        json!({"click": "[data-feature-edit]"}),
        json!({"set": "[data-field-description]", "value": "Changed"}),
        json!({"keydown": "Escape"}),
    ];
    let Some(out) = detail(vec![fields()], steps, &DIALOG) else {
        return;
    };
    assert_eq!(
        count(last(&out), DIALOG[6]),
        1,
        "asks before dropping the change: {out}"
    );

    let steps = vec![
        json!({"click": "[data-feature-edit]"}),
        json!({"set": "[data-field-description]", "value": "Changed"}),
        json!({"click": ".feature-modal"}),
        json!({"click": ".feature-modal-box .confirm [data-confirm]"}),
    ];
    let Some(out) = detail(vec![fields()], steps, &DIALOG) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    assert_eq!(
        count(&frames[4], DIALOG[6]),
        1,
        "a backdrop press asks too: {out}"
    );
    assert_eq!(
        count(last(&out), DIALOG[5]),
        0,
        "the answer closes it: {out}"
    );
    assert!(
        out["requests"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["method"] != "POST"),
        "nothing saved: {out}"
    );

    let steps = vec![
        json!({"click": "[data-feature-edit]"}),
        json!({"click": ".feature-modal"}),
    ];
    let Some(out) = detail(vec![fields()], steps, &DIALOG) else {
        return;
    };
    assert_eq!(
        count(last(&out), DIALOG[5]),
        0,
        "an unchanged editor closes at once: {out}"
    );
}

#[test]
fn focus_follows_the_dialog_into_its_questions_and_back() {
    // Each question replaces the control that had focus, so focus moves with it rather than falling to the page.
    let steps = vec![
        json!({"click": "[data-feature-edit]"}),
        json!({"set": "[data-field-description]", "value": "Changed"}),
        json!({"focus": "[data-feature-save]"}),
        json!({"click": "[data-feature-save]"}),
        json!({"click": ".feature-modal-box .confirm [data-cancel]"}),
        json!({"keydown": "Escape"}),
    ];
    let selectors = [DIALOG[6], "[data-feature-save]"];
    let Some(out) = detail(vec![fields()], steps, &selectors) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    // Frames: the start, the token, then one per step.
    assert!(
        focused(&frames[5], selectors[0]),
        "Save asks, and focus is on its answer: {out}"
    );
    assert!(
        focused(&frames[6], selectors[1]),
        "Cancel goes back to the editor, focus on Save: {out}"
    );
    assert!(
        focused(&frames[7], selectors[0]),
        "Escape asks before dropping the change, focus on its answer: {out}"
    );
}

#[test]
fn add_feature_is_the_same_dialog_titled_add_feature() {
    let list = |steps: Vec<Value>| {
        run(
            json!({"url": "/projects/alpha/features", "responses": [ledger(), projects()], "steps": with_token(steps), "selectors": DIALOG}),
        )
    };
    let Some(out) = list(vec![
        json!({"click": "[data-feature-add]"}),
        json!({"keydown": "Escape"}),
    ]) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    assert_eq!(count(&frames[2], DIALOG[0]), 1, "{out}");
    assert!(
        texts(&frames[2]).iter().any(|t| t == "Add feature"),
        "{out}"
    );
    assert!(
        focused(&frames[2], DIALOG[7]),
        "focus is in the name: {out}"
    );
    assert!(
        focused(last(&out), DIALOG[8]),
        "focus is back on Add feature: {out}"
    );
}

#[test]
fn the_editor_is_a_sheet_on_a_phone_and_a_question_in_it_has_no_card() {
    let css = css();
    assert!(
        css.contains(".feature-modal-box .confirm { padding: 0; border: 0; background: none; }"),
        "no card inside the box"
    );
    let phone = css
        .split("@media (max-width: 767px) {")
        .skip(1)
        .map(|block| &block[..block.find("\n}").unwrap()])
        .find(|block| block.contains(".feature-modal"))
        .expect("a phone rule for the editor");
    assert!(
        phone.contains(".feature-modal { padding: 0; place-items: stretch; }"),
        "{phone}"
    );
    assert!(
        !phone.contains("display: contents"),
        "never laid in the page: {phone}"
    );
}

#[test]
fn chromium_at_390_the_feature_editor_is_a_sheet_inside_the_viewport_and_the_page_holds_still() {
    let Some(chromium) = web_chromium::binary() else {
        return;
    };
    let replies = [
        web_chromium::get("/api/projects", json!({"projects": [project("alpha")]})),
        web_chromium::get("/api/projects/alpha/features", ledger()["json"].clone()),
        web_chromium::get("/api/projects/alpha/runs*", no_runs()["json"].clone()),
    ];
    let steps = json!([
        {"click": "[data-feature-add]"},
        {"wait": ".feature-modal-box"},
        {"boxes": ".feature-modal-box"},
        {"eval": "locked", "js": "return getComputedStyle(document.body).overflow;"},
    ]);
    let measured =
        web_chromium::measure(&chromium, 390, "/projects/alpha/features", &replies, steps);
    let result = measured.result;
    assert!(
        result.get("error").is_none(),
        "{result} (unanswered {:?})",
        measured.unanswered
    );
    assert_eq!(
        result["scrollWidth"], result["clientWidth"],
        "no sideways scroll: {result}"
    );
    let box_ = &result["boxes"][".feature-modal-box"][0];
    assert_eq!(
        (
            box_["left"].as_i64(),
            box_["top"].as_i64(),
            box_["right"].as_i64()
        ),
        (Some(0), Some(0), Some(390)),
        "{result}"
    );
    assert!(
        box_["bottom"].as_i64().unwrap() >= 790,
        "full height: {result}"
    );
    assert_eq!(
        result["evals"]["locked"], "hidden",
        "the page behind does not scroll: {result}"
    );
}

const MENU: [&str; 12] = [
    ".run-more-menu[role=menu]",
    ".run-more-menu [role=menuitem]",
    ".run-more-menu > :first-child [role=menuitem]",
    ".run-more-menu > :nth-child(2) [role=menuitem]",
    ".run-more-menu > :last-child [role=menuitem]",
    "[data-run-more]",
    ".run-more.open",
    "[data-run-action-float] .confirm [data-confirm]",
    ".run-more-menu .confirm",
    ".run-more-menu .primary-button, .run-more-menu .danger-button",
    ".run-more-menu [role=menuitem].menu-item",
    ".run-more-menu [data-discard].menu-item-danger",
];

fn menu(extra: Vec<Value>, steps: Vec<Value>) -> Option<Value> {
    runs_page(&[("r-fail", "failed")], extra, steps, &MENU, false)
}

#[test]
fn the_dots_menu_is_a_menu_of_plain_rows() {
    let Some(out) = menu(vec![], vec![json!({"click": "[data-run-more]"})]) else {
        return;
    };
    let frame = last(&out);
    assert_eq!(count(frame, MENU[0]), 1, "{out}");
    assert!(count(frame, MENU[1]) >= 2, "{out}");
    assert_eq!(
        count(frame, MENU[1]),
        count(frame, MENU[10]),
        "every item is a plain row: {out}"
    );
    assert_eq!(count(frame, MENU[9]), 0, "no filled buttons inside: {out}");
    assert_eq!(
        count(frame, MENU[11]),
        1,
        "discard reads as destructive: {out}"
    );
    assert!(
        focused(frame, MENU[2]),
        "focus moves to the first item: {out}"
    );
    let css = css();
    assert!(css.contains(".menu-item { display: flex; align-items: center; gap: 0.5rem; width: 100%; min-height: 44px;"), "a 44px full-width row");
    assert!(
        css.contains(".menu-item-danger { color: var(--status-failed)"),
        "danger text colour"
    );
}

#[test]
fn arrow_keys_move_through_the_menu_and_escape_returns_focus_to_the_dots() {
    let steps = vec![
        json!({"click": "[data-run-more]"}),
        json!({"keydown": "ArrowDown"}),
        json!({"keydown": "End"}),
        json!({"keydown": "Home"}),
        json!({"keydown": "ArrowUp"}),
        json!({"keydown": "Escape"}),
    ];
    let Some(out) = menu(vec![], steps) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    assert!(
        focused(&frames[3], MENU[3]),
        "Down moves to the next item: {out}"
    );
    assert!(focused(&frames[4], MENU[4]), "End jumps to the last: {out}");
    assert!(
        focused(&frames[5], MENU[2]),
        "Home jumps to the first: {out}"
    );
    assert!(
        focused(&frames[6], MENU[4]),
        "Up from the first wraps to the last: {out}"
    );
    assert_eq!(count(last(&out), MENU[6]), 0, "Escape closes it: {out}");
    assert!(focused(last(&out), MENU[5]), "focus is back on ⋯: {out}");

    let Some(out) = menu(
        vec![],
        vec![
            json!({"click": "[data-run-more]"}),
            json!({"keydown": "Tab"}),
        ],
    ) else {
        return;
    };
    assert_eq!(count(last(&out), MENU[6]), 0, "Tab closes it: {out}");
    assert!(focused(last(&out), MENU[5]), "{out}");
}

#[test]
fn discard_from_the_menu_asks_in_the_floating_question_at_the_dots() {
    let warning = json!({"status": 200, "json": {"warning": ""}});
    let Some(out) = menu(
        vec![warning],
        vec![
            json!({"click": "[data-run-more]"}),
            json!({"click": "[data-discard]"}),
        ],
    ) else {
        return;
    };
    let frame = last(&out);
    assert_eq!(count(frame, MENU[7]), 1, "{out}");
    assert_eq!(count(frame, MENU[8]), 0, "not inside the menu: {out}");
    assert_eq!(count(frame, MENU[6]), 0, "the menu closed: {out}");

    let warning = json!({"status": 200, "json": {"warning": ""}});
    let Some(out) = menu(
        vec![warning],
        vec![
            json!({"click": "[data-run-more]"}),
            json!({"click": "[data-discard]"}),
            json!({"keydown": "Escape"}),
        ],
    ) else {
        return;
    };
    assert!(focused(last(&out), MENU[5]), "focus is back on ⋯: {out}");
}

#[test]
fn keys_in_the_question_a_menu_item_asks_are_not_taken_by_the_menu() {
    // The question is drawn outside the menu but still sits under it in React, where its keys would bubble.
    let warning = json!({"status": 200, "json": {"warning": ""}});
    let steps = vec![
        json!({"click": "[data-run-more]"}),
        json!({"click": "[data-discard]"}),
        json!({"keydown": "Tab"}),
        json!({"keydown": "ArrowDown"}),
        json!({"keydown": "End"}),
    ];
    let Some(out) = menu(vec![warning], steps) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    assert!(
        focused(&frames[3], MENU[7]),
        "the question has focus on its answer: {out}"
    );
    for frame in &frames[4..] {
        assert_eq!(count(frame, MENU[7]), 1, "the question stays open: {out}");
        assert!(
            focused(frame, MENU[7]),
            "Tab, arrows and End are the question's own: {out}"
        );
    }
}

#[test]
fn the_runs_page_keeps_its_menus_when_the_screen_turns_between_phone_and_wide() {
    // A tablet turned, or a window dragged across the phone width: the actions in a ⋯ menu (Discard, Switch model)
    // keep rendering both ways round.
    let selectors = ["[data-run-more]", "[data-discard]", "[data-model]"];
    let body = json!({"runs": [one("r-fail", "failed"), one("r-paused", "paused")], "next_cursor": null, "total": 2, "running": 0, "remote_actions": true});
    let steps = with_token(vec![
        json!({"phone": false}),
        json!({"phone": true}),
        json!({"phone": false}),
    ]);
    // The other shell loads the page's runs again.
    let runs = json!({"status": 200, "json": body});
    let responses = json!([runs, projects(), runs, runs, runs, runs]);
    let Some(out) = run(
        json!({"url": "/projects/alpha/orchestrations", "responses": responses, "steps": steps, "selectors": selectors, "phone_switch": true}),
    ) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    for frame in &frames[1..] {
        assert_eq!(count(frame, selectors[0]), 2, "{out}");
        assert_eq!(count(frame, selectors[1]), 2, "{out}");
        assert_eq!(count(frame, selectors[2]), 1, "{out}");
    }
}

const PICKER: [&str; 4] = [
    "[data-project-list][role=listbox]:not([hidden])",
    "[data-project-switcher]",
    "[data-project-select]",
    ".project-chooser [role=listbox]:not([hidden])",
];

#[test]
fn the_sidebar_picker_works_from_the_keyboard() {
    let picker = |steps: Vec<Value>| {
        run(
            json!({"url": "/dashboard", "responses": [projects(), projects()], "steps": with_token(steps), "selectors": PICKER}),
        )
    };
    let steps = vec![
        json!({"focus": "[data-project-switcher]"}),
        json!({"keydown": "ArrowDown", "on": "[data-project-switcher]"}),
        json!({"keydown": "ArrowDown"}),
        json!({"keydown": "Enter"}),
    ];
    let Some(out) = picker(steps) else { return };
    let frames = out["frames"].as_array().unwrap();
    // Frames: the start, the token, the focus, then Down.
    assert_eq!(
        count(&frames[3], PICKER[0]),
        1,
        "Down opens the list: {out}"
    );
    assert!(
        last(&out)["settled"]["path"]
            .as_str()
            .unwrap()
            .starts_with("/projects/alpha/"),
        "Enter opens the next project: {out}"
    );

    let steps = vec![
        json!({"focus": "[data-project-switcher]"}),
        json!({"keydown": "ArrowDown", "on": "[data-project-switcher]"}),
        json!({"keydown": "Escape"}),
    ];
    let Some(out) = picker(steps) else { return };
    assert_eq!(count(last(&out), PICKER[0]), 0, "{out}");
    assert!(
        focused(last(&out), PICKER[1]),
        "Escape returns focus to the button: {out}"
    );

    let steps = vec![
        json!({"focus": "[data-project-switcher]"}),
        json!({"keydown": "ArrowDown", "on": "[data-project-switcher]"}),
        json!({"keydown": "b"}),
        json!({"keydown": "Enter"}),
    ];
    let Some(out) = picker(steps) else { return };
    assert!(
        last(&out)["settled"]["path"]
            .as_str()
            .unwrap()
            .starts_with("/projects/beta/"),
        "a letter jumps: {out}"
    );
}

#[test]
fn the_page_picker_jumps_to_a_typed_letter() {
    let steps = vec![
        json!({"focus": "[data-project-select]"}),
        json!({"keydown": "ArrowDown", "on": "[data-project-select]"}),
        json!({"keydown": "b"}),
        json!({"keydown": "Enter"}),
    ];
    let Some(out) = run(
        json!({"url": "/projects/alpha/features", "responses": [ledger(), projects()], "steps": with_token(steps), "selectors": PICKER}),
    ) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    assert_eq!(count(&frames[3], PICKER[3]), 1, "{out}");
    assert_eq!(
        last(&out)["settled"]["path"],
        "/projects/beta/features",
        "{out}"
    );
}
