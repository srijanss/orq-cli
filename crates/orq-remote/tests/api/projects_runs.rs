//! `/api/projects/{id}/runs`: that project's orchestration runs, newest first, read-only, behind the same checks.

use crate::web_deps;

use std::path::{Path, PathBuf};
use std::process::Command;

use orq_core::project_settings::Delivery;
use orq_core::remote_inbox::{handle_with, RemoteConfig, Request};
use orq_core::storage::StorageRoots;
use orq_orchestrator::{Event, RunRecord, RunStore};
use orq_remote::projects::StoreProjects;
use serde_json::{json, Value};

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

fn ask(setup: &Setup, method: &str, path: &str, authorization: Option<&str>) -> (u16, Value) {
    let provider = StoreProjects::new(setup.roots.clone(), setup.scan.clone());
    ask_with(&provider, setup, method, path, authorization)
}

fn ask_with(
    provider: &StoreProjects,
    setup: &Setup,
    method: &str,
    path: &str,
    authorization: Option<&str>,
) -> (u16, Value) {
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let request = Request {
        method,
        path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization,
    };
    let r = handle_with(
        &setup.roots,
        &config,
        "server-project",
        "server",
        &request,
        provider,
    );
    (r.status, r.body)
}

fn get(setup: &Setup, path: &str) -> (u16, Value) {
    ask(setup, "GET", path, Some("Bearer tok"))
}

fn project_id(repo: &Path) -> String {
    orq_git::project_id(&orq_git::resolve_project(repo).unwrap())
}

fn add_run(
    s: &Setup,
    run: &str,
    project: &str,
    target: &str,
    events: &[(&str, Option<&str>, &str)],
) {
    let store = RunStore::new(&s.roots.state);
    store
        .create(&RunRecord {
            run_id: run.into(),
            project_id: project.into(),
            feature_id: format!("f-{run}"),
            remote: String::new(),
            provider: String::new(),
            target_branch: target.into(),
            base_sha: "a".repeat(40),
            branch: format!("orq/{run}"),
            worktree: s.scan.join(run),
            repository: String::new(),
            profiles: Default::default(),
            delivery: Default::default(),
        })
        .unwrap();
    for (n, (kind, stage, at)) in events.iter().enumerate() {
        let event = Event {
            schema_version: 1,
            event_id: format!("{run}-{n}"),
            run_id: run.into(),
            project_id: project.into(),
            feature_id: format!("f-{run}"),
            kind: (*kind).into(),
            stage: stage.map(String::from),
            attempt: 1,
            occurred_at: (*at).into(),
            payload: json!({"reason": "secret reason"}),
        };
        store.append_event(&event).unwrap();
    }
}

#[test]
fn a_project_lists_only_its_own_runs_newest_first_with_state_stage_feature_branch_and_times() {
    let s = setup("runs-list");
    let alpha = git_repo(&s.scan, "alpha");
    let beta = git_repo(&s.scan, "beta");
    let (a, b) = (project_id(&alpha), project_id(&beta));
    add_run(
        &s,
        "old",
        &a,
        "main",
        &[
            ("run.started", None, "2026-11-01T10:00:00Z"),
            ("run.completed", None, "2026-11-01T11:00:00Z"),
        ],
    );
    add_run(
        &s,
        "new",
        &a,
        "develop",
        &[
            ("run.started", None, "2026-11-02T10:00:00Z"),
            ("stage.started", Some("implement"), "2026-11-02T10:30:00Z"),
        ],
    );
    add_run(
        &s,
        "other",
        &b,
        "main",
        &[("run.started", None, "2026-11-03T10:00:00Z")],
    );

    let (status, body) = get(&s, "/api/projects/alpha/runs");
    assert_eq!(status, 200, "{body}");
    let runs = body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2, "{body}");
    assert_eq!(
        runs[0],
        json!({"run_id": "new", "feature": "f-new", "target_branch": "develop", "state": "running", "stage": "implement", "started_at": "2026-11-02T10:00:00Z", "updated_at": "2026-11-02T10:30:00Z", "delivery": "review", "ending": null, "feature_kind": "standard"}),
        "{body}"
    );
    assert_eq!(runs[1]["run_id"], "old", "{body}");
    assert_eq!(runs[1]["stage"], Value::Null, "{body}");
    assert!(!body.to_string().contains("secret reason"), "{body}");
    let (_, other) = get(&s, "/api/projects/beta/runs");
    assert_eq!(other["runs"].as_array().unwrap().len(), 1, "{other}");
}

#[test]
fn a_project_without_runs_is_empty_and_an_unknown_project_is_not_found() {
    let s = setup("runs-none");
    git_repo(&s.scan, "alpha");
    let (status, body) = get(&s, "/api/projects/alpha/runs");
    assert_eq!((status, &body["runs"]), (200, &json!([])), "{body}");
    assert_eq!(get(&s, "/api/projects/nope/runs").0, 404);
}

#[test]
fn the_runs_need_the_token_and_only_read() {
    let s = setup("runs-auth");
    git_repo(&s.scan, "alpha");
    assert_eq!(ask(&s, "GET", "/api/projects/alpha/runs", None).0, 401);
    assert_eq!(
        ask(&s, "GET", "/api/projects/alpha/runs", Some("Bearer wrong")).0,
        401
    );
    assert_eq!(
        ask(&s, "POST", "/api/projects/alpha/runs", Some("Bearer tok")).0,
        405
    );
    assert_eq!(
        ask(&s, "HEAD", "/api/projects/alpha/runs", Some("Bearer tok")).0,
        200
    );
}

#[test]
fn an_unreadable_run_gives_a_generic_error_that_names_nothing() {
    let s = setup("runs-broken");
    let alpha = git_repo(&s.scan, "alpha");
    add_run(
        &s,
        "bad",
        &project_id(&alpha),
        "main",
        &[("run.started", None, "2026-11-01T10:00:00Z")],
    );
    let events = std::fs::read_dir(&s.roots.state)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect::<Vec<_>>();
    let mut broke = false;
    let mut stack = events;
    while let Some(path) = stack.pop() {
        if path.is_dir() {
            stack.extend(
                std::fs::read_dir(&path)
                    .unwrap()
                    .flatten()
                    .map(|e| e.path()),
            );
        } else if path.to_string_lossy().contains("events") {
            std::fs::write(&path, "{not json\n").unwrap();
            broke = true;
        }
    }
    assert!(broke, "found the event log to damage");
    let (status, body) = get(&s, "/api/projects/alpha/runs");
    assert_eq!(status, 500, "{body}");
    assert!(
        !body.to_string().contains(s.roots.state.to_str().unwrap())
            && !body.to_string().contains("bad"),
        "{body}"
    );
}

#[test]
fn a_log_that_has_not_changed_is_not_read_again_and_one_that_grew_is() {
    let s = setup("runs-cache");
    let alpha = git_repo(&s.scan, "alpha");
    add_run(
        &s,
        "r1",
        &project_id(&alpha),
        "main",
        &[("run.started", None, "2026-11-01T10:00:00Z")],
    );
    let provider = StoreProjects::new(s.roots.clone(), s.scan.clone());
    let list =
        |p: &StoreProjects| ask_with(p, &s, "GET", "/api/projects/alpha/runs", Some("Bearer tok"));
    let (status, first) = list(&provider);
    assert_eq!(
        (status, first["runs"][0]["state"].clone()),
        (200, json!("running")),
        "{first}"
    );

    // Damage the log without changing its size or time: only a re-read would notice.
    let log = s.roots.state.join("runs/r1/events.jsonl");
    let (len, modified) = {
        let m = std::fs::metadata(&log).unwrap();
        (m.len() as usize, m.modified().unwrap())
    };
    std::fs::write(&log, "x".repeat(len)).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&log)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let (status, again) = list(&provider);
    assert_eq!(
        (status, &again),
        (200, &first),
        "an unchanged log is served from what was learned"
    );

    // A longer log is read afresh (here it is unreadable, so the damage now shows).
    std::fs::write(&log, "x".repeat(len + 5)).unwrap();
    assert_eq!(list(&provider).0, 500);
    // A new provider (a restart) never trusts anything it was not told.
    std::fs::write(&log, "x".repeat(len)).unwrap();
    assert_eq!(
        list(&StoreProjects::new(s.roots.clone(), s.scan.clone())).0,
        500
    );
}

#[test]
fn appending_valid_events_refreshes_the_learned_summary_and_a_removed_run_is_forgotten() {
    let s = setup("runs-refresh");
    let alpha = git_repo(&s.scan, "alpha");
    let key = project_id(&alpha);
    add_run(
        &s,
        "r1",
        &key,
        "main",
        &[("run.started", None, "2026-11-01T10:00:00Z")],
    );
    add_run(
        &s,
        "r2",
        &key,
        "main",
        &[("run.started", None, "2026-11-01T12:00:00Z")],
    );
    let provider = StoreProjects::new(s.roots.clone(), s.scan.clone());
    let list = || {
        ask_with(
            &provider,
            &s,
            "GET",
            "/api/projects/alpha/runs",
            Some("Bearer tok"),
        )
        .1
    };
    let first = list();
    assert_eq!(first["runs"][0]["run_id"], "r2", "{first}");
    assert_eq!(first["runs"][1]["state"], "running", "{first}");

    // r1 moves on: a stage starts, then the run fails later than r2's last event.
    let store = RunStore::new(&s.roots.state);
    for (n, (kind, stage, at)) in [
        ("stage.started", Some("implement"), "2026-11-01T13:00:00Z"),
        ("run.failed", None, "2026-11-01T14:00:00Z"),
    ]
    .into_iter()
    .enumerate()
    {
        let event = Event {
            schema_version: 1,
            event_id: format!("r1-more-{n}"),
            run_id: "r1".into(),
            project_id: key.clone(),
            feature_id: "f-r1".into(),
            kind: kind.into(),
            stage: stage.map(String::from),
            attempt: 1,
            occurred_at: at.into(),
            payload: json!({}),
        };
        store.append_event(&event).unwrap();
        let body = list();
        let top = &body["runs"][0];
        assert_eq!(top["run_id"], "r1", "{body}");
        assert_eq!(top["updated_at"], at, "{body}");
        assert_eq!(
            top["state"],
            if n == 0 { "running" } else { "failed" },
            "{body}"
        );
        assert_eq!(top["stage"], "implement", "{body}");
    }
    // Polling again with nothing new gives the same answer.
    assert_eq!(list(), list());

    // A run that is deleted disappears from the list.
    std::fs::remove_dir_all(s.roots.state.join("runs/r2")).unwrap();
    let body = list();
    let ids: Vec<_> = body["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["run_id"].clone())
        .collect();
    assert_eq!(ids, [json!("r1")], "{body}");
}

/// A run that delivers with `delivery` and finished, when `ending` is given, with that ending.
fn add_delivered(s: &Setup, run: &str, project: &str, delivery: Delivery, ending: Option<&str>) {
    add_run(
        s,
        run,
        project,
        "main",
        &[("run.started", None, "2026-11-01T10:00:00Z")],
    );
    let store = RunStore::new(&s.roots.state);
    let mut record = store.load(run).unwrap();
    record.delivery = delivery;
    std::fs::write(
        s.roots.state.join("runs").join(run).join("run.json"),
        serde_json::to_string(&record).unwrap(),
    )
    .unwrap();
    if let Some(ending) = ending {
        let event = Event {
            schema_version: 1,
            event_id: format!("{run}-end"),
            run_id: run.into(),
            project_id: project.into(),
            feature_id: format!("f-{run}"),
            kind: "run.completed".into(),
            stage: None,
            attempt: 1,
            occurred_at: "2026-11-01T11:00:00Z".into(),
            payload: json!({"ending": ending}),
        };
        store.append_event(&event).unwrap();
    }
}

#[test]
fn a_run_lists_and_details_its_delivery_and_how_a_delivered_run_ended() {
    let s = setup("runs-delivery");
    let alpha = git_repo(&s.scan, "alpha");
    let a = project_id(&alpha);
    add_delivered(&s, "pushed", &a, Delivery::Push, Some("pushed"));
    add_delivered(&s, "merged", &a, Delivery::MergeLocal, Some("merged"));
    add_delivered(&s, "reviewed", &a, Delivery::Review, Some("review_ready"));
    add_delivered(&s, "going", &a, Delivery::MergeLocal, None);

    let (status, body) = get(&s, "/api/projects/alpha/runs");
    assert_eq!(status, 200, "{body}");
    let row = |id: &str| {
        body["runs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["run_id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("{id}: {body}"))
    };
    for (id, delivery, state, ending) in [
        ("pushed", "push", "completed", json!("pushed")),
        ("merged", "merge_local", "completed", json!("merged")),
        ("reviewed", "review", "completed", Value::Null),
        ("going", "merge_local", "running", Value::Null),
    ] {
        let listed = row(id);
        assert_eq!(
            (&listed["delivery"], &listed["state"], &listed["ending"]),
            (&json!(delivery), &json!(state), &ending),
            "{id}: {listed}"
        );
        let (status, detail) = get(&s, &format!("/api/projects/alpha/runs/{id}"));
        assert_eq!(status, 200, "{detail}");
        assert_eq!(
            (&detail["run"]["delivery"], &detail["run"]["ending"]),
            (&json!(delivery), &ending),
            "{id}: {detail}"
        );
    }
}

#[test]
fn a_run_a_resume_took_over_is_resumed_and_names_the_run_that_continues_it_which_names_it_back() {
    let s = setup("runs-resumed");
    let alpha = git_repo(&s.scan, "alpha");
    let a = project_id(&alpha);
    add_run(
        &s,
        "old",
        &a,
        "main",
        &[
            ("run.started", None, "2026-11-01T10:00:00Z"),
            ("run.blocked", Some("rebase"), "2026-11-01T10:30:00Z"),
        ],
    );
    add_run(
        &s,
        "new",
        &a,
        "main",
        &[("run.started", None, "2026-11-01T11:00:00Z")],
    );
    add_run(
        &s,
        "alone",
        &a,
        "main",
        &[
            ("run.started", None, "2026-11-01T09:00:00Z"),
            ("run.completed", None, "2026-11-01T09:30:00Z"),
        ],
    );
    let store = RunStore::new(&s.roots.state);
    let (old, new) = (store.load("old").unwrap(), store.load("new").unwrap());
    orq_orchestrator::carry_session_references(&store, &new, "old").unwrap();
    orq_orchestrator::supersede_resumed(&store, &old, "new").unwrap();

    let (status, body) = get(&s, "/api/projects/alpha/runs");
    assert_eq!(status, 200, "{body}");
    let row = |id: &str| {
        body["runs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["run_id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("{id}: {body}"))
    };
    assert_eq!(
        (&row("old")["state"], &row("old")["resumed_as"]),
        (&json!("resumed"), &json!("new")),
        "{body}"
    );
    assert_eq!(row("new")["resumed_from"], json!("old"), "{body}");
    assert_eq!(row("new")["state"], json!("running"), "{body}");
    assert!(
        row("alone").get("resumed_as").is_none() && row("alone").get("resumed_from").is_none(),
        "{body}"
    );

    let (status, detail) = get(&s, "/api/projects/alpha/runs/old");
    assert_eq!(status, 200, "{detail}");
    assert_eq!(
        (&detail["run"]["state"], &detail["run"]["resumed_as"]),
        (&json!("resumed"), &json!("new")),
        "{detail}"
    );
    let (_, detail) = get(&s, "/api/projects/alpha/runs/new");
    assert_eq!(detail["run"]["resumed_from"], json!("old"), "{detail}");
    let (_, filtered) = get(&s, "/api/projects/alpha/runs?state=resumed");
    let ids: Vec<&Value> = filtered["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["run_id"])
        .collect();
    assert_eq!(ids, [&json!("old")], "{filtered}");
}

#[test]
fn a_run_resumed_while_the_list_is_polled_turns_resumed_on_the_next_read_and_stays_so_from_the_cache(
) {
    let s = setup("runs-resumed-poll");
    let alpha = git_repo(&s.scan, "alpha");
    let a = project_id(&alpha);
    add_run(
        &s,
        "old",
        &a,
        "main",
        &[
            ("run.started", None, "2026-11-01T10:00:00Z"),
            ("run.failed", Some("gate"), "2026-11-01T10:30:00Z"),
        ],
    );
    let provider = StoreProjects::new(s.roots.clone(), s.scan.clone());
    let state = |body: &Value| {
        (
            body["runs"][0]["state"].clone(),
            body["runs"][0].get("resumed_as").cloned(),
        )
    };
    let (_, before) = ask_with(
        &provider,
        &s,
        "GET",
        "/api/projects/alpha/runs",
        Some("Bearer tok"),
    );
    assert_eq!(state(&before), (json!("failed"), None), "{before}");
    let store = RunStore::new(&s.roots.state);
    orq_orchestrator::supersede_resumed(&store, &store.load("old").unwrap(), "run-2").unwrap();
    for _ in 0..2 {
        let (_, after) = ask_with(
            &provider,
            &s,
            "GET",
            "/api/projects/alpha/runs",
            Some("Bearer tok"),
        );
        assert_eq!(
            state(&after),
            (json!("resumed"), Some(json!("run-2"))),
            "{after}"
        );
    }
}

#[test]
fn an_unattended_run_is_listed_as_unattended_and_any_other_run_says_nothing_of_it() {
    let s = setup("runs-unattended");
    let alpha = git_repo(&s.scan, "alpha");
    let a = project_id(&alpha);
    add_run(
        &s,
        "queued",
        &a,
        "main",
        &[
            ("run.started", None, "2026-11-02T10:00:00Z"),
            (
                orq_orchestrator::UNATTENDED_EVENT,
                None,
                "2026-11-02T10:00:01Z",
            ),
        ],
    );
    add_run(
        &s,
        "by-hand",
        &a,
        "main",
        &[("run.started", None, "2026-11-01T10:00:00Z")],
    );

    let (status, body) = get(&s, "/api/projects/alpha/runs");
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["runs"][0]["run_id"], "queued", "{body}");
    assert_eq!(body["runs"][0]["unattended"], true, "{body}");
    assert!(body["runs"][1].get("unattended").is_none(), "{body}");
}
