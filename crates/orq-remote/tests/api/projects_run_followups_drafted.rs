//! The follow-ups a run drafted from the findings its escalated review left open are on the run page:
//! the run carries each draft's name from its `run.followups_drafted` events, once, in the order recorded.

use crate::web_deps;

use std::path::{Path, PathBuf};
use std::process::Command;

use orq_core::remote_inbox::{handle_with, RemoteConfig, Request};
use orq_core::storage::StorageRoots;
use orq_orchestrator::{Event, RunRecord, RunStore};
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

fn add_run(s: &Setup, run: &str, project: &str, events: &[(&str, Value)]) {
    let store = RunStore::new(&s.roots.state);
    store
        .create(&RunRecord {
            run_id: run.into(),
            project_id: project.into(),
            feature_id: format!("f-{run}"),
            remote: String::new(),
            provider: String::new(),
            target_branch: "main".into(),
            base_sha: "a".repeat(40),
            branch: format!("orq/{run}"),
            worktree: s.scan.join(run),
            repository: String::new(),
            profiles: Default::default(),
            delivery: Default::default(),
        })
        .unwrap();
    for (n, (kind, payload)) in events.iter().enumerate() {
        let event = Event {
            schema_version: 1,
            event_id: format!("{run}-{n}"),
            run_id: run.into(),
            project_id: project.into(),
            feature_id: format!("f-{run}"),
            kind: (*kind).into(),
            stage: Some("implement_and_review".into()),
            attempt: 1,
            occurred_at: "2026-11-01T10:00:00Z".into(),
            payload: payload.clone(),
        };
        store.append_event(&event).unwrap();
    }
}

fn ask(s: &Setup, path: &str) -> Value {
    let provider = StoreProjects::new(s.roots.clone(), s.scan.clone());
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let request = Request {
        method: "GET",
        path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let r = handle_with(
        &s.roots,
        &config,
        "server-project",
        "server",
        &request,
        &provider,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    r.body
}

#[test]
fn the_run_lists_each_follow_up_it_drafted_once_in_the_order_recorded() {
    let s = setup("followups-drafted-shown");
    let alpha = git_repo(&s.scan, "alpha");
    let project = orq_git::project_id(&orq_git::resolve_project(&alpha).unwrap());
    let first = json!({"features": ["review-followup-f-COM-02-a-0123456789ab", 7, "review-followup-f-COM-02-b-0123456789ac"]});
    let second = json!({"features": ["review-followup-f-COM-02-a-0123456789ab", "review-followup-f-COM-03-c-0123456789ad"]});
    add_run(
        &s,
        "r-1",
        &project,
        &[
            ("stage.started", json!({})),
            ("run.followups_drafted", first),
            ("stage.completed", json!({"exit_code": 0})),
            ("run.followups_drafted", second),
        ],
    );

    let page = ask(&s, "/api/projects/alpha/runs/r-1");

    assert_eq!(
        page["run"]["followups_drafted"],
        json!([
            "review-followup-f-COM-02-a-0123456789ab",
            "review-followup-f-COM-02-b-0123456789ac",
            "review-followup-f-COM-03-c-0123456789ad"
        ]),
        "{page}"
    );
}

#[test]
fn a_run_resumed_past_its_implement_stage_lists_the_follow_ups_of_the_run_it_resumed() {
    let s = setup("followups-drafted-resumed");
    let alpha = git_repo(&s.scan, "alpha");
    let project = orq_git::project_id(&orq_git::resolve_project(&alpha).unwrap());
    add_run(
        &s,
        "r-0",
        &project,
        &[
            ("stage.started", json!({})),
            (
                "run.followups_drafted",
                json!({"features": ["review-followup-f-COM-02-a-0123456789ab"]}),
            ),
            ("stage.completed", json!({"exit_code": 0})),
        ],
    );
    add_run(
        &s,
        "r-1",
        &project,
        &[("stage.completed", json!({"resumed_from": "r-0"}))],
    );

    let page = ask(&s, "/api/projects/alpha/runs/r-1");

    assert_eq!(
        page["run"]["followups_drafted"],
        json!(["review-followup-f-COM-02-a-0123456789ab"]),
        "{page}"
    );
}
