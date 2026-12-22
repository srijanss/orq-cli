use std::process::{Command, Output};

use orq_test_support::{git, write_executable, write_ledger, FakeAgent, LedgerEntry};

use crate::support::{
    agent_script, committing_agent, github, printed, stderr, text, ProviderWorld, World, PROFILES,
    SKIP_GATE_FIX,
};

fn world(tag: &str, agent: &FakeAgent, pi: &FakeAgent) -> ProviderWorld {
    let w = World::new("orq-claude-to-pi", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    std::fs::write(w.repo.root().join(".orq.toml"), PROFILES).unwrap();
    agent_script(&w.base.join("bin/claude"), SKIP_GATE_FIX, agent);
    agent_script(&w.base.join("bin/pi"), "", pi);
    w.with_provider(github().build())
}

fn pi_agent() -> FakeAgent {
    FakeAgent::builder()
        .write_file("pi.txt", "from pi\n")
        .commit("feat: pi continues the work")
        .build()
}

fn run(w: &ProviderWorld) -> Output {
    w.run_feature(&w.path, "COM-01")
        .arg("--no-ci-check")
        .output()
        .unwrap()
}

#[test]
fn after_a_switch_from_claude_to_pi_the_pi_session_continues_in_the_same_worktree_from_the_handoff()
{
    let agent = committing_agent();
    let pi = pi_agent();
    let w = world("claude-to-pi", &agent, &pi);
    w.pausing_gate();
    let first = run(&w);
    assert_eq!(first.status.code(), Some(0), "{}", printed(&first));
    let store = w.store();
    let run_id = w.only_run();
    let paused = store.load(&run_id).unwrap();
    assert!(pi.last_run().is_none(), "pi must not run before the switch");

    w.switch(&run_id, "implementer", "team-pi");
    let out = w.resume(&run_id);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    let run = pi
        .first_run()
        .expect("a pi implement session ran after the switch");
    assert!(
        run.cwd.ends_with(paused.worktree.file_name().unwrap()),
        "same worktree: {} vs {}",
        run.cwd.display(),
        paused.worktree.display()
    );
    let prompt = run.args.join(" ");
    assert!(prompt.contains("--model team/model"), "{prompt}");
    assert!(
        prompt.contains("Handoff from the previous session:"),
        "{prompt}"
    );
    assert!(prompt.contains("COM-01"), "{prompt}");
    let log = git(w.repo.root(), &["log", "--format=%s", &paused.branch]);
    assert!(
        log.contains("feat: pi continues the work"),
        "the pi commit lands on the run's branch: {log}"
    );
    let new_id = w.resumed_run(&run_id);
    assert_eq!(store.load(&new_id).unwrap().branch, paused.branch);
}

#[test]
fn a_switch_to_another_profile_of_the_same_harness_keeps_the_finished_implement_session() {
    let agent = committing_agent();
    let pi = pi_agent();
    let w = world("same-harness", &agent, &pi);
    w.pausing_gate();
    let first = run(&w);
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    let store = w.store();
    let run_id = w.only_run();
    let before = agent.first_run().expect("the first implement session ran");

    w.switch(&run_id, "implementer", "fast-claude");
    let out = w.resume(&run_id);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    // The finished session is not run again: the resumed run only inherits it.
    let new_id = w.resumed_run(&run_id);
    let events = store.events(&new_id).unwrap();
    assert!(
        !events.iter().any(
            |e| e.kind == "stage.started" && e.stage.as_deref() == Some("implement_and_review")
        ),
        "implement ran again: {:?}",
        events
            .iter()
            .map(|e| format!("{} {:?}", e.kind, e.stage))
            .collect::<Vec<_>>()
    );
    assert!(
        events
            .iter()
            .any(|e| e.kind == "stage.completed"
                && e.stage.as_deref() == Some("implement_and_review"))
    );
    assert!(before.args.join(" ").contains("/implement-and-review"));
    // pi, the project's reviewer, runs only for the delivery review, which comes after any
    // implement session.
    if let Some(first) = pi.first_run() {
        assert!(
            first
                .args
                .join(" ")
                .contains("You are the delivery reviewer"),
            "pi ran an implement session: {:?}",
            first.args
        );
    }
}

#[test]
fn after_a_switch_to_a_new_harness_the_new_work_is_gated_again_and_pushed() {
    let agent = committing_agent();
    let pi = pi_agent();
    let w = world("gate-again", &agent, &pi);
    let gate_runs = w.gate_pausing_once();
    let first = run(&w);
    assert_eq!(first.status.code(), Some(0), "{}", printed(&first));
    let store = w.store();
    let run_id = w.only_run();
    let paused = store.load(&run_id).unwrap();
    assert_eq!(
        std::fs::read_to_string(&gate_runs).unwrap().lines().count(),
        1
    );

    w.switch(&run_id, "implementer", "team-pi");
    let out = w.resume(&run_id);
    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));

    assert_eq!(
        std::fs::read_to_string(&gate_runs).unwrap().lines().count(),
        2,
        "the pi work must pass the gate"
    );
    let local = git(w.repo.root(), &["rev-parse", &paused.branch]);
    let remote = git(&w.remote, &["rev-parse", &paused.branch]);
    assert_eq!(
        remote.trim(),
        local.trim(),
        "the remote branch holds the pi commit"
    );
    assert!(git(&w.remote, &["log", "--format=%s", &paused.branch])
        .contains("feat: pi continues the work"));
}

#[test]
fn a_switch_whose_new_work_fails_the_gate_is_not_pushed() {
    let agent = committing_agent();
    let pi = pi_agent();
    let w = world("gate-fails", &agent, &pi);
    let gate_runs = w.gate_pausing_once();
    // The gate passes (and pauses) on its first run and fails on every later one.
    let script = w.base.join("gate.sh");
    let gate = std::fs::read_to_string(&script).unwrap();
    let pausing = gate.strip_suffix("exit 0\n").unwrap();
    let rejecting = format!(
        "{pausing}[ \"$(wc -l < '{}')\" -eq 1 ] || {{ echo 'gate: pi work rejected' >&2; exit 1; }}\nexit 0\n",
        gate_runs.display()
    );
    std::fs::write(&script, rejecting).unwrap();
    let first = run(&w);
    assert_eq!(first.status.code(), Some(0), "{}", printed(&first));
    let store = w.store();
    let run_id = w.only_run();
    let paused = store.load(&run_id).unwrap();

    w.switch(&run_id, "implementer", "team-pi");
    let out = w.resume(&run_id);

    assert_ne!(
        out.status.code(),
        Some(0),
        "a failing gate must fail the resumed run: {}",
        text(&out.stdout)
    );
    // A failing gate triggers fix attempts, so it runs more than once after the switch.
    assert!(
        std::fs::read_to_string(&gate_runs).unwrap().lines().count() >= 2,
        "the pi work reached the gate"
    );
    let on_remote = Command::new("git")
        .arg("-C")
        .arg(&w.remote)
        .args(["log", "--format=%s", &paused.branch])
        .output()
        .unwrap();
    assert!(
        !text(&on_remote.stdout).contains("feat: pi continues the work"),
        "rejected work must not be pushed"
    );
}

#[test]
fn a_switch_after_the_push_gates_the_new_work_again_and_pushes_it_on_top() {
    let agent = committing_agent();
    let pi = pi_agent();
    let w = world("switch-after-push", &agent, &pi);
    // A gate that only counts its runs; the pause is asked for by the remote while it takes the first push.
    let count = w.base.join("gate-runs");
    let script = w.base.join("gate.sh");
    write_executable(
        &script,
        &format!("#!/bin/sh\necho run >> '{}'\nexit 0\n", count.display()),
    );
    w.run_settings(&format!(
        "gate = [\"{}\"]\nexplain_failures = false\n",
        script.display()
    ));
    let seen = w.base.join("pushes-seen");
    write_executable(
        &w.remote.join("hooks/pre-receive"),
        &format!(
            "#!/bin/sh\necho push >> '{seen}'\n[ \"$(wc -l < '{seen}')\" -eq 1 ] && XDG_STATE_HOME='{state}' '{orq}' run pause \"$(ls '{state}/orq/runs')\" >'{log}' 2>&1\nexit 0\n",
            seen = seen.display(),
            orq = env!("CARGO_BIN_EXE_orq"),
            state = w.state.display(),
            log = w.base.join("pause.log").display()
        ),
    );

    let first = run(&w);
    assert_eq!(first.status.code(), Some(0), "{}", printed(&first));
    let store = w.store();
    let run_id = w.only_run();
    let paused = store.load(&run_id).unwrap();
    assert_eq!(
        std::fs::read_to_string(&seen).unwrap().lines().count(),
        1,
        "the first run pushed once, then paused"
    );
    assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 1);
    assert!(
        !git(&w.remote, &["log", "--format=%s", &paused.branch]).contains("pi continues"),
        "precondition: pi has not run"
    );

    w.switch(&run_id, "implementer", "team-pi");
    let out = w.resume(&run_id);
    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));

    assert_eq!(
        std::fs::read_to_string(&count).unwrap().lines().count(),
        2,
        "the pi work must pass the gate again"
    );
    assert_eq!(
        std::fs::read_to_string(&seen).unwrap().lines().count(),
        2,
        "and be pushed again"
    );
    let local = git(w.repo.root(), &["rev-parse", &paused.branch]);
    assert_eq!(
        git(&w.remote, &["rev-parse", &paused.branch]).trim(),
        local.trim()
    );
    assert!(git(&w.remote, &["log", "--format=%s", &paused.branch])
        .contains("feat: pi continues the work"));
}
