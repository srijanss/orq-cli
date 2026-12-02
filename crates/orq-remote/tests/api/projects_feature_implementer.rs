//! The features list carries each feature's own implementer effort and model, and for a feature that leaves one
//! empty the project's default implementer, so the web page can say which implementer works the feature.

use crate::web_deps;

use std::path::{Path, PathBuf};
use std::process::Command;

use orq_core::remote_inbox::{handle_with_body, RemoteConfig, Request};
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

fn git_repo(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    std::fs::create_dir_all(&path).unwrap();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&path)
        .status()
        .unwrap()
        .success());
    path
}

fn get(roots: &StorageRoots, scan: &Path, path: &str) -> (u16, Value) {
    let provider = StoreProjects::new(roots.clone(), scan.to_path_buf());
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let request = Request {
        method: "GET",
        path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let r = handle_with_body(
        roots,
        &config,
        "server-project",
        "server",
        &request,
        b"",
        &provider,
    );
    (r.status, r.body)
}

#[test]
fn the_list_carries_each_features_effort_and_model_and_the_project_default_implementer() {
    let base = web_deps::private_temp_dir("features-implementer");
    let roots = StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    std::fs::write(roots.config_file(), CONFIG).unwrap();
    let scan = base.join("code");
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
}
