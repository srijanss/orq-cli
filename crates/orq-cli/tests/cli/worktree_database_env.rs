use std::path::{Path, PathBuf};
use std::process::Output;

use orq_test_support::{git, write_executable, write_ledger, FakeAgent, LedgerEntry};

use crate::support::{
    agent_script, committing_agent, github, head_of, path_with, printed, stderr, text, World,
    PR_URL,
};

fn world(tag: &str) -> World {
    let w = World::new("orq-worktree-db-env", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    w
}

/// Runs `orq run` with the `claude` in the world's `bin`.
fn orq_run(w: &World, extra: &[&str]) -> Output {
    let provider = github().build();
    let path = path_with(&[w.base.join("bin"), provider.bin_dir()]);
    w.run_feature(&path, "COM-01")
        .arg("--no-ci-check")
        .args(extra)
        .output()
        .unwrap()
}

/// Runs `orq run` with a `claude` that appends the database name it was started with to `agent-seen`
/// (the first line is the implement session), then behaves as `agent`.
fn run(w: &World, agent: &FakeAgent) -> Output {
    let first = format!(
        "printf '%s\\n' \"$DB_NAME\" >> '{}'",
        w.base.join("agent-seen").display()
    );
    agent_script(&w.base.join("bin/claude"), &first, agent);
    orq_run(w, &[])
}

#[test]
fn setup_the_agent_and_the_gate_all_see_the_databases_named_for_the_runs_branch() {
    let w = world("all");
    std::fs::write(w.repo.root().join(".env"), "DB_NAME=shop\nSECRET=hunter2\n").unwrap();
    let (setup_seen, agent_seen, gate_seen) = (
        w.base.join("setup-seen"),
        w.base.join("agent-seen"),
        w.base.join("gate-seen"),
    );
    w.run_settings(&format!(
        "setup = [[\"sh\", \"-c\", \"printf %s \\\"$DB_NAME\\\" > {}\"]]\ngate = [\"sh\", \"-c\", \"printf %s \\\"$DB_NAME\\\" > {}\"]\n",
        setup_seen.display(),
        gate_seen.display()
    ));

    let out = run(&w, &committing_agent());

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    for (what, file) in [
        ("setup", &setup_seen),
        ("the agent", &agent_seen),
        ("the gate", &gate_seen),
    ] {
        let seen = std::fs::read_to_string(file).unwrap_or_default();
        assert_eq!(seen.lines().next(), Some("shop_fix_com_01"), "{what}");
    }
    let stdout = text(&out.stdout);
    assert!(
        !stdout.contains("hunter2"),
        "no other value of the dotenv file is shown: {stdout}"
    );
}

/// Writes the `claude` for a world whose gate is red until `fixed` exists. A fix session (asked about
/// the failed gate) must be headless (`-p`); it records the database it saw, creates `fixed`, and
/// commits it only if `commit`. Any other session behaves as `agent`.
fn fixing_claude(w: &World, agent: &FakeAgent, fix_seen: &Path, commit: bool) {
    let commit = if commit {
        "git add fixed; git -c user.name=t -c user.email=t@example.invalid commit -q -m 'fix: repair the gate'; "
    } else {
        ""
    };
    let first = format!(
        "case \"$*\" in *'local gate failed'*) case \" $* \" in *' -p '*) ;; *) exit 3;; esac; printf '%s\\n' \"$DB_NAME\" >> '{}'; touch fixed; {commit}exit 0;; esac\n[ -e '{implemented}' ] && exit 0\n: > '{implemented}'",
        fix_seen.display(),
        implemented = w.base.join("implemented").display(),
    );
    agent_script(&w.base.join("bin/claude"), &first, agent);
}

/// A world whose gate records the database it sees on every run and is red until `fixed` exists.
fn red_gate_world(tag: &str) -> (World, PathBuf, PathBuf) {
    let w = world(tag);
    std::fs::write(w.repo.root().join(".env"), "DB_NAME=shop\n").unwrap();
    let (gate_seen, fix_seen) = (w.base.join("gate-seen"), w.base.join("fix-seen"));
    w.run_settings(&format!(
        "gate = [\"sh\", \"-c\", \"printf '%s\\\\n' \\\"$DB_NAME\\\" >> {}; test -f fixed\"]\n",
        gate_seen.display()
    ));
    (w, gate_seen, fix_seen)
}

#[test]
fn a_red_gate_starts_a_headless_fix_session_and_both_it_and_the_rerun_gate_see_the_run_environment()
{
    let (w, gate_seen, fix_seen) = red_gate_world("gate-fix");
    let agent = committing_agent();
    fixing_claude(&w, &agent, &fix_seen, true);

    let out = orq_run(&w, &[]);

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    assert_eq!(
        std::fs::read_to_string(&gate_seen).unwrap(),
        "shop_fix_com_01\nshop_fix_com_01\n",
        "the gate ran twice"
    );
    assert_eq!(
        std::fs::read_to_string(&fix_seen).unwrap(),
        "shop_fix_com_01\n",
        "one fix session"
    );
    let branch = git(w.repo.root(), &["branch", "--list", "fix--COM-*"])
        .trim()
        .trim_start_matches(['*', '+', ' '])
        .to_string();
    let tree = git(w.repo.root(), &["ls-tree", "-r", "--name-only", &branch]);
    assert!(
        tree.contains("fixed"),
        "the repair is part of the branch: {tree}"
    );
}

#[test]
fn a_repair_left_uncommitted_blocks_the_run_instead_of_publishing_the_unfixed_commit() {
    let (w, _gate_seen, fix_seen) = red_gate_world("gate-fix-uncommitted");
    let agent = committing_agent();
    fixing_claude(&w, &agent, &fix_seen, false);

    let out = orq_run(&w, &[]);

    let (stdout, stderr) = (text(&out.stdout), stderr(&out));
    assert_ne!(out.status.code(), Some(0), "{stdout}");
    assert!(
        stdout.contains("state: blocked") && stderr.contains("uncommitted"),
        "{stdout}\n{stderr}"
    );
    assert!(!stdout.contains(PR_URL), "no review was opened: {stdout}");
}

#[test]
fn publishing_an_existing_branch_never_starts_a_fix_session() {
    let (w, _gate_seen, fix_seen) = red_gate_world("gate-fix-publish");
    git(w.repo.root(), &["checkout", "--quiet", "-b", "topic"]);
    std::fs::write(w.repo.root().join("topic.txt"), "work\n").unwrap();
    git(w.repo.root(), &["add", "topic.txt"]);
    git(
        w.repo.root(),
        &[
            "-c",
            "user.name=Topic",
            "-c",
            "user.email=topic@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "feat: the topic",
        ],
    );
    let agent = FakeAgent::builder().build();
    fixing_claude(&w, &agent, &fix_seen, true);
    let head = head_of(w.repo.root());

    let out = orq_run(&w, &["--publish"]);

    assert_ne!(
        out.status.code(),
        Some(0),
        "the gate is red: {}",
        text(&out.stdout)
    );
    assert!(
        !fix_seen.exists(),
        "no agent was asked to edit the user's checkout"
    );
    assert_eq!(head, head_of(w.repo.root()), "the checkout is untouched");
}

/// A drop tool that records the test database name it is asked to drop, and the directory it ran in.
fn drop_tool(w: &World) -> (PathBuf, PathBuf) {
    let log = w.base.join("drops.log");
    let tool = w.base.join("drop-tool");
    write_executable(
        &tool,
        &format!(
            "#!/bin/sh\necho \"$PWD $*\" >> '{}'\nexit 0\n",
            log.display()
        ),
    );
    (tool, log)
}

fn drop_world(tag: &str, extra: &str) -> (World, PathBuf) {
    let w = world(tag);
    let denv = format!("{}{}", ".", "env");
    std::fs::write(w.repo.root().join(denv), "DB_NAME=shop\n").unwrap();
    let (tool, log) = drop_tool(&w);
    w.run_settings(&format!(
        "test_db_drop_cmd = [\"{}\"]\n{extra}",
        tool.display()
    ));
    (w, log)
}

#[test]
fn a_run_drops_the_test_database_of_its_removed_worktree_from_the_main_checkout() {
    let (w, log) = drop_world("drop", "");

    let out = run(&w, &committing_agent());

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let drops = std::fs::read_to_string(&log).unwrap_or_default();
    // The run's own databases only.
    let dropped: Vec<&str> = drops
        .lines()
        .map(|line| line.rsplit(' ').next().unwrap_or_default())
        .collect();
    assert_eq!(dropped, ["test_shop_fix_com_01"], "{drops}");
    assert!(
        drops.starts_with(&w.repo.root().canonicalize().unwrap().display().to_string()),
        "run from the main checkout: {drops}"
    );
}

#[test]
fn keep_test_db_leaves_the_test_database_alone_without_failing_the_run() {
    let (w, log) = drop_world("keep", "keep_test_db = true\n");

    let out = run(&w, &committing_agent());

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    assert!(
        !log.exists(),
        "nothing is dropped when the databases are kept: {:?}",
        std::fs::read_to_string(&log)
    );
}

#[test]
fn a_retained_worktree_keeps_its_test_database() {
    let (w, log) = drop_world("retained", "");
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .write_file("stray.txt", "left uncommitted\n")
        .build();

    let out = run(&w, &agent);

    let worktrees = git(w.repo.root(), &["worktree", "list"]);
    assert!(
        worktrees.lines().count() > 1,
        "premise: the worktree is retained\n{worktrees}\n{}",
        printed(&out)
    );
    assert!(
        !log.exists(),
        "a retained worktree still uses its database: {:?}",
        std::fs::read_to_string(&log)
    );
}
