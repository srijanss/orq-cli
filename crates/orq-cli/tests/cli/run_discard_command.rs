use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use orq_orchestrator::{Event, RunRecord, RunStore};
use orq_test_support::{git, GitFixture};

use crate::run_pause_command::{self, record, state_home};
use crate::support::{head_of, orq_with_state, text};

fn event(kind: &str) -> Event {
    Event {
        stage: None,
        ..run_pause_command::event(&format!("e-{kind}"), kind)
    }
}

struct Seeded {
    home: PathBuf,
    store: RunStore,
    repo: GitFixture,
    worktree: PathBuf,
}

fn seed(tag: &str, ending: Option<&str>) -> Seeded {
    let (home, store) = state_home("orq-run-discard", tag);
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree("orq-run-1");
    std::fs::write(worktree.join("scratch.txt"), "uncommitted work\n").unwrap();
    let current_branch = git(repo.root(), &["symbolic-ref", "--short", "HEAD"]);
    store
        .start_run(&RunRecord {
            target_branch: current_branch.trim().into(),
            branch: "orq-run-1".into(),
            ..record(worktree.clone())
        })
        .unwrap();
    store.append_event(&event("stage.started")).unwrap();
    if let Some(kind) = ending {
        store.append_event(&event(kind)).unwrap();
    }
    let logs = home.join("orq").join("logs").join("run-1");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(logs.join("runner.log"), "log\n").unwrap();
    Seeded {
        home,
        store,
        repo,
        worktree,
    }
}

impl Seeded {
    /// `orq run discard run-1 <extra> --repo <repo>`
    fn discard(&self, extra: &[&str]) -> Output {
        let repo = ["--repo", self.repo.root().to_str().unwrap()];
        orq_with_state(
            &self.home,
            &[&["run", "discard", "run-1"], extra, &repo].concat(),
        )
    }
}

/// Commits `count` new files on the worktree's branch and returns the last commit's SHA.
fn commit_ahead(worktree: &Path, count: usize) -> String {
    for n in 0..count {
        std::fs::write(worktree.join(format!("ahead-{n}.txt")), "committed work\n").unwrap();
        git(worktree, &["add", "."]);
        git(
            worktree,
            &[
                "-c",
                "user.name=Orq Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--quiet",
                "--no-verify",
                "-m",
                &format!("ahead {n}"),
            ],
        );
    }
    head_of(worktree)
}

fn branch_exists(repo: &Path, branch: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .status()
        .unwrap()
        .success()
}

#[test]
fn discarding_a_failed_run_removes_its_record_logs_worktree_branch_and_lock() {
    let s = seed("failed", Some("run.failed"));

    let dry = s.discard(&[]);
    assert!(!dry.status.success(), "without --yes nothing is discarded");
    assert!(s.worktree.exists() && s.store.load("run-1").is_ok());
    std::fs::remove_file(s.worktree.join("scratch.txt")).unwrap();

    let out = s.discard(&["--yes"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(!s.worktree.exists(), "worktree removed");
    assert!(!branch_exists(s.repo.root(), "orq-run-1"), "branch removed");
    assert!(s.store.load("run-1").is_err(), "record removed");
    assert!(
        !s.home.join("orq").join("logs").join("run-1").exists(),
        "logs removed"
    );
    assert_eq!(
        s.store.active_run("p", "F").unwrap(),
        None,
        "feature lock released"
    );
}

#[test]
fn a_run_that_is_not_failed_or_a_bad_argument_discards_nothing() {
    let s = seed("running", None);
    let repo = s.repo.root().to_str().unwrap();
    for args in [
        vec!["run", "discard", "run-1", "--yes", "--repo", repo],
        vec!["run", "discard", "no-such-run", "--yes", "--repo", repo],
        vec!["run", "discard", "../x", "--yes", "--repo", repo],
        vec!["run", "discard", "--yes", "--repo", repo],
    ] {
        assert!(!orq_with_state(&s.home, &args).status.success(), "{args:?}");
    }
    assert!(s.worktree.exists() && branch_exists(s.repo.root(), "orq-run-1"));
    assert!(s.store.load("run-1").is_ok());
    assert_eq!(
        s.store.active_run("p", "F").unwrap().as_deref(),
        Some("run-1")
    );
}

#[test]
fn discard_keep_a_paused_run_with_uncommitted_work_is_discarded_and_says_where_its_worktree_was_kept(
) {
    let s = seed("paused-dirty", Some("run.pause_requested"));
    s.store.append_event(&event("run.paused")).unwrap();

    let out = s.discard(&["--yes"]);

    assert!(out.status.success(), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        stdout.contains("Discarded run run-1.")
            && stdout.contains(&format!("kept {}", s.worktree.display())),
        "{stdout}"
    );
    assert!(s.worktree.join("scratch.txt").exists() && branch_exists(s.repo.root(), "orq-run-1"));
    assert!(s.store.load("run-1").is_err());
    assert_eq!(s.store.active_run("p", "F").unwrap(), None);
}

#[test]
fn discard_ahead_a_clean_worktree_whose_branch_has_commits_names_them_before_and_after_the_discard()
{
    let s = seed("ahead", Some("run.failed"));
    std::fs::remove_file(s.worktree.join("scratch.txt")).unwrap();
    let last = commit_ahead(&s.worktree, 2);

    let dry = s.discard(&[]);
    let stderr = text(&dry.stderr);
    assert!(
        !dry.status.success() && stderr.contains("2 commits"),
        "{stderr}"
    );

    let out = s.discard(&["--yes"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        stdout.contains("2 commits") && stdout.contains(&last),
        "{stdout}"
    );
    assert!(!branch_exists(s.repo.root(), "orq-run-1"));
}

#[test]
fn discard_ahead_one_commit_is_named_in_the_singular_and_a_branch_already_on_the_target_gets_no_warning(
) {
    let s = seed("ahead-one", Some("run.failed"));
    std::fs::remove_file(s.worktree.join("scratch.txt")).unwrap();
    let last = commit_ahead(&s.worktree, 1);
    let dry = s.discard(&[]);
    let stderr = text(&dry.stderr);
    assert!(
        stderr.contains("1 commit not on the target branch"),
        "{stderr}"
    );
    let out = s.discard(&["--yes"]);
    let stdout = text(&out.stdout);
    assert!(
        stdout.contains("1 commit not on the target branch") && stdout.contains(&last),
        "{stdout}"
    );

    let s = seed("ahead-none", Some("run.failed"));
    std::fs::remove_file(s.worktree.join("scratch.txt")).unwrap();
    let dry = s.discard(&[]);
    let stderr = text(&dry.stderr);
    assert!(
        !dry.status.success() && !stderr.contains("not on the target branch"),
        "{stderr}"
    );
    let out = s.discard(&["--yes"]);
    let stdout = text(&out.stdout);
    assert!(
        out.status.success() && !stdout.contains("not on the target branch"),
        "{stdout}"
    );
}
