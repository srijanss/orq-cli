//! An agent's TDD server writes the ledger itself: `in_progress` when it starts the feature and
//! `completed` when its cycle ends, both before the run is delivered. A run that ends without
//! delivering must not leave its feature `completed`, and resuming it must accept the feature as the
//! agent left it, or a failed run could never be picked up again.

use std::ffi::OsString;
use std::path::Path;
use std::process::Output;

use orq_test_support::{git, write_executable, write_ledger, FakeAgent, LedgerEntry};

use crate::support::{
    agent_script, committing_agent, github, ledger, path_with, printed, status_of, text,
    ProviderWorld, World,
};

/// A repository with a pushed `main`, a pending COM-01, and runs that do not explain their failures.
fn world(tag: &str) -> ProviderWorld {
    let w = World::new("orq-resume-marked", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    w.run_settings("explain_failures = false\n");
    w.with_provider(github().build())
}

/// A shell line that marks every feature `mark` in the main ledger, as the agent's TDD server does.
fn marking(w: &World, mark: &str) -> String {
    format!(
        "sed -i -E 's/\"status\": \"[a-z_]+\"/\"status\": \"{mark}\"/' '{}'",
        w.repo.root().join(".tdd-features.json").display()
    )
}

/// A PATH (its own `bin-<tag>`) whose `claude` runs `script` (a shell fragment) before running `agent`.
fn path_running(w: &ProviderWorld, agent: &FakeAgent, script: &str, tag: &str) -> OsString {
    let bin = w.base.join(format!("bin-{tag}"));
    agent_script(&bin.join("claude"), script, agent);
    path_with(&[bin, w.provider.bin_dir()])
}

fn orq(w: &World, path: OsString, args: &[&str]) -> Output {
    w.orq(&path)
        .args(args)
        .arg("--repo")
        .arg(w.repo.root())
        .env_remove("TDD_FEATURES_PATH")
        .output()
        .unwrap()
}

/// `orq run` of COM-01 with `path`.
fn run_on(w: &World, path: OsString) -> Output {
    w.run_feature(&path, "COM-01")
        .arg("--no-ci-check")
        .env_remove("TDD_FEATURES_PATH")
        .output()
        .unwrap()
}

/// `orq run` of COM-01 with a `claude` that marks it `mark` and then runs `agent`.
fn run(w: &ProviderWorld, agent: &FakeAgent, mark: &str, tag: &str) -> Output {
    run_on(w, path_running(w, agent, &marking(w, mark), tag))
}

/// An agent that commits half the work and then fails.
fn failing_agent() -> FakeAgent {
    FakeAgent::builder()
        .write_file("feature.txt", "half\n")
        .commit("wip")
        .exit_code(3)
        .build()
}

#[test]
fn a_failed_run_whose_agent_marked_its_feature_completed_leaves_it_awaiting_delivery() {
    let w = world("completed-then-failed");

    let output = run(&w, &failing_agent(), "completed", "first");

    assert!(
        text(&output.stdout).contains("failed"),
        "{}",
        printed(&output)
    );
    assert_eq!(
        status_of(w.repo.root(), "COM-01"),
        "awaiting_delivery",
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn a_failed_run_with_no_commits_puts_a_feature_its_agent_marked_completed_back_to_pending() {
    let w = world("completed-no-commits");

    let output = run(
        &w,
        &FakeAgent::builder().exit_code(3).build(),
        "completed",
        "first",
    );

    assert!(
        text(&output.stdout).contains("failed"),
        "{}",
        printed(&output)
    );
    assert_eq!(
        status_of(w.repo.root(), "COM-01"),
        "pending",
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn a_delivered_run_leaves_the_feature_its_agent_marked_completed() {
    let w = world("delivered");

    let output = run(&w, &committing_agent(), "completed", "first");

    assert!(
        text(&output.stdout).contains("state: review_ready"),
        "{}",
        printed(&output)
    );
    assert_eq!(
        status_of(w.repo.root(), "COM-01"),
        "completed",
        "{}",
        text(&output.stderr)
    );
}

/// `orq run resume <run_id>` with a `claude` that marks the features `mark` and then runs `agent`.
fn resume(w: &ProviderWorld, run_id: &str, agent: &FakeAgent, mark: &str, tag: &str) -> Output {
    let path = path_running(w, agent, &marking(w, mark), tag);
    orq(
        w,
        path,
        &["run", "resume", run_id, "--yes", "--no-ci-check"],
    )
}

fn finishing_agent() -> FakeAgent {
    FakeAgent::builder()
        .write_file("again.txt", "rest\n")
        .commit("feat: the rest")
        .build()
}

/// A failed run of COM-01 whose agent marked it `mark` and committed `feature.txt` is resumed in its
/// worktree, and its work reaches the review branch.
fn assert_resumed_after_failing_marked(mark: &str) {
    let w = world(&format!("resume-{mark}"));
    let failed = run(&w, &failing_agent(), mark, "first");
    assert!(
        text(&failed.stdout).contains("failed"),
        "{}",
        printed(&failed)
    );
    let run_id = w.only_run();

    let output = resume(&w, &run_id, &finishing_agent(), "in_progress", "second");

    let stdout = text(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}\n{stdout}",
        text(&output.stderr)
    );
    assert!(stdout.contains("state: review_ready"), "{stdout}");
    let pushed = git(&w.remote, &["ls-tree", "-r", "--name-only", "fix--COM-01"]);
    assert!(
        pushed.contains("feature.txt"),
        "the failed run's work was continued: {pushed}"
    );
    assert!(pushed.contains("again.txt"), "{pushed}");
}

#[test]
fn a_failed_run_whose_agent_marked_its_feature_completed_is_resumed() {
    assert_resumed_after_failing_marked("completed");
}

#[test]
fn a_failed_run_whose_agent_marked_its_feature_in_progress_is_resumed() {
    assert_resumed_after_failing_marked("in_progress");
}

#[test]
fn a_fresh_run_of_a_feature_a_failed_run_left_in_progress_is_still_refused() {
    let w = world("fresh-refused");
    run(&w, &failing_agent(), "completed", "first");

    let output = run(&w, &finishing_agent(), "in_progress", "second");

    assert_eq!(output.status.code(), Some(20), "{}", printed(&output));
    assert!(
        text(&output.stderr).contains("may not start a run"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn a_failed_run_whose_feature_a_later_run_took_and_completed_is_not_resumed() {
    let w = world("later-took");
    write_ledger(
        w.repo.root(),
        &[
            LedgerEntry::new("COM-01", "pending"),
            LedgerEntry::new("COM-02", "pending"),
        ],
    );
    run(&w, &failing_agent(), "completed", "first");
    let failed_run = w.only_run();
    // Someone put the features back by hand, and a group run took COM-01 and delivered it.
    write_ledger(
        w.repo.root(),
        &[
            LedgerEntry::new("COM-01", "pending"),
            LedgerEntry::new("COM-02", "pending"),
        ],
    );
    let group_agent = finishing_agent();
    let group = path_running(&w, &group_agent, &marking(&w, "completed"), "group");
    let delivered = orq(
        &w,
        group,
        &[
            "run",
            "--group",
            "COM-01,COM-02",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
        ],
    );
    assert!(
        text(&delivered.stdout).contains("state: review_ready"),
        "{}",
        printed(&delivered)
    );

    let output = resume(&w, &failed_run, &finishing_agent(), "in_progress", "second");

    assert_ne!(output.status.code(), Some(0), "{}", text(&output.stdout));
    assert!(
        text(&output.stderr).contains("later run"),
        "{}",
        text(&output.stderr)
    );
    assert_eq!(status_of(w.repo.root(), "COM-01"), "completed");
}

#[test]
fn a_failed_run_whose_feature_a_later_group_led_by_another_left_in_progress_is_not_resumed() {
    let w = world("later-group-in-progress");
    write_ledger(
        w.repo.root(),
        &[
            LedgerEntry::new("COM-01", "pending"),
            LedgerEntry::new("COM-02", "pending"),
        ],
    );
    run(&w, &failing_agent(), "completed", "first");
    let failed_run = w.only_run();
    // Someone put the features back by hand, and a group led by COM-02 took COM-01 and failed too.
    write_ledger(
        w.repo.root(),
        &[
            LedgerEntry::new("COM-01", "pending"),
            LedgerEntry::new("COM-02", "pending"),
        ],
    );
    let group_agent = failing_agent();
    let group = path_running(&w, &group_agent, &marking(&w, "in_progress"), "group");
    let failed = orq(
        &w,
        group,
        &[
            "run",
            "--group",
            "COM-02,COM-01",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
        ],
    );
    assert!(
        text(&failed.stdout).contains("failed"),
        "{}",
        printed(&failed)
    );
    assert_eq!(status_of(w.repo.root(), "COM-01"), "in_progress");

    let output = resume(&w, &failed_run, &finishing_agent(), "in_progress", "second");

    assert_ne!(output.status.code(), Some(0), "{}", text(&output.stdout));
    assert!(
        text(&output.stderr).contains("later run"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn a_failed_run_whose_feature_the_ledger_still_says_completed_is_resumed() {
    let w = world("still-completed");
    let failed = run(&w, &failing_agent(), "completed", "first");
    assert!(
        text(&failed.stdout).contains("failed"),
        "{}",
        printed(&failed)
    );
    let run_id = w.only_run();
    // As a run that crashed, or one recorded before runs reopened their features, leaves it.
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "completed")]);

    let output = resume(&w, &run_id, &finishing_agent(), "completed", "second");

    let stdout = text(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}\n{stdout}",
        text(&output.stderr)
    );
    assert!(stdout.contains("state: review_ready"), "{stdout}");
    let pushed = git(&w.remote, &["ls-tree", "-r", "--name-only", "fix--COM-01"]);
    assert!(
        pushed.contains("feature.txt") && pushed.contains("again.txt"),
        "{pushed}"
    );
}

/// A PATH whose `claude` marks the features `mark` and asks for the only run to pause before running
/// `agent`.
fn path_pausing(w: &ProviderWorld, agent: &FakeAgent, mark: &str, tag: &str) -> OsString {
    let script = format!(
        "{marking}\nXDG_STATE_HOME='{state}' '{orq}' run pause \"$(ls '{state}/orq/runs')\" >/dev/null",
        marking = marking(w, mark),
        state = w.state.display(),
        orq = env!("CARGO_BIN_EXE_orq"),
    );
    path_running(w, agent, &script, tag)
}

#[test]
fn a_paused_run_whose_agent_marked_its_feature_completed_leaves_it_awaiting_delivery_and_is_resumed(
) {
    let w = world("paused-completed");
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "half\n")
        .commit("wip")
        .build();
    let paused = run_on(&w, path_pausing(&w, &agent, "completed", "first"));
    assert!(
        text(&paused.stdout).contains("paused"),
        "{}",
        printed(&paused)
    );
    assert_eq!(
        status_of(w.repo.root(), "COM-01"),
        "awaiting_delivery",
        "{}",
        text(&paused.stderr)
    );
    let run_id = w.only_run();

    let output = resume(&w, &run_id, &finishing_agent(), "completed", "second");

    let stdout = text(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}\n{stdout}",
        text(&output.stderr)
    );
    assert!(stdout.contains("state: review_ready"), "{stdout}");
    assert_eq!(status_of(w.repo.root(), "COM-01"), "completed");
}

/// A PATH whose `claude` acts like an agent's TDD server: it refuses to start a feature the ledger
/// already says is `in_progress`, marks it `in_progress` when it starts, runs `agent`, and marks it
/// `completed` when `agent` succeeds.
fn path_tdd_like(w: &ProviderWorld, agent: &FakeAgent, tag: &str) -> OsString {
    let bin = w.base.join(format!("bin-{tag}"));
    std::fs::create_dir_all(&bin).unwrap();
    write_executable(
        &bin.join("claude"),
        &format!(
            "#!/bin/sh\nif grep -q '\"status\": \"in_progress\"' '{ledger}'; then echo 'init_feature: feature is already in progress' >&2; exit 9; fi\n\
             {start}\n\
             '{agent}' \"$@\" || exit $?\n\
             {complete}\n",
            ledger = w.repo.root().join(".tdd-features.json").display(),
            start = marking(w, "in_progress"),
            agent = agent.path().display(),
            complete = marking(w, "completed")
        ),
    );
    path_with(&[bin, w.provider.bin_dir()])
}

/// How many entries the repository's ledger has for `name`.
fn entries_named(repo: &Path, name: &str) -> usize {
    ledger(repo)
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["featureName"] == name)
        .count()
}

#[test]
fn a_resumed_run_hands_its_in_progress_feature_back_so_the_agent_can_start_it_again() {
    let w = world("hand-back");
    let failed = run(&w, &failing_agent(), "in_progress", "first");
    assert!(
        text(&failed.stdout).contains("failed"),
        "{}",
        printed(&failed)
    );
    assert_eq!(status_of(w.repo.root(), "COM-01"), "in_progress");
    let run_id = w.only_run();

    let agent = finishing_agent();
    let output = orq(
        &w,
        path_tdd_like(&w, &agent, "second"),
        &["run", "resume", &run_id, "--yes", "--no-ci-check"],
    );

    let stdout = text(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}\n{stdout}",
        text(&output.stderr)
    );
    assert!(
        stdout.contains("state: review_ready"),
        "{stdout}\n{}",
        text(&output.stderr)
    );
    assert_eq!(status_of(w.repo.root(), "COM-01"), "completed");
    assert_eq!(entries_named(w.repo.root(), "COM-01"), 1);
}

#[test]
fn a_resumed_run_records_the_feature_it_handed_back_and_the_one_its_delivery_completed() {
    let w = world("hand-back-events");
    run(&w, &failing_agent(), "in_progress", "first");
    let run_id = w.only_run();

    let agent = finishing_agent();
    let output = orq(
        &w,
        path_tdd_like(&w, &agent, "second"),
        &["run", "resume", &run_id, "--yes", "--no-ci-check"],
    );

    assert!(
        text(&output.stdout).contains("state: review_ready"),
        "{}",
        printed(&output)
    );
    assert_eq!(
        w.payloads_of("ledger.handed_back"),
        vec![serde_json::json!({"features": ["COM-01"]})]
    );
    assert_eq!(
        w.payloads_of("ledger.completed_by_run"),
        vec![serde_json::json!({"features": ["COM-01"]})]
    );
}

/// A PATH whose `claude` starts COM-01 and also starts and finishes a COM-02 of its own in the main
/// ledger, as a session that did more than it was asked would, and then runs `agent`.
fn path_adding_com_02(w: &ProviderWorld, agent: &FakeAgent, tag: &str) -> OsString {
    let both = r#"[{"featureName": "COM-01", "dependsOn": [], "status": "in_progress"}, {"featureName": "COM-02", "dependsOn": [], "status": "completed"}]"#;
    let script = format!(
        "printf '%s\\n' '{both}' > '{ledger}'\nprintf '%s\\n' '{init}' >> .tdd-session.log",
        ledger = w.repo.root().join(".tdd-features.json").display(),
        init = r#"{"event": "init_feature", "featureName": "COM-02"}"#,
    );
    path_running(w, agent, &script, tag)
}

#[test]
fn a_feature_the_session_added_is_recorded_and_noted_but_left_as_it_is() {
    let w = world("extra");
    let agent = finishing_agent();

    let output = run_on(&w, path_adding_com_02(&w, &agent, "first"));

    let stderr = text(&output.stderr);
    assert!(
        text(&output.stdout).contains("state: review_ready"),
        "{}\n{stderr}",
        text(&output.stdout)
    );
    assert_eq!(
        w.payloads_of("ledger.extra_features"),
        vec![serde_json::json!({"features": ["COM-02"]})]
    );
    assert!(
        stderr.contains("the session also added: COM-02"),
        "{stderr}"
    );
    assert_eq!(status_of(w.repo.root(), "COM-01"), "completed");
    assert_eq!(status_of(w.repo.root(), "COM-02"), "completed");
}

#[test]
fn a_resumed_runs_session_is_told_to_continue_its_feature_under_the_same_name() {
    let w = world("continue-prompt");
    let first = failing_agent();
    run(&w, &first, "in_progress", "first");
    let run_id = w.only_run();

    let agent = finishing_agent();
    let output = orq(
        &w,
        path_tdd_like(&w, &agent, "second"),
        &["run", "resume", &run_id, "--yes", "--no-ci-check"],
    );

    assert!(
        text(&output.stdout).contains("state: review_ready"),
        "{}",
        printed(&output)
    );
    let prompt = agent.first_run().unwrap().args.join(" ");
    assert!(
        prompt.contains(&format!(
            "This run continues {run_id}, which started COM-01"
        )),
        "{prompt}"
    );
    assert!(
        prompt.contains("..HEAD") && prompt.contains("wip"),
        "its commits are named: {prompt}"
    );
    assert!(
        prompt.contains("init_feature with \"COM-01\"")
            && prompt.contains("never create a new feature"),
        "{prompt}"
    );
    let fresh = first.first_run().unwrap().args.join(" ");
    assert!(
        !fresh.contains("This run continues"),
        "a fresh run is told nothing of the kind: {fresh}"
    );
}
