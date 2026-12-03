//! The run's settings event lists the names of the `[env]` variables the run applied, never values.

use std::collections::BTreeMap;
use std::path::PathBuf;

use orq_orchestrator::{record_env_settings, RunRecord, RunStore};

fn store(tag: &str) -> (RunStore, RunRecord) {
    let dir = orq_test_support::process_temp_dir()
        .join(format!("orq-run-env-event-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = RunStore::new(&dir);
    let record = RunRecord {
        delivery: Default::default(),
        run_id: "run-1".into(),
        project_id: "repo-1".into(),
        feature_id: "COM-02".into(),
        remote: "origin".into(),
        provider: "github".into(),
        target_branch: "main".into(),
        base_sha: "a".repeat(40),
        branch: "fix--COM-02".into(),
        worktree: PathBuf::from("/w"),
        repository: String::new(),
        profiles: BTreeMap::new(),
    };
    store.create(&record).unwrap();
    (store, record)
}

#[test]
fn the_settings_event_lists_the_env_names_and_no_values() {
    let (store, record) = store("names");
    let env = vec![
        ("CARGO_INCREMENTAL".to_string(), "0".to_string()),
        ("RUSTFLAGS".to_string(), "-C secret".to_string()),
    ];

    record_env_settings(&store, &record, &env).unwrap();

    let events = store.events("run-1").unwrap();
    let event = events
        .iter()
        .find(|event| event.kind == "run.settings")
        .expect("a settings event");
    assert_eq!(
        event.payload["env_names"],
        serde_json::json!(["CARGO_INCREMENTAL", "RUSTFLAGS"])
    );
    let text = event.payload.to_string();
    assert!(
        !text.contains("secret") && !text.contains("\"0\""),
        "no value: {text}"
    );
}
