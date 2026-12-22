//! The sidebar always offers Features, Orchestrations, Queue and Reviews. With no project chosen each one
//! lists the items of every project, grouped under the project's name.

use crate::web_deps::{
    self, ledger_feature as feature, run_shell as shell, texts as shown, two_projects as projects,
    urls, TOKEN,
};

use serde_json::{json, Value};

fn run(url: &str, responses: Value, steps: Value) -> Option<Value> {
    web_deps::run(json!({"url": url, "responses": responses, "steps": steps}))
}

#[test]
fn without_a_project_the_sidebar_still_offers_features_orchestrations_and_reviews() {
    let Some(out) = shell(json!({"path": "/dashboard"})) else {
        return;
    };
    let links = out["frames"][0]["links"].as_array().unwrap();
    let pairs: Vec<(&str, &str)> = links
        .iter()
        .map(|l| (l["text"].as_str().unwrap(), l["href"].as_str().unwrap()))
        .collect();
    assert_eq!(
        pairs,
        [
            ("Dashboard", "/dashboard"),
            ("Todos", "/todos"),
            ("Features", "/features"),
            ("Orchestrations", "/orchestrations"),
            ("Queue", "/queue"),
            ("Reviews", "/reviews"),
            ("Settings", "/settings")
        ],
        "{out}"
    );
}

#[test]
fn the_all_projects_features_page_lists_every_projects_ledger_in_one_table() {
    let ledger =
        |name: &str| json!({"status": 200, "json": {"features": [feature(name, "pending")]}});
    let Some(out) = run(
        "/features",
        json!([projects(), ledger("alpha-feature"), ledger("beta-feature")]),
        json!([{"submit": TOKEN}]),
    ) else {
        return;
    };
    let urls = urls(&out);
    assert_eq!(
        urls[..3],
        [
            "/api/projects",
            "/api/projects/alpha/features",
            "/api/projects/beta/features"
        ],
        "{out}"
    );
    let texts = shown(&out["frames"][1]);
    let at = |needle: &str| {
        texts
            .iter()
            .rposition(|t| t == needle)
            .unwrap_or_else(|| panic!("{needle} missing: {texts:?}"))
    };
    assert!(at("alpha-feature") < at("beta-feature"), "{texts:?}");
    assert!(
        !texts.iter().any(|t| t == "Project"),
        "same columns as a single project: {texts:?}"
    );
    assert_eq!(out["frames"][1]["settled"]["path"], "/features");
}

#[test]
fn the_all_projects_orchestrations_page_merges_every_projects_runs_under_the_project_picker_and_counts_the_running_ones(
) {
    let runs = |run: &str, state: &str| json!({"status": 200, "json": {"runs": [{"run_id": run, "feature": "f", "state": state, "stage": null, "started_at": null, "updated_at": null, "target_branch": null}]}});
    let Some(out) = run(
        "/orchestrations",
        json!([
            projects(),
            runs("run-a", "running"),
            runs("run-b", "running")
        ]),
        json!([{"submit": TOKEN}]),
    ) else {
        return;
    };
    assert_eq!(
        urls(&out)[..3],
        [
            "/api/projects",
            "/api/projects/alpha/runs",
            "/api/projects/beta/runs"
        ],
        "{out}"
    );
    let texts = shown(&out["frames"][1]);
    let has = |needle: &str| texts.iter().any(|t| t == needle);
    assert!(
        has("All projects"),
        "the project picker reads All projects: {texts:?}"
    );
    assert!(
        has("2 running"),
        "the header counts the running runs of every project: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "run-a · alpha") && texts.iter().any(|t| t == "run-b · beta"),
        "one table names each run's project: {texts:?}"
    );
    assert_eq!(
        texts.iter().filter(|t| *t == "State: All").count(),
        1,
        "one table, not one per project: {texts:?}"
    );
}

#[test]
fn the_all_projects_reviews_page_reads_the_whole_inbox_once_and_names_each_rows_project() {
    let row = |project: &str, feature: &str, id: &str| json!({"run_id": id, "project": project, "feature": feature, "status": "waiting"});
    let inbox = json!({"status": 200, "json": {"reviews": [row("alpha", "alpha-review", "r-1"), row("beta", "beta-review", "r-2")]}});
    let Some(out) = run("/reviews", json!([inbox]), json!([{"submit": TOKEN}])) else {
        return;
    };
    assert_eq!(urls(&out), ["/api/reviews"], "{out}");
    let texts = shown(&out["frames"][1]);
    let at = |needle: &str| {
        texts
            .iter()
            .position(|t| t == needle)
            .unwrap_or_else(|| panic!("{needle} missing: {texts:?}"))
    };
    assert!(
        at("alpha-review") < at("alpha")
            && at("alpha") < at("beta-review")
            && at("beta-review") < at("beta"),
        "{texts:?}"
    );
}

#[test]
fn a_project_that_cannot_be_read_says_so_and_the_others_still_show() {
    let ledger = json!({"status": 200, "json": {"features": [feature("beta-feature", "pending")]}});
    let Some(out) = run(
        "/features",
        json!([projects(), {"status": 500, "json": {}}, ledger]),
        json!([{"submit": TOKEN}]),
    ) else {
        return;
    };
    let texts = shown(&out["frames"][1]).join(" | ");
    assert!(texts.contains("beta-feature"), "{texts}");
    assert!(texts.contains("could not be read"), "{texts}");
}

fn queue_link(frame: &Value) -> (String, Option<String>) {
    let links = frame["links"].as_array().unwrap();
    let queue = links
        .iter()
        .find(|l| l["text"] == "Queue")
        .unwrap_or_else(|| panic!("no Queue link: {links:?}"));
    (
        queue["href"].as_str().unwrap().to_string(),
        queue["current"].as_str().map(String::from),
    )
}

#[test]
fn queue_follows_orchestrations_and_points_at_the_chosen_projects_queue_inside_a_project() {
    let Some(out) = shell(json!({"path": "/projects/alpha/features", "projectId": "alpha"})) else {
        return;
    };
    let links = out["frames"][0]["links"].as_array().unwrap();
    let labels: Vec<&str> = links.iter().map(|l| l["text"].as_str().unwrap()).collect();
    assert_eq!(
        labels,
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
    assert_eq!(
        queue_link(&out["frames"][0]),
        ("/projects/alpha/queue".to_string(), None),
        "{out}"
    );
}

#[test]
fn queue_is_marked_on_the_queue_pages_and_not_on_others() {
    for (path, project) in [
        ("/queue", Value::Null),
        ("/projects/alpha/queue", json!("alpha")),
    ] {
        let Some(out) = shell(json!({"path": path, "projectId": project})) else {
            return;
        };
        assert_eq!(
            queue_link(&out["frames"][0]),
            (path.to_string(), Some("page".to_string())),
            "{out}"
        );
    }
    for (path, project) in [
        ("/orchestrations", Value::Null),
        ("/projects/alpha/orchestrations", json!("alpha")),
    ] {
        let Some(out) = shell(json!({"path": path, "projectId": project})) else {
            return;
        };
        assert_eq!(queue_link(&out["frames"][0]).1, None, "{path}: {out}");
    }
}
