use std::process::Output;

use orq_orchestrator::{latest_checkpoint, record_checkpoint, RunStore};
use orq_test_support::{git, write_executable, write_ledger, FakeAgent, FakeProvider, LedgerEntry};

use crate::support::{
    agent_script, committing_agent, github, head_of, printed, real_program, stderr, text,
    ProviderWorld, World, PR_URL, SKIP_GATE_FIX,
};

const OTHER_URL: &str = "https://github.example/o/r/pull/99";

fn world(tag: &str, agent: &FakeAgent) -> ProviderWorld {
    world_with(tag, agent, github().build())
}

fn world_with(tag: &str, agent: &FakeAgent, provider: FakeProvider) -> ProviderWorld {
    let w = World::new("orq-resume-fx", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    agent_script(&w.base.join("bin/claude"), SKIP_GATE_FIX, agent);
    w.with_provider(provider)
}

/// `orq run` of COM-01 with `extra` arguments.
fn run(w: &ProviderWorld, extra: &[&str]) -> Output {
    w.run_feature(&w.path, "COM-01")
        .args(extra)
        .output()
        .unwrap()
}

fn start_paused(w: &ProviderWorld) -> (String, RunStore) {
    let gate_runs = w.pausing_gate();
    w.paused_run(&run(w, &["--no-ci-check"]), &gate_runs)
}

fn count_calls(w: &ProviderWorld, prefix: &[&str]) -> usize {
    w.provider
        .calls()
        .iter()
        .filter(|c| c.args.len() >= prefix.len() && c.args.iter().zip(prefix).all(|(a, b)| a == b))
        .count()
}

/// The target branch gets a new commit during setup, and the first gate asks for a pause, so the
/// run stops with its rebase and gate done. Every gate leaves its `GATE_BASE` as a line in
/// `gate-bases`. Returns the new commit of the target.
fn target_moves_and_first_gate_pauses(w: &World) -> String {
    let other = w.base.join("other");
    git(
        w.repo.root(),
        &[
            "clone",
            "--quiet",
            "--branch",
            "main",
            &w.remote.display().to_string(),
            &other.display().to_string(),
        ],
    );
    git(
        &other,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "moved",
        ],
    );
    let seen = w.base.join("gate-bases");
    let script = w.base.join("gate.sh");
    write_executable(
        &script,
        &format!(
            "#!/bin/sh\n[ -f '{seen}' ] || XDG_STATE_HOME='{state}' '{orq}' run pause \"$(ls '{state}/orq/runs')\" >/dev/null 2>&1\necho \"$GATE_BASE\" >> '{seen}'\n",
            seen = seen.display(),
            state = w.state.display(),
            orq = env!("CARGO_BIN_EXE_orq"),
        ),
    );
    w.run_settings(&format!(
        "gate = [\"{}\"]\nexplain_failures = false\nsetup = [[\"git\", \"-C\", \"{}\", \"push\", \"--quiet\", \"origin\", \"main\"]]\n",
        script.display(),
        other.display()
    ));
    head_of(&other)
}

#[test]
fn a_gate_rerun_after_a_resume_is_still_told_the_commit_the_branch_was_rebased_onto() {
    let agent = committing_agent();
    let red = "{\"total_count\":1,\"check_runs\":[{\"name\":\"test\",\"status\":\"completed\",\"conclusion\":\"failure\"}]}\n";
    let provider = github().reply(&["api"], red).build();
    let w = world_with("rebasedbase", &agent, provider);
    let moved = target_moves_and_first_gate_pauses(&w);
    let first = run(&w, &[]);
    assert!(
        text(&first.stdout).contains("state: paused"),
        "{}",
        printed(&first)
    );
    let run_id = w.only_run();

    let second = w.orq(&[
        "run",
        "resume",
        &run_id,
        "--yes",
        "--repo",
        w.repo.root().to_str().unwrap(),
    ]);

    let seen = std::fs::read_to_string(w.base.join("gate-bases")).unwrap();
    let bases: Vec<&str> = seen.lines().collect();
    assert!(
        bases.len() >= 2,
        "the gate ran again after the CI fix: {bases:?}\n{}",
        stderr(&second)
    );
    assert!(
        bases.iter().all(|base| *base == moved),
        "expected {moved}: {bases:?}"
    );
}

/// The events of the paused run turn unreadable while the next run reads its base, after the resume
/// has checked them. The rebase then cannot be carried, so the resume stops before it does anything,
/// and because a resume continues a feature's newest run, it leaves no run behind to take the
/// paused one's place.
#[test]
fn a_resume_that_cannot_carry_the_rebase_stops_and_the_paused_run_can_be_resumed_again() {
    let agent = committing_agent();
    let w = world("carryfails", &agent);
    let moved = target_moves_and_first_gate_pauses(&w);
    let first = run(&w, &[]);
    assert!(
        text(&first.stdout).contains("state: paused"),
        "{}",
        printed(&first)
    );
    let run_id = w.only_run();
    let store = w.store();
    let events = w.state.join("orq/runs").join(&run_id).join("events.jsonl");
    let intact = std::fs::read_to_string(&events).unwrap();
    let armed = w.base.join("break-events");
    std::fs::write(&armed, "").unwrap();
    // The next run reads its base from the local target branch; that read breaks the events.
    write_executable(
        &w.base.join("bin/git"),
        &format!(
            "#!/bin/sh\ncase \"$*\" in *'refs/heads/main^{{commit}}'*) if [ -f '{armed}' ]; then rm '{armed}'; echo broken >> '{events}'; fi;; esac\nexec '{real_git}' \"$@\"\n",
            armed = armed.display(),
            events = events.display(),
            real_git = real_program("git").display(),
        ),
    );

    let aborted = w.resume(&run_id);

    let stderr = stderr(&aborted);
    assert_ne!(aborted.status.code(), Some(0), "{}", printed(&aborted));
    assert!(stderr.contains("cannot carry the rebase"), "{stderr}");
    assert!(
        !armed.exists(),
        "reading the resume's base broke the events"
    );
    assert_eq!(
        store.run_ids().unwrap(),
        vec![run_id.clone()],
        "the aborted resume leaves no run behind"
    );
    assert_eq!(count_calls(&w, &["pr", "create"]), 0);
    // Apart from the broken line, the paused run was not touched.
    assert_eq!(
        std::fs::read_to_string(&events).unwrap(),
        format!("{intact}broken\n")
    );
    std::fs::write(&events, &intact).unwrap();
    assert_eq!(
        orq_orchestrator::summarize_run(&store.events(&run_id).unwrap()).phase,
        orq_orchestrator::RunPhase::Paused
    );

    let again = w.resume(&run_id);

    assert_eq!(again.status.code(), Some(0), "{}", printed(&again));
    let resumed = w.resumed_run(&run_id);
    assert_eq!(
        orq_orchestrator::rebased_onto(&store, &resumed)
            .unwrap()
            .as_deref(),
        Some(moved.as_str())
    );
}

#[test]
fn a_resumed_run_does_not_redo_the_stages_the_checkpoint_says_are_done() {
    let agent = committing_agent();
    let w = world("stages", &agent);
    let (run_id, store) = start_paused(&w);
    assert!(
        git(&w.remote, &["branch", "--list", "fix--COM-01"])
            .trim()
            .is_empty(),
        "paused before the push"
    );

    let second = w.resume(&run_id);

    let stdout = text(&second.stdout);
    assert_eq!(second.status.code(), Some(0), "{}", printed(&second));
    assert!(stdout.contains(&format!("review: {PR_URL}")), "{stdout}");
    // The gate had passed before the pause: it is not run again, and the push and review happen once.
    assert_eq!(
        std::fs::read_to_string(w.base.join("gate-runs"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert!(
        git(&w.remote, &["ls-tree", "-r", "--name-only", "fix--COM-01"]).contains("feature.txt")
    );
    assert_eq!(count_calls(&w, &["pr", "create"]), 1);
    assert_eq!(store.run_ids().unwrap().len(), 2);
}

#[test]
fn a_checkpoint_that_records_the_push_and_the_review_request_prevents_both_from_happening_again() {
    let agent = committing_agent();
    let w = world("effects", &agent);
    let (run_id, store) = start_paused(&w);
    // As if the run had paused after opening the review request: the push and the request are
    // recorded as done, so neither may be repeated (the remote has no branch and the forge no calls).
    let mut checkpoint = latest_checkpoint(&store, &run_id).unwrap().unwrap();
    checkpoint
        .completed_stages
        .extend(["push".to_string(), "review_request".to_string()]);
    checkpoint.next_stage = Some("ci".to_string());
    checkpoint.push_ref = Some(checkpoint.branch.clone());
    checkpoint.review_request_ref = Some(OTHER_URL.to_string());
    record_checkpoint(&store, &run_id, &checkpoint).unwrap();

    let second = w.resume(&run_id);

    let stdout = text(&second.stdout);
    assert_eq!(second.status.code(), Some(0), "{}", printed(&second));
    assert!(stdout.contains(&format!("review: {OTHER_URL}")), "{stdout}");
    assert!(
        git(&w.remote, &["branch", "--list", "fix--COM-01"])
            .trim()
            .is_empty(),
        "no second push"
    );
    assert_eq!(count_calls(&w, &["pr", "create"]), 0);
    assert_eq!(count_calls(&w, &["pr", "list"]), 0);
}

#[test]
fn a_detached_resume_returns_at_once_and_the_resumed_run_still_finishes() {
    let agent = committing_agent();
    let w = world("detached", &agent);
    let (run_id, store) = start_paused(&w);

    let out = w.orq(&[
        "run",
        "resume",
        &run_id,
        "--yes",
        "--no-ci-check",
        "--detach",
        "--repo",
        w.repo.root().to_str().unwrap(),
    ]);

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while count_calls(&w, &["pr", "create"]) == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert_eq!(count_calls(&w, &["pr", "create"]), 1);
    assert_eq!(
        std::fs::read_to_string(w.base.join("gate-runs"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert_eq!(store.run_ids().unwrap().len(), 2);
}

/// The web launcher runs exactly `orq run resume <run> --yes --detach --repo <repo>` and reads its output:
/// a refusal must start `orq: cannot resume <run>:` and a started resume must print `run: <id>`.
#[test]
fn the_launchers_resume_command_refuses_in_its_own_words_and_names_the_run_it_started() {
    let agent = committing_agent();
    let w = world("launcher-contract", &agent);
    let repo = w.repo.root().to_str().unwrap().to_string();

    let unknown = w.orq(&[
        "run",
        "resume",
        "no-such-run",
        "--yes",
        "--detach",
        "--repo",
        &repo,
    ]);
    let stderr = stderr(&unknown);
    assert_eq!(unknown.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.starts_with("orq: cannot resume no-such-run"),
        "{stderr}"
    );

    let (run_id, _store) = start_paused(&w);
    let started = w.orq(&[
        "run", "resume", &run_id, "--yes", "--detach", "--repo", &repo,
    ]);
    let stdout = text(&started.stdout);
    assert_eq!(started.status.code(), Some(0), "{}", printed(&started));
    assert!(
        stdout
            .lines()
            .any(|l| l.starts_with("run: ") && l.len() > 5),
        "{stdout}"
    );
}

/// A run whose events cannot be read is the operator's problem, not a reason the run may not resume:
/// the launcher takes only a message that starts `cannot resume` for a refusal.
#[test]
fn a_run_whose_events_cannot_be_read_does_not_claim_it_cannot_resume() {
    let agent = committing_agent();
    let w = world("launcher-unreadable", &agent);
    let repo = w.repo.root().to_str().unwrap().to_string();
    let (run_id, _store) = start_paused(&w);
    std::fs::write(
        w.state.join("orq/runs").join(&run_id).join("events.jsonl"),
        "{ not json\n",
    )
    .unwrap();

    let out = w.orq(&[
        "run", "resume", &run_id, "--yes", "--detach", "--repo", &repo,
    ]);

    let stderr = stderr(&out);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.starts_with("orq: "), "{stderr}");
    assert!(!stderr.starts_with("orq: cannot resume"), "{stderr}");
}
