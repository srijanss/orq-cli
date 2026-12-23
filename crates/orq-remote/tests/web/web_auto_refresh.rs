//! The open list or report re-reads about every 30 seconds, only while the tab is visible, never
//! overlapping itself, and says when it last checked.

use crate::web_deps::{self, joined_texts as texts, TOKEN};

use serde_json::{json, Value};

const EVERY: u64 = 30_000;

fn run(url: &str, responses: Value, steps: Value) -> Option<Value> {
    web_deps::run(json!({"url": url, "responses": responses, "steps": steps}))
}

fn list(names: &[&str]) -> Value {
    let rows: Vec<Value> = names.iter().map(|n| json!({"run_id": format!("run-{n}"), "feature": n, "project": "p", "current": true, "status": "approved", "risk": "low", "stale": false, "link": null, "generated_at": null})).collect();
    json!({"status": 200, "json": {"reviews": rows}})
}

#[test]
fn a_loaded_list_asks_again_every_thirty_seconds_with_the_same_token_and_shows_the_new_rows() {
    let Some(out) = run(
        "/reviews",
        json!([list(&["first"]), list(&["second"])]),
        json!([{"submit": TOKEN}, {"tick": EVERY}]),
    ) else {
        return;
    };
    assert_eq!(
        out["frames"][1]["settled"]["activeIntervals"],
        json!([EVERY]),
        "{out}"
    );
    let requests = out["requests"].as_array().unwrap();
    assert_eq!(requests.len(), 2, "{out}");
    assert_eq!(requests[1]["url"], requests[0]["url"]);
    assert_eq!(requests[1]["headers"], requests[0]["headers"]);
    let frame = &out["frames"][2];
    assert!(
        texts(frame).contains("second") && !texts(frame).contains("first"),
        "{out}"
    );
    assert_eq!(
        frame["settled"]["inputs"].as_array().unwrap().len(),
        0,
        "still signed in: {out}"
    );
}

#[test]
fn an_all_projects_page_re_reads_every_projects_rows_and_keeps_them_while_it_waits() {
    let queue = |held: Value| json!({"status": 200, "json": {"queue": {"entries": [{"feature": "COM-01", "state": "next", "run": null, "reason": null}], "count": 1, "paused": null, "held": held}, "remote_actions": true}});
    let projects = web_deps::projects();
    let mut slow = queue(Value::Null);
    slow["hold"] = json!("fetch");
    let Some(out) = web_deps::run(json!({
        "url": "/queue",
        "responses": [projects, queue(json!("Held: for now.")), slow, projects, projects],
        "steps": web_deps::with_token(json!([{"tick": EVERY}, {"tick": EVERY}, {"release": 2}])),
        "selectors": ["[data-queue-held]"],
    })) else {
        return;
    };
    let waiting = &out["frames"][3]["settled"];
    assert_eq!(waiting["matches"]["[data-queue-held]"], 1, "{out}");
    assert_eq!(waiting["skeletons"], 0, "{out}");
    let urls = web_deps::urls(&out);
    let reads = urls.iter().filter(|url| url.ends_with("/queue")).count();
    assert_eq!(reads, 2, "a read under way is not doubled: {out}");
    assert_eq!(
        web_deps::settled(&out)["matches"]["[data-queue-held]"],
        0,
        "{out}"
    );
}

#[test]
fn an_open_report_is_re_read_too() {
    let detail = json!({"status": 200, "json": {"run_id": "run-1", "reported_head_sha": "abc1234", "observed_head_sha": "abc1234", "stale": false, "link": null, "summary": ["one"], "risks": [], "files": [], "tests": [], "rounds": [], "generated_at": null}});
    let Some(out) = run(
        "/reviews",
        json!([list(&["first"]), detail.clone(), list(&["first"]), detail]),
        json!([{"submit": TOKEN}, {"click": "button[data-open-run]", "index": 0}, {"tick": EVERY}]),
    ) else {
        return;
    };
    let urls: Vec<&str> = out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["url"].as_str())
        .collect();
    assert_eq!(
        urls.len(),
        4,
        "the list beside it and the report are both read again: {out}"
    );
    assert!(urls[2..].contains(&urls[1]), "{out}");
}

#[test]
fn a_hidden_tab_does_not_ask_and_coming_back_asks_at_once() {
    let Some(out) = run(
        "/reviews",
        json!([list(&["first"]), list(&["second"])]),
        json!([{"submit": TOKEN}, {"visibility": "hidden"}, {"tick": EVERY}, {"visibility": "visible"}]),
    ) else {
        return;
    };
    assert_eq!(
        out["frames"][3]["settled"]["activeIntervals"],
        json!([EVERY]),
        "{out}"
    );
    assert_eq!(
        out["requests"].as_array().unwrap().len(),
        2,
        "hidden tick must not ask, return must: {out}"
    );
    assert!(texts(&out["frames"][4]).contains("second"), "{out}");
    let hidden_only = run(
        "/reviews",
        json!([list(&["first"]), list(&["second"])]),
        json!([{"submit": TOKEN}, {"visibility": "hidden"}, {"tick": EVERY}]),
    )
    .unwrap();
    assert_eq!(
        hidden_only["requests"].as_array().unwrap().len(),
        1,
        "{hidden_only}"
    );
}

#[test]
fn a_refresh_never_starts_while_the_last_one_is_still_waiting() {
    let held = json!({"hold": "fetch", "status": 200, "json": {"reviews": []}});
    let Some(out) = run(
        "/reviews",
        json!([list(&["first"]), held, list(&["third"])]),
        json!([{"submit": TOKEN}, {"tick": EVERY}, {"tick": EVERY}, {"release": 1}, {"tick": EVERY}]),
    ) else {
        return;
    };
    assert_eq!(
        out["requests"].as_array().unwrap().len(),
        3,
        "the second tick while waiting must not ask, the one after the answer must: {out}"
    );
}

#[test]
fn the_page_has_no_last_checked_footer_and_stops_asking_when_left() {
    let Some(out) = run(
        "/reviews",
        json!([list(&["first"])]),
        json!([{"submit": TOKEN}, {"go": "/nowhere"}]),
    ) else {
        return;
    };
    assert_eq!(out["frames"][1]["settled"]["checked"], json!([]), "{out}");
    assert_eq!(
        out["frames"][2]["settled"]["activeIntervals"],
        json!([]),
        "{out}"
    );
}

#[test]
fn a_refused_token_on_a_refresh_asks_for_the_token_again_and_a_failed_one_keeps_the_rows() {
    let Some(out) = run(
        "/reviews",
        json!([list(&["first"]), {"status": 401}]),
        json!([{"submit": TOKEN}, {"tick": EVERY}]),
    ) else {
        return;
    };
    assert_eq!(
        out["frames"][2]["settled"]["inputs"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "{out}"
    );
    let Some(out) = run(
        "/reviews",
        json!([list(&["first"]), {"reject": true}]),
        json!([{"submit": TOKEN}, {"tick": EVERY}]),
    ) else {
        return;
    };
    assert!(texts(&out["frames"][2]).contains("first"), "{out}");
    assert_eq!(
        out["frames"][2]["settled"]["inputs"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "{out}"
    );
}

#[test]
fn leaving_during_a_waiting_refresh_cancels_it_and_nothing_asks_again_afterwards() {
    let held = json!({"hold": "fetch", "status": 200, "json": {"reviews": []}});
    let steps = json!([{"submit": TOKEN}, {"tick": EVERY}, {"go": "/nowhere"}, {"release": 1}, {"visibility": "hidden"}, {"visibility": "visible"}, {"tick": EVERY}]);
    let Some(out) = run(
        "/reviews",
        json!([list(&["first"]), held, list(&["late"])]),
        steps,
    ) else {
        return;
    };
    let requests = out["requests"].as_array().unwrap();
    assert_eq!(requests.len(), 2, "no request after leaving: {out}");
    assert_eq!(requests[1]["aborted"], true, "{out}");
    let last = out["frames"].as_array().unwrap().last().unwrap();
    assert_eq!(last["settled"]["path"], "/nowhere", "{out}");
    assert_eq!(last["settled"]["activeIntervals"], json!([]), "{out}");
    assert_eq!(
        out["frames"][1]["settled"]["visibilityListeners"], 1,
        "the page listens while it is open: {out}"
    );
    assert_eq!(
        last["settled"]["visibilityListeners"], 0,
        "leaving removes the listener: {out}"
    );
    assert!(
        !texts(last).contains("late") && !texts(last).contains("first"),
        "{out}"
    );
}

fn ledger(rows: &[(&str, &str)], actions: bool) -> Value {
    let rows: Vec<Value> = rows
        .iter()
        .map(|(name, status)| web_deps::ledger_feature(name, status))
        .collect();
    json!({"status": 200, "json": {"features": rows, "remote_actions": actions}})
}

#[test]
fn a_refresh_that_reads_no_project_keeps_the_all_projects_list_with_its_search_and_marks() {
    const SELECTORS: [&str; 5] = [
        "[data-feature-row=\"p1\"]",
        "[data-feature-row=\"p2\"]",
        "[data-feature-row=\"p3\"]",
        "[data-mark=\"p1\"]:checked",
        "[role=\"alert\"]",
    ];
    let projects = web_deps::two_projects();
    let beta = ledger(&[("q1", "pending")], true);
    let failed = json!({"reject": true});
    let Some(out) = web_deps::run(json!({
        "url": "/features",
        "responses": [
            projects.clone(), ledger(&[("p1", "pending"), ("p2", "pending")], true), beta.clone(),
            failed.clone(), failed, projects.clone(),
            ledger(&[("p1", "pending"), ("p3", "pending")], true), beta, projects,
        ],
        "steps": web_deps::with_token(json!([
            {"set": "[data-feature-search]", "value": "p"},
            {"click": "[data-mark=\"p1\"]"},
            {"tick": EVERY},
            {"tick": EVERY},
        ])),
        "selectors": SELECTORS,
    })) else {
        return;
    };
    let shown = |frame: usize| SELECTORS.map(|s| web_deps::count(&out["frames"][frame], s));
    assert_eq!(shown(4), [1, 1, 0, 1, 1], "during the failure: {out}");
    assert_eq!(shown(5), [1, 0, 1, 1, 0], "after the good read: {out}");
}

#[test]
fn a_refused_start_offers_no_other_action_when_a_refresh_moves_the_feature() {
    const SELECTORS: [&str; 2] = ["[data-start]", "[data-promote]"];
    let projects = web_deps::two_projects();
    let beta = ledger(&[], true);
    let Some(out) = web_deps::run(json!({
        "url": "/features",
        "responses": [
            projects.clone(), ledger(&[("p1", "pending")], true), beta.clone(),
            {"status": 409, "json": {"error": "p1 is already running"}},
            ledger(&[("p1", "in_progress")], true), beta, projects,
        ],
        "steps": web_deps::with_token(json!([
            {"swipe": "[data-feature-row=\"p1\"]", "dx": -90},
            {"click": "[data-swipe-start=\"p1\"]"},
            {"click": "[data-confirm]"},
            {"tick": EVERY},
        ])),
        "selectors": SELECTORS,
    })) else {
        return;
    };
    let after = web_deps::last(&out);
    assert_eq!(
        SELECTORS.map(|s| web_deps::count(after, s)),
        [0, 0],
        "{out}"
    );
    assert!(web_deps::shows(after, "p1 is already running"), "{out}");
}

#[test]
fn an_open_question_closes_when_a_refresh_finds_its_action_is_gone() {
    const SELECTORS: [&str; 2] = ["[data-confirm]", "[data-feature-row=\"p1\"]"];
    for (case, later) in [
        ("actions switched off", ledger(&[("p1", "pending")], false)),
        ("started elsewhere", ledger(&[("p1", "in_progress")], true)),
    ] {
        let projects = web_deps::two_projects();
        let beta = ledger(&[], true);
        let Some(out) = web_deps::run(json!({
            "url": "/features",
            "responses": [
                projects.clone(), ledger(&[("p1", "pending")], true), beta.clone(),
                later, beta, projects,
            ],
            "steps": web_deps::with_token(json!([
                {"swipe": "[data-feature-row=\"p1\"]", "dx": -90},
                {"click": "[data-swipe-start=\"p1\"]"},
                {"tick": EVERY},
            ])),
            "selectors": SELECTORS,
        })) else {
            return;
        };
        let shown = |frame: usize| SELECTORS.map(|s| web_deps::count(&out["frames"][frame], s));
        assert_eq!(shown(3), [1, 1], "{case}, asked: {out}");
        assert_eq!(shown(4), [0, 1], "{case}: {out}");
    }
}
