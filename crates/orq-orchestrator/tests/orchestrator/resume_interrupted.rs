use std::path::{Path, PathBuf};
use std::process::Command;

use orq_orchestrator::{plan_resume, record_launch, RunRecord, RunStore};

use crate::support::{add_run_worktree, init_repo, run_record, scratch};

/// A repository with a run that was launched by `pid` and never recorded an ending.
fn launched_run(tag: &str, pid: u32) -> (RunStore, PathBuf) {
    let root = scratch("orq-resume-interrupted", tag);
    let repo = root.join("repo");
    let base_sha = init_repo(&repo);
    let worktree = add_run_worktree(&repo, "fix--COM-02");
    let store = RunStore::new(&root.join("state"));
    let record = RunRecord {
        base_sha,
        repository: "https://github.example/o/r".into(),
        ..run_record("COM-02", worktree)
    };
    store.create(&record).unwrap();
    record_launch(&store, "run-1", pid, Path::new("/tmp/x.log")).unwrap();
    (store, repo)
}

/// The pid of a process that has already exited.
fn dead_pid() -> u32 {
    let mut child = Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    pid
}

#[test]
fn a_run_killed_while_running_is_resumable() {
    let (store, repo) = launched_run("killed", dead_pid());
    let plan = plan_resume(&store, &repo, "repo-1", "COM-02");
    if !Path::new("/proc/self").exists() {
        // Without procfs liveness is unknown, which must read as alive: refuse rather than take over.
        let reason = plan.expect_err("liveness is unknown without procfs");
        assert!(reason.contains("may still be running"), "{reason}");
        return;
    }
    let plan = plan.expect("a run whose process is gone can be resumed");
    assert_eq!(plan.from.run_id, "run-1");
}

#[test]
fn a_run_whose_process_is_still_alive_is_not_resumable() {
    let (store, repo) = launched_run("alive", std::process::id());
    let reason =
        plan_resume(&store, &repo, "repo-1", "COM-02").expect_err("its process is still running");
    assert!(reason.contains("may still be running"), "{reason}");
}

#[test]
fn a_dead_owner_is_resumable_and_a_live_one_refused_whatever_the_platform() {
    let (store, repo) = launched_run("injected", 4242);
    let members = ["COM-02".to_string()];
    let reason =
        orq_orchestrator::plan_group_resume_with(&store, &repo, "repo-1", &members, &|_, _| true)
            .expect_err("a live owner is not taken over");
    assert!(reason.contains("may still be running"), "{reason}");
    let plan =
        orq_orchestrator::plan_group_resume_with(&store, &repo, "repo-1", &members, &|_, _| false)
            .expect("a dead owner is resumable");
    assert_eq!(plan.from.run_id, "run-1");
}
