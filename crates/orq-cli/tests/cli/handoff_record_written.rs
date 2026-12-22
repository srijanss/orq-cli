use orq_test_support::{write_ledger, LedgerEntry};

use crate::support::{
    agent_script, committing_agent, github, printed, stderr, text, World, PROFILES, SKIP_GATE_FIX,
};

#[test]
fn a_switch_writes_a_handoff_with_the_plan_the_diff_the_gate_and_the_checkout_but_no_transcript() {
    let agent = committing_agent();
    let w = World::new("orq-reviewer-switch", "handoff").with_provider(github().build());
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    agent_script(&w.base.join("bin/claude"), SKIP_GATE_FIX, &agent);
    std::fs::write(w.repo.root().join(".orq.toml"), PROFILES).unwrap();
    w.pausing_gate();
    let first = w
        .run_feature(&w.path, "COM-01")
        .arg("--no-ci-check")
        .output()
        .unwrap();
    assert_eq!(first.status.code(), Some(0), "{}", printed(&first));
    let stdout = text(&first.stdout);
    let pause_log = std::fs::read_to_string(w.base.join("pause.log")).unwrap_or_default();
    assert!(
        stdout.contains("state: paused"),
        "{stdout}\npause: {pause_log}"
    );
    let run_id = w.only_run();
    let paused = w.store().load(&run_id).unwrap();

    w.switch(&run_id, "implementer", "fast-claude");
    let out = w.resume(&run_id);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    let new_id = w.resumed_run(&run_id);
    let path = w.state.join("orq/runs").join(&new_id).join("handoff.json");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        let events = w.store().events(&new_id).unwrap_or_default();
        let kinds: Vec<String> = events
            .iter()
            .map(|event| format!("{} {}", event.kind, event.payload))
            .collect();
        panic!(
            "no handoff.json: {e}\n{}\n{}",
            kinds.join("\n"),
            stderr(&out)
        )
    });
    let handoff: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(handoff["from_run"], run_id.as_str());
    assert_eq!(handoff["branch"], paused.branch.as_str());
    assert_eq!(handoff["worktree"], paused.worktree.to_str().unwrap());
    let plan = handoff["plan"].as_array().expect("the feature plan");
    assert!(
        plan.iter()
            .any(|f| f["id"] == "COM-01" && f["status"] == "pending"),
        "{plan:?}"
    );
    let files = handoff["diff"]["files"]
        .as_array()
        .expect("the diff against the base");
    assert!(
        files.iter().any(|f| f["path"] == "feature.txt"),
        "{files:?}"
    );
    assert_eq!(handoff["gate"]["outcome"], "passed", "{}", handoff["gate"]);
    // A handoff carries state, not the conversation: no transcript or session ids.
    for key in [
        "transcript",
        "messages",
        "conversation",
        "session_id",
        "sessions",
    ] {
        assert!(handoff.get(key).is_none(), "handoff must not hold {key}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
