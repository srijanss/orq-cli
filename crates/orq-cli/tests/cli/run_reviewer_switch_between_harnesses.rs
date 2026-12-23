use orq_test_support::{write_ledger, LedgerEntry};

use crate::support::{
    agent_script, committing_agent, github, printed, stderr, World, PROFILES, SKIP_GATE_FIX,
};

#[test]
fn a_reviewer_on_pi_switches_to_claude_and_the_implement_session_named_pi_before_the_switch() {
    let agent = committing_agent();
    let w = World::new("orq-reviewer-switch", "pi-to-claude").with_provider(github().build());
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    agent_script(&w.base.join("bin/claude"), SKIP_GATE_FIX, &agent);
    std::fs::write(w.repo.root().join(".orq.toml"), PROFILES).unwrap();
    let count = w.pausing_gate();
    let first = w
        .run_feature(&w.path, "COM-01")
        .args(["--no-ci-check", "--reviewer", "team-pi"])
        .output()
        .unwrap();
    assert_eq!(first.status.code(), Some(0), "{}", printed(&first));
    assert_eq!(std::fs::read_to_string(count).unwrap().lines().count(), 1);
    let store = w.store();
    let run_id = w.only_run();
    assert_eq!(
        store.load(&run_id).unwrap().profiles["reviewer"].harness,
        "pi"
    );
    // The implement session was told to review with pi.
    let implement = agent.first_run().expect("the agent ran").args.join(" ");
    assert!(
        implement.contains("--reviewer pi --model team/model"),
        "{implement}"
    );

    w.switch(&run_id, "reviewer", "fast-claude");
    let out = w.resume(&run_id);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    // A paused run resumes after its agent session: the only session after it is the description draft, which names no reviewer.
    let after = agent.last_run().expect("the agent ran").args.join(" ");
    assert!(
        !after.contains("--reviewer") && !after.contains("team/model"),
        "{after}"
    );
    let new_id = w.resumed_run(&run_id);
    let profile = store.load(&new_id).unwrap().profiles["reviewer"].clone();
    assert_eq!(
        (profile.harness.as_str(), profile.model.as_str()),
        ("claude", "sonnet")
    );
    let switched: Vec<_> = store
        .events(&new_id)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "run.model_switched")
        .collect();
    assert_eq!(switched.len(), 1);
    assert_eq!(switched[0].payload["from"]["harness"], "pi");
    assert_eq!(switched[0].payload["to"]["harness"], "claude");
}
