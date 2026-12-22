use std::path::PathBuf;
use std::process::Command;

use orq_orchestrator::{RunPhase, RunStore};

use crate::run_pause_command::{event, record, state_home};
use crate::support::{orq_with_state, stderr};

fn seed(tag: &str) -> (PathBuf, RunStore) {
    let (home, store) = state_home("orq-run-stop", tag);
    store.create(&record("/tmp/w".into())).unwrap();
    store.append_event(&event("e0", "stage.started")).unwrap();
    (home, store)
}

#[test]
fn stopping_a_live_run_ends_its_owner_process_and_records_it_failed() {
    let (home, store) = seed("live");
    let owner = Command::new("sleep").arg("60").spawn().unwrap();
    orq_orchestrator::record_owner(&store, "run-1", owner.id()).unwrap();

    // A real owner is reaped by its own parent; reap this one the same way, concurrently.
    let reaper = std::thread::spawn(move || {
        let mut owner = owner;
        owner.wait().unwrap()
    });

    let out = orq_with_state(&home, &["run", "stop", "run-1"]);

    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        !reaper.join().unwrap().success(),
        "the owner process was ended"
    );
    let events = store.events("run-1").unwrap();
    assert_eq!(
        orq_orchestrator::summarize_run(&events).phase,
        RunPhase::Failed
    );

    let again = orq_with_state(&home, &["run", "stop", "run-1"]);
    assert!(
        !again.status.success(),
        "a stopped run cannot be stopped again"
    );
    let stderr = stderr(&again);
    assert!(stderr.contains("failed"), "{stderr}");
}

#[test]
fn stopping_an_unknown_run_or_with_a_bad_argument_is_refused() {
    let (home, store) = seed("bad");
    for args in [
        &["run", "stop", "no-such-run"][..],
        &["run", "stop", "../x"][..],
        &["run", "stop"][..],
    ] {
        assert!(!orq_with_state(&home, args).status.success(), "{args:?}");
    }
    assert_eq!(store.events("run-1").unwrap().len(), 1);
}
