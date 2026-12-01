//! The archive has its own page: "Archived (N)" under the Features list opens `/projects/<id>/archived`, which
//! lists the archived features ten to a page with the shared pager and a search, each row opening the
//! archived feature's read-only page. Measured in Chromium, the bar clears the list's pager and the archive
//! page's search, rows and pager do not touch.

use crate::web_chromium;
use crate::web_deps;

use serde_json::{json, Value};
use std::process::Command;

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";
const SELECTORS: [&str; 10] = [
    "[data-archived-toggle]",
    "[data-archived-page]",
    "[data-archived-row]",
    "[data-archived-search]",
    "nav.pager",
    "[data-promote]",
    "[data-start]",
    "[data-archive-completed]",
    "[data-archived-feature]",
    "[data-feature-row]",
];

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

fn projects() -> Value {
    json!({"status": 200, "json": {"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 2, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]}})
}

fn features(count: usize) -> Value {
    let features: Vec<Value> = (0..count).map(|i| json!({"name": format!("live-{i:02}"), "description": null, "status": "pending", "depends_on": [], "recorded_at": null})).collect();
    json!({"features": features, "remote_actions": true})
}

fn ledger(count: usize) -> Value {
    json!({"status": 200, "json": features(count)})
}

fn runs() -> Value {
    json!({"status": 200, "json": {"runs": [], "next_cursor": null, "total": 0, "running": 0}})
}

/// `count` archived entries, old-00 up; the last of more than one is described apart from the others.
fn archive(count: usize) -> Value {
    let entries: Vec<Value> = (0..count)
        .map(|i| {
            let description = if count > 1 && i == count - 1 { "a different one" } else { "an old one" };
            json!({"name": format!("old-{i:02}"), "description": description, "status": "completed", "depends_on": [], "recorded_at": null, "archived_at": "2026-11-20T10:15:00Z"})
        })
        .collect();
    json!({"archived": entries})
}

fn archived(count: usize) -> Value {
    json!({"status": 200, "json": archive(count)})
}

fn page(
    url: &str,
    responses: Vec<Value>,
    archived: Vec<Value>,
    steps: Vec<Value>,
) -> Option<Value> {
    let mut all = vec![json!({"submit": TOKEN})];
    all.extend(steps);
    run(
        json!({"url": url, "responses": responses, "archived": archived, "steps": all, "selectors": SELECTORS}),
    )
}

fn count(frame: &Value, selector: &str) -> u64 {
    frame["settled"]["matches"][selector].as_u64().unwrap()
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

fn frames(out: &Value) -> &Vec<Value> {
    out["frames"].as_array().unwrap()
}

fn last(out: &Value) -> &Value {
    frames(out).last().unwrap()
}

fn shows(frame: &Value, text: &str) -> bool {
    texts(frame).iter().any(|t| t == text)
}

#[test]
fn archived_button_opens_its_own_page_not_an_inline_list() {
    let Some(out) = page(
        "/projects/alpha/features",
        vec![ledger(2), projects()],
        vec![archived(3), archived(3)],
        vec![json!({"click": "[data-archived-toggle]"})],
    ) else {
        return;
    };
    let features = &frames(&out)[1];
    assert!(shows(features, "Archived (3)"), "{out}");
    assert_eq!(
        count(features, "[data-archived-row]"),
        0,
        "the Features page lists no archived rows: {out}"
    );
    let end = last(&out);
    assert_eq!(count(end, "[data-archived-page]"), 1, "{out}");
    assert_eq!(
        count(end, "[data-feature-row]"),
        0,
        "the archive is a page of its own: {out}"
    );
    assert_eq!(count(end, "[data-archived-row]"), 3, "{out}");
}

#[test]
fn archive_page_shows_ten_rows_then_pages() {
    let Some(out) = page(
        "/projects/alpha/archived",
        vec![projects()],
        vec![archived(12)],
        vec![json!({"click": "[data-page-next]"})],
    ) else {
        return;
    };
    let first = &frames(&out)[1];
    assert_eq!(count(first, "[data-archived-row]"), 10, "{out}");
    assert!(shows(first, "Page 1 of 2"), "{out}");
    let second = last(&out);
    assert_eq!(count(second, "[data-archived-row]"), 2, "{out}");
    assert!(shows(second, "Page 2 of 2"), "{out}");
}

#[test]
fn archive_page_has_no_pager_for_ten_or_fewer() {
    for entries in [3, 10] {
        let Some(out) = page(
            "/projects/alpha/archived",
            vec![projects()],
            vec![archived(entries)],
            vec![],
        ) else {
            return;
        };
        let end = last(&out);
        assert_eq!(count(end, "[data-archived-row]"), entries as u64, "{out}");
        assert_eq!(
            count(end, "nav.pager"),
            0,
            "{entries} entries fit one page: {out}"
        );
    }
}

#[test]
fn archive_search_returns_to_page_one() {
    // All but the last entry say "an old one": eleven match, so the matches still take two pages.
    let steps = vec![
        json!({"click": "[data-page-next]"}),
        json!({"set": "[data-archived-search]", "value": "old one"}),
    ];
    let Some(out) = page(
        "/projects/alpha/archived",
        vec![projects()],
        vec![archived(12)],
        steps,
    ) else {
        return;
    };
    assert!(shows(&frames(&out)[2], "Page 2 of 2"), "{out}");
    let end = last(&out);
    assert!(shows(end, "Page 1 of 2"), "{out}");
    assert_eq!(count(end, "[data-archived-row]"), 10, "{out}");

    // A name matches too, and a search with no matches says so.
    let steps = vec![json!({"set": "[data-archived-search]", "value": "OLD-11"})];
    let Some(out) = page(
        "/projects/alpha/archived",
        vec![projects()],
        vec![archived(12)],
        steps,
    ) else {
        return;
    };
    assert_eq!(count(last(&out), "[data-archived-row]"), 1, "{out}");
    assert_eq!(count(last(&out), "nav.pager"), 0, "{out}");
    let steps = vec![json!({"set": "[data-archived-search]", "value": "nothing like it"})];
    let Some(out) = page(
        "/projects/alpha/archived",
        vec![projects()],
        vec![archived(12)],
        steps,
    ) else {
        return;
    };
    assert_eq!(count(last(&out), "[data-archived-row]"), 0, "{out}");
    assert!(shows(last(&out), "No archived features match."), "{out}");
}

#[test]
fn archive_page_is_read_only_and_rows_open_the_archived_feature() {
    let steps = vec![json!({"nav": "[data-archived-row] a.feature-link"})];
    let Some(out) = page(
        "/projects/alpha/archived",
        vec![projects(), ledger(2), runs()],
        vec![archived(3), archived(3)],
        steps,
    ) else {
        return;
    };
    let list = &frames(&out)[1];
    assert!(
        texts(list).iter().any(|t| t == "Archived"),
        "the page is titled Archived: {out}"
    );
    for action in ["[data-promote]", "[data-start]", "[data-archive-completed]"] {
        assert_eq!(count(list, action), 0, "{action}: {out}");
    }
    let end = last(&out);
    assert_eq!(count(end, "[data-archived-feature]"), 1, "{out}");
    assert!(texts(end).iter().any(|t| t == "old-00"), "{out}");
}

#[test]
fn a_failed_archive_read_on_the_archive_page_shows_an_error() {
    let Some(out) = page(
        "/projects/alpha/archived",
        vec![projects()],
        vec![json!({"status": 500, "json": {"error": "boom"}})],
        vec![],
    ) else {
        return;
    };
    assert!(
        texts(last(&out))
            .iter()
            .any(|t| t.contains("could not be read")),
        "{out}"
    );
}

fn side(result: &Value, selector: &str, index: usize, edge: &str) -> i64 {
    result["boxes"][selector][index][edge]
        .as_i64()
        .unwrap_or_else(|| panic!("no {edge} for {selector}[{index}]: {result}"))
}

#[test]
fn archive_bar_has_space_above_the_pager() {
    let Some(chromium) = web_chromium::binary() else {
        return;
    };
    let replies = [
        web_chromium::get("/api/projects", projects()["json"].clone()),
        web_chromium::get("/api/projects/alpha/features", features(12)),
        web_chromium::get("/api/projects/alpha/features/archived", archive(3)),
    ];
    let steps = json!([{"wait": "[data-archived-toggle]"}, {"boxes": "nav.pager"}, {"boxes": ".archived-features"}]);
    let out = web_chromium::measure(&chromium, 1280, "/projects/alpha/features", &replies, steps);
    let result = &out.result;
    assert!(
        result.get("error").is_none(),
        "{result}\nunanswered: {:?}",
        out.unanswered
    );
    assert!(
        side(result, ".archived-features", 0, "top") - side(result, "nav.pager", 0, "bottom") >= 12,
        "{result}"
    );
}

#[test]
fn archive_page_blocks_are_spaced() {
    let Some(chromium) = web_chromium::binary() else {
        return;
    };
    const SEARCH: &str = "[data-archived-page] .search-box";
    const ROW: &str = "[data-archived-row]";
    const LINK: &str = "[data-archived-row] .feature-link";
    const PILL: &str = "[data-archived-row] .status-pill";
    const PAGER: &str = "[data-archived-page] nav.pager";
    let replies = [
        web_chromium::get("/api/projects", projects()["json"].clone()),
        web_chromium::get("/api/projects/alpha/features/archived", archive(12)),
    ];
    for width in [390, 1280] {
        let steps = json!([{"wait": ROW}, {"boxes": SEARCH}, {"boxes": ROW}, {"boxes": LINK}, {"boxes": PILL}, {"boxes": PAGER}]);
        let out = web_chromium::measure(
            &chromium,
            width,
            "/projects/alpha/archived",
            &replies,
            steps,
        );
        let result = &out.result;
        assert!(
            result.get("error").is_none(),
            "{width}: {result}\nunanswered: {:?}",
            out.unanswered
        );
        assert!(
            side(result, ROW, 0, "top") - side(result, SEARCH, 0, "bottom") >= 12,
            "{width}: search over the list: {result}"
        );
        let rows = result["boxes"][ROW].as_array().unwrap().len();
        assert_eq!(rows, 10, "{width}: {result}");
        for i in 0..rows {
            let apart = (side(result, PILL, i, "left") - side(result, LINK, i, "right"))
                .max(side(result, PILL, i, "top") - side(result, LINK, i, "bottom"));
            assert!(
                apart >= 6,
                "{width}: row {i}'s link and pill touch: {result}"
            );
            if i > 0 {
                assert!(
                    side(result, ROW, i, "top") >= side(result, ROW, i - 1, "bottom"),
                    "{width}: rows {i} overlap: {result}"
                );
            }
        }
        assert!(
            side(result, PAGER, 0, "top") - side(result, ROW, rows - 1, "bottom") >= 12,
            "{width}: pager under the list: {result}"
        );
        assert!(
            result["scrollWidth"].as_u64() <= result["clientWidth"].as_u64(),
            "{width}: sideways scroll: {result}"
        );
    }
}
