//! A feature an agent marked `in_progress` goes back to `pending` when its run leaves nothing to
//! continue: the run ends blocked or failed without a commit, or the run is discarded. Otherwise the
//! feature could not be launched again until someone edited the ledger by hand.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;

use orq_orchestrator::{Event, RunRecord, RunStore};
use orq_test_support::{
    process_temp_dir, sandboxed_command, write_ledger, FakeAgent, GitFixture, LedgerEntry,
};

use crate::support::{
    agent_script, committing_agent, github, path_with, printed, project_id, status_of, stderr,
    text, World,
};

/// A repository with a pushed `main` and a pending COM-01 next to an in-progress COM-02, and a
/// `claude` that marks COM-01 `in_progress` in the main ledger, as the TDD server does when the
/// agent starts the feature, before it runs `agent`.
fn world(tag: &str, agent: &FakeAgent) -> World {
    let w = World::new("orq-run-reopen", tag);
    let ledger = write_ledger(
        w.repo.root(),
        &[
            LedgerEntry::new("COM-01", "pending"),
            LedgerEntry::new("COM-02", "in_progress"),
        ],
    );
    let marking = format!(
        "sed -i 's/\"pending\"/\"in_progress\"/' '{}'",
        ledger.display()
    );
    agent_script(&w.base.join("bin/claude"), &marking, agent);
    w
}

fn run(w: &World) -> Output {
    let provider = github().build();
    let path = path_with(&[w.base.join("bin"), provider.bin_dir()]);
    w.run_feature(&path, "COM-01")
        .arg("--no-ci-check")
        .env_remove("TDD_FEATURES_PATH")
        .output()
        .unwrap()
}

#[test]
fn reopen_a_run_that_ends_blocked_without_a_commit_puts_its_feature_back_to_pending() {
    let agent = FakeAgent::builder().build();
    let w = world("no-commit", &agent);

    let output = run(&w);

    assert!(
        text(&output.stdout).contains("blocked"),
        "{}",
        printed(&output)
    );
    assert_eq!(
        status_of(w.repo.root(), "COM-01"),
        "pending",
        "{}",
        stderr(&output)
    );
    assert_eq!(
        status_of(w.repo.root(), "COM-02"),
        "in_progress",
        "a feature outside the run is left alone"
    );
}

/// A run that delivers its commits completes the feature its agent left `in_progress`.
#[test]
fn reopen_a_run_that_delivered_its_commit_completes_its_feature() {
    let agent = committing_agent();
    let w = world("committed", &agent);

    let output = run(&w);

    assert!(
        text(&output.stdout).contains("state: review_ready"),
        "{}",
        printed(&output)
    );
    assert_eq!(status_of(w.repo.root(), "COM-01"), "completed");
    assert_eq!(
        status_of(w.repo.root(), "COM-02"),
        "in_progress",
        "a feature outside the run is left alone"
    );
}

/// A failing run with `explain_failures` off, so no explainer session starts after it.
fn failing_world(tag: &str, agent: &FakeAgent) -> World {
    let w = world(tag, agent);
    w.run_settings("explain_failures = false\n");
    w
}

#[test]
fn reopen_a_run_that_fails_without_a_commit_puts_its_feature_back_to_pending() {
    let agent = FakeAgent::builder().exit_code(3).build();
    let w = failing_world("failed-no-commit", &agent);

    let output = run(&w);

    assert!(
        text(&output.stdout).contains("failed"),
        "{}",
        printed(&output)
    );
    assert_eq!(
        status_of(w.repo.root(), "COM-01"),
        "pending",
        "{}",
        stderr(&output)
    );
    assert_eq!(status_of(w.repo.root(), "COM-02"), "in_progress");
}

#[test]
fn reopen_a_run_that_fails_after_committing_leaves_its_feature_in_progress() {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "half\n")
        .commit("wip")
        .exit_code(3)
        .build();
    let w = failing_world("failed-committed", &agent);

    let output = run(&w);

    assert!(
        text(&output.stdout).contains("failed"),
        "{}",
        printed(&output)
    );
    assert_eq!(
        status_of(w.repo.root(), "COM-01"),
        "in_progress",
        "the commit is work a resume continues"
    );
}

fn event(kind: &str) -> Event {
    Event {
        schema_version: 1,
        event_id: format!("e-{kind}"),
        run_id: "run-1".into(),
        project_id: "p".into(),
        feature_id: "COM-01".into(),
        kind: kind.into(),
        stage: None,
        attempt: 1,
        occurred_at: "2026-11-02T10:00:00Z".into(),
        payload: serde_json::json!({}),
    }
}

struct Discard {
    repo: GitFixture,
    home: PathBuf,
    store: RunStore,
    project_id: String,
}

fn record(run_id: &str, project_id: &str, branch: &str, worktree: PathBuf) -> RunRecord {
    RunRecord {
        delivery: Default::default(),
        run_id: run_id.into(),
        project_id: project_id.into(),
        feature_id: "COM-01".into(),
        remote: "origin".into(),
        provider: "github".into(),
        target_branch: "main".into(),
        base_sha: "abc".into(),
        branch: branch.into(),
        worktree,
        repository: String::new(),
        profiles: BTreeMap::new(),
    }
}

/// A blocked run-1 of COM-01, filed under the project of a repository whose ledger has COM-01 and
/// COM-02 in progress and COM-03 completed. `with_worktree` false leaves the run without a worktree.
fn blocked_run(tag: &str, with_worktree: bool) -> Discard {
    let home = process_temp_dir().join(format!("orq-run-reopen-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let repo = GitFixture::new();
    write_ledger(
        repo.root(),
        &[
            LedgerEntry::new("COM-01", "in_progress"),
            LedgerEntry::new("COM-02", "in_progress"),
            LedgerEntry::new("COM-03", "completed"),
        ],
    );
    let worktree = if with_worktree {
        repo.add_linked_worktree("orq-run-1")
    } else {
        home.join("gone")
    };
    let project_id = project_id(repo.root());
    let store = RunStore::new(&home.join("orq"));
    store
        .start_run(&record("run-1", &project_id, "orq-run-1", worktree))
        .unwrap();
    store.append_event(&event("stage.started")).unwrap();
    store.append_event(&event("run.blocked")).unwrap();
    Discard {
        repo,
        home,
        store,
        project_id,
    }
}

fn discard(d: &Discard, repo: &Path) -> Output {
    sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["run", "discard", "run-1", "--yes", "--repo"])
        .arg(repo)
        .env("XDG_STATE_HOME", &d.home)
        .env_remove("TDD_FEATURES_PATH")
        .output()
        .unwrap()
}

#[test]
fn reopen_discarding_a_blocked_run_puts_its_feature_back_to_pending() {
    let d = blocked_run("discard", true);

    let output = discard(&d, d.repo.root());

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(status_of(d.repo.root(), "COM-01"), "pending");
    assert_eq!(
        status_of(d.repo.root(), "COM-02"),
        "in_progress",
        "a feature outside the run is left alone"
    );
    assert_eq!(status_of(d.repo.root(), "COM-03"), "completed");
    assert!(
        text(&output.stdout).contains("COM-01") && text(&output.stdout).contains("pending"),
        "{}",
        text(&output.stdout)
    );
}

#[test]
fn reopen_discarding_with_another_repository_leaves_that_ledger_alone() {
    let d = blocked_run("discard-elsewhere", false);
    let other = GitFixture::new();
    write_ledger(other.root(), &[LedgerEntry::new("COM-01", "in_progress")]);

    let output = discard(&d, other.root());

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        status_of(other.root(), "COM-01"),
        "in_progress",
        "another project's feature of the same name is not reset"
    );
    assert!(
        !text(&output.stdout).contains("pending"),
        "{}",
        text(&output.stdout)
    );
}

#[test]
fn reopen_discarding_leaves_a_feature_another_run_now_holds_in_progress() {
    let d = blocked_run("discard-taken", true);
    d.store
        .finish_run(&d.project_id, "COM-01", "run-1")
        .unwrap();
    d.store
        .start_run(&record(
            "run-2",
            &d.project_id,
            "orq-run-2",
            d.home.join("w2"),
        ))
        .unwrap();

    let output = discard(&d, d.repo.root());

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        status_of(d.repo.root(), "COM-01"),
        "in_progress",
        "run-2 is working on it"
    );
    assert_eq!(
        d.store
            .active_run(&d.project_id, "COM-01")
            .unwrap()
            .as_deref(),
        Some("run-2")
    );
}

#[test]
fn reopen_discarding_a_run_whose_feature_the_agent_marked_completed_puts_it_back_to_pending() {
    let d = blocked_run("discard-completed", true);
    write_ledger(
        d.repo.root(),
        &[
            LedgerEntry::new("COM-01", "completed"),
            LedgerEntry::new("COM-03", "completed"),
        ],
    );

    let output = discard(&d, d.repo.root());

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        status_of(d.repo.root(), "COM-01"),
        "pending",
        "the work it recorded as complete is gone with the run"
    );
    assert_eq!(
        status_of(d.repo.root(), "COM-03"),
        "completed",
        "a feature outside the run is left alone"
    );
    assert!(
        text(&output.stdout).contains("COM-01") && text(&output.stdout).contains("pending"),
        "{}",
        text(&output.stdout)
    );
}

/// Another run of COM-01 in the project of `d`, whose lock is already released, started at `at`.
fn finished_run_of_the_feature(d: &Discard, run_id: &str, at: &str) {
    d.store
        .finish_run(&d.project_id, "COM-01", "run-1")
        .unwrap();
    d.store
        .start_run(&record(
            run_id,
            &d.project_id,
            &format!("orq-{run_id}"),
            d.home.join(run_id),
        ))
        .unwrap();
    d.store
        .append_event(&Event {
            run_id: run_id.into(),
            occurred_at: at.into(),
            ..event("stage.started")
        })
        .unwrap();
    d.store.finish_run(&d.project_id, "COM-01", run_id).unwrap();
}

#[test]
fn reopen_discarding_an_old_run_leaves_a_feature_a_later_run_completed() {
    let d = blocked_run("discard-later-completed", true);
    write_ledger(d.repo.root(), &[LedgerEntry::new("COM-01", "completed")]);
    finished_run_of_the_feature(&d, "run-2", "2026-11-02T11:00:00Z");

    let output = discard(&d, d.repo.root());

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        status_of(d.repo.root(), "COM-01"),
        "completed",
        "run-2 finished it after run-1"
    );
    assert!(
        !text(&output.stdout).contains("pending"),
        "{}",
        text(&output.stdout)
    );
}

#[test]
fn reopen_discarding_a_later_run_reopens_a_feature_an_older_run_also_worked_on() {
    let d = blocked_run("discard-older-run", true);
    write_ledger(d.repo.root(), &[LedgerEntry::new("COM-01", "completed")]);
    finished_run_of_the_feature(&d, "run-0", "2026-11-02T09:00:00Z");

    let output = discard(&d, d.repo.root());

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        status_of(d.repo.root(), "COM-01"),
        "pending",
        "run-0 came before the discarded run, so the status is the discarded run's"
    );
}

#[test]
fn reopen_discarding_leaves_a_completed_feature_when_another_run_cannot_be_read() {
    let d = blocked_run("discard-unreadable-run", true);
    write_ledger(d.repo.root(), &[LedgerEntry::new("COM-01", "completed")]);
    // A run of the project on a checkout of its own whose events cannot be read: it never took
    // run-1's checkout, so the discard goes ahead, but it may be the run that finished COM-01.
    d.store
        .finish_run(&d.project_id, "COM-01", "run-1")
        .unwrap();
    d.store
        .start_run(&record(
            "run-9",
            &d.project_id,
            "orq-run-9",
            d.home.join("run-9"),
        ))
        .unwrap();
    d.store
        .finish_run(&d.project_id, "COM-01", "run-9")
        .unwrap();
    std::fs::write(d.home.join("orq/runs/run-9/events.jsonl"), "not json\n").unwrap();

    let output = discard(&d, d.repo.root());

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        status_of(d.repo.root(), "COM-01"),
        "completed",
        "a run that cannot be read may be the one that finished it"
    );
    assert!(
        stderr(&output).contains("stay completed"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn reopen_discarding_counts_a_run_started_in_the_same_second_as_later() {
    let d = blocked_run("discard-same-second", true);
    write_ledger(d.repo.root(), &[LedgerEntry::new("COM-01", "completed")]);
    finished_run_of_the_feature(&d, "run-2", "2026-11-02T10:00:00Z");

    let output = discard(&d, d.repo.root());

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        status_of(d.repo.root(), "COM-01"),
        "completed",
        "which of the two finished it cannot be told"
    );
}

#[test]
fn reopen_discarding_counts_a_run_without_events_as_later() {
    let d = blocked_run("discard-eventless-other", true);
    write_ledger(d.repo.root(), &[LedgerEntry::new("COM-01", "completed")]);
    d.store
        .finish_run(&d.project_id, "COM-01", "run-1")
        .unwrap();
    d.store
        .start_run(&record(
            "run-2",
            &d.project_id,
            "orq-run-2",
            d.home.join("run-2"),
        ))
        .unwrap();
    d.store
        .finish_run(&d.project_id, "COM-01", "run-2")
        .unwrap();

    let output = discard(&d, d.repo.root());

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        status_of(d.repo.root(), "COM-01"),
        "completed",
        "a run with no time may be the one that finished it"
    );
}

#[test]
fn reopen_discarding_a_run_without_events_counts_every_other_run_as_later() {
    let d = blocked_run("discard-eventless-self", true);
    d.store
        .finish_run(&d.project_id, "COM-01", "run-1")
        .unwrap();
    d.store
        .start_run(&record(
            "run-2",
            &d.project_id,
            "orq-run-2",
            d.home.join("run-2"),
        ))
        .unwrap();

    let free =
        orq_orchestrator::features_no_later_run_took(&d.store, "run-2", &["COM-01".to_string()])
            .unwrap();

    assert!(
        free.is_empty(),
        "run-1 has a time and run-2 has none: {free:?}"
    );
}

#[test]
fn reopen_discarding_a_group_keeps_only_the_member_a_later_run_took() {
    let d = blocked_run("discard-group-partial", true);
    write_ledger(
        d.repo.root(),
        &[
            LedgerEntry::new("COM-01", "completed"),
            LedgerEntry::new("COM-02", "completed"),
        ],
    );
    d.store
        .append_event(&Event {
            payload: serde_json::json!({ "features": ["COM-01", "COM-02"] }),
            ..event("run.grouped")
        })
        .unwrap();
    let later = RunRecord {
        feature_id: "COM-02".into(),
        ..record("run-2", &d.project_id, "orq-run-2", d.home.join("run-2"))
    };
    d.store.start_run(&later).unwrap();
    d.store
        .append_event(&Event {
            run_id: "run-2".into(),
            feature_id: "COM-02".into(),
            occurred_at: "2026-11-02T11:00:00Z".into(),
            ..event("stage.started")
        })
        .unwrap();
    d.store
        .finish_run(&d.project_id, "COM-02", "run-2")
        .unwrap();

    let output = discard(&d, d.repo.root());

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        status_of(d.repo.root(), "COM-01"),
        "pending",
        "nothing else took it"
    );
    assert_eq!(
        status_of(d.repo.root(), "COM-02"),
        "completed",
        "run-2 finished it after the group"
    );
}

/// A run that resumed run-1 carried on the feature run-1's fix session started, so it is that run's
/// to close: discarding run-1 leaves it in progress, as the later run can still complete it.
#[test]
fn reopen_discarding_an_old_run_leaves_a_fix_feature_the_run_resuming_it_carried_in_progress() {
    let d = blocked_run("discard-carried-fix", true);
    write_ledger(
        d.repo.root(),
        &[
            LedgerEntry::new("COM-01", "in_progress"),
            LedgerEntry::new("FIX-01", "in_progress"),
        ],
    );
    let fix = vec!["FIX-01".to_string()];
    let run_1 = d.store.load("run-1").unwrap();
    orq_orchestrator::record_fix_features_added(&d.store, &run_1, "gate_fix", &fix).unwrap();
    finished_run_of_the_feature(&d, "run-2", "2026-11-02T11:00:00Z");
    orq_orchestrator::carry_fix_features(&d.store, &d.store.load("run-2").unwrap(), "run-1")
        .unwrap();

    let output = discard(&d, d.repo.root());

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        status_of(d.repo.root(), "FIX-01"),
        "in_progress",
        "run-2 carried it on from run-1"
    );
    assert!(
        !text(&output.stdout).contains("abandoned"),
        "{}",
        text(&output.stdout)
    );
}
