//! The Queue pages follow the design system: each entry is a row with its position, its feature name, its
//! state as a `.status-pill` (with its text, and Next with the play icon so it differs from Queued by more than colour)
//! and its reason under the name; a paused queue shows a banner with the pause icon, "Paused" and the
//! reason, and Resume. Rendered in jsdom for the markup and measured in a real headless Chromium for the
//! layout, at desktop and phone widths, and in both themes for the badge colours.

use crate::web_chromium;
use crate::web_deps;

use serde_json::{json, Value};

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";

fn entry(feature: &str, state: &str, reason: Value) -> Value {
    json!({"feature": feature, "state": state, "run": null, "reason": reason, "added_at": 1, "added_by": "web", "implementer": null, "reviewer": null})
}

fn queue(entries: Vec<Value>, paused: Value) -> Value {
    json!({"entries": entries, "count": entries.len(), "paused": paused})
}

/// One entry in every state the server names, and one in a state this page does not know.
fn every_state() -> Value {
    queue(
        vec![
            entry("COM-01", "running", Value::Null),
            entry("COM-02", "failed", Value::Null),
            entry("COM-03", "waiting", json!("waiting for COM-01")),
            entry("COM-04", "next", Value::Null),
            entry("COM-05", "queued", Value::Null),
            entry("COM-06", "parked", Value::Null),
        ],
        Value::Null,
    )
}

fn jsdom(url: &str, responses: Vec<Value>, selectors: &[&str]) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let dir = env!("CARGO_MANIFEST_DIR");
    let scenario = json!({"url": url, "responses": responses, "steps": [{"submit": TOKEN}], "selectors": selectors});
    let output =
        crate::web_deps::react_harness(format!("{dir}/web/app.react.js"), scenario.to_string())
            .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(serde_json::from_slice(&output.stdout).unwrap())
}

fn settled(out: &Value) -> &Value {
    &out["frames"].as_array().unwrap().last().unwrap()["settled"]
}

fn count(out: &Value, selector: &str) -> u64 {
    settled(out)["matches"][selector]
        .as_u64()
        .unwrap_or_else(|| panic!("no count for {selector}: {out}"))
}

fn texts(out: &Value) -> Vec<String> {
    settled(out)["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .map(String::from)
        .collect()
}

fn project_json(id: &str) -> Value {
    json!({"id": id, "name": id, "available": true, "features": 6, "active_runs": 0, "max_active_runs": null, "start_blocked": null, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24, "queue": null})
}

const BADGES: [(&str, &str); 5] = [
    ("running", "tone-status-running"),
    ("failed", "tone-status-failed"),
    ("waiting", "tone-status-waiting"),
    ("next", "tone-status-queued"),
    ("queued", "tone-status-queued"),
];

/// The play icon's path: Next wears it, Queued does not, so the two differ by more than colour.
const PLAY: &str = "path[d=\"M7 4v16l13-8L7 4Z\"]";

fn badge_selectors(scope: &str) -> Vec<String> {
    let mut all: Vec<String> = BADGES
        .iter()
        .map(|(state, class)| format!("{scope} [data-queue-state=\"{state}\"].status-pill.{class}"))
        .collect();
    all.push(format!(
        "{scope} [data-queue-state=\"next\"] > svg:first-child {PLAY}"
    ));
    all.push(format!(
        "{scope} [data-queue-state=\"queued\"] > svg:first-child"
    ));
    all.push(format!("{scope} [data-queue-state=\"queued\"] {PLAY}"));
    all.push(format!("{scope} [data-queue-state=\"parked\"].status-pill"));
    all.push(format!(
        "{scope} [data-queue-state=\"parked\"].tone-neutral"
    ));
    all
}

fn assert_badges(out: &Value, scope: &str) {
    for (state, class) in BADGES {
        assert_eq!(
            count(
                out,
                &format!("{scope} [data-queue-state=\"{state}\"].status-pill.{class}")
            ),
            1,
            "{state} is a {class} pill: {out}"
        );
    }
    assert_eq!(
        count(
            out,
            &format!("{scope} [data-queue-state=\"next\"] > svg:first-child {PLAY}")
        ),
        1,
        "Next carries the play icon: {out}"
    );
    assert_eq!(
        count(
            out,
            &format!("{scope} [data-queue-state=\"queued\"] > svg:first-child")
        ),
        1,
        "Queued carries an icon too: {out}"
    );
    assert_eq!(
        count(
            out,
            &format!("{scope} [data-queue-state=\"queued\"] {PLAY}")
        ),
        0,
        "but not Next's, so the two differ by more than colour: {out}"
    );
    assert_eq!(
        count(
            out,
            &format!("{scope} [data-queue-state=\"parked\"].status-pill")
        ),
        1,
        "an unknown state is still a pill: {out}"
    );
    assert_eq!(
        count(
            out,
            &format!("{scope} [data-queue-state=\"parked\"].tone-neutral")
        ),
        1,
        "an unknown state's pill is neutral: {out}"
    );
    let texts = texts(out);
    for shown in ["Running", "Failed", "Waiting", "Next", "Queued", "parked"] {
        assert!(
            texts.iter().any(|t| t == shown),
            "the badge's text {shown} is shown: {texts:?}"
        );
    }
}

#[test]
fn each_state_is_a_badge_with_its_text_on_a_project_s_queue_and_on_the_all_projects_queue() {
    let scope = "[data-queue-section]";
    let selectors = badge_selectors(scope);
    let selectors: Vec<&str> = selectors.iter().map(String::as_str).collect();
    let listing = json!({"status": 200, "json": {"projects": [project_json("alpha")]}});
    let Some(out) = jsdom(
        "/projects/alpha/queue",
        vec![
            json!({"status": 200, "json": {"queue": every_state(), "remote_actions": true}}),
            listing.clone(),
        ],
        &selectors,
    ) else {
        return;
    };
    assert_badges(&out, scope);

    let scope = "[data-queue-group=\"alpha\"]";
    let selectors = badge_selectors(scope);
    let selectors: Vec<&str> = selectors.iter().map(String::as_str).collect();
    let Some(out) = jsdom(
        "/queue",
        vec![
            listing,
            json!({"status": 200, "json": {"queue": every_state(), "remote_actions": true}}),
        ],
        &selectors,
    ) else {
        return;
    };
    assert_badges(&out, scope);
}

fn links(out: &Value) -> Vec<Value> {
    settled(out)["links"].as_array().unwrap().clone()
}

const HEAD: &str = "[data-queue-group=\"alpha\"] > .queue-group-head";
const HEAD_LINK: &str =
    "[data-queue-group=\"alpha\"] > .queue-group-head > a[href=\"/projects/alpha/queue\"]";
const HEAD_SELECTORS: [&str; 6] = [
    "[data-queue-group=\"alpha\"] > .queue-group-head > a",
    HEAD_LINK,
    "[data-queue-group=\"alpha\"] > .queue-group-head > a[href=\"/projects/alpha/queue\"] > svg.icon[aria-hidden=\"true\"]",
    "[data-queue-group=\"alpha\"] > .queue-group-head > a[href=\"/projects/alpha/queue\"] > svg.icon:first-child > path[d^=\"M3 6a2\"]",
    "[data-queue-group=\"alpha\"] > .queue-group-head > a[href=\"/projects/alpha/queue\"] > svg.icon:last-child > path[d=\"m9 6 6 6-6 6\"]",
    "[data-queue-group=\"alpha\"] > .queue-group-head > .queue-group-count",
];

#[test]
fn the_all_projects_group_head_is_one_link_with_the_folder_icon_the_name_and_a_chevron() {
    let listing = json!({"status": 200, "json": {"projects": [project_json("alpha")]}});
    let Some(out) = jsdom(
        "/queue",
        vec![
            listing,
            json!({"status": 200, "json": {"queue": every_state(), "remote_actions": true}}),
        ],
        &HEAD_SELECTORS,
    ) else {
        return;
    };
    let counts: Vec<u64> = HEAD_SELECTORS
        .iter()
        .map(|selector| count(&out, selector))
        .collect();
    assert_eq!(counts, vec![1, 1, 2, 1, 1, 1], "{HEAD} holds one link to the project's queue with the folder icon first and a chevron last, both hidden from screen readers: {out}");
    let named: Vec<String> = links(&out)
        .iter()
        .filter(|link| link["href"] == "/projects/alpha/queue")
        .map(|link| link["text"].as_str().unwrap().to_string())
        .collect();
    assert!(
        named.iter().any(|text| text == "alpha"),
        "the link is named by the project, {HEAD_LINK}: {named:?}"
    );
    assert!(
        texts(&out).iter().any(|t| t == "3 queued"),
        "the count stays, counting only the waiting, next and queued entries: {:?}",
        texts(&out)
    );
}

/// Each entry of `every_state` with its position, its marker's state, its badge's words and its reason.
const TIMELINE: [(&str, &str, &str, Option<&str>); 6] = [
    ("COM-01", "running", "Running", None),
    ("COM-02", "failed", "Failed", None),
    ("COM-03", "waiting", "Waiting", Some("waiting for COM-01")),
    ("COM-04", "next", "Next", None),
    ("COM-05", "queued", "Queued", None),
    ("COM-06", "parked", "parked", None),
];

fn timeline_selectors(scope: &str) -> Vec<String> {
    let mut all: Vec<String> = TIMELINE.iter().map(|(feature, state, _, _)| format!("{scope} [data-queue-entry=\"{feature}\"] > .queue-marker[data-queue-marker=\"{state}\"]:first-child")).collect();
    all.push(format!("{scope} [data-queue-entry] > .queue-entry-text > .queue-feature:first-child + .queue-entry-meta > .status-pill[data-queue-state]:first-child"));
    all.push(format!(
        "{scope} [data-queue-entry] > .queue-entry-text > .queue-entry-meta + .queue-reason"
    ));
    all
}

fn assert_timeline(out: &Value, scope: &str) {
    for (feature, state, _, _) in TIMELINE {
        assert_eq!(count(out, &format!("{scope} [data-queue-entry=\"{feature}\"] > .queue-marker[data-queue-marker=\"{state}\"]:first-child")), 1, "{feature} starts with a marker of its state {state}: {out}");
    }
    assert_eq!(count(out, &format!("{scope} [data-queue-entry] > .queue-entry-text > .queue-feature:first-child + .queue-entry-meta > .status-pill[data-queue-state]:first-child")), 6, "each badge starts the line after the name: {out}");
    assert_eq!(count(out, &format!("{scope} [data-queue-entry] > .queue-entry-text > .queue-entry-meta + .queue-reason")), 1, "the reason follows the badge's line: {out}");
    let texts = texts(out);
    for (at, (feature, _, label, reason)) in TIMELINE.iter().enumerate() {
        let mut expected = vec![(at + 1).to_string(), feature.to_string(), label.to_string()];
        expected.extend(reason.map(String::from));
        assert!(texts.windows(expected.len()).any(|window| window == expected.as_slice()), "the marker's position, then the name, the badge and the reason, in order: {expected:?} in {texts:?}");
    }
}

#[test]
fn each_entry_is_a_marker_with_its_position_then_its_name_its_badge_s_line_and_its_reason() {
    let scope = "[data-queue-section]";
    let selectors = timeline_selectors(scope);
    let selectors: Vec<&str> = selectors.iter().map(String::as_str).collect();
    let listing = json!({"status": 200, "json": {"projects": [project_json("alpha")]}});
    let Some(out) = jsdom(
        "/projects/alpha/queue",
        vec![
            json!({"status": 200, "json": {"queue": every_state(), "remote_actions": true}}),
            listing.clone(),
        ],
        &selectors,
    ) else {
        return;
    };
    assert_timeline(&out, scope);

    let scope = "[data-queue-group=\"alpha\"]";
    let selectors = timeline_selectors(scope);
    let selectors: Vec<&str> = selectors.iter().map(String::as_str).collect();
    let Some(out) = jsdom(
        "/queue",
        vec![
            listing,
            json!({"status": 200, "json": {"queue": every_state(), "remote_actions": true}}),
        ],
        &selectors,
    ) else {
        return;
    };
    assert_timeline(&out, scope);
}

const BANNER: [&str; 6] = [
    "[data-queue-section] > [data-queue-paused].banner.waiting-banner",
    "[data-queue-section] [data-queue-paused] > svg.icon",
    "[data-queue-section] [data-queue-paused] [data-queue-resume]",
    "[data-queue-group=\"alpha\"] > [data-queue-paused].banner.waiting-banner",
    "[data-queue-group=\"alpha\"] [data-queue-paused] > svg.icon",
    "[data-queue-group=\"alpha\"] [data-queue-resume]",
];

#[test]
fn a_paused_queue_shows_a_banner_with_the_pause_icon_paused_its_reason_and_resume() {
    let paused = queue(
        vec![entry("COM-01", "next", Value::Null)],
        json!("paused from the web"),
    );
    let listing = json!({"status": 200, "json": {"projects": [project_json("alpha")]}});
    let reply = json!({"status": 200, "json": {"queue": paused, "remote_actions": true}});
    let Some(out) = jsdom(
        "/projects/alpha/queue",
        vec![reply.clone(), listing.clone()],
        &BANNER,
    ) else {
        return;
    };
    for selector in &BANNER[..3] {
        assert_eq!(count(&out, selector), 1, "{selector}: {out}");
    }
    assert!(
        texts(&out)
            .iter()
            .any(|t| t.contains("Paused: paused from the web")),
        "{:?}",
        texts(&out)
    );

    let Some(out) = jsdom("/queue", vec![listing, reply], &BANNER) else {
        return;
    };
    assert_eq!(
        (
            count(&out, BANNER[3]),
            count(&out, BANNER[4]),
            count(&out, BANNER[5])
        ),
        (1, 1, 0),
        "the banner, without Resume on the read-only page: {out}"
    );
    assert!(
        texts(&out)
            .iter()
            .any(|t| t.contains("Paused: paused from the web")),
        "{:?}",
        texts(&out)
    );
}

const LONG: &str = "queue-run-actions-review-resume-accept-and-merge-request";
const ROWS: &str = "[data-queue-entry]";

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

fn project_queue(paused: Value) -> Value {
    queue(
        vec![
            entry(
                LONG,
                "waiting",
                json!("waiting for serve-systemd-user-service"),
            ),
            entry("serve-systemd-user-service", "next", Value::Null),
            entry("COM-03", "queued", Value::Null),
        ],
        paused,
    )
}

fn project_replies(paused: Value) -> Vec<web_chromium::Reply> {
    let project = json!({"id": "demo", "name": "demo", "available": true, "features": 3, "active_runs": 0, "max_active_runs": null, "start_blocked": null, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24});
    vec![
        web_chromium::get("/api/projects", json!({"projects": [project]})),
        web_chromium::get(
            "/api/projects/demo/queue",
            json!({"queue": project_queue(paused), "remote_actions": true}),
        ),
    ]
}

fn chromium_load(
    chromium: &std::path::Path,
    width: u32,
    url: &str,
    replies: &[web_chromium::Reply],
    wait: &str,
    measured: &[&str],
    init: &str,
) -> Value {
    let mut steps = vec![json!({"wait": wait})];
    for selector in measured {
        steps.push(json!({"boxes": selector}));
    }
    steps.push(json!({"lines": ".queue-feature", "text": LONG}));
    chromium_run(chromium, width, url, replies, steps, init)
}

/// Runs `steps` on `url` and checks the page fits the screen.
fn chromium_run(
    chromium: &std::path::Path,
    width: u32,
    url: &str,
    replies: &[web_chromium::Reply],
    steps: Vec<Value>,
    init: &str,
) -> Value {
    let out = web_chromium::measure_with(
        chromium,
        width,
        url,
        replies,
        Value::Array(steps.clone()),
        init,
    );
    let result = out.result;
    assert!(
        result.get("error").is_none(),
        "{width} px, steps {steps:?}: {result}\nunanswered: {:?}",
        out.unanswered
    );
    assert!(
        result["scrollWidth"].as_u64() <= result["clientWidth"].as_u64(),
        "{width} px: the page scrolls sideways: {result}"
    );
    assert_eq!(
        result["offenders"],
        json!([]),
        "{width} px: text runs past the screen: {result}"
    );
    result
}

#[test]
fn no_queue_page_scrolls_sideways_on_a_phone_or_a_desktop() {
    let Some(chromium) = web_chromium::binary() else {
        return;
    };
    // The three pages (a project's queue, paused or not, and the all-projects queue) at the phone width
    // and the desktop width: `chromium_load` checks that none scrolls sideways or runs text past the screen.
    for width in [1280, 360] {
        for (url, paused, wait) in [
            ("/projects/demo/queue", Value::Null, "[data-queue-up]"),
            (
                "/projects/demo/queue",
                json!("paused from the web"),
                "[data-queue-resume]",
            ),
            ("/queue", json!("paused from the web"), "[data-queue-entry]"),
        ] {
            let result = chromium_load(
                &chromium,
                width,
                url,
                &project_replies(paused),
                wait,
                &[ROWS],
                "",
            );
            assert_eq!(rects(&result, ROWS).len(), 3, "{width} px {url}: {result}");
            let lines = result["lines"][".queue-feature"].as_i64().unwrap();
            assert!((1..=3).contains(&lines), "{width} px {url}: the long name takes {lines} lines, so it does not break at every hyphen: {result}");
        }
    }
}

/// Starts dragging row `from` and drags it over row `to`, as a person's drag does.
fn drag(from: usize, to: usize) -> String {
    format!(
        r#"(function () {{
  function go() {{
    var rows = document.querySelectorAll("[data-queue-entry]");
    if (rows.length < 3) return setTimeout(go, 50);
    var data = new DataTransfer();
    rows[{from}].dispatchEvent(new DragEvent("dragstart", {{bubbles: true, cancelable: true, dataTransfer: data}}));
    setTimeout(function () {{
      rows[{to}].dispatchEvent(new DragEvent("dragenter", {{bubbles: true, cancelable: true, dataTransfer: data}}));
      rows[{to}].dispatchEvent(new DragEvent("dragover", {{bubbles: true, cancelable: true, dataTransfer: data}}));
    }}, 100);
  }}
  setTimeout(go, 50);
}})();"#
    )
}

#[test]
fn the_dragged_row_shows_as_dragged_and_where_it_would_drop_is_an_accent_bar_across_the_text_column(
) {
    let Some(chromium) = web_chromium::binary() else {
        return;
    };
    let dragging = "[data-queue-entry].dragging";
    let target = "[data-queue-entry].drop-target";
    let bar = "[data-queue-entry].drop-target > [data-queue-drop]";
    let plain = "[data-queue-entry]:not(.dragging):not(.drop-target)";
    // Down, the dragged row lands after the one it is over; up, before it.
    for (from, to, side) in [(0, 2, "after"), (2, 0, "before")] {
        let steps = vec![
            json!({"wait": dragging}),
            json!({"wait": target}),
            json!({"styles": dragging, "props": ["opacity", "outline-style", "outline-color"]}),
            json!({"styles": bar, "props": ["background-color"]}),
            json!({"styles": plain, "props": ["opacity", "outline-style", "box-shadow"]}),
            json!({"boxes": target}),
            json!({"boxes": bar}),
            json!({"boxes": "[data-queue-entry].drop-target > .queue-entry-text"}),
            json!({"boxes": "[data-queue-entry] > [data-queue-drop]"}),
            json!({"tokens": ["--accent"]}),
        ];
        let result = chromium_run(
            &chromium,
            1280,
            "/projects/demo/queue",
            &project_replies(Value::Null),
            steps,
            &drag(from, to),
        );
        let styles = |selector: &str| {
            result["styles"][selector]
                .as_array()
                .unwrap_or_else(|| panic!("no styles for {selector}: {result}"))
                .clone()
        };
        let accent = result["tokens"]["--accent"].as_str().unwrap().to_string();
        let (dragged, marked, rest) = (styles(dragging), styles(bar), styles(plain));
        assert_eq!(
            (dragged.len(), marked.len(), rest.len()),
            (1, 1, 1),
            "one row dragged, one bar, one plain row: {result}"
        );
        assert_eq!(
            rects(&result, "[data-queue-entry] > [data-queue-drop]").len(),
            1,
            "only the drop place has a bar: {result}"
        );
        assert!(
            dragged[0]["opacity"]
                .as_str()
                .unwrap()
                .parse::<f64>()
                .unwrap()
                < 1.0,
            "the dragged row is faded: {result}"
        );
        assert_eq!(
            (
                dragged[0]["outline-style"].as_str().unwrap(),
                dragged[0]["outline-color"].as_str().unwrap()
            ),
            ("dashed", accent.as_str()),
            "the dragged row has a dashed accent outline: {result}"
        );
        assert_eq!(
            marked[0]["background-color"].as_str().unwrap(),
            accent,
            "the drop place is an accent bar: {result}"
        );
        assert_eq!(
            (
                rest[0]["opacity"].as_str().unwrap(),
                rest[0]["outline-style"].as_str().unwrap(),
                rest[0]["box-shadow"].as_str().unwrap()
            ),
            ("1", "none", "none"),
            "the other row is plain: {result}"
        );
        let (row, line, column) = (
            rects(&result, target)[0],
            rects(&result, bar)[0],
            rects(
                &result,
                "[data-queue-entry].drop-target > .queue-entry-text",
            )[0],
        );
        assert!(
            line.left == column.left && line.right <= row.right && line.bottom - line.top <= 4,
            "a thin bar {line:?} across the text column {column:?}"
        );
        if side == "after" {
            assert!(
                line.top >= row.bottom,
                "dragged down, the bar {line:?} is under the row {row:?}"
            );
        } else {
            assert!(
                line.bottom <= row.top,
                "dragged up, the bar {line:?} is above the row {row:?}"
            );
        }
    }
}
