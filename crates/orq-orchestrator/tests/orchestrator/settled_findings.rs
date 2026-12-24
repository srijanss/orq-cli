//! Which of the features orq reopened for a finding are settled: the run's review records no longer
//! have the finding open, so delivering the run completes them.

use std::fs;

use orq_orchestrator::{cleanup_worktree, settled_reopened_features, CiOutcome, RunStore};

use crate::support::{event, repo_and_worktree, run_record, scratch};

#[test]
fn a_reopened_feature_is_settled_only_when_its_finding_is_read_as_no_longer_open() {
    let findings = |status: &str| {
        Some(format!(
            // `other` was decided too, but orq reopened no feature for it.
            r#"{{"review:abc1234": [{{"id": "leak", "status": "{status}"}}, {{"id": "other", "status": "deferred"}}]}}"#
        ))
    };
    let cases = [
        ("deferred", findings("deferred"), true),
        ("rejected", findings("rejected"), true),
        ("accepted", findings("accepted"), true),
        // A fixed finding is removed from the records.
        ("removed", Some("{}".to_string()), true),
        ("open", findings("open"), false),
        ("malformed", Some("{ not json".to_string()), false),
        ("missing", None, false),
        // An entry whose decision cannot be read may be the open one.
        (
            "no-status",
            Some(r#"{"review:abc1234": [{"id": "leak"}]}"#.to_string()),
            false,
        ),
        (
            "no-id",
            Some(r#"{"review:abc1234": [{"status": "open"}]}"#.to_string()),
            false,
        ),
    ];
    for (tag, records, settled) in cases {
        let root = scratch("orq-settled-findings", tag);
        let (_, worktree, base_sha) = repo_and_worktree(&root);
        fs::write(root.join("repo/.git/info/exclude"), ".tdd-*\n").unwrap();
        if let Some(records) = records {
            fs::write(worktree.join(".tdd-review-findings.json"), records).unwrap();
        }
        let store = RunStore::new(&root.join("state"));
        let record = orq_orchestrator::RunRecord {
            base_sha,
            ..run_record("COM-02", &worktree)
        };
        store.start_run(&record).unwrap();
        // The run that reopened the finding was resumed as the run that delivers.
        let next = orq_orchestrator::RunRecord {
            run_id: "run-2".to_string(),
            ..record.clone()
        };
        store.create(&next).unwrap();
        let reopened = serde_json::json!({"feature": "leak", "finding": "leak", "round": 2});
        store
            .append_event(&event(&record, "ledger.finding_reopened", reopened))
            .unwrap();
        let carried = serde_json::json!({ "from": "run-1" });
        store
            .append_event(&event(&next, "run.sessions_carried", carried))
            .unwrap();
        let expected: Vec<String> = settled.then(|| "leak".to_string()).into_iter().collect();

        assert_eq!(
            settled_reopened_features(&store, "run-2"),
            expected,
            "{tag}"
        );

        // What was settled is still known once the worktree is gone.
        cleanup_worktree(&store, "run-2", true, &CiOutcome::Skipped).unwrap();
        assert!(!worktree.exists(), "{tag}");
        assert_eq!(
            settled_reopened_features(&store, "run-2"),
            expected,
            "{tag}, worktree gone"
        );
    }
}

/// Once a delivery has completed it, a pending `leak` is someone else's doing, until reopened again.
#[test]
fn a_reopened_feature_already_completed_is_not_settled_until_reopened_again() {
    let root = scratch("orq-settled-findings", "completed");
    let (_, worktree, _) = repo_and_worktree(&root);
    fs::write(worktree.join(".tdd-review-findings.json"), "{}").unwrap();
    let store = RunStore::new(&root.join("state"));
    let record = run_record("COM-02", &worktree);
    store.start_run(&record).unwrap();
    let append = |kind: &str, payload| store.append_event(&event(&record, kind, payload)).unwrap();
    let reopened = serde_json::json!({"feature": "leak", "finding": "leak", "round": 2});
    append("ledger.finding_reopened", reopened.clone());
    append(
        "ledger.completed_by_run",
        serde_json::json!({"features": ["leak"]}),
    );
    assert!(settled_reopened_features(&store, "run-1").is_empty());

    append("ledger.finding_reopened", reopened);
    assert_eq!(settled_reopened_features(&store, "run-1"), ["leak"]);
}

/// Run-1 reopens `leak` and run-2 resumes it; run-3, of `leak` itself, started before or between them.
#[test]
fn a_reopened_feature_another_run_took_since_it_was_reopened_is_not_settled() {
    let cases = [
        ("taken-before-the-reopening", "09", vec!["leak".to_string()]),
        ("taken-before-the-resume", "11", Vec::new()),
    ];
    for (tag, hour, expected) in cases {
        let root = scratch("orq-settled-taken", tag);
        let (_, worktree, _) = repo_and_worktree(&root);
        fs::write(worktree.join(".tdd-review-findings.json"), "{}").unwrap();
        let store = RunStore::new(&root.join("state"));
        let at = |id: &str, feature: &str, hour: &str, kind: &str, payload| {
            let record = orq_orchestrator::RunRecord {
                run_id: id.to_string(),
                ..run_record(feature, &worktree)
            };
            let mut event = event(&record, kind, payload);
            event.occurred_at = format!("2026-11-02T{hour}:00:00Z");
            store.create(&record).unwrap();
            store.append_event(&event).unwrap();
        };
        let reopened = serde_json::json!({"feature": "leak", "finding": "leak", "round": 2});
        at("run-1", "COM-02", "10", "ledger.finding_reopened", reopened);
        at("run-3", "leak", hour, "run.launched", serde_json::json!({}));
        let carried = serde_json::json!({ "from": "run-1" });
        at("run-2", "COM-02", "12", "run.sessions_carried", carried);

        assert_eq!(
            settled_reopened_features(&store, "run-2"),
            expected,
            "{tag}"
        );
    }
}
