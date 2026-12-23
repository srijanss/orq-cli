//! The app shell: sidebar entries, place in the address, and a phone layout without a sidebar.

use crate::web_deps::{self, run_shell as run};

use serde_json::{json, Value};

fn names(frame: &Value) -> Vec<String> {
    frame["links"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["text"].as_str().unwrap().to_string())
        .collect()
}

fn current(frame: &Value) -> Vec<String> {
    frame["links"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["current"] == "page")
        .map(|l| l["text"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn without_a_project_the_sidebar_offers_every_section_with_all_project_addresses() {
    let Some(out) = run(json!({"path": "/dashboard"})) else {
        return;
    };
    assert_eq!(
        names(&out["frames"][0]),
        [
            "Dashboard",
            "Todos",
            "Features",
            "Orchestrations",
            "Queue",
            "Reviews",
            "Settings"
        ],
        "{out}"
    );
}

#[test]
fn a_chosen_project_adds_its_features_orchestrations_and_reviews() {
    let Some(out) = run(json!({"projectId": "my app", "path": "/projects/my%20app/reviews"}))
    else {
        return;
    };
    let frame = &out["frames"][0];
    assert_eq!(
        names(frame),
        [
            "Dashboard",
            "Todos",
            "Features",
            "Orchestrations",
            "Queue",
            "Reviews",
            "Settings"
        ],
        "{out}"
    );
    let hrefs: Vec<&str> = frame["links"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["href"].as_str().unwrap())
        .collect();
    assert_eq!(
        hrefs,
        [
            "/dashboard",
            "/todos",
            "/projects/my%20app/features",
            "/projects/my%20app/orchestrations",
            "/projects/my%20app/queue",
            "/projects/my%20app/reviews",
            "/settings"
        ]
    );
    assert_eq!(
        current(frame),
        ["Reviews"],
        "the place comes from the address: {out}"
    );
}

#[test]
fn a_change_of_address_moves_the_highlight() {
    let Some(out) = run(json!({"path": "/dashboard", "steps": [{"go": "/settings"}]})) else {
        return;
    };
    let frame = &out["frames"][1];
    assert_eq!(frame["path"], "/settings");
    assert_eq!(current(frame), ["Settings"], "{out}");
}

#[test]
fn the_desktop_rail_collapses_and_expands() {
    let Some(out) = run(
        json!({"path": "/dashboard", "steps": [{"click": "[data-rail-button]"}, {"click": "[data-rail-button]"}]}),
    ) else {
        return;
    };
    assert_eq!(out["frames"][0]["railCollapsed"], false);
    assert_eq!(out["frames"][1]["railCollapsed"], true, "{out}");
    assert_eq!(out["frames"][2]["railCollapsed"], false, "{out}");
}

#[test]
fn the_served_page_is_framed_by_the_shell_only_after_signing_in() {
    let scenario = json!({"responses": [{"status": 200, "json": {"reviews": []}}], "steps": [{"submit": "token"}]});
    let Some(out) = web_deps::run(scenario) else {
        return;
    };
    assert_eq!(
        out["frames"][0]["settled"]["shell"], false,
        "no navigation before signing in: {out}"
    );
    assert_eq!(
        out["frames"][1]["settled"]["shell"], true,
        "the signed-in page sits inside the shell: {out}"
    );
}

#[test]
fn destinations_without_a_page_say_so_instead_of_showing_the_inbox() {
    for (hash, says) in [
        ("/nowhere", "Page not found"),
        ("/projects/app/timeline", "Page not found"),
    ] {
        let scenario = json!({"responses": [{"status": 200, "json": {"reviews": []}}], "steps": [{"submit": "token"}, {"go": hash}]});
        let Some(out) = web_deps::run(scenario) else {
            return;
        };
        let shown = web_deps::joined_texts(&out["frames"][2]);
        assert!(shown.contains(says), "{hash}: {shown}");
        assert!(
            !shown.to_lowercase().contains("no reviews"),
            "{hash}: the inbox must not show under another destination: {shown}"
        );
    }
}
