//! One pager for every paged list: the page it is on, then Previous and Next side by side with their chevrons.
//! A log shows it only when the log has more than one page; its line count and Download stay either way.
//! Every button is drawn in the page's own font, not the browser's default.

use crate::web_deps::{self, count, last, ledger_feature, projects, quiet_stream, texts, TOKEN};

use serde_json::{json, Value};

const RUN: &str = "/projects/alpha/orchestrations/run-1";
const SELECTORS: [&str; 7] = [
    "nav.pager .pager-buttons button[data-page-prev] svg",
    "nav.pager .pager-buttons button[data-page-next] svg",
    "nav.pager .pager-buttons button[data-log-prev] svg",
    "nav.pager .pager-buttons button[data-more=lines] svg",
    "[data-log-prev]",
    "[data-more=lines]",
    "[data-log-download]",
];

fn run(url: &str, responses: Value, steps: Value) -> Option<Value> {
    web_deps::run(
        json!({"url": url, "responses": responses, "steps": steps, "selectors": SELECTORS}),
    )
}

fn timeline() -> Value {
    let header = json!({"run_id": "run-1", "feature": "login", "target_branch": "main", "state": "failed", "stage": null, "started_at": null, "updated_at": null});
    json!({"status": 200, "json": {"run": header, "events": [], "next_cursor": null}})
}

fn logs(next: Value) -> Vec<Value> {
    let files = json!({"status": 200, "json": {"files": [{"name": "implement.log", "bytes": 9}]}});
    let page = json!({"status": 200, "json": {"name": "implement.log", "lines": ["one", "two"], "next_cursor": next, "truncated": false}});
    vec![timeline(), projects(), quiet_stream(), files, page]
}

#[test]
fn a_log_of_one_page_shows_no_pager_but_keeps_its_count_and_download() {
    let Some(out) = run(
        RUN,
        json!(logs(Value::Null)),
        json!([{"submit": TOKEN}, {"click": "button[data-run-tab=logs]"}]),
    ) else {
        return;
    };
    let shown = last(&out);
    assert_eq!(count(shown, "[data-log-prev]"), 0, "{out}");
    assert_eq!(count(shown, "[data-more=lines]"), 0, "{out}");
    assert_eq!(count(shown, "[data-log-download]"), 1, "{out}");
    assert!(texts(shown).iter().any(|t| t == "2 of 2 lines"), "{out}");
    assert!(
        !texts(shown).iter().any(|t| t.starts_with("Page ")),
        "{out}"
    );
}

#[test]
fn a_longer_log_and_a_long_feature_list_share_one_pager_with_chevrons() {
    let Some(out) = run(
        RUN,
        json!(logs(json!("2"))),
        json!([{"submit": TOKEN}, {"click": "button[data-run-tab=logs]"}]),
    ) else {
        return;
    };
    let shown = last(&out);
    assert_eq!(count(shown, SELECTORS[2]), 1, "{out}");
    assert_eq!(count(shown, SELECTORS[3]), 1, "{out}");
    assert!(texts(shown).iter().any(|t| t == "Previous"), "{out}");

    let feature = |n: u32| ledger_feature(&format!("f{n:02}"), "pending");
    let many =
        json!({"status": 200, "json": {"features": (1..=12).map(feature).collect::<Vec<_>>()}});
    let Some(out) = run(
        "/projects/alpha/features",
        json!([many, projects()]),
        json!([{"submit": TOKEN}]),
    ) else {
        return;
    };
    assert_eq!(count(last(&out), SELECTORS[0]), 1, "{out}");
    assert_eq!(count(last(&out), SELECTORS[1]), 1, "{out}");
}
