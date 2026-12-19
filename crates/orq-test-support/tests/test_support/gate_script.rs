//! `scripts/gate.sh` run in a made-up git repository, with a fake `cargo` that records its arguments.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use orq_test_support::write_executable;

const FILTER: &str = "not binary_id(orq-remote::web)";
const SKIP_LINE: &str =
    "gate: skipping orq-remote web page tests (no change in orq-remote or the crates it uses)";

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write(root: &Path, path: &str, body: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

/// A repository with a base commit on `main` (when `base_branch` is `main`) and a run branch, holding a copy of the script.
fn repo(name: &str, base_branch: &str) -> PathBuf {
    let root = orq_test_support::process_temp_dir().join(name);
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", base_branch]);
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/gate.sh");
    write(
        &root,
        "scripts/gate.sh",
        &fs::read_to_string(script).unwrap(),
    );
    write(&root, "Cargo.lock", "# base\n");
    for krate in [
        "orq-cli",
        "orq-orchestrator",
        "orq-git",
        "orq-agents",
        "orq-features",
    ] {
        write(&root, &format!("crates/{krate}/src/lib.rs"), "// base\n");
    }
    write(&root, "crates/orq-remote/src/lib.rs", "// base\n");
    write(&root, "crates/orq-core/src/lib.rs", "// base\n");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "base"]);
    git(&root, &["checkout", "-q", "-b", "run"]);
    root
}

/// Commits a change to `path` on the run branch.
fn commit_change(root: &Path, path: &str) {
    write(root, path, "// changed\n");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "change"]);
}

struct Gate {
    output: Output,
    cargo_args: Vec<String>,
}

impl Gate {
    fn said(&self) -> String {
        String::from_utf8_lossy(&self.output.stdout).into_owned()
            + &String::from_utf8_lossy(&self.output.stderr)
    }

    fn filtered(&self) -> bool {
        self.cargo_args.iter().any(|arg| arg == FILTER)
    }
}

/// Runs the script in `root` with a fake cargo first on PATH, which exits with `cargo_exit`.
fn run_gate(root: &Path, cargo_exit: i32) -> Gate {
    let bin = root.join(".fake-bin");
    let record = bin.join("cargo-args");
    fs::create_dir_all(&bin).unwrap();
    write_executable(
        &bin.join("cargo"),
        &format!(
            "#!/bin/sh\nfor arg in \"$@\"; do printf '%s\\n' \"$arg\"; done > '{}'\nexit {cargo_exit}\n",
            record.display()
        ),
    );
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = Command::new("bash")
        .arg("scripts/gate.sh")
        .current_dir(root)
        .env("PATH", path)
        .env_remove("ORQ_BASE_BRANCH")
        .output()
        .unwrap();
    let cargo_args = fs::read_to_string(&record)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    Gate { output, cargo_args }
}

fn assert_runs_everything(gate: &Gate) {
    assert!(!gate.filtered(), "{:?}\n{}", gate.cargo_args, gate.said());
    assert_eq!(
        gate.cargo_args,
        [
            "nextest",
            "run",
            "--workspace",
            "--no-fail-fast",
            "--no-tests=pass"
        ]
    );
    assert!(!gate.said().contains("skipping"), "{}", gate.said());
}

#[test]
fn a_change_only_outside_the_web_crates_excludes_the_web_binary_and_says_so() {
    let root = repo("gate-script-skip", "main");
    commit_change(&root, "crates/orq-cli/src/lib.rs");

    let gate = run_gate(&root, 0);

    assert!(gate.filtered(), "{:?}", gate.cargo_args);
    assert_eq!(
        gate.cargo_args,
        [
            "nextest",
            "run",
            "--workspace",
            "--no-fail-fast",
            "--no-tests=pass",
            "-E",
            FILTER
        ]
    );
    assert!(gate.said().contains(SKIP_LINE), "{}", gate.said());
}

#[test]
fn a_change_under_a_crate_orq_remote_uses_runs_everything() {
    for krate in ["orq-orchestrator", "orq-git", "orq-agents", "orq-features"] {
        let root = repo(&format!("gate-script-dep-{krate}"), "main");
        commit_change(&root, &format!("crates/{krate}/src/lib.rs"));

        assert_runs_everything(&run_gate(&root, 0));
    }
}

#[test]
fn a_change_under_orq_remote_runs_everything() {
    let root = repo("gate-script-remote", "main");
    commit_change(&root, "crates/orq-remote/src/lib.rs");

    assert_runs_everything(&run_gate(&root, 0));
}

#[test]
fn a_change_under_orq_core_runs_everything() {
    let root = repo("gate-script-core", "main");
    commit_change(&root, "crates/orq-core/src/lib.rs");

    assert_runs_everything(&run_gate(&root, 0));
}

#[test]
fn a_cargo_lock_change_runs_everything() {
    let root = repo("gate-script-lock", "main");
    commit_change(&root, "Cargo.lock");

    assert_runs_everything(&run_gate(&root, 0));
}

#[test]
fn an_uncommitted_change_under_orq_remote_runs_everything() {
    let root = repo("gate-script-uncommitted", "main");
    commit_change(&root, "crates/orq-cli/src/lib.rs");
    write(&root, "crates/orq-remote/src/lib.rs", "// uncommitted\n");

    assert_runs_everything(&run_gate(&root, 0));
}

#[test]
fn an_untracked_file_under_orq_remote_runs_everything() {
    let root = repo("gate-script-untracked", "main");
    commit_change(&root, "crates/orq-cli/src/lib.rs");
    write(&root, "crates/orq-remote/src/new.rs", "// new\n");

    assert_runs_everything(&run_gate(&root, 0));
}

#[test]
fn a_relevant_path_followed_by_more_paths_than_a_pipe_holds_runs_everything() {
    let root = repo("gate-script-many-paths", "main");
    // `Cargo.lock` sorts first; the thousands of long paths after it fill the pipe the list is written to.
    write(&root, "Cargo.lock", "# changed\n");
    for i in 0..3000 {
        write(
            &root,
            &format!("crates/orq-cli/src/generated/{}-{i}.rs", "x".repeat(60)),
            "// generated\n",
        );
    }
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "many"]);

    assert_runs_everything(&run_gate(&root, 0));
}

#[test]
fn a_committed_path_git_would_quote_under_orq_remote_runs_everything() {
    let root = repo("gate-script-quoted-committed", "main");
    commit_change(&root, "crates/orq-remote/src/caf\u{e9}\ttab.rs");

    assert_runs_everything(&run_gate(&root, 0));
}

#[test]
fn an_untracked_path_git_would_quote_under_orq_remote_runs_everything() {
    let root = repo("gate-script-quoted-untracked", "main");
    commit_change(&root, "crates/orq-cli/src/lib.rs");
    write(&root, "crates/orq-remote/src/\u{fc}ber\ttab.rs", "// new\n");

    assert_runs_everything(&run_gate(&root, 0));
}

#[test]
fn a_missing_main_branch_runs_everything_and_says_why() {
    let root = repo("gate-script-no-main", "trunk");
    commit_change(&root, "crates/orq-cli/src/lib.rs");

    let gate = run_gate(&root, 0);

    assert_runs_everything(&gate);
    assert!(
        gate.said().contains("base branch 'main' not found"),
        "{}",
        gate.said()
    );
}

#[test]
fn the_exit_code_is_cargos() {
    let root = repo("gate-script-exit", "main");
    commit_change(&root, "crates/orq-cli/src/lib.rs");

    let gate = run_gate(&root, 3);

    assert_eq!(gate.output.status.code(), Some(3), "{}", gate.said());
}
