//! The run's settings event lists the names of the `[env]` variables the run applied, never values.

use orq_orchestrator::record_env_settings;

use crate::support::stored_run;

#[test]
fn the_settings_event_lists_the_env_names_and_no_values() {
    let (store, record) = stored_run("orq-run-env-event", "names", "/w");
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
