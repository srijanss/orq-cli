use orq_test_support::{git, write_ledger, FakeAgent, LedgerEntry};

use crate::support::{agent_script, github, printed, ProviderWorld, World, SKIP_GATE_FIX};

const PROFILES: &str = "[models.fast-claude]\nharness = \"claude\"\nmodel = \"sonnet\"\n\n[models.team-pi]\nharness = \"pi\"\nmodel = \"team/model\"\n";

fn world(tag: &str, claude: &FakeAgent, pi: &FakeAgent) -> ProviderWorld {
    let w = World::new("orq-pi-to-claude", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    agent_script(&w.base.join("bin/claude"), SKIP_GATE_FIX, claude);
    agent_script(&w.base.join("bin/pi"), SKIP_GATE_FIX, pi);
    w.with_provider(github().build())
}

#[test]
fn after_a_switch_from_pi_to_claude_the_claude_session_continues_in_the_same_worktree_from_the_handoff(
) {
    let claude = FakeAgent::builder()
        .write_file("claude.txt", "from claude\n")
        .commit("feat: claude continues the work")
        .build();
    let pi = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: pi starts the feature")
        .build();
    let w = world("pi-to-claude", &claude, &pi);
    std::fs::write(w.repo.root().join(".orq.toml"), PROFILES).unwrap();
    w.gate_pausing_once();
    let repo = w.repo.root().to_str().unwrap().to_string();
    let first = w.orq(&[
        "run",
        "--repo",
        &repo,
        "--feature",
        "COM-01",
        "--implementer",
        "team-pi",
        "--remote",
        "origin",
        "--target",
        "main",
        "--no-ci-check",
    ]);
    assert_eq!(first.status.code(), Some(0), "{}", printed(&first));
    let run_id = w.only_run();
    let paused = w.store().load(&run_id).unwrap();
    assert!(pi.first_run().is_some(), "pi implemented the feature first");
    assert!(
        claude.last_run().is_none(),
        "claude must not run before the switch"
    );

    w.switch(&run_id, "implementer", "fast-claude");
    let out = w.resume(&run_id);
    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));

    let run = claude
        .first_run()
        .expect("a claude implement session ran after the switch");
    assert_eq!(
        run.cwd, paused.worktree,
        "claude must run in the paused run's own worktree"
    );
    let prompt = run.args.join(" ");
    assert!(prompt.contains("--model sonnet"), "{prompt}");
    assert!(
        prompt.contains("Handoff from the previous session:"),
        "{prompt}"
    );
    assert!(prompt.contains("COM-01"), "{prompt}");
    // The handoff carries what pi did, not only a heading: its checkout and the file it changed.
    assert!(
        prompt.contains(&format!("Checkout: {}", paused.worktree.display())),
        "{prompt}"
    );
    assert!(prompt.contains("- feature.txt (+1 -0)"), "{prompt}");
    let log = git(w.repo.root(), &["log", "--format=%s", &paused.branch]);
    assert!(
        log.contains("feat: claude continues the work"),
        "the claude commit lands on the run's branch: {log}"
    );
    assert!(
        log.contains("feat: pi starts the feature"),
        "pi's commit is kept under claude's: {log}"
    );
    assert_eq!(
        git(
            w.repo.root(),
            &["show", &format!("{}:feature.txt", paused.branch)]
        ),
        "done\n"
    );
    assert_eq!(
        git(
            w.repo.root(),
            &["show", &format!("{}:claude.txt", paused.branch)]
        ),
        "from claude\n"
    );
    let resumed = w.resumed_run(&run_id);
    assert_eq!(w.store().load(&resumed).unwrap().branch, paused.branch);
}
