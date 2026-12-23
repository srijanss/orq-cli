use orq_orchestrator::{
    read_handoff, write_handoff, HandoffDiff, PlanItem, RunRecord, RunStore, HANDOFF_FILE,
};

use crate::support::{run_record, scratch};

fn store(tag: &str) -> (RunStore, RunRecord) {
    let store = RunStore::new(&scratch("orq-handoff-read", tag));
    let record = RunRecord {
        run_id: "run-2".into(),
        ..run_record("COM-02", "/repo/.claude/worktrees/fix--COM-02")
    };
    store.create(&record).unwrap();
    (store, record)
}

#[test]
fn a_written_handoff_is_read_back_unchanged_and_a_run_without_one_has_none() {
    let (store, record) = store("roundtrip");
    assert_eq!(read_handoff(&store, "run-2").unwrap(), None);

    let plan = vec![PlanItem {
        id: "COM-02".into(),
        description: None,
        status: "pending".into(),
    }];
    let diff = HandoffDiff {
        base_sha: "a".repeat(40),
        head_sha: "b".repeat(40),
        files: Vec::new(),
    };
    write_handoff(&store, &record, "run-2", plan.clone(), diff).unwrap();
    let handoff = read_handoff(&store, "run-2").unwrap().expect("the handoff");
    assert_eq!(handoff.plan, plan);
    assert_eq!(handoff.run_id, "run-2");

    // A file that is not a handoff is an error, not "no handoff".
    store
        .write_run_file("run-2", HANDOFF_FILE, b"{not json")
        .unwrap();
    assert!(read_handoff(&store, "run-2").is_err());
}

#[test]
fn an_unreadable_wrongly_shaped_or_oversized_handoff_is_an_error_and_file_names_are_plain() {
    let (store, _) = store("errors");
    let dir = store
        .write_run_file("run-2", "marker", b"x")
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    std::fs::create_dir(dir.join(HANDOFF_FILE)).unwrap();
    assert!(
        read_handoff(&store, "run-2").is_err(),
        "a directory is not an absent handoff"
    );
    std::fs::remove_dir(dir.join(HANDOFF_FILE)).unwrap();

    store
        .write_run_file("run-2", HANDOFF_FILE, b"{\"schema_version\":1}")
        .unwrap();
    assert!(
        read_handoff(&store, "run-2").is_err(),
        "valid JSON of the wrong shape"
    );

    store
        .write_run_file("run-2", HANDOFF_FILE, &vec![b' '; 5 * 1024 * 1024])
        .unwrap();
    assert!(read_handoff(&store, "run-2").is_err(), "an oversized file");

    assert_eq!(
        store
            .read_run_file("run-2", "marker", u64::MAX)
            .unwrap()
            .as_deref(),
        Some(&b"x"[..])
    );
    for name in ["", ".hidden", "a/b", "a\\b"] {
        assert!(store.read_run_file("run-2", name, 10).is_err(), "{name:?}");
    }
}
