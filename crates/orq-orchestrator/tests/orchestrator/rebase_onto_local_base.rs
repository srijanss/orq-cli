//! A merge-local run is rebased before its gate onto the local base branch, which other runs
//! merge into, not onto the remote's copy of it.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use orq_core::project_settings::Delivery;
use orq_orchestrator::{rebase_onto_target, RebaseOutcome, RunRecord, RunStore};

use crate::support::{
    add_worktree, clone, commit_file, git, remote_and_clone, run_record, scratch,
};

struct World {
    store: RunStore,
    /// The project's checkout, on `main`: committing here moves the local base branch.
    project: PathBuf,
    /// The run's worktree of the project, on `fix--COM-02` with one commit of its own.
    worktree: PathBuf,
    /// Another clone of the remote, to move the remote's `main`.
    other: PathBuf,
}

fn world(tag: &str, delivery: Delivery, remote_override: Option<&str>) -> World {
    let root = scratch("orq-rebase-local", tag);
    let (remote, project) = remote_and_clone(&root, "project");
    let base = commit_file(&project, "a.txt", "a\n", "base");
    git(&project, &["push", "-q", "origin", "HEAD:main"]);
    let worktree = root.join("worktree");
    add_worktree(&project, "fix--COM-02", &worktree);
    commit_file(&worktree, "mine.txt", "mine\n", "mine");
    let other = root.join("other");
    clone(&remote, &other);

    let store = RunStore::new(&root.join("state"));
    let remote = remote_override.unwrap_or(remote.to_str().unwrap());
    store
        .create(&RunRecord {
            delivery,
            remote: remote.to_string(),
            base_sha: base,
            ..run_record("COM-02", &worktree)
        })
        .unwrap();
    World {
        store,
        project,
        worktree,
        other,
    }
}

/// Commit `file` on the local `main`, as another run's local merge does.
fn advance_local(w: &World, file: &str, content: &str) -> String {
    commit_file(&w.project, file, content, &format!("local {file}"))
}

/// Commit `file` in the other clone and push it to the remote's `main`.
fn advance_remote(w: &World, file: &str, content: &str) -> String {
    let commit = commit_file(&w.other, file, content, &format!("remote {file}"));
    git(&w.other, &["push", "-q", "origin", "HEAD:main"]);
    commit
}

#[test]
fn a_merge_local_run_is_rebased_onto_the_local_base_branch_ahead_of_the_remote() {
    let w = world("ahead", Delivery::MergeLocal, None);
    let local = advance_local(&w, "local.txt", "local\n");

    let outcome = rebase_onto_target(&w.store, "run-1", true).unwrap();

    assert_eq!(
        outcome,
        RebaseOutcome::Rebased {
            target_sha: local.clone()
        }
    );
    assert_eq!(
        git(&w.worktree, &["rev-parse", "HEAD~1"]),
        local,
        "the run's commit sits on local main"
    );
    assert!(w.worktree.join("local.txt").is_file());
    let events = w.store.events("run-1").unwrap();
    // The rebase is a stage around git's work.
    let kinds: Vec<&str> = events.iter().map(|event| event.kind.as_str()).collect();
    assert_eq!(
        kinds,
        ["stage.started", "rebase.completed", "stage.completed"]
    );
    assert_eq!(events[1].payload["target_sha"], local.as_str());
    assert_eq!(events[1].payload["source"], "local");
}

#[test]
fn a_merge_local_run_is_rebased_without_reaching_the_remote() {
    let w = world(
        "noremote",
        Delivery::MergeLocal,
        Some("/nonexistent/orq-remote.git"),
    );
    let local = advance_local(&w, "local.txt", "local\n");

    let outcome = rebase_onto_target(&w.store, "run-1", true).unwrap();

    assert_eq!(outcome, RebaseOutcome::Rebased { target_sha: local });
}

#[test]
fn a_conflict_with_work_merged_into_the_local_base_is_found_before_the_gate() {
    let w = world("conflict", Delivery::MergeLocal, None);
    fs::write(w.worktree.join("a.txt"), "mine\n").unwrap();
    git(&w.worktree, &["commit", "-q", "-am", "edit a"]);
    let local = advance_local(&w, "a.txt", "theirs\n");

    let outcome = rebase_onto_target(&w.store, "run-1", true).unwrap();

    assert!(
        matches!(outcome, RebaseOutcome::Conflict { .. }),
        "{outcome:?}"
    );
    let events = w.store.events("run-1").unwrap();
    let kinds: Vec<&str> = events.iter().map(|event| event.kind.as_str()).collect();
    assert_eq!(
        kinds,
        ["stage.started", "rebase.conflict", "stage.completed"]
    );
    assert_eq!(events[1].payload["files"], serde_json::json!(["a.txt"]));
    assert_eq!(events[1].payload["onto"], local.as_str());
    assert_eq!(events[1].payload["where"], "before_gate");
    assert_eq!(events[1].payload["source"], "local");
}

#[test]
fn a_merge_local_run_takes_none_of_the_remote_commits_when_local_and_remote_diverged() {
    let w = world("diverged", Delivery::MergeLocal, None);
    let local = advance_local(&w, "local.txt", "local\n");
    let remote = advance_remote(&w, "remote.txt", "remote\n");
    git(&w.project, &["fetch", "-q", "origin"]);

    let outcome = rebase_onto_target(&w.store, "run-1", true).unwrap();

    assert_eq!(
        outcome,
        RebaseOutcome::Rebased {
            target_sha: local.clone()
        }
    );
    assert_eq!(git(&w.worktree, &["rev-parse", "HEAD~1"]), local);
    let contains_remote = Command::new("git")
        .arg("-C")
        .arg(&w.worktree)
        .args(["merge-base", "--is-ancestor", &remote, "HEAD"])
        .status()
        .unwrap()
        .success();
    assert!(
        !contains_remote,
        "no remote-only commit is in the run's branch"
    );
    assert!(!w.worktree.join("remote.txt").exists());
}

#[test]
fn a_merge_local_run_whose_local_target_branch_is_missing_stops_naming_the_branch() {
    let w = world("missing", Delivery::MergeLocal, None);
    git(&w.project, &["checkout", "-q", "--detach"]);
    git(&w.project, &["branch", "-q", "-D", "main"]);

    let error = rebase_onto_target(&w.store, "run-1", true)
        .unwrap_err()
        .to_string();

    assert!(error.contains("main"), "{error}");
    assert!(error.contains("local target branch"), "{error}");
    assert!(w.store.events("run-1").unwrap().is_empty());
}

#[test]
fn a_review_run_is_still_rebased_onto_the_remote_target_branch() {
    let w = world("review", Delivery::Review, None);
    advance_local(&w, "local.txt", "local\n");
    let remote = advance_remote(&w, "remote.txt", "remote\n");

    let outcome = rebase_onto_target(&w.store, "run-1", true).unwrap();

    assert_eq!(
        outcome,
        RebaseOutcome::Rebased {
            target_sha: remote.clone()
        }
    );
    assert_eq!(git(&w.worktree, &["rev-parse", "HEAD~1"]), remote);
    assert!(!w.worktree.join("local.txt").exists());
    let events = w.store.events("run-1").unwrap();
    // After the stage's start.
    assert_eq!(events[1].kind, "rebase.completed");
    assert_eq!(events[1].payload["source"], "remote");
}
