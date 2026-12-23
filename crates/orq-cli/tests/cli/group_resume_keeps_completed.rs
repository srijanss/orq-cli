//! A group run whose session completed every feature and then reported a problem must be finishable by
//! resuming it: the run remembers what its sessions completed, so a failed ending does not reopen that
//! work, a resume does not hand it back, and the group check counts it done.

use std::path::Path;
use std::process::Output;

use orq_test_support::{write_ledger, FakeAgent, LedgerEntry};

use crate::support::{
    agent_script, github, head_of, printed, status_of, stderr, text, ProviderWorld, World,
};

/// A repository with a pushed `main`, pending COM-01 and COM-02, and runs that do not explain their failures.
fn world(tag: &str) -> ProviderWorld {
    let w = World::new("orq-group-keeps", tag);
    write_ledger(
        w.repo.root(),
        &[
            LedgerEntry::new("COM-01", "pending"),
            LedgerEntry::new("COM-02", "pending"),
        ],
    );
    w.run_settings("explain_failures = false\n");
    w.with_provider(github().build())
}

/// Makes the world's `claude` set every feature of the main ledger to `mark` (none when `mark` is
/// empty), as the agent's TDD server does, and then run `agent`.
fn set_agent(w: &World, agent: &FakeAgent, mark: &str) {
    let ledger = w.repo.root().join(".tdd-features.json");
    let marking = if mark.is_empty() {
        String::new()
    } else {
        format!(
            "sed -i -E 's/\"status\": \"[a-z_]+\"/\"status\": \"{mark}\"/' '{}'",
            ledger.display()
        )
    };
    agent_script(&w.base.join("bin/claude"), &marking, agent);
}

fn orq(w: &ProviderWorld, args: &[&str]) -> Output {
    World::orq(w, &w.path)
        .args(args)
        .arg("--repo")
        .arg(w.repo.root())
        .env_remove("TDD_FEATURES_PATH")
        .output()
        .unwrap()
}

/// `orq run` of the group COM-01,COM-02 with a `claude` that marks both `mark` and then runs `agent`.
fn run_group(w: &ProviderWorld, agent: &FakeAgent, mark: &str) -> Output {
    set_agent(w, agent, mark);
    orq(
        w,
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
    )
}

/// An agent that commits its work and then reports a problem.
fn reporting_agent() -> FakeAgent {
    FakeAgent::builder()
        .write_file("feature.txt", "both\n")
        .commit("feat: both")
        .exit_code(3)
        .build()
}

#[test]
fn a_group_whose_session_completed_both_and_reported_a_problem_ends_failed_with_both_awaiting_delivery(
) {
    let w = world("failed-keeps");

    let output = run_group(&w, &reporting_agent(), "completed");

    assert!(
        text(&output.stdout).contains("failed"),
        "{}",
        printed(&output)
    );
    assert_eq!(
        status_of(w.repo.root(), "COM-01"),
        "awaiting_delivery",
        "{}",
        stderr(&output)
    );
    assert_eq!(
        status_of(w.repo.root(), "COM-02"),
        "awaiting_delivery",
        "{}",
        stderr(&output)
    );
}

#[test]
fn the_run_records_the_features_its_session_completed_with_the_head_it_left() {
    let w = world("records");

    run_group(&w, &reporting_agent(), "completed");

    let head = head_of(&w.store().load(&w.only_run()).unwrap().worktree);
    assert_eq!(
        w.payloads_of("ledger.session_completed"),
        vec![serde_json::json!({"features": ["COM-01", "COM-02"], "head": head})]
    );
}

/// Sets every feature of the repository's ledger to `status`, as a person or an earlier orq might have.
fn set_all(repo: &Path, status: &str) {
    let path = repo.join(".tdd-features.json");
    let text = std::fs::read_to_string(&path).unwrap();
    let re_marked: String = text
        .split("\"status\": \"")
        .enumerate()
        .map(|(i, part)| {
            if i == 0 {
                part.to_string()
            } else {
                format!("\"status\": \"{status}{}", &part[part.find('"').unwrap()..])
            }
        })
        .collect();
    std::fs::write(&path, re_marked).unwrap();
}

/// `orq run resume <run_id>` with a `claude` that marks the features `mark` (none when empty) and runs `agent`.
fn resume(w: &ProviderWorld, run_id: &str, agent: &FakeAgent, mark: &str) -> Output {
    set_agent(w, agent, mark);
    orq(w, &["run", "resume", run_id, "--yes", "--no-ci-check"])
}

#[test]
fn resuming_a_group_its_session_completed_hands_nothing_back_and_a_session_that_does_nothing_finishes_it(
) {
    let w = world("resume-finishes");
    run_group(&w, &reporting_agent(), "completed");
    let run_id = w.only_run();
    // As the run in the incident left them: reopened at its failed ending.
    set_all(w.repo.root(), "in_progress");

    let output = resume(&w, &run_id, &FakeAgent::builder().build(), "");

    let stdout = text(&output.stdout);
    assert!(
        stdout.contains("state: review_ready"),
        "{stdout}\n{}",
        stderr(&output)
    );
    assert_eq!(
        w.payloads_of("ledger.handed_back"),
        Vec::<serde_json::Value>::new()
    );
    assert_eq!(status_of(w.repo.root(), "COM-01"), "completed");
    assert_eq!(status_of(w.repo.root(), "COM-02"), "completed");
}

#[test]
fn a_feature_awaiting_delivery_stays_so_when_a_resumed_run_commits_on_top_and_fails() {
    let w = world("changed-later");
    run_group(&w, &reporting_agent(), "completed");
    let run_id = w.only_run();
    assert_eq!(status_of(w.repo.root(), "COM-01"), "awaiting_delivery");

    let changing = FakeAgent::builder()
        .write_file("more.txt", "more\n")
        .commit("fix: more")
        .exit_code(3)
        .build();
    let output = resume(&w, &run_id, &changing, "");

    assert!(
        text(&output.stdout).contains("failed"),
        "{}",
        printed(&output)
    );
    assert_eq!(
        status_of(w.repo.root(), "COM-01"),
        "awaiting_delivery",
        "{}",
        stderr(&output)
    );
    assert_eq!(status_of(w.repo.root(), "COM-02"), "awaiting_delivery");
}

#[test]
fn a_group_awaiting_delivery_after_a_later_commit_is_finished_by_a_resume_whose_session_does_nothing(
) {
    let w = world("stale");
    run_group(&w, &reporting_agent(), "completed");
    let first = w.only_run();
    let changing = FakeAgent::builder()
        .write_file("more.txt", "more\n")
        .commit("fix: more")
        .exit_code(3)
        .build();
    resume(&w, &first, &changing, "");
    let second = w.resumed_run(&first);

    let output = resume(&w, &second, &FakeAgent::builder().build(), "");

    let stdout = text(&output.stdout);
    assert!(
        stdout.contains("state: review_ready"),
        "{stdout}\n{}",
        stderr(&output)
    );
    assert_eq!(
        w.payloads_of("ledger.handed_back"),
        Vec::<serde_json::Value>::new()
    );
    assert_eq!(status_of(w.repo.root(), "COM-01"), "completed");
    assert_eq!(status_of(w.repo.root(), "COM-02"), "completed");
}

#[test]
fn a_group_feature_its_session_set_abandoned_is_not_done_and_the_ending_says_so() {
    let w = world("abandoned");
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "both\n")
        .commit("feat: both")
        .build();

    let output = run_group(&w, &agent, "abandoned");

    let stdout = text(&output.stdout);
    assert!(stdout.contains("failed"), "{stdout}\n{}", stderr(&output));
    let stderr = stderr(&output);
    assert!(
        stderr.contains("the implement session set COM-01 abandoned, which does not finish it"),
        "{stderr}"
    );
}

/// `orq feature set-status --repo <repo> --id <id> --status <status>` with the world's state.
fn set_status(w: &ProviderWorld, id: &str, status: &str) -> Output {
    World::orq(w, &w.path)
        .args(["feature", "set-status", "--repo"])
        .arg(w.repo.root())
        .args(["--id", id, "--status", status])
        .env_remove("TDD_FEATURES_PATH")
        .output()
        .unwrap()
}

#[test]
fn set_status_completed_is_allowed_for_a_feature_a_session_of_a_run_completed() {
    let w = world("set-completed");
    run_group(&w, &reporting_agent(), "completed");
    // As the session in the incident left it.
    set_all(w.repo.root(), "abandoned");

    let output = set_status(&w, "COM-01", "completed");

    assert!(output.status.success(), "{}", stderr(&output));
    let entry: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(entry["name"], "COM-01");
    assert_eq!(entry["status"], "completed");
    assert_eq!(status_of(w.repo.root(), "COM-01"), "completed");
    assert_eq!(status_of(w.repo.root(), "COM-02"), "abandoned");
}

#[test]
fn a_group_session_is_told_never_to_set_its_features_abandoned() {
    let w = world("prompt");
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "both\n")
        .commit("feat: both")
        .build();

    run_group(&w, &agent, "completed");

    let prompt = agent.first_run().unwrap().args.join(" ");
    assert!(
        prompt.contains("Never set any of these features to abandoned"),
        "{prompt}"
    );
}

#[test]
fn set_status_completed_is_refused_with_the_reason_for_a_feature_no_run_completed() {
    let w = world("set-refused");
    let before = std::fs::read(w.repo.root().join(".tdd-features.json")).unwrap();

    let output = set_status(&w, "COM-01", "completed");

    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = stderr(&output);
    assert!(
        stderr.contains("no run of this project recorded a session completing it"),
        "{stderr}"
    );
    assert_eq!(
        std::fs::read(w.repo.root().join(".tdd-features.json")).unwrap(),
        before
    );
}

/// Copies the run directory `run_id` of `from`'s state into `to`'s state as `as_id`.
fn copy_run(from: &World, run_id: &str, to: &World, as_id: &str) {
    let source = from.state.join("orq/runs").join(run_id);
    let target = to.state.join("orq/runs").join(as_id);
    std::fs::create_dir_all(&target).unwrap();
    for entry in std::fs::read_dir(&source).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            std::fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
        }
    }
}

#[test]
fn set_status_completed_is_refused_when_only_another_projects_run_completed_the_feature() {
    let other = world("set-other-project");
    run_group(&other, &reporting_agent(), "completed");
    let w = world("set-this-project");
    copy_run(&other, &other.only_run(), &w, "run-other-project");
    let before = std::fs::read(w.repo.root().join(".tdd-features.json")).unwrap();

    let output = set_status(&w, "COM-01", "completed");

    assert!(!output.status.success());
    let stderr = stderr(&output);
    assert!(
        stderr.contains("no run of this project recorded a session completing it"),
        "{stderr}"
    );
    assert_eq!(
        std::fs::read(w.repo.root().join(".tdd-features.json")).unwrap(),
        before
    );
}

#[test]
fn set_status_completed_is_refused_when_the_only_runs_cannot_be_read() {
    let w = world("set-unreadable");
    std::fs::create_dir_all(w.state.join("orq/runs/run-bad-record")).unwrap();
    std::fs::write(w.state.join("orq/runs/run-bad-record/run.json"), "not json").unwrap();
    std::fs::write(
        w.state.join("orq/runs/run-bad-record/events.jsonl"),
        "not json\n",
    )
    .unwrap();
    let before = std::fs::read(w.repo.root().join(".tdd-features.json")).unwrap();

    let output = set_status(&w, "COM-01", "completed");

    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("no run of this project recorded a session completing it"),
        "{}",
        stderr(&output)
    );
    assert_eq!(
        std::fs::read(w.repo.root().join(".tdd-features.json")).unwrap(),
        before
    );
}

#[test]
fn set_status_completed_uses_a_readable_completion_beside_unreadable_runs() {
    let w = world("set-beside-unreadable");
    run_group(&w, &reporting_agent(), "completed");
    let run_id = w.only_run();
    // Sorted before the good run: one whose record cannot be read, one of this project whose events cannot be.
    std::fs::create_dir_all(w.state.join("orq/runs/0-bad-record")).unwrap();
    std::fs::write(w.state.join("orq/runs/0-bad-record/run.json"), "not json").unwrap();
    copy_run(&w, &run_id, &w, "0-bad-events");
    std::fs::write(
        w.state.join("orq/runs/0-bad-events/events.jsonl"),
        "not json\n",
    )
    .unwrap();
    set_all(w.repo.root(), "abandoned");

    let output = set_status(&w, "COM-01", "completed");

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(status_of(w.repo.root(), "COM-01"), "completed");
}
