//! The settings a run goes by: the copy it wrote beside its record when it started, and when that
//! copy is missing or cannot be read, the settings it started with, never each setting's default.

use orq_orchestrator::{FrozenSettings, RunRecord, RunStore};

use crate::support::{run_record, scratch};

fn store(tag: &str) -> RunStore {
    RunStore::new(&scratch("orq-frozen-settings", tag))
}

fn record(run_id: &str) -> RunRecord {
    RunRecord {
        run_id: run_id.to_string(),
        ..run_record("COM-02", ".claude/worktrees/fix--COM-02")
    }
}

/// A project that had its delivery review off when the run started.
fn started_with() -> FrozenSettings {
    FrozenSettings {
        delivery_review: false,
        pull_target_before_runs: true,
        max_active_runs: Some(2),
        min_free_disk_gb: None,
        machine_max_active: None,
        machine_min_free_disk_gb: Some(5),
    }
}

#[test]
fn a_run_whose_settings_were_not_written_goes_by_the_settings_it_started_with() {
    let store = store("missing");
    store.create(&record("run-1")).unwrap();

    let settings = store.frozen_settings_or("run-1", started_with);

    assert_eq!(settings, started_with());
}

#[test]
fn a_run_whose_settings_cannot_be_read_goes_by_the_settings_it_started_with() {
    let store = store("unreadable");
    store.create(&record("run-1")).unwrap();
    store
        .write_run_file("run-1", "settings.json", b"{\"delivery_review\":")
        .unwrap();

    let settings = store.frozen_settings_or("run-1", started_with);

    assert_eq!(settings, started_with());
}
