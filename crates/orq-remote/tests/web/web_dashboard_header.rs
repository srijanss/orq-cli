//! The Dashboard's first row: title and subtext on the left; the connection, the last-updated time
//! and the refresh button together on the right of the same row.

use crate::web_deps::{self, TOKEN};

use serde_json::json;

#[test]
fn title_subtext_connection_last_updated_and_refresh_share_one_header_row() {
    let project = json!({"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 2, "reviews_waiting": 3, "failed_runs": 0, "failed_window_hours": 24});
    let sel = json!([
        ".page-header > div > h1",
        ".page-header > div > .subtitle",
        ".page-header > .header-status > .connection",
        ".page-header > .header-status > .last-updated time",
        ".page-header > .header-status > [data-refresh]",
        ".connection",
        "[data-refresh]"
    ]);
    let scenario = json!({"url": "/dashboard", "responses": [{"status": 200, "json": {"projects": [project]}}], "steps": [{"submit": TOKEN}], "selectors": sel});
    let Some(out) = web_deps::run(scenario) else {
        return;
    };
    let settled = &out["frames"][1]["settled"];
    let m = &settled["matches"];
    for k in [
        ".page-header > div > h1",
        ".page-header > div > .subtitle",
        ".page-header > .header-status > .connection",
        ".page-header > .header-status > .last-updated time",
        ".page-header > .header-status > [data-refresh]",
        ".connection",
        "[data-refresh]",
    ] {
        assert_eq!(m[k], 1, "{k}: {out}");
    }
    let texts: Vec<&str> = settled["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .collect();
    assert!(texts.contains(&"Connected"), "{texts:?}");
    assert!(
        texts.iter().any(|t| t.starts_with("Last updated:")),
        "{texts:?}"
    );
}
