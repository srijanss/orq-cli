//! The settings a run goes by: the copy it wrote beside its record when it started, and when that
//! copy is missing or cannot be read, the settings it started with, never each setting's default.

use std::collections::BTreeMap;
use std::path::PathBuf;

use orq_orchestrator::{FrozenSettings, RunRecord, RunStore};

fn store(tag: &str) -> RunStore {
    let dir = orq_test_support::process_temp_dir()
        .join(format!("orq-frozen-settings-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    RunStore::new(&dir)
}

fn record(run_id: &str) -> RunRecord {
    RunRecord {
        delivery: Default::default(),
        run_id: run_id.to_string(),
        project_id: "repo-1".to_string(),
        feature_id: "COM-02".to_string(),
        remote: "origin".to_string(),
        provider: "github".to_string(),
        target_branch: "main".to_string(),
        base_sha: "0123456789abcdef0123456789abcdef01234567".to_string(),
        branch: "fix--COM-02".to_string(),
        worktree: PathBuf::from(".claude/worktrees/fix--COM-02"),
        repository: String::new(),
        profiles: BTreeMap::new(),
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
