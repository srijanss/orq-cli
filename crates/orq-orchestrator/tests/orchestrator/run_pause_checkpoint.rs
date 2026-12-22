use std::path::PathBuf;

use orq_orchestrator::{latest_checkpoint, record_checkpoint, Checkpoint, RunRecord, RunStore};

use crate::support::stored_run;

const WORKTREE: &str = "/repo/.claude/worktrees/fix--COM-02";

fn store(tag: &str) -> (RunStore, RunRecord) {
    stored_run("orq-pause-cp", tag, WORKTREE)
}

fn checkpoint(head: &str) -> Checkpoint {
    Checkpoint {
        completed_stages: vec!["implement".into(), "gate".into()],
        next_stage: Some("rebase".into()),
        branch: "fix--COM-02".into(),
        worktree: PathBuf::from(WORKTREE),
        head_sha: head.into(),
        push_ref: None,
        review_request_ref: None,
    }
}

#[test]
fn a_checkpoint_is_stored_with_the_run_and_read_back_unchanged() {
    let (store, _) = store("roundtrip");
    assert_eq!(latest_checkpoint(&store, "run-1").unwrap(), None);
    let mut cp = checkpoint(&"b".repeat(40));
    cp.push_ref = Some("refs/heads/fix--COM-02".into());
    cp.review_request_ref = Some("https://github.example/o/r/pull/7".into());
    record_checkpoint(&store, "run-1", &cp).unwrap();
    assert_eq!(latest_checkpoint(&store, "run-1").unwrap(), Some(cp));
}

#[test]
fn the_latest_checkpoint_wins_and_an_unknown_run_is_an_error() {
    let (store, _) = store("latest");
    record_checkpoint(&store, "run-1", &checkpoint(&"b".repeat(40))).unwrap();
    record_checkpoint(&store, "run-1", &checkpoint(&"c".repeat(40))).unwrap();
    assert_eq!(
        latest_checkpoint(&store, "run-1")
            .unwrap()
            .unwrap()
            .head_sha,
        "c".repeat(40)
    );
    assert!(record_checkpoint(&store, "nope", &checkpoint("x")).is_err());
}
