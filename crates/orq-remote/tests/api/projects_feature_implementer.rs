//! The features list carries each feature's own implementer effort and model, and for a feature that leaves one
//! empty the project's default implementer, so the web page can say which implementer works the feature.

use crate::support::{git, git_repo, send, setup_with_config};

use std::path::{Path, PathBuf};

use orq_core::storage::StorageRoots;
use orq_remote::projects::StoreProjects;
use serde_json::{json, Value};

/// This machine's settings: an implementer on claude with no effort.
const CONFIG: &str = r#"remote_actions = true

[models.opus]
harness = "claude"
model = "opus"

[roles]
implementer = "opus"
"#;

fn setup(label: &str, config: &str) -> (StorageRoots, PathBuf) {
    let s = setup_with_config(label, config);
    (s.roots, s.scan)
}

fn get(roots: &StorageRoots, scan: &Path, path: &str) -> (u16, Value) {
    let provider = StoreProjects::new(roots.clone(), scan.to_path_buf());
    send(roots, &provider, "GET", path, b"")
}

#[test]
fn the_list_carries_each_features_effort_and_model_and_the_project_default_implementer() {
    let (roots, scan) = setup("features-implementer", CONFIG);
    let alpha = git_repo(&scan, "alpha");
    std::fs::write(
        alpha.join(".tdd-features.json"),
        json!([
            {"featureName": "set", "status": "pending", "effort": "high", "model": "claude-sonnet-5-5"},
            {"featureName": "unset", "status": "draft"}
        ])
        .to_string(),
    )
    .unwrap();

    let (status, body) = get(&roots, &scan, "/api/projects/alpha/features");
    assert_eq!(status, 200, "{body}");
    let features = body["features"].as_array().unwrap();
    assert_eq!(features[0]["effort"], "high", "{body}");
    assert_eq!(features[0]["model"], "claude-sonnet-5-5", "{body}");
    assert_eq!(
        features[1]["implementer_default"],
        json!({"model": "opus", "effort": null}),
        "{body}"
    );
    assert_eq!(features[1].get("effort"), None, "{body}");
    assert_eq!(features[1].get("model"), None, "{body}");
    assert_eq!(
        features[0].get("implementer_default"),
        None,
        "a feature that sets both needs no default: {body}"
    );
}

#[test]
fn a_project_implementer_is_the_default_and_a_partial_override_keeps_what_it_sets() {
    let (roots, scan) = setup("features-implementer-project", CONFIG);
    let alpha = git_repo(&scan, "alpha");
    git(&alpha, &["commit", "-q", "--allow-empty", "-m", "start"]);
    std::fs::write(
        alpha.join(".tdd-features.json"),
        json!([
            {"featureName": "model-only", "status": "pending", "model": "claude-sonnet-5-5"},
            {"featureName": "unset", "status": "draft"}
        ])
        .to_string(),
    )
    .unwrap();
    use orq_remote::projects::AgentOption;
    let options: std::sync::Arc<orq_remote::projects::AgentOptionsSource> =
        std::sync::Arc::new(|| vec![AgentOption::new("claude", vec!["sonnet".to_string()])]);
    let provider = StoreProjects::new(roots.clone(), scan.clone()).with_agent_options(options);
    let ask = |method: &str, path: &str, body: &[u8]| send(&roots, &provider, method, path, body);
    let saved = json!({
        "implementer": {"harness": "claude", "model": "sonnet", "effort": "high"},
        "reviewer": null,
        "delivery": "merge_local",
        "max_active_runs": null,
        "min_free_disk_gb": null,
        "revision": 0
    });
    let (status, body) = ask(
        "POST",
        "/api/projects/alpha/settings",
        saved.to_string().as_bytes(),
    );
    assert_eq!(status, 200, "{body}");

    let (status, body) = ask("GET", "/api/projects/alpha/features", b"");
    assert_eq!(status, 200, "{body}");
    let features = body["features"].as_array().unwrap();
    let project = json!({"model": "sonnet", "effort": "high"});
    assert_eq!(features[0]["model"], "claude-sonnet-5-5", "{body}");
    assert_eq!(features[0]["implementer_default"], project, "{body}");
    assert_eq!(features[1]["implementer_default"], project, "{body}");
}

#[test]
fn a_default_that_cannot_be_worked_out_is_left_off_and_the_list_still_answers() {
    let broken = "remote_actions = true\n\n[roles]\nimplementer = \"missing\"\n";
    let (roots, scan) = setup("features-implementer-broken", broken);
    let alpha = git_repo(&scan, "alpha");
    std::fs::write(
        alpha.join(".tdd-features.json"),
        json!([{"featureName": "unset", "status": "draft", "effort": "high"}]).to_string(),
    )
    .unwrap();

    let (status, body) = get(&roots, &scan, "/api/projects/alpha/features");
    assert_eq!(status, 200, "{body}");
    let feature = &body["features"][0];
    assert_eq!(feature["effort"], "high", "{body}");
    assert_eq!(feature.get("implementer_default"), None, "{body}");
}
