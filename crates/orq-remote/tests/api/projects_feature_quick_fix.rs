//! The web reads and saves a feature's quick-fix flag as `orq feature add/edit --quick-fix` do: the feature list and
//! the editor's fields carry `quick_fix`, the save route sets and clears it while the feature is a draft, and a
//! feature that has started refuses a changed flag.

use crate::web_deps;

use std::path::{Path, PathBuf};
use std::process::Command;

use orq_core::remote_inbox::{handle_with_body, RemoteConfig, Request};
use orq_core::storage::StorageRoots;
use orq_remote::projects::StoreProjects;
use serde_json::{json, Value};

const LEDGER: &str = r#"[{"featureName":"f-one","status":"draft"},{"featureName":"f-fix","status":"draft","quickFix":true},{"featureName":"f-done","status":"complete"}]"#;

struct Setup {
    scan: PathBuf,
    roots: StorageRoots,
}

fn setup(label: &str) -> Setup {
    let base = web_deps::private_temp_dir(label);
    let roots = StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    std::fs::write(roots.config_file(), "remote_actions = true\n").unwrap();
    Setup {
        scan: base.join("code"),
        roots,
    }
}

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

fn send(s: &Setup, method: &str, path: &str, body: &str) -> (u16, Value) {
    let provider = StoreProjects::new(s.roots.clone(), s.scan.clone());
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let request = Request {
        method,
        path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let r = handle_with_body(
        &s.roots,
        &config,
        "server-project",
        "server",
        &request,
        body.as_bytes(),
        &provider,
    );
    (r.status, r.body)
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn the_feature_json_carries_quick_fix_and_the_save_route_changes_it() {
    let s = setup("quick-fix");
    let alpha = git_repo(&s.scan, "alpha");
    let file = alpha.join(".tdd-features.json");
    std::fs::write(&file, LEDGER).unwrap();
    let version = || sha256(&std::fs::read(&file).unwrap());
    let entries = || serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap();
    let post = |path: &str, body: Value| send(&s, "POST", path, &body.to_string());
    let fields = |name: &str| {
        send(
            &s,
            "GET",
            &format!("/api/projects/alpha/features/{name}/fields"),
            "",
        )
        .1
    };
    let listed = |name: &str| {
        let list = send(&s, "GET", "/api/projects/alpha/features", "").1;
        list["features"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == name)
            .unwrap_or_else(|| panic!("{name} is not listed: {list}"))
            .clone()
    };

    assert_eq!(listed("f-fix")["quick_fix"], true);
    assert_eq!(listed("f-one")["quick_fix"], false);
    assert_eq!(fields("f-fix")["fields"]["quick_fix"], true);
    assert_eq!(fields("f-one")["fields"]["quick_fix"], false);

    let add = json!({"fields": {"name": "f-two", "quick_fix": true}, "version": version()});
    assert_eq!(
        post("/api/projects/alpha/features", add),
        (200, json!({"feature": "f-two"}))
    );
    assert_eq!(
        entries()[3],
        json!({"featureName": "f-two", "status": "draft", "quickFix": true})
    );
    assert_eq!(fields("f-two")["fields"]["quick_fix"], true);
    assert_eq!(listed("f-two")["quick_fix"], true);

    let off = json!({"fields": {"quick_fix": false}, "version": version()});
    assert_eq!(post("/api/projects/alpha/features/f-two", off).0, 200);
    assert_eq!(
        entries()[3],
        json!({"featureName": "f-two", "status": "draft"})
    );
    let on = json!({"fields": {"quick_fix": true}, "version": version()});
    assert_eq!(post("/api/projects/alpha/features/f-one", on).0, 200);
    assert_eq!(entries()[0]["quickFix"], true);

    let before = std::fs::read(&file).unwrap();
    let started = json!({"fields": {"quick_fix": true}, "version": version()});
    let (status, body) = post("/api/projects/alpha/features/f-done", started);
    assert_eq!(status, 422);
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("quick-fix flag of f-done"),
        "{body}"
    );
    assert_eq!(
        std::fs::read(&file).unwrap(),
        before,
        "a refusal writes nothing"
    );
}
