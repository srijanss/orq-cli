use std::process::Output;

use orq_test_support::{git, write_ledger, FakeAgent, LedgerEntry};

use crate::support::{
    agent_script, committing_agent, github, path_with, stderr, text, wait_until, World, PR_URL,
    SKIP_GATE_FIX,
};

const EXIT_FAILED: i32 = 31;

fn world(tag: &str) -> World {
    let w = World::new("orq-resume", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    w
}

/// Runs `orq <args> --repo <the project> <extra>` with a `claude` that is `agent`.
fn orq(w: &World, agent: &FakeAgent, args: &[&str], extra: &[&str]) -> Output {
    let provider = github().build();
    let bin = w.base.join("bin");
    // A session asked to repair a red gate changes nothing: these tests are about the implement session.
    agent_script(&bin.join("claude"), SKIP_GATE_FIX, agent);
    w.orq(&path_with(&[bin, provider.bin_dir()]))
        .args(args)
        .arg("--repo")
        .arg(w.repo.root())
        .args(extra)
        .output()
        .unwrap()
}

fn run_with(w: &World, agent: &FakeAgent, extra: &[&str]) -> Output {
    let args = [
        "run",
        "--feature",
        "COM-01",
        "--remote",
        "origin",
        "--target",
        "main",
        "--no-ci-check",
    ];
    orq(w, agent, &args, extra)
}

fn resume_with(w: &World, agent: &FakeAgent, run_id: &str, extra: &[&str]) -> Output {
    let args = ["run", "resume", run_id, "--yes", "--no-ci-check"];
    orq(w, agent, &args, extra)
}

/// An agent asked a second time, which leaves a mark on the branch.
fn second_agent() -> FakeAgent {
    FakeAgent::builder()
        .write_file("again.txt", "second\n")
        .commit("feat: second session")
        .build()
}

fn set_gate(w: &World, command: &str) {
    w.run_settings(&format!(
        "gate = [\"{command}\"]\nexplain_failures = false\n"
    ));
}

#[test]
fn a_run_that_stopped_after_the_agent_finished_is_continued_in_its_worktree_without_asking_the_agent_again(
) {
    let w = world("gate");
    set_gate(&w, "false");
    let first_agent = committing_agent();
    let first = run_with(&w, &first_agent, &[]);
    assert_eq!(first.status.code(), Some(EXIT_FAILED), "{}", stderr(&first));
    let worktrees_before = git(w.repo.root(), &["worktree", "list"]);
    assert_eq!(
        worktrees_before.lines().count(),
        2,
        "the stopped run keeps its worktree"
    );

    // The gate is fixed; an agent asked a second time would leave a mark on the branch.
    set_gate(&w, "true");
    let second_agent = second_agent();
    let second = run_with(&w, &second_agent, &["--resume"]);

    let stdout = text(&second.stdout);
    assert_eq!(
        second.status.code(),
        Some(0),
        "{}\n{stdout}",
        stderr(&second)
    );
    assert!(stdout.contains("state: review_ready"), "{stdout}");
    assert!(stdout.contains(&format!("review: {PR_URL}")), "{stdout}");
    let pushed = git(&w.remote, &["ls-tree", "-r", "--name-only", "fix--COM-01"]);
    assert!(pushed.contains("feature.txt"), "{pushed}");
    assert!(
        !pushed.contains("again.txt"),
        "the implement stage was not run again: {pushed}"
    );
    assert_eq!(
        git(w.repo.root(), &["branch", "--list", "fix--COM-*"])
            .lines()
            .count(),
        1,
        "no second branch was made"
    );
}

#[test]
fn a_run_blocked_on_the_agent_result_asks_the_agent_again_in_the_same_worktree() {
    let w = world("blocked");
    let lazy = FakeAgent::builder()
        .write_file("notes.txt", "wip\n")
        .build();
    let first = run_with(&w, &lazy, &[]);
    assert_eq!(first.status.code(), Some(30), "{}", stderr(&first));

    let diligent = committing_agent();
    let second = run_with(&w, &diligent, &["--resume"]);

    let stdout = text(&second.stdout);
    assert_eq!(
        second.status.code(),
        Some(0),
        "{}\n{stdout}",
        stderr(&second)
    );
    assert!(stdout.contains("state: review_ready"), "{stdout}");
    assert_eq!(
        git(w.repo.root(), &["branch", "--list", "fix--COM-*"])
            .lines()
            .count(),
        1,
        "no second branch was made"
    );
    let pushed = git(&w.remote, &["ls-tree", "-r", "--name-only", "fix--COM-01"]);
    assert!(
        pushed.contains("feature.txt"),
        "the agent ran again: {pushed}"
    );
}

#[test]
fn resuming_is_refused_with_a_reason_when_there_is_nothing_to_pick_up() {
    let w = world("nothing");
    let agent = committing_agent();

    let none = run_with(&w, &agent, &["--resume"]);
    assert_ne!(none.status.code(), Some(0));
    assert!(
        stderr(&none).contains("no earlier run"),
        "{}",
        stderr(&none)
    );

    let first = run_with(&w, &agent, &[]);
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    let done = run_with(&w, &agent, &["--resume"]);
    assert_ne!(done.status.code(), Some(0));
    assert!(
        stderr(&done).contains("nothing to resume"),
        "{}",
        stderr(&done)
    );

    let both = run_with(&w, &agent, &["--resume", "--publish"]);
    assert_ne!(both.status.code(), Some(0));
    assert!(
        stderr(&both).contains("cannot be combined"),
        "{}",
        stderr(&both)
    );
}

#[test]
fn a_run_resumed_twice_still_remembers_that_the_agent_finished() {
    let w = world("twice");
    set_gate(&w, "false");
    let first_agent = committing_agent();
    assert_eq!(
        run_with(&w, &first_agent, &[]).status.code(),
        Some(EXIT_FAILED)
    );
    let second_agent = second_agent();
    assert_eq!(
        run_with(&w, &second_agent, &["--resume"]).status.code(),
        Some(EXIT_FAILED),
        "the gate still fails"
    );

    set_gate(&w, "true");
    let third = run_with(&w, &second_agent, &["--resume"]);

    assert_eq!(third.status.code(), Some(0), "{}", stderr(&third));
    let pushed = git(&w.remote, &["ls-tree", "-r", "--name-only", "fix--COM-01"]);
    assert!(
        !pushed.contains("again.txt"),
        "no agent session was started on either resume: {pushed}"
    );
}

#[test]
fn resuming_does_not_need_a_free_branch_name() {
    let w = world("names");
    set_gate(&w, "false");
    let agent = committing_agent();
    assert_eq!(run_with(&w, &agent, &[]).status.code(), Some(EXIT_FAILED));
    // Every name a new run could take is used up; the stopped run's own branch is the one reused.
    for n in 2..=100 {
        git(
            w.repo.root(),
            &["branch", &format!("fix--COM-01-{n}"), "main"],
        );
    }

    set_gate(&w, "true");
    let second = run_with(&w, &agent, &["--resume"]);

    assert_eq!(second.status.code(), Some(0), "{}", stderr(&second));
}

#[test]
fn a_resume_that_fails_in_setup_still_remembers_that_the_agent_finished() {
    let w = world("setup-fails");
    set_gate(&w, "false");
    let first_agent = committing_agent();
    assert_eq!(
        run_with(&w, &first_agent, &[]).status.code(),
        Some(EXIT_FAILED)
    );

    // The resumed run stops in setup, before it reaches any stage.
    w.run_settings("gate = [\"true\"]\nsetup = [[\"false\"]]\nexplain_failures = false\n");
    let second_agent = second_agent();
    assert_eq!(
        run_with(&w, &second_agent, &["--resume"]).status.code(),
        Some(EXIT_FAILED),
        "setup fails"
    );

    set_gate(&w, "true");
    let third = run_with(&w, &second_agent, &["--resume"]);

    assert_eq!(third.status.code(), Some(0), "{}", stderr(&third));
    let pushed = git(&w.remote, &["ls-tree", "-r", "--name-only", "fix--COM-01"]);
    assert!(
        !pushed.contains("again.txt"),
        "the agent was not asked again after a failed resume: {pushed}"
    );
}

/// Rewrites the only run's events as if its process had been killed while a pause was pending:
/// everything the pipeline recorded after the agent session is dropped, and a pause is requested.
fn kill_with_pause_pending(w: &World) -> String {
    let run_id = w.only_run();
    let path = w.state.join("orq/runs").join(&run_id).join("events.jsonl");
    let mut kept: Vec<serde_json::Value> = Vec::new();
    for line in std::fs::read_to_string(&path).unwrap().lines() {
        let event: serde_json::Value = serde_json::from_str(line).unwrap();
        let kind = event["type"].as_str().unwrap_or_default();
        let after_agent = event["stage"]
            .as_str()
            .is_some_and(|s| s != "implement_and_review");
        if kind == "run.failed" || kind == "run.completed" || kind == "run.blocked" || after_agent {
            continue;
        }
        kept.push(event);
    }
    let mut pause = kept.last().unwrap().clone();
    pause["type"] = "run.pause_requested".into();
    pause["stage"] = serde_json::Value::Null;
    pause["event_id"] = format!("{run_id}-pause").into();
    pause["payload"] = serde_json::json!({});
    kept.push(pause);
    let text: String = kept.iter().map(|e| format!("{e}\n")).collect();
    std::fs::write(&path, text).unwrap();
    run_id
}

#[test]
fn a_run_killed_while_a_pause_was_pending_is_resumed_by_the_resume_command() {
    let w = world("dead-pause");
    set_gate(&w, "false");
    let first_agent = committing_agent();
    assert_eq!(
        run_with(&w, &first_agent, &[]).status.code(),
        Some(EXIT_FAILED)
    );
    let run_id = kill_with_pause_pending(&w);
    set_gate(&w, "true");
    let second_agent = second_agent();

    let output = resume_with(&w, &second_agent, &run_id, &[]);

    let stdout = text(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}\n{stdout}",
        stderr(&output)
    );
    assert!(stdout.contains("state: review_ready"), "{stdout}");
    let pushed = git(&w.remote, &["ls-tree", "-r", "--name-only", "fix--COM-01"]);
    assert!(
        !pushed.contains("again.txt"),
        "the finished agent session was not started again: {pushed}"
    );
}

#[test]
fn a_failed_run_is_resumed_by_the_resume_command() {
    let w = world("failed-resume");
    set_gate(&w, "false");
    let first_agent = committing_agent();
    assert_eq!(
        run_with(&w, &first_agent, &[]).status.code(),
        Some(EXIT_FAILED)
    );
    let run_id = w.only_run();
    set_gate(&w, "true");
    let second_agent = second_agent();

    let output = resume_with(&w, &second_agent, &run_id, &[]);

    let stdout = text(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}\n{stdout}",
        stderr(&output)
    );
    assert!(stdout.contains("state: review_ready"), "{stdout}");
    let pushed = git(&w.remote, &["ls-tree", "-r", "--name-only", "fix--COM-01"]);
    assert!(
        pushed.contains("feature.txt"),
        "the stopped run's work was continued: {pushed}"
    );
    assert!(
        !pushed.contains("again.txt"),
        "the agent was not started again: {pushed}"
    );
}

#[test]
fn a_failed_run_resumed_detached_passes_the_pre_start_checks_and_continues_its_work() {
    let w = world("detached-resume");
    set_gate(&w, "false");
    let first_agent = committing_agent();
    assert_eq!(
        run_with(&w, &first_agent, &[]).status.code(),
        Some(EXIT_FAILED)
    );
    let run_id = w.only_run();
    set_gate(&w, "true");
    let second_agent = second_agent();

    let output = resume_with(&w, &second_agent, &run_id, &["--detach"]);

    let stdout = text(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}\n{stdout}",
        stderr(&output)
    );
    assert!(stdout.contains("state: launched"), "{stdout}");
    // The detached runner finishes on its own and pushes the stopped run's work.
    wait_until("the detached resume to push the run branch", || {
        !git(&w.remote, &["branch", "--list", "fix--COM-01"]).is_empty()
    });
    let pushed = git(&w.remote, &["ls-tree", "-r", "--name-only", "fix--COM-01"]);
    assert!(
        pushed.contains("feature.txt"),
        "the stopped run's work was continued: {pushed}"
    );
    assert!(
        !pushed.contains("again.txt"),
        "the agent was not started again: {pushed}"
    );
}

#[test]
fn a_foreground_resume_checks_the_run_once_before_it_starts() {
    let w = world("resume-checked-once");
    set_gate(&w, "false");
    let first_agent = committing_agent();
    assert_eq!(
        run_with(&w, &first_agent, &[]).status.code(),
        Some(EXIT_FAILED)
    );
    let run_id = w.only_run();
    // The gate now comes from the script's settings file, which the run announces when it reads its settings.
    w.run_settings("explain_failures = false\n");
    std::fs::write(w.repo.root().join(".orchestrate.env"), "GATE_CMD=true\n").unwrap();
    let second_agent = second_agent();

    let output = resume_with(&w, &second_agent, &run_id, &[]);

    let stderr = stderr(&output);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert_eq!(
        stderr.matches("using GATE_CMD from").count(),
        1,
        "the run's settings are read once: {stderr}"
    );
}

#[test]
fn resuming_a_run_whose_feature_may_not_start_is_refused_as_a_resume_with_the_ineligible_exit_code()
{
    let w = world("ineligible-resume");
    set_gate(&w, "false");
    let agent = committing_agent();
    assert_eq!(run_with(&w, &agent, &[]).status.code(), Some(EXIT_FAILED));
    let run_id = w.only_run();
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "abandoned")]);

    let output = resume_with(&w, &agent, &run_id, &[]);

    let stderr = stderr(&output);
    assert_eq!(output.status.code(), Some(20), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "orq: cannot resume {run_id}: feature COM-01 may not start a run: "
        )),
        "{stderr}"
    );
}

/// Takes `feature`'s lock for `holder`, as a live run of the same project would hold it.
fn hold_feature(w: &World, run_id: &str, feature: &str, holder: &str) {
    let record = w.store().load(run_id).unwrap();
    let locks = w.state.join("orq/locks").join(record.project_id);
    std::fs::create_dir_all(&locks).unwrap();
    std::fs::write(locks.join(format!("{feature}.lock")), holder).unwrap();
}

#[test]
fn resuming_a_run_whose_feature_has_an_active_run_is_refused_as_a_resume_with_the_busy_exit_code() {
    let w = world("busy-resume");
    set_gate(&w, "false");
    let agent = committing_agent();
    assert_eq!(run_with(&w, &agent, &[]).status.code(), Some(EXIT_FAILED));
    let run_id = w.only_run();
    hold_feature(&w, &run_id, "COM-01", "run-active");

    let output = resume_with(&w, &agent, &run_id, &["--detach"]);

    let stderr = stderr(&output);
    assert_eq!(output.status.code(), Some(22), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "orq: cannot resume {run_id}: feature COM-01 already has an active run: run-active"
        )),
        "{stderr}"
    );
    // Refused before a run started, so the stopped run is not handed over to anything.
    let events = w.store().events(&run_id).unwrap();
    assert!(events.iter().all(|e| e.kind != "run.resumed"), "{events:?}");
    assert_eq!(
        events.last().unwrap().payload["ending"],
        "failed",
        "{events:?}"
    );
}

#[test]
fn a_detached_resume_the_run_would_refuse_is_refused_as_a_resume_before_anything_is_launched() {
    let w = world("check-resume");
    set_gate(&w, "false");
    let agent = committing_agent();
    assert_eq!(run_with(&w, &agent, &[]).status.code(), Some(EXIT_FAILED));
    let run_id = w.only_run();
    git(w.repo.root(), &["remote", "remove", "origin"]);

    let output = resume_with(&w, &agent, &run_id, &["--detach"]);

    let stderr = stderr(&output);
    let stdout = text(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains(&format!("orq: cannot resume {run_id}: ")),
        "{stderr}"
    );
    assert!(!stdout.contains("state: launched"), "{stdout}");
}

#[test]
fn a_foreground_resume_the_run_would_refuse_is_refused_as_a_resume() {
    let w = world("check-foreground-resume");
    set_gate(&w, "false");
    let agent = committing_agent();
    assert_eq!(run_with(&w, &agent, &[]).status.code(), Some(EXIT_FAILED));
    let run_id = w.only_run();
    git(w.repo.root(), &["remote", "remove", "origin"]);

    let output = resume_with(&w, &agent, &run_id, &[]);

    let stderr = stderr(&output);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains(&format!("orq: cannot resume {run_id}: ")),
        "{stderr}"
    );
}

#[test]
fn resuming_a_run_whose_models_cannot_be_selected_is_refused_as_a_resume_with_the_model_selection_exit_code(
) {
    let w = world("models-resume");
    set_gate(&w, "false");
    let agent = committing_agent();
    assert_eq!(run_with(&w, &agent, &[]).status.code(), Some(EXIT_FAILED));
    let run_id = w.only_run();
    std::fs::write(
        w.config.join("orq/config.toml"),
        "[models.odd]\nharness = \"nope\"\nmodel = \"m1\"\n\n[roles]\nimplementer = \"odd\"\n",
    )
    .unwrap();

    let output = resume_with(&w, &agent, &run_id, &["--detach"]);

    let stderr = stderr(&output);
    assert_eq!(output.status.code(), Some(21), "{stderr}");
    assert!(
        stderr.contains(&format!("orq: cannot resume {run_id}: ")),
        "{stderr}"
    );
    assert!(stderr.contains("nope"), "{stderr}");
}

#[test]
fn resuming_a_blocked_run_leaves_it_resumed_and_pointing_at_the_run_that_continues_it() {
    let w = world("blocked-superseded");
    let lazy = FakeAgent::builder()
        .write_file("notes.txt", "wip\n")
        .build();
    assert_eq!(run_with(&w, &lazy, &[]).status.code(), Some(30));
    let old = w.only_run();

    let diligent = committing_agent();
    let output = resume_with(&w, &diligent, &old, &[]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}\n{}",
        stderr(&output),
        text(&output.stdout)
    );

    let new = w.resumed_run(&old);
    let events = w.store().events(&old).unwrap();
    let resumed: Vec<_> = events.iter().filter(|e| e.kind == "run.resumed").collect();
    assert_eq!(resumed.len(), 1, "{events:?}");
    assert_eq!(resumed[0].payload["resumed_as"], new.as_str());
    let last = events.last().unwrap();
    assert_eq!(last.kind, "run.completed", "{events:?}");
    assert_eq!(last.payload["ending"], "resumed");
    assert_eq!(last.payload["reason"], format!("continued as {new}"));
}
