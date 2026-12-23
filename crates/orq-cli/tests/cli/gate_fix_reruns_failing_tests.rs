//! A gate-fix session can re-run the tests the gate log names as failing, one crate at a time, before it
//! commits its fix: it is marked with `ORQ_GATE_FIX=1`, told the command form, and allowed it. Implement
//! sessions are not.

use std::process::Output;

use orq_test_support::{write_executable, write_ledger, LedgerEntry};

use crate::support::{agent_script, committing_agent, github, path_with, stderr, World};

const RERUN_FORM: &str = "cargo nextest run -p <crate> <test name>";

/// A failing gate that runs cargo-nextest, as the gate orq detects for a Rust project with it installed
/// does. The `cargo` it runs is the test's stub, which fails.
const NEXTEST_GATE: &str = "gate = [\"cargo\", \"nextest\", \"run\", \"--workspace\"]\n";

/// A failing gate that runs no cargo-nextest, as a JavaScript or Python project's does.
const OTHER_GATE: &str = "gate = [\"sh\", \"-c\", \"echo npm test said boom; false\"]\n";

/// A failing gate whose text names cargo-nextest without running it: it echoes it and has it commented out.
const MENTIONS_NEXTEST_GATE: &str =
    "gate = [\"sh\", \"-c\", \"echo try cargo nextest run; # cargo nextest run\\nfalse\"]\n";

/// The fake sessions leave what they saw in the world's `seen` folder.
fn world(tag: &str, gate: &str) -> World {
    let w = World::new("orq-gate-fix-reruns", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    w.run_settings(gate);
    std::fs::create_dir_all(w.base.join("seen")).unwrap();
    w
}

/// Runs `orq run` with a `claude` that records, for the implement session and for a fix session (told
/// by `ORQ_UNRELATED_FAILURE_FILE`), the `ORQ_GATE_FIX` it was given, and for the fix session its
/// arguments. The fix session then says the failure is not the run's, so the run ends there.
fn run(w: &World) -> Output {
    let agent = committing_agent();
    let provider = github().build();
    let bin = w.base.join("bin");
    let first = format!(
        "case \"$*\" in *'orq run of this worktree has failed'*) exit 0;; esac\n\
         if [ -n \"$ORQ_UNRELATED_FAILURE_FILE\" ]; then\n\
           printf '%s' \"${{ORQ_GATE_FIX-unset}}\" > '{seen}'/fix-env\n\
           printf '%s\\n' \"$@\" > '{seen}'/fix-argv\n\
           echo 'billing clock test is flaky' > \"$ORQ_UNRELATED_FAILURE_FILE\"\n\
           exit 0\n\
         fi\n\
         printf '%s' \"${{ORQ_GATE_FIX-unset}}\" > '{seen}'/implement-env",
        seen = w.base.join("seen").display(),
    );
    agent_script(&bin.join("claude"), &first, &agent);
    // The gate's `cargo`: it says the tests failed.
    write_executable(
        &bin.join("cargo"),
        "#!/bin/sh\necho the gate said boom\nexit 1\n",
    );
    w.run_feature(&path_with(&[bin, provider.bin_dir()]), "COM-01")
        .arg("--no-ci-check")
        .env_remove("ORQ_GATE_FIX")
        .output()
        .unwrap()
}

fn seen(w: &World, name: &str) -> String {
    std::fs::read_to_string(w.base.join("seen").join(name))
        .unwrap_or_else(|_| panic!("no session left {name}"))
}

#[test]
fn a_gate_fix_session_is_marked_told_how_to_rerun_a_failing_test_and_allowed_it_and_the_implement_session_is_not(
) {
    let w = world("env", NEXTEST_GATE);

    let out = run(&w);

    assert_eq!(
        seen(&w, "fix-env"),
        "1",
        "the gate-fix session holds ORQ_GATE_FIX=1: {}",
        stderr(&out)
    );
    assert_eq!(
        seen(&w, "implement-env"),
        "unset",
        "the implement session does not"
    );
    let argv = seen(&w, "fix-argv");
    assert!(
        argv.contains(RERUN_FORM),
        "the task names the re-run command: {argv}"
    );
    assert!(
        argv.contains("re-run the failing tests before you commit"),
        "{argv}"
    );
    let allowed = argv.lines().skip_while(|a| *a != "--allowedTools").nth(1);
    assert_eq!(
        allowed,
        Some("Bash(cargo nextest run -p:*)"),
        "the session is allowed the form: {argv}"
    );
}

#[test]
fn a_gate_fix_session_whose_gate_runs_no_nextest_is_neither_told_nor_allowed_the_nextest_rerun() {
    let w = world("other-gate", OTHER_GATE);

    let out = run(&w);

    let argv = seen(&w, "fix-argv");
    // `cargo nextest list` is a read-only command every session may run, so only the re-run is checked.
    assert!(
        !argv.contains("cargo nextest run"),
        "a gate without nextest gets no nextest re-run: {argv}\n{}",
        stderr(&out)
    );
    assert!(!argv.lines().any(|a| a == "--allowedTools"), "{argv}");
}

/// The check is the gate's text naming `cargo nextest`, not a parse of its shell script: a wrong yes only
/// offers the rule, which the outside-in-tdd hook still limits to one crate's re-run in a gate-fix session.
#[test]
fn a_gate_whose_text_names_cargo_nextest_offers_its_fix_session_the_nextest_rerun() {
    let w = world("mentions", MENTIONS_NEXTEST_GATE);

    let out = run(&w);

    let argv = seen(&w, "fix-argv");
    assert!(
        argv.contains(RERUN_FORM),
        "the gate's text names cargo nextest: {argv}\n{}",
        stderr(&out)
    );
    let allowed = argv.lines().skip_while(|a| *a != "--allowedTools").nth(1);
    assert_eq!(allowed, Some("Bash(cargo nextest run -p:*)"), "{argv}");
}
