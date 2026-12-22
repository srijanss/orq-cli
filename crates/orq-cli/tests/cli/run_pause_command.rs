use std::collections::BTreeMap;
use std::path::PathBuf;

use orq_orchestrator::{Event, RunRecord, RunStore};

use crate::support::{orq_with_state, stderr, text};

/// A state folder of this test's own, not yet there, and the runs in it.
pub(crate) fn state_home(name: &str, tag: &str) -> (PathBuf, RunStore) {
    let home =
        orq_test_support::process_temp_dir().join(format!("{name}-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let store = RunStore::new(&home.join("orq"));
    (home, store)
}

/// The record of `run-1`, which works on the feature F in `worktree`.
pub(crate) fn record(worktree: PathBuf) -> RunRecord {
    RunRecord {
        delivery: Default::default(),
        run_id: "run-1".into(),
        project_id: "p".into(),
        feature_id: "F".into(),
        remote: "origin".into(),
        provider: "github".into(),
        target_branch: "main".into(),
        base_sha: "abc".into(),
        branch: "orq/run-1".into(),
        worktree,
        repository: String::new(),
        profiles: BTreeMap::new(),
    }
}

/// An event of `run-1`'s implement stage.
pub(crate) fn event(id: &str, kind: &str) -> Event {
    Event {
        schema_version: 1,
        event_id: id.into(),
        run_id: "run-1".into(),
        project_id: "p".into(),
        feature_id: "F".into(),
        kind: kind.into(),
        stage: Some("implement".into()),
        attempt: 1,
        occurred_at: "2026-11-02T10:00:00Z".into(),
        payload: serde_json::json!({}),
    }
}

fn seed(tag: &str, first: &Event) -> (PathBuf, RunStore) {
    let (home, store) = state_home("orq-run-pause", tag);
    store.create(&record("/tmp/w".into())).unwrap();
    store.append_event(first).unwrap();
    (home, store)
}

#[test]
fn pausing_a_running_run_records_the_request() {
    let (home, store) = seed("ok", &event("e0", "stage.started"));
    let out = orq_with_state(&home, &["run", "pause", "run-1"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(text(&out.stdout).contains("Pause requested"));
    assert!(store
        .events("run-1")
        .unwrap()
        .iter()
        .any(|e| e.kind == "run.pause_requested"));
}

#[test]
fn pausing_a_finished_or_unknown_run_is_refused_and_records_nothing() {
    let failed = Event {
        payload: serde_json::json!({"reason": "x"}),
        ..event("e0", "run.failed")
    };
    let (home, store) = seed("failed", &failed);
    let out = orq_with_state(&home, &["run", "pause", "run-1"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("only a running run can be paused"));
    assert_eq!(store.events("run-1").unwrap().len(), 1);

    for args in [&["run", "pause", "../x"][..], &["run", "pause"][..]] {
        assert!(!orq_with_state(&home, args).status.success(), "{args:?}");
    }
}
