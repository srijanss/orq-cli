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
