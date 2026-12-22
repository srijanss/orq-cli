//! `orq run --check`: every check a launch makes, and nothing started.

use std::path::{Path, PathBuf};

use orq_orchestrator::{RunRecord, RunStore};
use orq_test_support::{git, process_temp_dir, write_ledger, GitFixture, LedgerEntry};

use crate::support::{commit, project_id, run_in as run, state_is_empty, stderr, text};

/// Where orq keeps its folders in the test `tag`.
fn home(tag: &str) -> PathBuf {
    let home = process_temp_dir().join(format!("orq-run-check-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("state")).unwrap();
    home
}

/// Records `run_id`, a run in progress of COM-02, in the state folder of `home`.
fn active_run(repo: &GitFixture, home: &Path, run_id: &str) -> RunStore {
    let store = RunStore::new(&home.join("state/orq"));
    store
        .start_run(&RunRecord {
            delivery: Default::default(),
            run_id: run_id.into(),
            project_id: project_id(repo.root()),
            feature_id: "COM-02".into(),
            remote: "origin".into(),
            provider: "github".into(),
            target_branch: "main".into(),
            base_sha: "abc".into(),
            branch: format!("orq/{run_id}"),
            worktree: PathBuf::from("/tmp/w"),
            repository: String::new(),
            profiles: Default::default(),
        })
        .unwrap();
    store
}

/// A repository whose `origin` names a forge a run could open its review on.
fn forge_repo() -> GitFixture {
    let repo = GitFixture::new();
    git(
        repo.root(),
        &["remote", "add", "origin", "git@github.com:o/r.git"],
    );
    repo
}

#[test]
fn a_check_of_a_feature_that_may_start_says_ready_and_starts_nothing() {
    let repo = forge_repo();
    write_ledger(repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    let home = home("ready");

    let output = run(repo.root(), &home, &["--feature", "COM-01", "--check"]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(text(&output.stdout), "state: ready\n");
    assert!(state_is_empty(&home), "nothing was recorded");
    assert_eq!(
        git(repo.root(), &["worktree", "list"]).lines().count(),
        1,
        "no worktree was made"
    );
}

#[test]
fn a_check_refuses_like_a_launch_would_a_feature_that_may_not_start_is_busy_or_badly_asked_for() {
    let repo = forge_repo();
    write_ledger(
        repo.root(),
        &[
            LedgerEntry::new("COM-01", "completed"),
            LedgerEntry::new("COM-02", "pending"),
        ],
    );
    let home = home("refused");

    let ineligible = run(repo.root(), &home, &["--feature", "COM-01", "--check"]);
    assert_eq!(
        ineligible.status.code(),
        Some(20),
        "{}",
        stderr(&ineligible)
    );
    for flags in [
        &["--feature", "COM-02", "--check", "--detach"][..],
        &["--feature", "COM-02", "--check", "--run-id", "run-1"][..],
    ] {
        let output = run(repo.root(), &home, flags);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{flags:?}: {}",
            stderr(&output)
        );
    }
    assert!(state_is_empty(&home), "nothing was recorded");

    let store = active_run(&repo, &home, "run-active");

    let busy = run(repo.root(), &home, &["--feature", "COM-02", "--check"]);
    assert_eq!(busy.status.code(), Some(22), "{}", stderr(&busy));
    assert!(
        stderr(&busy).contains("already has an active run: run-active"),
        "{}",
        stderr(&busy)
    );
    assert_eq!(store.run_ids().unwrap(), ["run-active"]);
}

#[test]
fn a_check_refuses_what_the_run_itself_would_refuse_before_it_starts() {
    let repo = forge_repo();
    git(repo.root(), &["remote", "add", "nowhere", "/no/such/forge"]);
    write_ledger(
        repo.root(),
        &[
            LedgerEntry::new("COM-01", "pending"),
            LedgerEntry::new("COM-02", "pending"),
        ],
    );
    let home = home("run-refuses");

    for (flags, reason) in [
        (
            &["--feature", "COM-01", "--check", "--resume", "--publish"][..],
            "--resume and --publish cannot be combined",
        ),
        (
            &["--feature", "COM-01", "--check", "--resume"][..],
            "COM-01",
        ),
        (
            &["--feature", "COM-01", "--check", "--remote", "nowhere"][..],
            "NoHost",
        ),
    ] {
        let output = run(repo.root(), &home, flags);
        assert_eq!(
            output.status.code(),
            Some(1),
            "{flags:?}: {}",
            stderr(&output)
        );
        assert!(
            !text(&output.stdout).contains("ready"),
            "{flags:?}: {}",
            text(&output.stdout)
        );
        assert!(
            stderr(&output).contains(reason),
            "{flags:?}: {}",
            stderr(&output)
        );
    }
    assert!(state_is_empty(&home), "nothing was recorded");
    assert_eq!(
        git(repo.root(), &["worktree", "list"]).lines().count(),
        1,
        "no worktree was made"
    );
}

#[test]
fn a_check_of_a_group_is_busy_when_a_later_member_has_an_active_run() {
    let repo = forge_repo();
    write_ledger(
        repo.root(),
        &[
            LedgerEntry::new("COM-01", "pending"),
            LedgerEntry::new("COM-02", "pending"),
        ],
    );
    let home = home("group-busy");
    let store = active_run(&repo, &home, "run-later");

    let busy = run(repo.root(), &home, &["--group", "COM-01,COM-02", "--check"]);

    assert_eq!(busy.status.code(), Some(22), "{}", stderr(&busy));
    assert!(
        stderr(&busy).contains("COM-02") && stderr(&busy).contains("run-later"),
        "{}",
        stderr(&busy)
    );
    assert_eq!(store.run_ids().unwrap(), ["run-later"]);
}

/// The run branches from the local target, so commits its remote lacks go out with its review: a check
/// says so, and still says ready. A local target its remote already has says nothing more.
#[test]
fn a_check_warns_when_the_local_target_has_commits_its_remote_does_not() {
    let repo = forge_repo();
    write_ledger(repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    git(repo.root(), &["branch", "-M", "main"]);
    git(
        repo.root(),
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );
    let home = home("ahead");

    let even = run(repo.root(), &home, &["--feature", "COM-01", "--check"]);
    assert_eq!(even.status.code(), Some(0), "{}", stderr(&even));
    assert_eq!(stderr(&even), "", "nothing to warn about");

    commit(repo.root(), "one");
    commit(repo.root(), "two");
    let ahead = run(repo.root(), &home, &["--feature", "COM-01", "--check"]);
    assert_eq!(ahead.status.code(), Some(0), "{}", stderr(&ahead));
    assert_eq!(text(&ahead.stdout), "state: ready\n");
    assert_eq!(stderr(&ahead), "orq: warning: main has 2 commits origin/main does not; the run starts from main with them, and its review carries them too\n");
    assert!(state_is_empty(&home), "nothing was recorded");
}

#[test]
fn a_check_counts_a_single_local_commit_as_one() {
    let repo = forge_repo();
    write_ledger(repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    git(repo.root(), &["branch", "-M", "main"]);
    git(
        repo.root(),
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );
    commit(repo.root(), "one");
    let ahead = run(
        repo.root(),
        &home("one-ahead"),
        &["--feature", "COM-01", "--check"],
    );
    assert_eq!(stderr(&ahead), "orq: warning: main has 1 commit origin/main does not; the run starts from main with them, and its review carries them too\n");
}

/// A publish delivers the checked-out branch, not a branch from the remote's target, so a ready check of
/// one is not warned about commits only the local target has. (A resume, which carries on the run's own
/// branch, is held to the same rule by `run_branches_from_the_remote_target` in main.rs.)
#[test]
fn a_check_of_a_publish_is_not_warned_about_the_local_target() {
    let repo = forge_repo();
    write_ledger(repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    git(repo.root(), &["branch", "-M", "main"]);
    git(
        repo.root(),
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );
    commit(repo.root(), "one");
    let checked = run(
        repo.root(),
        &home("publish"),
        &["--feature", "COM-01", "--publish", "--check"],
    );
    assert_eq!(checked.status.code(), Some(0), "{}", stderr(&checked));
    assert_eq!(text(&checked.stdout), "state: ready\n");
    assert_eq!(stderr(&checked), "", "no warning");
}
