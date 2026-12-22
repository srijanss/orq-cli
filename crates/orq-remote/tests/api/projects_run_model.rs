//! Switching a paused run's model from the web goes through the orchestrator's own request, the way the
//! popup's Switch model does: only to a profile the popup's picker offers, and only for a paused run.

use crate::support::{
    add_run_of_kinds as add_run, git_repo, plain_provider, project_id, send, setup_with_config,
    Setup,
};

use orq_orchestrator::RunStore;
use serde_json::{json, Value};

fn setup(label: &str) -> Setup {
    setup_with_config(
        label,
        "remote_actions = true\n\n[models.opus]\nharness = \"claude\"\nmodel = \"opus\"\n",
    )
}

fn switch(s: &Setup, project: &str, run: &str, body: &str) -> (u16, Value) {
    let path = format!("/api/projects/{project}/runs/{run}/model");
    send(&s.roots, &plain_provider(s), "POST", &path, body.as_bytes())
}

fn events(s: &Setup, run: &str) -> Vec<(String, Value)> {
    RunStore::new(&s.roots.state)
        .events(run)
        .unwrap()
        .into_iter()
        .map(|e| (e.kind, e.payload))
        .collect()
}

#[test]
fn a_paused_run_is_asked_to_switch_to_a_known_profile_and_anything_else_is_refused_in_the_orchestrators_words(
) {
    let s = setup("run-model");
    let alpha = git_repo(&s.scan, "alpha");
    let beta = git_repo(&s.scan, "beta");
    std::fs::write(
        alpha.join(".orq.toml"),
        "[models.astra]\nharness = \"pi\"\nmodel = \"openai/astra\"\n",
    )
    .unwrap();
    add_run(
        &s,
        "r-paused",
        &project_id(&alpha),
        &["run.started", "run.pause_requested", "run.paused"],
    );
    add_run(&s, "r-run", &project_id(&alpha), &["run.started"]);
    add_run(
        &s,
        "r-other",
        &project_id(&beta),
        &["run.started", "run.pause_requested", "run.paused"],
    );

    assert_eq!(
        switch(
            &s,
            "alpha",
            "r-paused",
            r#"{"role":"reviewer","profile":"astra"}"#
        ),
        (
            202,
            json!({"run": "r-paused", "role": "reviewer", "profile": "astra"})
        )
    );
    assert_eq!(
        events(&s, "r-paused").last().unwrap(),
        &(
            "run.model_switch_requested".to_string(),
            json!({"role": "reviewer", "profile": "astra"})
        )
    );

    assert_eq!(
        switch(
            &s,
            "alpha",
            "r-paused",
            r#"{"role":"implementer","profile":"nope"}"#
        ),
        (
            409,
            json!({"error": "the profile nope is not defined in the model profiles"})
        )
    );
    assert_eq!(
        switch(
            &s,
            "alpha",
            "r-run",
            r#"{"role":"implementer","profile":"opus"}"#
        ),
        (
            409,
            json!({"error": "r-run is running; only a paused run can switch models"})
        )
    );
    assert_eq!(
        events(&s, "r-run").len(),
        1,
        "a refused switch records nothing"
    );

    // A run of another project, or none at all, is not found, and nothing is written.
    assert_eq!(
        switch(
            &s,
            "alpha",
            "r-other",
            r#"{"role":"implementer","profile":"opus"}"#
        )
        .0,
        404
    );
    assert_eq!(
        switch(
            &s,
            "alpha",
            "r-nothing",
            r#"{"role":"implementer","profile":"opus"}"#
        )
        .0,
        404
    );
    assert_eq!(events(&s, "r-other").len(), 3);
    assert_eq!(events(&s, "r-paused").len(), 4);
}
