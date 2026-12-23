use std::path::{Path, PathBuf};
use std::process::Output;

use orq_test_support::{write_ledger, LedgerEntry};

use crate::support::{agent_script, committing_agent, github, path_with, stderr, World};

const VARIABLE: &str = "CLAUDE_CODE_AUTO_COMPACT_WINDOW";

fn world(tag: &str) -> World {
    let w = World::new("orq-compact", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    w
}

/// Runs `orq run`; every session the `claude` shim starts appends the window variable it sees to the returned file.
fn run(w: &World) -> (Output, PathBuf) {
    run_with_fix(w, "exit 0")
}

/// As `run`, but a session asked to repair a red gate runs `fix` in the worktree.
fn run_with_fix(w: &World, fix: &str) -> (Output, PathBuf) {
    let agent = committing_agent();
    let provider = github().build();
    let seen = w.base.join("seen");
    let bin = w.base.join("bin");
    let first = format!(
        "echo \"[${VARIABLE}]\" >> '{}'\ncase \"$*\" in *'local gate failed'*) {fix};; esac",
        seen.display()
    );
    agent_script(&bin.join("claude"), &first, &agent);
    let out = w
        .run_feature(&path_with(&[bin, provider.bin_dir()]), "COM-01")
        .arg("--no-ci-check")
        .env_remove("ORQ_COMPACT_WINDOW")
        .env_remove(VARIABLE)
        .output()
        .unwrap();
    (out, seen)
}

fn lines(file: &Path) -> Vec<String> {
    std::fs::read_to_string(file)
        .map(|text| text.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

#[test]
fn the_implement_session_is_told_the_configured_compact_window() {
    let w = world("setting");
    w.run_settings("gate = [\"true\"]\ncompact_window = 150000\n");

    let (out, seen) = run(&w);

    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let seen = lines(&seen);
    assert!(!seen.is_empty());
    assert!(
        seen.iter().all(|line| line == "[150000]"),
        "every session got the window: {seen:?}"
    );
}

#[test]
fn without_a_setting_sessions_compact_at_150000_like_the_orchestrate_script() {
    let w = world("default");
    w.run_settings("gate = [\"true\"]\n");

    let (out, seen) = run(&w);

    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let seen = lines(&seen);
    assert!(!seen.is_empty());
    assert!(seen.iter().all(|line| line == "[150000]"), "{seen:?}");
}

#[test]
fn an_unusable_window_is_refused_before_anything_starts() {
    let w = world("bad");
    w.run_settings("gate = [\"true\"]\ncompact_window = 0\n");

    let (out, seen) = run(&w);

    assert_ne!(out.status.code(), Some(0));
    assert!(stderr(&out).contains("compact_window"), "{}", stderr(&out));
    assert!(lines(&seen).is_empty(), "no session was started");
}

#[test]
fn the_repair_session_for_a_red_gate_is_told_the_window_too() {
    let w = world("repair");
    w.run_settings("gate = [\"test\", \"-f\", \"fixed\"]\ncompact_window = 150000\n");
    let repair = "touch fixed; git add fixed; git -c user.name=t -c user.email=t@example.com commit -q -m 'fix: repair the gate'; exit 0";

    let (out, seen) = run_with_fix(&w, repair);

    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let seen = lines(&seen);
    assert_eq!(
        seen.len(),
        3,
        "the implement session, the repair session and the draft: {seen:?}"
    );
    assert!(seen.iter().all(|line| line == "[150000]"), "{seen:?}");
}
