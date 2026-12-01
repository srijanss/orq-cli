//! The run's Logs tab matches the reference: one filter bar above the lines holds the search, the
//! "Level: All" select, the pager, Follow live and Download; each line shows its number, its level as a
//! short word in its own column, its time and its text; and the failure line an address marks stays
//! readable on the always-dark log background in both themes. Rendered in jsdom for the markup and
//! measured in a real headless Chromium for the contrast.

use crate::web_chromium;
use crate::web_deps;

use serde_json::{json, Value};
use std::process::Command;

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";
const FILE: &str = "/projects/alpha/orchestrations/run-1/logs/implement.log";

fn jsdom(url: &str, responses: Value, selectors: &[&str]) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let dir = env!("CARGO_MANIFEST_DIR");
    let scenario = json!({"url": url, "responses": responses, "steps": [{"submit": TOKEN}], "selectors": selectors});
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
        .map(|t| t.trim().to_string())
        .collect()
}

fn projects() -> Value {
    json!({"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]})
}

fn run_page() -> Value {
    let header = json!({"run_id": "run-1", "feature": "login", "target_branch": "main", "state": "failed", "stage": null, "started_at": null, "updated_at": null});
    json!({"run": header, "events": [], "next_cursor": null})
}

fn files() -> Value {
    json!({"files": [{"name": "implement.log", "bytes": 9}]})
}

fn page(lines: Value, next: Value) -> Value {
    json!({"name": "implement.log", "lines": lines, "next_cursor": next, "truncated": false})
}

fn ok(body: Value) -> Value {
    json!({"status": 200, "json": body})
}

// A log address opens the run's page on its Logs tab: the run, the projects, its event stream and its
// file list come first, then the page.
fn opened(lines: Value, next: Value) -> Value {
    json!([ok(run_page()), ok(projects()), {"status": 200, "stream": [], "end": "hold"}, ok(files()), ok(page(lines, next))])
}

const BAR: &str = ".log-filters > .search-box:first-child + select[data-log-level] + .pager + .log-filters-end > [data-log-follow] + button.secondary-button[data-log-download]";
const ABOVE: &str = ".log-filters ~ .log-lines";
const SEARCH_ICON: &str = ".log-filters .search-box > svg[width=\"18\"]";
const FIRST_OPTION: &str = "select[data-log-level] > option:first-child[value=all]";
const DOWNLOAD_ICON: &str = "[data-log-download] > svg";

#[test]
fn search_level_pager_follow_live_and_download_share_one_filter_bar_above_the_lines() {
    let Some(out) = jsdom(
        FILE,
        opened(json!(["INFO start", "ERROR boom"]), json!("2")),
        &[
            BAR,
            ABOVE,
            SEARCH_ICON,
            FIRST_OPTION,
            DOWNLOAD_ICON,
            ".log-filters",
            ".log-pager",
            ".run-logs-head [data-log-follow]",
        ],
    ) else {
        return;
    };
    assert_eq!(count(&out, ".log-filters"), 1, "{out}");
    assert_eq!(
        count(&out, BAR),
        1,
        "search, level, pager, then Follow live and Download in one bar: {out}"
    );
    assert_eq!(count(&out, ABOVE), 1, "the bar sits above the lines: {out}");
    assert_eq!(count(&out, SEARCH_ICON), 1, "an 18px search icon: {out}");
    assert_eq!(count(&out, DOWNLOAD_ICON), 1, "{out}");
    assert_eq!(
        count(&out, ".log-pager"),
        0,
        "no download bar under the lines: {out}"
    );
    assert_eq!(
        count(&out, ".run-logs-head [data-log-follow]"),
        0,
        "no Follow in a heading row: {out}"
    );
    assert_eq!(count(&out, FIRST_OPTION), 1, "{out}");
    let t = texts(&out);
    let at = |needle: &str| {
        t.iter()
            .position(|x| x == needle)
            .unwrap_or_else(|| panic!("{needle} missing: {t:?}"))
    };
    assert!(
        at("Level: All") < at("Error")
            && at("Error") < at("Warn")
            && at("Warn") < at("Info")
            && at("Info") < at("Debug"),
        "{t:?}"
    );
    assert!(!t.iter().any(|x| x == "All levels"), "{t:?}");
    assert!(t.iter().any(|x| x == "Follow live"), "{t:?}");
}

#[test]
fn each_line_shows_its_number_its_level_word_its_time_and_its_text() {
    let lines = json!([
        "10:00:01 ERROR boom",
        "10:00:02 warning: slow",
        "plain text"
    ]);
    let error = ".log-line[data-level=error] > .log-num + .log-level + .log-time + .log-text";
    let Some(out) = jsdom(
        &format!("{FILE}/after/40"),
        opened(lines, Value::Null),
        &[
            error,
            ".log-line > .log-level",
            ".log-line[data-level=other] > .log-level:empty",
        ],
    ) else {
        return;
    };
    assert_eq!(
        count(&out, error),
        1,
        "number, level, time, then text: {out}"
    );
    assert_eq!(
        count(&out, ".log-line > .log-level"),
        3,
        "every line has a level cell, so the columns line up: {out}"
    );
    assert_eq!(
        count(&out, ".log-line[data-level=other] > .log-level:empty"),
        1,
        "a line without a level leaves its cell blank: {out}"
    );
    let t = texts(&out);
    for want in [
        "ERROR",
        "WARN",
        "41",
        "42",
        "43",
        "10:00:01",
        "ERROR boom",
        "warning: slow",
        "plain text",
    ] {
        assert!(t.iter().any(|x| x == want), "{want} missing: {t:?}");
    }
}

#[test]
fn a_timestamped_lines_own_indentation_stays_after_its_time() {
    let lines = json!([
        "10:00:01 ERROR panicked",
        "10:00:01     at main.rs:4",
        "10:00:01 \tnested: deep"
    ]);
    let Some(out) = jsdom(FILE, opened(lines, Value::Null), &[]) else {
        return;
    };
    let raw: Vec<&str> = settled(&out)["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .collect();
    for want in ["ERROR panicked", "    at main.rs:4", "\tnested: deep"] {
        assert!(
            raw.contains(&want),
            "only the separator after the time goes, so {want:?} keeps its indentation: {raw:?}"
        );
    }
}

fn rgb(value: &Value) -> [f64; 3] {
    let parts = value
        .as_array()
        .unwrap_or_else(|| panic!("not a colour: {value}"));
    [
        parts[0].as_f64().unwrap(),
        parts[1].as_f64().unwrap(),
        parts[2].as_f64().unwrap(),
    ]
}

fn luminance(colour: [f64; 3]) -> f64 {
    let channel = |v: f64| {
        let v = v / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(colour[0]) + 0.7152 * channel(colour[1]) + 0.0722 * channel(colour[2])
}

fn contrast(a: [f64; 3], b: [f64; 3]) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

// Paints the log box's background, then the marked line's over it, and the line's text colour, on a
// canvas, so whatever form the browser computes them in (rgb, color-mix, color()) is read as pixels.
const PAINTED: &str = r#"
var line = document.querySelector(".log-line[data-log-mark]");
var box = document.querySelector(".log-lines");
if (line === null || box === null) return {missing: true};
var canvas = document.createElement("canvas");
canvas.width = 2; canvas.height = 1;
var c = canvas.getContext("2d");
c.fillStyle = getComputedStyle(box).backgroundColor; c.fillRect(0, 0, 1, 1);
c.fillStyle = getComputedStyle(line).backgroundColor; c.fillRect(0, 0, 1, 1);
var text = line.querySelector(".log-text") || line;
c.fillStyle = getComputedStyle(text).color; c.fillRect(1, 0, 1, 1);
var px = c.getImageData(0, 0, 2, 1).data;
return {background: [px[0], px[1], px[2]], text: [px[4], px[5], px[6]], shadow: getComputedStyle(line).boxShadow};
"#;

#[test]
fn the_marked_failure_line_is_readable_on_the_log_background_in_both_themes() {
    let Some(chromium) = web_chromium::binary() else {
        return;
    };
    let replies = vec![
        web_chromium::get("/api/projects", projects()),
        web_chromium::get("/api/projects/alpha/runs/run-1", run_page()),
        web_chromium::get("/api/projects/alpha/runs/run-1/logs", files()),
        web_chromium::get(
            "/api/projects/alpha/runs/run-1/logs/implement.log/after/0",
            page(json!(["one", "could not compile", "three"]), Value::Null),
        ),
    ];
    for theme in ["light", "dark"] {
        let init =
            format!("try {{ localStorage.setItem(\"orq.theme\", \"{theme}\"); }} catch (e) {{}}");
        let steps = json!([{"wait": ".log-line[data-log-mark]"}, {"eval": "painted", "js": PAINTED}, {"tokens": ["--log-error"]}]);
        let measured = web_chromium::measure_with(
            &chromium,
            1280,
            &format!("{FILE}/after/0/line/2"),
            &replies,
            steps,
            &init,
        );
        let result = measured.result;
        assert!(
            result.get("error").is_none(),
            "{theme}: {result} (unanswered {:?})",
            measured.unanswered
        );
        let painted = &result["evals"]["painted"];
        let (text, background) = (rgb(&painted["text"]), rgb(&painted["background"]));
        let error = result["tokens"]["--log-error"]
            .as_str()
            .unwrap_or_else(|| panic!("{theme}: no --log-error: {result}"));
        let [r, g, b] = text;
        assert_eq!(
            format!("rgb({r}, {g}, {b})"),
            error,
            "{theme}: the marked line's text is --log-error, whatever its level: {result}"
        );
        assert!(
            painted["shadow"].as_str().unwrap_or("").starts_with(error),
            "{theme}: its edge is --log-error: {result}"
        );
        let ratio = contrast(text, background);
        assert!(
            ratio >= 4.5,
            "{theme}: the marked line's text {text:?} on {background:?} is {ratio:.2}:1"
        );
    }
}

// The widths of the log box and of each line's text cell, and how far the box scrolls sideways.
const WIDTHS: &str = r#"
var box = document.querySelector(".log-lines");
if (box === null) return {missing: true};
return {box: box.clientWidth, scroll: box.scrollWidth, texts: Array.prototype.map.call(box.querySelectorAll(".log-text"), function (cell) { return cell.getBoundingClientRect().width; })};
"#;

#[test]
fn on_a_small_phone_a_full_iso_time_leaves_the_text_room_without_scrolling_sideways() {
    let Some(chromium) = web_chromium::binary() else {
        return;
    };
    let lines = json!([
        "2026-11-02T10:00:01.123456+05:30 ERROR could not compile the crate",
        "[2026-11-02 10:00:02,5Z] warning: slow"
    ]);
    let replies = vec![
        web_chromium::get("/api/projects", projects()),
        web_chromium::get("/api/projects/alpha/runs/run-1", run_page()),
        web_chromium::get("/api/projects/alpha/runs/run-1/logs", files()),
        web_chromium::get(
            "/api/projects/alpha/runs/run-1/logs/implement.log",
            page(lines, Value::Null),
        ),
    ];
    let steps = json!([{"wait": ".log-line .log-text"}, {"eval": "widths", "js": WIDTHS}]);
    let measured = web_chromium::measure(&chromium, 360, FILE, &replies, steps);
    let result = measured.result;
    assert!(
        result.get("error").is_none(),
        "{result} (unanswered {:?})",
        measured.unanswered
    );
    let widths = &result["evals"]["widths"];
    let boxed = widths["box"]
        .as_f64()
        .unwrap_or_else(|| panic!("no log box: {result}"));
    assert!(
        widths["scroll"].as_f64().unwrap() <= boxed,
        "the lines do not scroll sideways: {widths}"
    );
    let texts = widths["texts"].as_array().unwrap();
    assert_eq!(texts.len(), 2, "{widths}");
    for text in texts {
        assert!(
            text.as_f64().unwrap() >= boxed * 0.6,
            "each line's text keeps most of the width: {widths}"
        );
    }
    assert!(
        result["scrollWidth"].as_f64().unwrap() <= 360.0,
        "the page does not scroll sideways: {result}"
    );
}
