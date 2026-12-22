//! A project's run limit and disk floor through the web: the settings API saves and checks both,
//! the project listing says why a start would wait (`start_blocked`), and a start under the disk
//! floor waits first in the queue, which pauses.
//!
//! Its own test binary, not a module of tests/api: its disk floor test sets ORQ_TEST_FREE_DISK_BYTES
//! in the process, which is safe only while no other test in the binary touches that variable.

#[path = "api/support.rs"]
mod support;
mod web_deps;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use orq_core::storage::StorageRoots;
use orq_orchestrator::{RunRecord, RunStore};
use orq_remote::projects::StoreProjects;
use serde_json::{json, Value};

use support::{git_repo_on_main, repo_run, write_pending, NotingLauncher};

/// When every event of these tests happened.
const AT: &str = "2026-11-18T10:00:00Z";

struct Setup {
    scan: PathBuf,
    roots: StorageRoots,
    launcher: Arc<NotingLauncher>,
}

fn setup(label: &str) -> Setup {
    let support::Setup { scan, roots } = support::setup_with_actions(label);
    Setup {
        scan,
        roots,
        launcher: Arc::default(),
    }
}

fn git_repo(s: &Setup, name: &str) -> PathBuf {
    let path = git_repo_on_main(&s.scan, name);
    write_pending(&path, &["COM-01", "COM-02"]);
    path
}

fn send(s: &Setup, method: &str, path: &str, body: &[u8]) -> (u16, Value) {
    let provider =
        StoreProjects::new(s.roots.clone(), s.scan.clone()).with_launcher(s.launcher.clone());
    support::send(&s.roots, &provider, method, path, body)
}

fn save(s: &Setup, revision: u64, max_active_runs: Value, min_free_disk_gb: Value) -> (u16, Value) {
    let body = json!({"implementer": null, "reviewer": null, "delivery": "review", "max_active_runs": max_active_runs, "min_free_disk_gb": min_free_disk_gb, "revision": revision});
    send(
        s,
        "POST",
        "/api/projects/alpha/settings",
        body.to_string().as_bytes(),
    )
}

fn listed(s: &Setup) -> Value {
    let (status, body) = send(s, "GET", "/api/projects", b"");
    assert_eq!(status, 200, "{body}");
    body["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "alpha")
        .cloned()
        .unwrap_or_else(|| panic!("no alpha in {body}"))
}

fn event(store: &RunStore, record: &RunRecord, kind: &str, payload: Value) {
    support::event(store, &record.run_id, kind, payload, AT);
}

/// A run of COM-02 in the project at `repo`, started and still running: active.
fn running_run(s: &Setup, repo: &Path) -> (RunStore, RunRecord) {
    seeded_run(s, repo, "run-seed", "COM-02")
}

/// A run of `feature` in the project at `repo`, started.
fn seeded_run(s: &Setup, repo: &Path, run_id: &str, feature: &str) -> (RunStore, RunRecord) {
    let record = repo_run(repo, run_id, feature, "github", "a".repeat(40));
    support::seed_run(&s.roots.state, &record, AT);
    (RunStore::new(&s.roots.state), record)
}

#[test]
fn the_settings_api_saves_both_limits_and_refuses_values_out_of_range() {
    let s = setup("run-limit-settings");
    git_repo(&s, "alpha");
    let (status, body) = send(&s, "GET", "/api/projects/alpha/settings", b"");
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        (
            &body["settings"]["max_active_runs"],
            &body["settings"]["min_free_disk_gb"]
        ),
        (&Value::Null, &Value::Null),
        "no limit unless set: {body}"
    );

    let (status, body) = save(&s, 0, json!(1), json!(15));
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        (
            &body["settings"]["max_active_runs"],
            &body["settings"]["min_free_disk_gb"]
        ),
        (&json!(1), &json!(15)),
        "{body}"
    );
    assert_eq!(
        send(&s, "GET", "/api/projects/alpha/settings", b"").1,
        body,
        "read back as saved"
    );

    for (max, floor) in [
        (json!(0), Value::Null),
        (json!(9), Value::Null),
        (Value::Null, json!(0)),
        (Value::Null, json!(501)),
    ] {
        let (status, refused) = save(&s, 1, max.clone(), floor.clone());
        assert_eq!(status, 422, "{max} {floor}: {refused}");
    }
    let (status, body) = save(&s, 1, Value::Null, Value::Null);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        (
            &body["settings"]["max_active_runs"],
            &body["settings"]["min_free_disk_gb"]
        ),
        (&Value::Null, &Value::Null),
        "cleared: {body}"
    );
}

#[test]
fn at_the_limit_the_listing_says_why_until_the_run_ends() {
    let s = setup("run-limit-start");
    let repo = git_repo(&s, "alpha");
    let (store, record) = running_run(&s, &repo);

    let project = listed(&s);
    assert_eq!(
        (
            &project["active_runs"],
            &project["max_active_runs"],
            &project["start_blocked"]
        ),
        (&json!(1), &Value::Null, &Value::Null),
        "no limit: {project}"
    );

    assert_eq!(save(&s, 0, json!(1), Value::Null).0, 200);
    let reason = "alpha already has 1 active run (run-seed, COM-02): wait for it to finish, or raise the limit in project settings";
    let project = listed(&s);
    assert_eq!(
        (
            &project["active_runs"],
            &project["max_active_runs"],
            &project["start_blocked"]
        ),
        (&json!(1), &json!(1), &json!(reason)),
        "{project}"
    );
    let (status, features) = send(&s, "GET", "/api/projects/alpha/features", b"");
    assert_eq!(
        (status, &features["start_blocked"]),
        (200, &json!(reason)),
        "the feature page's reply says so too: {features}"
    );

    event(&store, &record, "run.resumed", json!({}));
    event(
        &store,
        &record,
        "run.completed",
        json!({"ending": "failed"}),
    );
    assert_eq!(listed(&s)["start_blocked"], Value::Null);
    assert_eq!(
        send(&s, "GET", "/api/projects/alpha/features", b"").1["start_blocked"],
        Value::Null
    );
    assert_eq!(
        send(&s, "POST", "/api/projects/alpha/features/COM-01/runs", b""),
        (202, json!({"run": "run-new"}))
    );
}

#[test]
fn under_the_disk_floor_the_listing_says_what_is_free_and_needed_and_a_start_waits_first_in_a_paused_queue(
) {
    let s = setup("run-limit-disk");
    git_repo(&s, "alpha");
    assert_eq!(save(&s, 0, Value::Null, json!(15)).0, 200);
    // SAFETY: the only test in this binary that reads or writes the variable.
    unsafe { std::env::set_var("ORQ_TEST_FREE_DISK_BYTES", "9800000000") };
    let project = listed(&s);
    let (status, started) = send(&s, "POST", "/api/projects/alpha/features/COM-01/runs", b"");
    unsafe { std::env::remove_var("ORQ_TEST_FREE_DISK_BYTES") };

    let reason = project["start_blocked"]
        .as_str()
        .unwrap_or_else(|| panic!("{project}"));
    assert!(reason.starts_with("only 9.8 GB free on ") && reason.ends_with("(alpha needs 15 GB to start a run): free some space, or lower the floor in project settings"), "{reason}");
    assert_eq!(status, 202, "{started}");
    assert_eq!(
        (&started["queued"], &started["reason"]),
        (&json!("queued first"), &json!(reason)),
        "{started}"
    );
    assert!(s.launcher.started.lock().unwrap().is_empty());
    let (status, queue) = send(&s, "GET", "/api/projects/alpha/queue", b"");
    assert_eq!(status, 200, "{queue}");
    assert_eq!(queue["queue"]["entries"][0]["feature"], "COM-01", "{queue}");
    assert_eq!(
        queue["queue"]["paused"],
        json!(reason),
        "paused as a round would: {queue}"
    );
}

#[test]
fn blocked_and_taken_over_runs_are_not_active_and_a_blocked_run_resumed_at_the_limit_is_a_409() {
    let s = setup("run-limit-blocked");
    let repo = git_repo(&s, "alpha");
    let (store, blocked) = seeded_run(&s, &repo, "run-blocked", "COM-01");
    event(
        &store,
        &blocked,
        "run.completed",
        json!({"ending": "blocked"}),
    );
    // A paused run a later run continued on its branch, with nothing in its own events to say so.
    let (_, taken) = seeded_run(&s, &repo, "run-taken", "COM-02");
    event(&store, &taken, "run.pause_requested", json!({}));
    event(&store, &taken, "run.paused", json!({}));
    let later = RunRecord {
        run_id: "run-taken-later".into(),
        worktree: repo.join(".claude/worktrees/elsewhere"),
        ..taken.clone()
    };
    store.create(&later).unwrap();
    event(&store, &later, "stage.started", json!({}));
    event(
        &store,
        &later,
        "run.completed",
        json!({"ending": "blocked"}),
    );
    assert_eq!(save(&s, 0, json!(1), Value::Null).0, 200);

    let project = listed(&s);
    assert_eq!(
        (&project["active_runs"], &project["start_blocked"]),
        (&json!(0), &Value::Null),
        "only blocked and taken-over runs: {project}"
    );

    let (_, running) = seeded_run(&s, &repo, "run-running", "COM-03");
    let reason = "alpha already has 1 active run (run-running, COM-03): wait for it to finish, or raise the limit in project settings";
    assert_eq!(listed(&s)["active_runs"], json!(1));
    assert_eq!(
        send(
            &s,
            "POST",
            "/api/projects/alpha/runs/run-blocked/resume",
            b""
        ),
        (409, json!({"error": reason}))
    );
    assert!(
        s.launcher.resumed.lock().unwrap().is_empty(),
        "a refused resume never reaches the launcher"
    );

    event(
        &store,
        &running,
        "run.completed",
        json!({"ending": "review_ready"}),
    );
    assert_eq!(
        send(
            &s,
            "POST",
            "/api/projects/alpha/runs/run-blocked/resume",
            b""
        ),
        (202, json!({"run": "run-resumed"}))
    );
}
