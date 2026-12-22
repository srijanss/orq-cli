//! The machine's run limit and disk floor (`[runs]` in this machine's config) through the web: the
//! project listing carries the machine's active runs, limits and free disk, each project's
//! `start_blocked` gives the machine's reason, and a blocked run's resume the machine refuses is a
//! 409 that never reaches the launcher, while a paused run's resume is not counted. A start under
//! the machine's disk floor waits first in the queue, which pauses.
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

fn setup(label: &str, runs: &str) -> Setup {
    let config = format!("remote_actions = true\n{runs}");
    let support::Setup { scan, roots } = support::setup_with_config(label, &config);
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

fn listing(s: &Setup) -> Value {
    let (status, body) = send(s, "GET", "/api/projects", b"");
    assert_eq!(status, 200, "{body}");
    body
}

fn listed<'a>(body: &'a Value, id: &str) -> &'a Value {
    body["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
        .unwrap_or_else(|| panic!("no {id} in {body}"))
}

fn event(store: &RunStore, record: &RunRecord, kind: &str, payload: Value) {
    support::event(store, &record.run_id, kind, payload, AT);
}

/// A run of `feature` in the project at `repo`, started.
fn seeded_run(s: &Setup, repo: &Path, run_id: &str, feature: &str) -> (RunStore, RunRecord) {
    let record = repo_run(repo, run_id, feature, "github", "a".repeat(40));
    support::seed_run(&s.roots.state, &record, AT);
    (RunStore::new(&s.roots.state), record)
}

const MACHINE_FULL: &str = "this machine already has 1 active run (alpha run-seed): wait for it to finish, or raise [runs] max_active";

#[test]
fn on_a_full_machine_the_listing_says_so_with_the_machines_reason_until_the_run_ends() {
    let s = setup("machine-full", "[runs]\nmax_active = 1\n");
    let alpha = git_repo(&s, "alpha");
    git_repo(&s, "beta");
    let body = listing(&s);
    let machine = &body["machine"];
    assert_eq!(
        (
            &machine["active_runs"],
            &machine["max_active_runs"],
            &machine["min_free_disk_gb"]
        ),
        (&json!(0), &json!(1), &Value::Null),
        "{body}"
    );
    assert!(
        machine["free_disk_gb"].is_number(),
        "free disk is shown with a limit: {body}"
    );

    let (store, seed) = seeded_run(&s, &alpha, "run-seed", "COM-02");
    let body = listing(&s);
    assert_eq!(body["machine"]["active_runs"], json!(1), "{body}");
    assert_eq!(
        listed(&body, "beta")["start_blocked"],
        json!(MACHINE_FULL),
        "{body}"
    );
    assert_eq!(
        listed(&body, "alpha")["start_blocked"],
        json!(MACHINE_FULL),
        "{body}"
    );
    assert_eq!(
        send(&s, "GET", "/api/projects/beta/features", b"").1["start_blocked"],
        json!(MACHINE_FULL)
    );

    event(
        &store,
        &seed,
        "run.completed",
        json!({"ending": "review_ready"}),
    );
    assert_eq!(listed(&listing(&s), "beta")["start_blocked"], Value::Null);
    assert_eq!(
        send(&s, "POST", "/api/projects/beta/features/COM-01/runs", b""),
        (202, json!({"run": "run-new"}))
    );
}

#[test]
fn without_runs_settings_the_listing_has_no_machine_line_and_starts_are_free() {
    let s = setup("machine-unset", "");
    let alpha = git_repo(&s, "alpha");
    git_repo(&s, "beta");
    seeded_run(&s, &alpha, "run-seed", "COM-02");
    let body = listing(&s);
    assert_eq!(body["machine"], Value::Null, "{body}");
    assert_eq!(
        listed(&body, "beta")["start_blocked"],
        Value::Null,
        "{body}"
    );
}

#[test]
fn a_paused_runs_resume_is_not_counted_but_a_blocked_runs_is_refused_on_a_full_machine() {
    let s = setup("machine-resume", "[runs]\nmax_active = 1\n");
    let alpha = git_repo(&s, "alpha");
    let beta = git_repo(&s, "beta");
    let (store, paused) = seeded_run(&s, &alpha, "run-seed", "COM-02");
    event(&store, &paused, "run.pause_requested", json!({}));
    event(&store, &paused, "run.paused", json!({}));
    let (_, blocked) = seeded_run(&s, &beta, "run-blocked", "COM-01");
    event(
        &store,
        &blocked,
        "run.completed",
        json!({"ending": "blocked"}),
    );

    assert_eq!(
        send(
            &s,
            "POST",
            "/api/projects/beta/runs/run-blocked/resume",
            b""
        ),
        (409, json!({"error": MACHINE_FULL}))
    );
    assert!(s.launcher.resumed.lock().unwrap().is_empty());
    assert_eq!(
        send(&s, "POST", "/api/projects/alpha/runs/run-seed/resume", b""),
        (202, json!({"run": "run-resumed"}))
    );
}

#[test]
fn under_the_machines_disk_floor_the_listing_shows_the_free_disk_a_resume_is_a_409_and_a_start_waits_first_in_a_paused_queue(
) {
    let s = setup("machine-disk", "[runs]\nmin_free_disk_gb = 15\n");
    let alpha = git_repo(&s, "alpha");
    // A paused run whose worktree is on another filesystem (a tmpfs): its resume measures there.
    let elsewhere =
        std::path::Path::new("/dev/shm").join(format!("orq-machine-disk-{}", std::process::id()));
    let (store, template) = seeded_run(&s, &alpha, "run-template", "COM-03");
    event(
        &store,
        &template,
        "run.completed",
        json!({"ending": "review_ready"}),
    );
    let paused = RunRecord {
        run_id: "run-paused".into(),
        feature_id: "COM-02".into(),
        branch: "orq/run-paused".into(),
        worktree: elsewhere.join("run-paused"),
        ..template
    };
    store.create(&paused).unwrap();
    event(&store, &paused, "stage.started", json!({}));
    event(&store, &paused, "run.pause_requested", json!({}));
    event(&store, &paused, "run.paused", json!({}));
    // SAFETY: the only test in this binary that sets it.
    unsafe { std::env::set_var("ORQ_TEST_FREE_DISK_BYTES", "9800000000") };
    let body = listing(&s);
    let resumed = send(
        &s,
        "POST",
        "/api/projects/alpha/runs/run-paused/resume",
        b"",
    );
    let started = send(&s, "POST", "/api/projects/alpha/features/COM-01/runs", b"");
    unsafe { std::env::remove_var("ORQ_TEST_FREE_DISK_BYTES") };
    assert_eq!(started.0, 202, "{started:?}");
    assert_eq!(started.1["queued"], "queued first", "{started:?}");
    let floor = "(this machine needs 15 GB to start a run)";
    assert!(
        started.1["reason"]
            .as_str()
            .is_some_and(|why| why.contains(floor)),
        "{started:?}"
    );
    assert!(s.launcher.started.lock().unwrap().is_empty());
    let (status, queue) = send(&s, "GET", "/api/projects/alpha/queue", b"");
    assert_eq!(status, 200, "{queue}");
    assert_eq!(queue["queue"]["entries"][0]["feature"], "COM-01", "{queue}");
    assert!(
        queue["queue"]["paused"]
            .as_str()
            .is_some_and(|why| why.contains(floor)),
        "paused as a round would: {queue}"
    );
    assert_eq!(resumed.0, 409, "{resumed:?}");
    let why = resumed.1["error"].as_str().unwrap_or_default();
    assert!(
        why.starts_with("only 9.8 GB free on /dev/shm (this machine needs 15 GB"),
        "measured where the run's worktree is: {why}"
    );
    assert!(s.launcher.resumed.lock().unwrap().is_empty());
    let machine = &body["machine"];
    assert_eq!(
        (
            &machine["max_active_runs"],
            &machine["min_free_disk_gb"],
            &machine["free_disk_gb"]
        ),
        (&Value::Null, &json!(15), &json!(9.8)),
        "{body}"
    );
    let blocked = listed(&body, "alpha")["start_blocked"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(blocked.starts_with("only 9.8 GB free on ") && blocked.ends_with("(this machine needs 15 GB to start a run): free some space, or lower [runs] min_free_disk_gb"), "{body}");
}

#[test]
fn with_only_a_disk_floor_the_listing_still_counts_the_machines_active_runs() {
    let s = setup("machine-disk-only-count", "[runs]\nmin_free_disk_gb = 1\n");
    let alpha = git_repo(&s, "alpha");
    let beta = git_repo(&s, "beta");
    seeded_run(&s, &alpha, "run-a", "COM-01");
    seeded_run(&s, &beta, "run-b", "COM-01");
    let body = listing(&s);
    assert_eq!(
        (
            &body["machine"]["active_runs"],
            &body["machine"]["max_active_runs"]
        ),
        (&json!(2), &Value::Null),
        "{body}"
    );
}
