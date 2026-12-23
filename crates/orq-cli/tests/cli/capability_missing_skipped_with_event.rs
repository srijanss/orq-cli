use orq_orchestrator::Event;
use orq_test_support::{write_ledger, FakeAgent, LedgerEntry};

use crate::support::{agent_script, github, printed, ProviderWorld, World, SKIP_GATE_FIX};

const PROFILES: &str = "[models.fast-claude]\nharness = \"claude\"\nmodel = \"sonnet\"\n\n[models.team-pi]\nharness = \"pi\"\nmodel = \"team/model\"\n";

fn run_with(tag: &str, profile: &str, run_toml: Option<&str>) -> (ProviderWorld, Vec<Event>) {
    let claude = FakeAgent::builder()
        .write_file("claude.txt", "c\n")
        .commit("feat: claude")
        .build();
    let pi = FakeAgent::builder()
        .write_file("pi.txt", "p\n")
        .commit("feat: pi")
        .build();
    let w = World::new("orq-capability-skipped", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    agent_script(&w.base.join("bin/claude"), SKIP_GATE_FIX, &claude);
    agent_script(&w.base.join("bin/pi"), SKIP_GATE_FIX, &pi);
    std::fs::write(w.repo.root().join(".orq.toml"), PROFILES).unwrap();
    if let Some(body) = run_toml {
        w.run_settings(body);
    }
    let w = w.with_provider(github().build());
    let out = w.orq(&[
        "run",
        "--repo",
        w.repo.root().to_str().unwrap(),
        "--feature",
        "COM-01",
        "--implementer",
        profile,
        "--remote",
        "origin",
        "--target",
        "main",
        "--no-ci-check",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let events = w.store().events(&w.only_run()).unwrap();
    // keep agents alive until the run is read
    drop((claude, pi));
    (w, events)
}

fn skipped(events: &[Event]) -> Vec<&Event> {
    events
        .iter()
        .filter(|e| e.kind == "capability.skipped")
        .collect()
}

#[test]
fn a_harness_without_remote_control_skips_it_and_the_run_records_which_harness_and_capability() {
    let (_w, events) = run_with("pi", "team-pi", None);
    let skipped = skipped(&events);
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert_eq!(skipped[0].payload["harness"], "pi");
    assert_eq!(skipped[0].payload["capability"], "remote_control");
    assert_eq!(skipped[0].stage.as_deref(), Some("implement_and_review"));
}

#[test]
fn a_harness_that_has_the_capability_or_a_run_that_does_not_ask_for_it_records_no_skip() {
    let (_w, claude_events) = run_with("claude", "fast-claude", None);
    assert!(skipped(&claude_events).is_empty(), "{claude_events:?}");
    let (_w2, off_events) = run_with("pi-off", "team-pi", Some("remote_control = false\n"));
    assert!(skipped(&off_events).is_empty(), "{off_events:?}");
}
