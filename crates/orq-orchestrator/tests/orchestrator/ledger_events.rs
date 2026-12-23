//! What a run did to the ledger on the agent's behalf (handed a feature back, completed it at
//! delivery, saw the session add another) is recorded in the run's events.

use orq_orchestrator::{record_ledger_features, RunStore};

use crate::support::{feat_record as record, scratch};

fn store(tag: &str) -> RunStore {
    RunStore::new(&scratch("orq-ledger-events", tag))
}

#[test]
fn the_features_a_ledger_change_touched_are_recorded_under_its_kind() {
    let store = store("recorded");
    store.start_run(&record("run-1")).unwrap();

    record_ledger_features(
        &store,
        &record("run-1"),
        "ledger.handed_back",
        &["a".to_string(), "b".to_string()],
    )
    .unwrap();

    let events = store.events("run-1").unwrap();
    let event = events
        .iter()
        .find(|e| e.kind == "ledger.handed_back")
        .expect("a ledger.handed_back event");
    assert_eq!(event.payload, serde_json::json!({ "features": ["a", "b"] }));
    assert_eq!(
        (event.run_id.as_str(), event.feature_id.as_str()),
        ("run-1", "feat")
    );
}
