//! Tasks a session left for a person in its finish marker are on the run page: the run carries each
//! task (redacted) from its `session.tasks_for_you` events, once, in the order recorded.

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
fn the_run_lists_each_task_its_sessions_left_for_a_person_once_and_redacted() {
    let s = setup("tasks-for-you-shown");
    let alpha = git_repo(&s.scan, "alpha");
    let project = orq_git::project_id(&orq_git::resolve_project(&alpha).unwrap());
    let first = json!({"tasks": ["check the payment page on staging", 7, "rotate ghp_0123456789abcdefghij0123"]});
    let second = json!({"tasks": ["check the payment page on staging", "tell support"]});
    add_run(
        &s,
        "r-1",
        &project,
        &[
            ("stage.started", json!({})),
            ("session.tasks_for_you", first),
            ("stage.completed", json!({"exit_code": 0})),
            ("session.tasks_for_you", second),
        ],
    );

    let page = ask(&s, "/api/projects/alpha/runs/r-1");

    assert_eq!(
        page["run"]["tasks_for_you"],
        json!([
            "check the payment page on staging",
            "rotate [REDACTED]",
            "tell support"
        ]),
        "{page}"
    );
    assert!(!page.to_string().contains("ghp_0123"), "{page}");
}

#[test]
fn a_run_resumed_past_its_implement_stage_lists_the_tasks_of_the_run_it_resumed() {
    let s = setup("tasks-for-you-resumed");
    let alpha = git_repo(&s.scan, "alpha");
    let project = orq_git::project_id(&orq_git::resolve_project(&alpha).unwrap());
    add_run(
        &s,
        "r-0",
        &project,
        &[
            ("stage.started", json!({})),
            (
                "session.tasks_for_you",
                json!({"tasks": ["check the payment page on staging"]}),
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
        page["run"]["tasks_for_you"],
        json!(["check the payment page on staging"]),
        "{page}"
    );
}

#[test]
fn a_run_with_no_task_for_a_person_has_no_list() {
    let s = setup("tasks-for-you-none");
    let alpha = git_repo(&s.scan, "alpha");
    let project = orq_git::project_id(&orq_git::resolve_project(&alpha).unwrap());
    add_run(
        &s,
        "r-1",
        &project,
        &[
            ("stage.started", json!({})),
            ("stage.completed", json!({"exit_code": 0})),
        ],
    );

    let page = ask(&s, "/api/projects/alpha/runs/r-1");

    assert!(page["run"].get("tasks_for_you").is_none(), "{page}");
}
