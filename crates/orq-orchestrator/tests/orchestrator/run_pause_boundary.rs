use std::path::PathBuf;

use orq_orchestrator::{
    latest_checkpoint, pause_at_boundary, request_pause, summarize_run, RunPhase, RunStore,
};

use crate::support::{implementing_run, init_repo, scratch};

fn setup(tag: &str) -> (RunStore, PathBuf) {
    let root = scratch("orq-pause-bnd", tag);
    let repo = root.join("wt");
    init_repo(&repo);
    (implementing_run(&root, &repo), repo)
}

#[test]
fn without_a_request_the_boundary_does_nothing() {
    let (store, _) = setup("none");
    assert!(!pause_at_boundary(&store, "run-1", &["implement"], "gate", None, None).unwrap());
    assert_eq!(store.events("run-1").unwrap().len(), 1);
}

#[test]
fn a_requested_pause_records_a_checkpoint_and_pauses_at_the_boundary() {
    let (store, _) = setup("req");
    request_pause(&store, "run-1").unwrap();
    assert!(
        pause_at_boundary(&store, "run-1", &["implement", "gate"], "push", None, None).unwrap()
    );
    let events = store.events("run-1").unwrap();
    assert_eq!(summarize_run(&events).phase, RunPhase::Paused);
    let checkpoint = latest_checkpoint(&store, "run-1").unwrap().unwrap();
    assert_eq!(checkpoint.completed_stages, ["implement", "gate"]);
    assert_eq!(checkpoint.next_stage.as_deref(), Some("push"));
    assert_eq!(checkpoint.head_sha.len(), 40);
    // Already paused: a second boundary call is a no-op.
    assert!(!pause_at_boundary(&store, "run-1", &["implement"], "push", None, None).unwrap());
}

#[test]
fn pausing_one_run_leaves_another_run_unchanged() {
    let (store, _) = setup("iso");
    let mut other = store.load("run-1").unwrap();
    other.run_id = "run-2".into();
    other.branch = "orq/run-2".into();
    store.create(&other).unwrap();
    let before = store.events("run-2").unwrap().len();
    request_pause(&store, "run-1").unwrap();
    assert!(pause_at_boundary(&store, "run-1", &["implement"], "gate", None, None).unwrap());
    assert_eq!(store.events("run-2").unwrap().len(), before);
    assert_eq!(
        summarize_run(&store.events("run-2").unwrap()).phase,
        RunPhase::Running
    );
    assert!(latest_checkpoint(&store, "run-2").unwrap().is_none());
    assert!(!pause_at_boundary(&store, "run-2", &["implement"], "gate", None, None).unwrap());
}
