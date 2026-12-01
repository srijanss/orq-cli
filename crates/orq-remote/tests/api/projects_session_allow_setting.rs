//! `/api/projects/{id}/settings` gives the commands a project's run sessions may run beside orq's own,
//! from its run settings, and a save writes them to the project's private run settings: a bad form is
//! refused with its reason, and nothing is written.

use crate::web_deps;

use std::path::{Path, PathBuf};
use std::process::Command;

use orq_core::remote_inbox::{handle_with, handle_with_body, RemoteConfig, Request};
use orq_core::storage::StorageRoots;
use orq_remote::projects::StoreProjects;
use serde_json::{json, Value};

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
    for args in [
        &["init", "-q", "-b", "main"][..],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "start",
        ],
    ] {
        let out = Command::new("git")
            .args(args)
            .current_dir(&path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    std::fs::canonicalize(path).unwrap()
}

fn get(s: &Setup) -> Value {
    let provider = StoreProjects::new(s.roots.clone(), s.scan.clone());
    let request = Request {
        method: "GET",
        path: "/api/projects/alpha/settings",
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let r = handle_with(
        &s.roots,
        &RemoteConfig {
            token: "tok".into(),
        },
        "server-project",
        "server",
        &request,
        &provider,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    r.body["settings"].clone()
}

fn post(s: &Setup, session_allow: Value) -> (u16, Value) {
    let provider = StoreProjects::new(s.roots.clone(), s.scan.clone());
    let body = json!({"implementer": null, "reviewer": null, "delivery": "review", "max_active_runs": null, "min_free_disk_gb": null, "session_allow": session_allow, "revision": get(s)["revision"]});
    let request = Request {
        method: "POST",
        path: "/api/projects/alpha/settings",
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let r = handle_with_body(
        &s.roots,
        &RemoteConfig {
            token: "tok".into(),
        },
        "server-project",
        "server",
        &request,
        body.to_string().as_bytes(),
        &provider,
    );
    (r.status, r.body)
}

#[test]
fn the_settings_give_the_projects_session_commands_and_none_when_it_sets_none() {
    let s = setup("session-allow-read");
    let alpha = git_repo(&s.scan, "alpha");
    assert_eq!(get(&s)["session_allow"], json!([]));

    std::fs::create_dir_all(alpha.join(".orq")).unwrap();
    std::fs::write(
        alpha.join(".orq/run.toml"),
        "[session]\nallow = [\"npm run webpack\", \"uv lock *\"]\n",
    )
    .unwrap();

    assert_eq!(
        get(&s)["session_allow"],
        json!(["npm run webpack", "uv lock *"])
    );
}

#[test]
fn a_saved_list_is_written_to_the_private_run_settings_and_a_bad_form_is_refused_with_its_reason() {
    let s = setup("session-allow-save");
    let alpha = git_repo(&s.scan, "alpha");
    let private = alpha.join(".git/orq/run.toml");

    let (status, body) = post(&s, json!(["npm run webpack", "sudo npm ci"]));
    assert_eq!(status, 422, "{body}");
    assert!(body["error"].as_str().unwrap().contains("sudo"), "{body}");
    assert!(!private.exists(), "a refused list writes nothing");

    let (status, body) = post(&s, json!(["uv lock"]));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["settings"]["session_allow"], json!(["uv lock"]));
    assert!(std::fs::read_to_string(&private)
        .unwrap()
        .contains("uv lock"));
    assert_eq!(get(&s)["session_allow"], json!(["uv lock"]));
}
