//! The dashboard tells of serve's pending restart: how many runs it waits for and since when, from
//! the `server` notice of the projects listing.

use crate::web_deps;

use serde_json::{json, Value};

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";

fn dashboard(server: Value, selectors: Value) -> Value {
    let dir = env!("CARGO_MANIFEST_DIR");
    let project = json!({"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 2, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24});
    let scenario = json!({"url": "/dashboard", "responses": [{"status": 200, "json": {"projects": [project], "server": server}}], "steps": [{"submit": TOKEN}], "selectors": selectors});
    let output =
        crate::web_deps::react_harness(format!("{dir}/web/app.react.js"), scenario.to_string())
            .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let out: Value = serde_json::from_slice(&output.stdout).unwrap();
    out["frames"][1]["settled"].clone()
}

#[test]
fn the_dashboard_shows_a_pending_restart_with_the_runs_it_waits_for_and_since_when() {
    if !web_deps::ready() {
        return;
    }
    let since = "2026-12-17T10:15:00Z";
    let settled = dashboard(
        json!({"pending_restart": {"since": since, "runs": ["run-a", "run-b"], "releases": 0}}),
        json!(["[data-restart-pending]", "[data-restart-pending] time"]),
    );
    assert_eq!(settled["matches"]["[data-restart-pending]"], 1, "{settled}");
    assert_eq!(
        settled["matches"]["[data-restart-pending] time"], 1,
        "{settled}"
    );
    let time = settled["times"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["datetime"] == since)
        .unwrap_or_else(|| panic!("no time for {since}: {settled}"));
    let label = time["label"].as_str().unwrap();
    assert!(
        label.starts_with("Restart pending, waiting for 2 runs (since"),
        "{label}"
    );
    let shown = time["text"].as_str().unwrap();
    assert!(
        shown.len() == 5 && shown.as_bytes()[2] == b':',
        "since is shown as HH:MM: {shown:?}"
    );
}

#[test]
fn the_dashboard_warns_of_an_installed_orq_that_does_not_answer_its_version() {
    if !web_deps::ready() {
        return;
    }
    let warning = "/usr/local/bin/orq is ignored: the installed orq does not answer --version";
    let settled = dashboard(
        json!({"installed_warning": warning}),
        json!(["[data-installed-warning]", "[data-restart-pending]"]),
    );
    assert_eq!(
        settled["matches"]["[data-installed-warning]"], 1,
        "{settled}"
    );
    assert_eq!(settled["matches"]["[data-restart-pending]"], 0, "{settled}");
    let texts: Vec<&str> = settled["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .collect();
    assert!(texts.contains(&warning), "{texts:?}");
}
