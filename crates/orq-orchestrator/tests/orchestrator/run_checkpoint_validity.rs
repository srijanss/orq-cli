use std::path::{Path, PathBuf};

use orq_orchestrator::{pause_at_boundary, request_pause, validate_checkpoint, RunStore};

use crate::support::{add_worktree, append_event, git, implementing_run, init_repo, scratch};

fn paused(tag: &str) -> (RunStore, PathBuf, PathBuf) {
    let root = scratch("orq-ckpt", tag);
    let repo = root.join("repo");
    init_repo(&repo);
    let wt = repo.join(".claude").join("worktrees").join("w1");
    add_worktree(&repo, "orq/run-1", &wt);
    let store = implementing_run(&root, &wt);
    request_pause(&store, "run-1").unwrap();
    assert!(pause_at_boundary(&store, "run-1", &["implement"], "gate", None, None).unwrap());
    (store, repo, wt)
}

#[test]
fn an_untouched_paused_run_has_a_valid_checkpoint() {
    let (store, repo, _) = paused("ok");
    let checkpoint = validate_checkpoint(&store, &repo, "run-1").unwrap();
    assert_eq!(checkpoint.next_stage.as_deref(), Some("gate"));
}

#[test]
fn a_changed_checkout_is_refused_with_the_reason() {
    let (store, repo, wt) = paused("moved");
    git(&wt, &["commit", "-q", "--allow-empty", "-m", "later"]);
    assert!(validate_checkpoint(&store, &repo, "run-1")
        .unwrap_err()
        .contains("HEAD moved"));

    let (store, repo, wt) = paused("rebase");
    let git_dir = git(&wt, &["rev-parse", "--path-format=absolute", "--git-dir"]);
    std::fs::create_dir(Path::new(&git_dir).join("rebase-merge")).unwrap();
    assert!(validate_checkpoint(&store, &repo, "run-1")
        .unwrap_err()
        .contains("rebase"));

    let (store, repo, wt) = paused("gone");
    git(
        &repo,
        &["worktree", "remove", "--force", wt.to_str().unwrap()],
    );
    assert!(validate_checkpoint(&store, &repo, "run-1")
        .unwrap_err()
        .contains("no longer exists"));

    let (store, repo, wt) = paused("branch");
    git(&wt, &["checkout", "-q", "--detach"]);
    assert!(validate_checkpoint(&store, &repo, "run-1")
        .unwrap_err()
        .contains("not on the branch"));
}

#[test]
fn only_a_paused_run_can_be_validated() {
    let (store, repo, _) = paused("phase");
    assert!(validate_checkpoint(&store, &repo, "nope").is_err());
    append_event(&store, "run-1", "run.resumed", serde_json::json!({}));
    assert!(validate_checkpoint(&store, &repo, "run-1")
        .unwrap_err()
        .contains("only a paused run"));
}

#[test]
fn a_paused_run_with_a_valid_checkpoint_can_be_planned_for_resume_and_is_then_superseded() {
    let (store, repo, _wt) = paused("plan");
    let plan = orq_orchestrator::plan_group_resume(&store, &repo, "p", &["F".to_string()]).unwrap();
    assert_eq!(plan.from.run_id, "run-1");
    orq_orchestrator::supersede_resumed(&store, &plan.from, "run-2").unwrap();
    let events = store.events("run-1").unwrap();
    assert_eq!(
        orq_orchestrator::summarize_run(&events).phase,
        orq_orchestrator::RunPhase::Completed
    );

    // A checkout that moved is refused, and the run stays paused.
    let (store, repo, wt2) = paused("plan-moved");
    git(&wt2, &["commit", "-q", "--allow-empty", "-m", "later"]);
    let err =
        orq_orchestrator::plan_group_resume(&store, &repo, "p", &["F".to_string()]).unwrap_err();
    assert!(err.contains("HEAD moved"), "{err}");
    assert_eq!(
        orq_orchestrator::summarize_run(&store.events("run-1").unwrap()).phase,
        orq_orchestrator::RunPhase::Paused
    );
}
