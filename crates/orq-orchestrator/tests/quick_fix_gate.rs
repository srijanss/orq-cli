//! A quick fix's gate runs only the tests for the files it changed, never the full suite: the project's
//! `member_gate` when it sets one, else the tests of the crates (or Django apps) the change is in. What
//! cannot be scoped is left to CI, and the gate says so.

use std::fs;
use std::path::{Path, PathBuf};

use orq_orchestrator::{choose_quick_fix_gate, Gate};

fn worktree(tag: &str) -> PathBuf {
    let dir = orq_test_support::process_temp_dir()
        .join(format!("orq-quick-gate-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn touch(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

fn changed(paths: &[&str]) -> Vec<String> {
    strings(paths)
}

/// A Cargo workspace with the crates `alpha` (in crates/alpha) and `beta-lib` (in crates/beta).
fn workspace(tag: &str) -> PathBuf {
    let dir = worktree(tag);
    touch(
        &dir,
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\"]\n",
    );
    touch(
        &dir,
        "crates/alpha/Cargo.toml",
        "[package]\nname = \"alpha\"\nversion = \"0.1.0\"\n",
    );
    touch(&dir, "crates/alpha/src/lib.rs", "");
    touch(
        &dir,
        "crates/beta/Cargo.toml",
        "[package]\nname = \"beta-lib\"\nversion = \"0.1.0\"\n",
    );
    touch(&dir, "crates/beta/src/lib.rs", "");
    dir
}

#[test]
fn a_quick_fix_in_a_cargo_workspace_runs_only_the_changed_crates_tests() {
    let dir = workspace("crates");
    let gate = choose_quick_fix_gate(
        &dir,
        None,
        false,
        &changed(&["crates/beta/src/lib.rs", "crates/beta/tests/b.rs"]),
        Some(true),
    )
    .unwrap();
    let Gate::Steps { steps, .. } = gate else {
        panic!("a changed crate has tests to run: {gate:?}")
    };
    assert_eq!(
        steps,
        vec![strings(&[
            "cargo",
            "nextest",
            "run",
            "-p",
            "beta-lib",
            "--no-fail-fast",
            "--no-tests=pass"
        ])]
    );

    let gate = choose_quick_fix_gate(
        &dir,
        None,
        false,
        &changed(&["crates/alpha/src/lib.rs", "crates/beta/src/lib.rs"]),
        Some(false),
    )
    .unwrap();
    let Gate::Steps { steps, .. } = gate else {
        panic!("{gate:?}")
    };
    assert_eq!(
        steps,
        vec![strings(&["cargo", "test", "-p", "alpha", "-p", "beta-lib"])]
    );

    // A change in no crate (a README) has no tests to run, and the full suite is left to CI.
    let gate =
        choose_quick_fix_gate(&dir, None, false, &changed(&["README.md"]), Some(true)).unwrap();
    let Gate::Skipped { reason } = gate else {
        panic!("nothing to run: {gate:?}")
    };
    assert!(reason.contains("full suite left to CI"), "{reason}");
}

#[test]
fn a_quick_fix_never_runs_the_projects_full_gate() {
    let dir = workspace("configured");
    let member = strings(&["make", "test-changed"]);

    // The project's member gate is its scoped one: it runs.
    let gate = choose_quick_fix_gate(
        &dir,
        Some(&member),
        true,
        &changed(&["crates/alpha/src/lib.rs"]),
        Some(true),
    )
    .unwrap();
    let Gate::Steps { steps, .. } = gate else {
        panic!("{gate:?}")
    };
    assert_eq!(steps, vec![member.clone()]);

    // A configured gate is the project's full one: without a member gate there is no local gate.
    let gate = choose_quick_fix_gate(
        &dir,
        None,
        true,
        &changed(&["crates/alpha/src/lib.rs"]),
        Some(true),
    )
    .unwrap();
    let Gate::Skipped { reason } = gate else {
        panic!("the project's full gate must not run: {gate:?}")
    };
    assert!(reason.contains("member_gate"), "{reason}");
    assert!(reason.contains("full suite left to CI"), "{reason}");
}

#[test]
fn a_node_projects_suite_is_not_run_for_a_quick_fix() {
    let dir = worktree("node");
    touch(
        &dir,
        "package.json",
        r#"{"scripts": {"test": "vitest run"}}"#,
    );
    fs::create_dir_all(dir.join("node_modules")).unwrap();
    let gate =
        choose_quick_fix_gate(&dir, None, false, &changed(&["src/app.ts"]), Some(true)).unwrap();
    let Gate::Skipped { reason } = gate else {
        panic!("the whole Node suite must not run: {gate:?}")
    };
    assert!(reason.contains("full suite left to CI"), "{reason}");
}
