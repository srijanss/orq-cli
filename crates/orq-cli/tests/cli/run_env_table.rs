use std::process::Output;

use orq_test_support::{write_ledger, LedgerEntry};

use crate::support::{agent_script, committing_agent, github, path_with, stderr, World};

fn world(tag: &str) -> World {
    let w = World::new("orq-run-env-table", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    w
}

/// Runs `orq run` with a `claude` that appends `CARGO_INCREMENTAL` as it was started with to
/// `agent-seen` (`unset` when it is not in the environment), then commits the feature.
fn run(w: &World) -> Output {
    let agent = committing_agent();
    let provider = github().build();
    let bin = w.base.join("bin");
    let first = format!(
        "printf '%s\\n' \"${{CARGO_INCREMENTAL-unset}}\" >> '{}'",
        w.base.join("agent-seen").display()
    );
    agent_script(&bin.join("claude"), &first, &agent);
    w.run_feature(&path_with(&[bin, provider.bin_dir()]), "COM-01")
        .arg("--no-ci-check")
        // A value orq itself was started with, which the project's own setting replaces.
        .env("CARGO_INCREMENTAL", "1")
        .output()
        .unwrap()
}

#[test]
fn the_session_and_the_gate_run_with_the_env_table_and_the_settings_event_lists_its_names() {
    let w = world("applied");
    let gate_seen = w.base.join("gate-seen");
    w.run_settings(&format!(
        "gate = [\"sh\", \"-c\", \"printf '%s' \\\"${{CARGO_INCREMENTAL-unset}}\\\" > {}\"]\n\n[env]\nCARGO_INCREMENTAL = \"0\"\n",
        gate_seen.display()
    ));

    let out = run(&w);

    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let seen = std::fs::read_to_string(w.base.join("agent-seen")).unwrap_or_default();
    assert_eq!(seen.lines().next(), Some("0"), "the implement session");
    assert_eq!(
        std::fs::read_to_string(&gate_seen).unwrap_or_default(),
        "0",
        "the gate"
    );
    let events = w.store().events(&w.only_run()).unwrap();
    let event = events
        .iter()
        .find(|event| event.kind == "run.settings")
        .expect("a run.settings event");
    assert_eq!(
        event.payload["env_names"],
        serde_json::json!(["CARGO_INCREMENTAL"])
    );
    let event = serde_json::to_string(event).unwrap();
    assert!(!event.contains("\"0\""), "no value in the event: {event}");
}

#[test]
fn a_variable_orq_derives_for_the_run_wins_over_the_same_name_in_the_env_table() {
    let w = world("precedence");
    std::fs::write(w.repo.root().join(".env"), "DB_NAME=shop\n").unwrap();
    let gate_seen = w.base.join("gate-seen");
    w.run_settings(&format!(
        "gate = [\"sh\", \"-c\", \"printf '%s %s' \\\"$DB_NAME\\\" \\\"${{CARGO_INCREMENTAL-unset}}\\\" > {}\"]\n\n[env]\nDB_NAME = \"mine\"\nCARGO_INCREMENTAL = \"0\"\n",
        gate_seen.display()
    ));

    let out = run(&w);

    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        std::fs::read_to_string(&gate_seen).unwrap_or_default(),
        "shop_fix_com_01 0",
        "the gate: orq's database name, the project's own setting beside it"
    );
}
