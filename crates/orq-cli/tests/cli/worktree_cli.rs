//! `orq worktree list --repo <path>` lists the worktrees orq made that runs left behind, and
//! `orq worktree remove --repo <path> <branch> [--yes] [--force]` deletes one with its branch: a merged one
//! with only ignored files after a yes, unmerged work only with --force and its branch name typed back.
//! `orq storage status` counts them.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use orq_orchestrator::{Event, RunRecord, RunStore};
use orq_test_support::git;

use crate::review_report_cli::commit;
use crate::support::{head_of, orq_in, printed};

struct Sandbox {
    home: PathBuf,
    repo: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let home = orq_test_support::process_temp_dir()
            .join(format!("orq-worktree-cli-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        std::fs::write(
            repo.join(".gitignore"),
            ".claude/settings.local.json\n.claude/worktrees/\n",
        )
        .unwrap();
        commit(&repo, "base");
        Sandbox { home, repo }
    }

    fn orq(&self, args: &[&str], stdin: &str) -> Output {
        self.orq_in(&self.home, args, stdin)
    }

    fn orq_in(&self, dir: &Path, args: &[&str], stdin: &str) -> Output {
        let mut child = orq_in(&self.home)
            .current_dir(dir)
            .args(args)
            .env("HOME", &self.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    fn repo_arg(&self) -> &str {
        self.repo.to_str().unwrap()
    }

    /// A worktree on `branch` that run `run_id` made and cleanup kept.
    fn kept(&self, run_id: &str, branch: &str) -> PathBuf {
        let path = self.repo.join(".claude/worktrees").join(branch);
        git(
            &self.repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                path.to_str().unwrap(),
            ],
        );
        let store = RunStore::new(&self.home.join("state/orq"));
        store
            .create(&RunRecord {
                delivery: Default::default(),
                run_id: run_id.to_string(),
                project_id: "p".to_string(),
                feature_id: branch.trim_start_matches("fix--").to_string(),
                remote: "origin".to_string(),
                provider: "github".to_string(),
                target_branch: "main".to_string(),
                base_sha: head_of(&self.repo),
                branch: branch.to_string(),
                worktree: path.clone(),
                repository: String::new(),
                profiles: BTreeMap::new(),
            })
            .unwrap();
        store
            .append_event(&Event {
                schema_version: 1,
                event_id: format!("{run_id}-0"),
                run_id: run_id.to_string(),
                project_id: "p".to_string(),
                feature_id: branch.trim_start_matches("fix--").to_string(),
                kind: "worktree.kept".to_string(),
                stage: Some("cleanup".to_string()),
                attempt: 1,
                occurred_at: "2026-11-16T00:00:00Z".to_string(),
                payload: serde_json::json!({ "worktree": path, "reason": "the worktree has uncommitted changes", "run_succeeded": true }),
            })
            .unwrap();
        path
    }

    /// A kept worktree with one commit `main` does not have.
    fn unmerged(&self, run_id: &str, branch: &str) -> PathBuf {
        let path = self.kept(run_id, branch);
        std::fs::write(path.join("b.txt"), "b\n").unwrap();
        commit(&path, "b");
        path
    }

    /// A kept worktree whose run the person stopped before its first commit.
    fn stopped(&self, run_id: &str, branch: &str) -> PathBuf {
        let path = self.kept(run_id, branch);
        RunStore::new(&self.home.join("state/orq"))
            .append_event(&Event {
                schema_version: 1,
                event_id: format!("{run_id}-1"),
                run_id: run_id.to_string(),
                project_id: "p".to_string(),
                feature_id: branch.trim_start_matches("fix--").to_string(),
                kind: "run.failed".to_string(),
                stage: None,
                attempt: 1,
                occurred_at: "2026-11-16T00:00:01Z".to_string(),
                payload: serde_json::json!({ "reason": "stopped by the user" }),
            })
            .unwrap();
        path
    }

    fn branch_exists(&self, branch: &str) -> bool {
        Command::new("git")
            .arg("-C")
            .arg(&self.repo)
            .args([
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ])
            .output()
            .unwrap()
            .status
            .success()
    }
}

#[test]
fn list_shows_each_kept_worktree_with_its_run_commits_files_and_size() {
    let s = Sandbox::new("list");
    let none = s.orq(&["worktree", "list", "--repo", s.repo_arg()], "");
    assert!(none.status.success(), "{}", printed(&none));
    assert!(
        printed(&none).contains("No kept worktrees"),
        "{}",
        printed(&none)
    );

    let merged = s.kept("run-1", "fix--A");
    std::fs::create_dir_all(merged.join(".claude")).unwrap();
    std::fs::write(merged.join(".claude/settings.local.json"), "{}\n").unwrap();
    s.unmerged("run-2", "fix--B");

    let out = s.orq(&["worktree", "list", "--repo", s.repo_arg()], "");
    let shown = printed(&out);
    assert!(out.status.success(), "{shown}");
    assert!(shown.contains("Kept worktrees: 2"), "{shown}");
    let line_a = shown.lines().find(|l| l.contains("fix--A")).expect(&shown);
    for part in ["run run-1", "completed", "merged", "safe to delete"] {
        assert!(line_a.contains(part), "{part}: {line_a}");
    }
    assert!(
        shown.contains(".claude/settings.local.json (ignored)"),
        "{shown}"
    );
    let line_b = shown.lines().find(|l| l.contains("fix--B")).expect(&shown);
    assert!(
        line_b.contains("1 commit not on main") && line_b.contains("needs --force"),
        "{line_b}"
    );
    assert!(
        shown.contains("kept because the worktree has uncommitted changes"),
        "{shown}"
    );
}

#[test]
fn list_says_a_stopped_run_has_no_commits_yet_and_can_be_resumed() {
    let s = Sandbox::new("resumable-list");
    s.stopped("run-1", "fix--A");

    let shown = printed(&s.orq(&["worktree", "list", "--repo", s.repo_arg()], ""));

    let line = shown.lines().find(|l| l.contains("fix--A")).expect(&shown);
    assert!(
        line.contains("no commits yet") && !line.contains("merged"),
        "{line}"
    );
    assert!(!line.contains("safe to delete"), "{line}");
    assert!(
        shown.contains("can be resumed; deleting it ends that"),
        "{shown}"
    );
}

#[test]
fn removing_a_resumable_worktree_needs_force_and_says_it_ends_the_resume() {
    let s = Sandbox::new("resumable-remove");
    let path = s.stopped("run-1", "fix--A");
    let remove = ["worktree", "remove", "--repo", s.repo_arg(), "fix--A"];

    let refused = s.orq(&remove, "");
    let shown = printed(&refused);
    assert!(
        !refused.status.success()
            && shown.contains("its run can still be resumed; deleting it ends that")
            && shown.contains("--force")
            && !shown.contains("would be lost"),
        "{shown}"
    );

    let forced = [&remove[..], &["--force"]].concat();
    let asked = s.orq(&forced, "n\n");
    let shown = printed(&asked);
    assert!(
        shown.contains(
            "Delete this worktree and its branch? Its run can then no longer be resumed."
        ),
        "{shown}"
    );
    assert!(path.exists() && s.branch_exists("fix--A"), "{shown}");

    let typed = s.orq(&forced, "fix--A\n");
    assert!(typed.status.success(), "{}", printed(&typed));
    assert!(!path.exists() && !s.branch_exists("fix--A"));
}

#[test]
fn remove_deletes_a_merged_worktree_after_a_yes_and_keeps_it_on_a_no() {
    let s = Sandbox::new("remove");
    let path = s.kept("run-1", "fix--A");

    let declined = s.orq(
        &["worktree", "remove", "--repo", s.repo_arg(), "fix--A"],
        "n\n",
    );
    assert!(
        printed(&declined).contains("Delete this worktree and its branch?"),
        "{}",
        printed(&declined)
    );
    assert!(
        !declined.status.success() && path.exists() && s.branch_exists("fix--A"),
        "{}",
        printed(&declined)
    );

    let out = s.orq(
        &["worktree", "remove", "--repo", s.repo_arg(), "fix--A"],
        "y\n",
    );
    assert!(out.status.success(), "{}", printed(&out));
    assert!(
        printed(&out).contains("Deleted fix--A"),
        "{}",
        printed(&out)
    );
    assert!(!path.exists() && !s.branch_exists("fix--A"));
}

#[test]
fn unmerged_work_needs_force_and_its_branch_typed_back_unless_yes() {
    let s = Sandbox::new("force");
    let path = s.unmerged("run-1", "fix--B");

    let refused = s.orq(
        &[
            "worktree",
            "remove",
            "--repo",
            s.repo_arg(),
            "fix--B",
            "--yes",
        ],
        "",
    );
    assert!(!refused.status.success(), "{}", printed(&refused));
    assert!(
        printed(&refused).contains("--force"),
        "{}",
        printed(&refused)
    );
    assert!(path.exists() && s.branch_exists("fix--B"));

    let mistyped = s.orq(
        &[
            "worktree",
            "remove",
            "--repo",
            s.repo_arg(),
            "fix--B",
            "--force",
        ],
        "fix--\n",
    );
    assert!(
        printed(&mistyped).contains("1 commit not on main"),
        "{}",
        printed(&mistyped)
    );
    assert!(
        !mistyped.status.success() && path.exists(),
        "{}",
        printed(&mistyped)
    );

    let typed = s.orq(
        &[
            "worktree",
            "remove",
            "--repo",
            s.repo_arg(),
            "fix--B",
            "--force",
        ],
        "fix--B\n",
    );
    assert!(typed.status.success(), "{}", printed(&typed));
    assert!(!path.exists() && !s.branch_exists("fix--B"));

    let other = s.unmerged("run-2", "fix--C");
    let yes = s.orq(
        &[
            "worktree",
            "remove",
            "--repo",
            s.repo_arg(),
            "fix--C",
            "--force",
            "--yes",
        ],
        "",
    );
    assert!(yes.status.success(), "{}", printed(&yes));
    assert!(!other.exists());
}

#[test]
fn an_unknown_branch_or_a_bad_command_line_is_refused() {
    let s = Sandbox::new("unknown");
    let out = s.orq(
        &[
            "worktree",
            "remove",
            "--repo",
            s.repo_arg(),
            "fix--Nope",
            "--yes",
        ],
        "",
    );
    assert!(!out.status.success());
    assert!(
        printed(&out).contains("no kept worktree"),
        "{}",
        printed(&out)
    );
    let bad = s.orq(&["worktree", "remove", "--repo", s.repo_arg()], "");
    assert_eq!(bad.status.code(), Some(2), "{}", printed(&bad));
    assert!(
        printed(&bad).contains("orq worktree list|remove"),
        "{}",
        printed(&bad)
    );
}

#[test]
fn storage_status_counts_the_kept_worktrees() {
    let s = Sandbox::new("status");
    let none = s.orq(&["storage", "status"], "");
    assert!(
        printed(&none).contains("kept worktrees: none"),
        "{}",
        printed(&none)
    );
    s.kept("run-1", "fix--A");
    s.unmerged("run-2", "fix--B");
    let out = s.orq(&["storage", "status"], "");
    assert!(out.status.success(), "{}", printed(&out));
    let line = printed(&out)
        .lines()
        .find(|l| l.starts_with("kept worktrees:"))
        .map(String::from)
        .expect(&printed(&out));
    assert!(
        line.starts_with("kept worktrees: 2 in 1 project(s)"),
        "{line}"
    );
    assert!(line.contains("orq worktree list --repo"), "{line}");
}

#[test]
fn a_relative_repo_path_lists_and_removes_like_an_absolute_one() {
    let s = Sandbox::new("relative");
    let path = s.kept("run-1", "fix--A");

    let listed = s.orq_in(&s.repo, &["worktree", "list", "--repo", "."], "");
    assert!(
        printed(&listed).contains("fix--A") && printed(&listed).contains("safe to delete"),
        "{}",
        printed(&listed)
    );

    let out = s.orq_in(
        &s.repo,
        &["worktree", "remove", "--repo", ".", "fix--A", "--yes"],
        "",
    );
    assert!(out.status.success(), "{}", printed(&out));
    assert!(!path.exists() && !s.branch_exists("fix--A"));
}
