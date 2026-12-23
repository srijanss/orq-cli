use std::path::{Path, PathBuf};
use std::process::Output;

use orq_orchestrator::{request_pause, Event, RunRecord, RunStore};
use orq_test_support::git;

use crate::run_pause_command::{event, record, state_home};
use crate::support::{commit, orq_with_state, stderr};

/// A run in `kind`'s state, paused if `pause`, in the repository that is returned last.
pub(crate) fn seed(name: &str, tag: &str, kind: &str, pause: bool) -> (PathBuf, RunStore, PathBuf) {
    let (home, store) = state_home(name, tag);
    let repo = home.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    commit(&repo, "x");
    let wt = repo.join(".claude/worktrees/w1");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "orq/run-1",
            wt.to_str().unwrap(),
        ],
    );
    store
        .create(&RunRecord {
            base_sha: "a".repeat(40),
            ..record(wt)
        })
        .unwrap();
    store.append_event(&event("e0", kind)).unwrap();
    if pause {
        request_pause(&store, "run-1").unwrap();
        assert!(orq_orchestrator::pause_at_boundary(
            &store,
            "run-1",
            &["implement"],
            "gate",
            None,
            None
        )
        .unwrap());
    }
    (home, store, repo)
}

fn resume(home: &Path, repo: &Path) -> Output {
    let repo = repo.to_str().unwrap();
    orq_with_state(home, &["run", "resume", "run-1", "--yes", "--repo", repo])
}

#[test]
fn without_confirmation_or_for_a_run_that_is_not_paused_nothing_changes() {
    let (home, store, repo) = seed("orq-resume-cmd", "noyes", "stage.started", true);
    let before = store.events("run-1").unwrap().len();
    let out = orq_with_state(
        &home,
        &["run", "resume", "run-1", "--repo", repo.to_str().unwrap()],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--yes"));
    assert_eq!(store.events("run-1").unwrap().len(), before);

    let (home, store, repo) = seed("orq-resume-cmd", "running", "stage.started", false);
    let out = resume(&home, &repo);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("only a paused run"));
    assert_eq!(store.events("run-1").unwrap().len(), 1);
}

#[test]
fn an_invalid_checkpoint_is_refused_with_the_reason_and_the_run_stays_paused() {
    let (home, store, repo) = seed("orq-resume-cmd", "moved", "stage.started", true);
    commit(&store.load("run-1").unwrap().worktree, "y");
    let before = store.events("run-1").unwrap().len();
    let out = resume(&home, &repo);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("HEAD moved"));
    assert_eq!(store.events("run-1").unwrap().len(), before);
}

#[test]
fn a_paused_run_that_a_later_run_of_the_feature_superseded_is_refused() {
    let (home, store, repo) = seed("orq-resume-cmd", "stale", "stage.started", true);
    let mut later = store.load("run-1").unwrap();
    later.run_id = "run-2".into();
    later.branch = "orq/run-2".into();
    store.create(&later).unwrap();
    store
        .append_event(&Event {
            run_id: "run-2".into(),
            occurred_at: "2026-11-02T11:00:00Z".into(),
            ..event("e1", "stage.started")
        })
        .unwrap();
    let out = resume(&home, &repo);
    assert!(!out.status.success());
    let stderr = stderr(&out);
    assert!(stderr.contains("run-2"), "{stderr}");
}
