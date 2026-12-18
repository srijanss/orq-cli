#![cfg(unix)]

use std::fs;
use std::path::PathBuf;

use orq_agents::{adapter_for, ImplementRequest, ModelSpec};
use orq_core::FeatureStatus;
use orq_features::{
    implementing_run, in_implement_step, load_ledger, promote_feature, reopen_completed_feature,
    reopen_open_findings, LedgerStatus, PromoteError, FINDING_REOPENED,
};

const LEDGER: &str = "[\n  {\"featureName\": \"run-feature\", \"status\": \"in_progress\"},\n  {\"featureName\": \"fix-leak\", \"status\": \"completed\", \"recordedAt\": \"2026-11-20T10:00:00Z\"},\n  {\"featureName\": \"other\", \"status\": \"completed\"}\n]\n";

/// A scratch project root holding `LEDGER` and a worktree beside it holding the run's review ledger.
fn scratch(label: &str, findings: &str, rounds: &str) -> (PathBuf, PathBuf) {
    let dir = orq_test_support::process_temp_dir()
        .join(format!("orq-reopen-finding-{}-{label}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let worktree = dir.join("worktree");
    fs::create_dir_all(&worktree).unwrap();
    let ledger = dir.join(".tdd-features.json");
    fs::write(&ledger, LEDGER).unwrap();
    fs::write(worktree.join(".tdd-review-findings.json"), findings).unwrap();
    fs::write(worktree.join(".tdd-review-rounds.json"), rounds).unwrap();
    (ledger, worktree)
}

fn status(ledger: &PathBuf, name: &str) -> LedgerStatus {
    load_ledger(ledger)
        .unwrap()
        .into_iter()
        .find(|e| e.feature_name == name)
        .unwrap()
        .status
}

fn spec(harness: &str, model: &str) -> ModelSpec {
    ModelSpec {
        harness: harness.to_string(),
        model: model.to_string(),
        thinking: None,
    }
}

fn prompt(reopened: &[&str]) -> String {
    let request = ImplementRequest {
        features: &["run-feature"],
        implementer: spec("claude", "opus"),
        reviewer: spec("pi", "kimi-k3"),
        context: None,
        exit_marker: None,
        attended: false,
        unattended: true,
        remote_control: None,
        handoff: None,
        continuing: None,
        review_again: None,
        leave_full_suite_to_gate: false,
        allowed_commands: &[],
        declared_files: &[],
        undeclared_files: &[],
        feature_specs: &[],
        answer: None,
        reopened_findings: reopened,
        frontend: false,
        design_in_session: false,
        changed_crates: None,
        refactor_features: &[],
        chore_features: &[],
        quick_fix: false,
    };
    adapter_for("claude")
        .unwrap()
        .implement_argv(&request)
        .unwrap()
        .join("\n")
}

const OPEN_FIX_LEAK: &str = r#"{"review:abc1234": [{"id": "fix-leak", "severity": "medium", "claim": "leaks", "status": "open"}]}"#;
const ROUNDS: &str = r#"{"review:abc1234": [{"round": 1, "start": "abc1234", "head": "def5678", "findings": [{"id": "fix-leak", "status": "fixed"}]}, {"round": 2, "start": "abc1234", "head": "fed8765", "findings": [{"id": "fix-leak", "status": "open"}]}]}"#;

#[test]
fn a_completed_feature_with_an_open_finding_of_its_id_is_set_pending_recorded_and_named_in_the_prompt(
) {
    let (ledger, worktree) = scratch("open", OPEN_FIX_LEAK, ROUNDS);
    let mut events = Vec::new();

    let reopened = reopen_open_findings(&ledger, &worktree, &mut |kind, payload| {
        events.push((kind.to_string(), payload))
    })
    .unwrap();

    assert_eq!(
        status(&ledger, "fix-leak"),
        LedgerStatus::Known(orq_core::FeatureStatus::Pending)
    );
    assert_eq!(
        status(&ledger, "other"),
        LedgerStatus::Known(orq_core::FeatureStatus::Completed)
    );
    assert_eq!(FINDING_REOPENED, "ledger.finding_reopened");
    assert_eq!(
        events,
        vec![(
            FINDING_REOPENED.to_string(),
            serde_json::json!({"feature": "fix-leak", "finding": "fix-leak", "round": 2})
        )]
    );
    let names: Vec<&str> = reopened.iter().map(|r| r.finding.as_str()).collect();
    assert_eq!(names, ["fix-leak"]);

    let text = prompt(&names);
    assert!(text.contains("fix-leak was reopened"), "{text}");
    assert!(text.contains("init_feature(reviewFindingId=...)"), "{text}");
    assert!(!prompt(&[]).contains("was reopened"));
}

#[test]
fn a_completed_feature_with_no_open_finding_stays_completed() {
    let findings = r#"{"review:abc1234": [{"id": "fix-leak", "severity": "medium", "claim": "leaks", "status": "rejected"}, {"id": "nothing-in-ledger", "status": "open"}]}"#;
    let (ledger, worktree) = scratch("closed", findings, ROUNDS);
    let mut events = Vec::new();

    let reopened = reopen_open_findings(&ledger, &worktree, &mut |kind, payload| {
        events.push((kind.to_string(), payload))
    })
    .unwrap();

    assert!(reopened.is_empty());
    assert!(events.is_empty());
    assert_eq!(fs::read_to_string(&ledger).unwrap(), LEDGER);
}

#[test]
fn a_review_ledger_that_is_missing_malformed_too_large_or_not_a_file_reopens_nothing() {
    let unchanged = |label: &str, setup: &dyn Fn(&std::path::Path), fails: bool| {
        let (ledger, worktree) = scratch(label, OPEN_FIX_LEAK, ROUNDS);
        let findings = worktree.join(".tdd-review-findings.json");
        fs::remove_file(&findings).unwrap();
        setup(&findings);
        let mut events = Vec::new();
        let result = reopen_open_findings(&ledger, &worktree, &mut |kind, payload| {
            events.push((kind.to_string(), payload))
        });
        assert_eq!(result.is_err(), fails, "{label}: {result:?}");
        if let Ok(reopened) = result {
            assert!(reopened.is_empty(), "{label}");
        }
        assert!(events.is_empty(), "{label}");
        assert_eq!(fs::read_to_string(&ledger).unwrap(), LEDGER, "{label}");
    };
    unchanged("missing", &|_| {}, false);
    unchanged(
        "malformed",
        &|path| fs::write(path, "{ not json").unwrap(),
        true,
    );
    unchanged(
        "too-large",
        &|path| fs::write(path, " ".repeat(4 * 1024 * 1024 + 1)).unwrap(),
        true,
    );
    unchanged("directory", &|path| fs::create_dir(path).unwrap(), true);
    unchanged(
        "symlink",
        &|path| {
            let target = path.with_file_name("elsewhere.json");
            fs::write(&target, OPEN_FIX_LEAK).unwrap();
            std::os::unix::fs::symlink(&target, path).unwrap();
        },
        true,
    );
}

#[test]
fn a_locked_main_ledger_is_an_error_and_records_nothing() {
    let (ledger, worktree) = scratch("locked", OPEN_FIX_LEAK, ROUNDS);
    let lock = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(ledger.with_file_name(".tdd-features.json.lock"))
        .unwrap();
    lock.lock().unwrap();
    let mut events = Vec::new();

    let result = reopen_open_findings(&ledger, &worktree, &mut |kind, payload| {
        events.push((kind.to_string(), payload))
    });

    assert!(result.is_err(), "{result:?}");
    assert!(events.is_empty());
    assert_eq!(fs::read_to_string(&ledger).unwrap(), LEDGER);
}

#[test]
fn completed_to_pending_is_refused_without_reopen_and_allowed_with_it() {
    let (ledger, _) = scratch("by-hand", "{}", "{}");

    let refused = promote_feature(&ledger, "fix-leak");
    assert!(
        matches!(refused, Err(PromoteError::IllegalTransition(_))),
        "{refused:?}"
    );
    assert_eq!(fs::read_to_string(&ledger).unwrap(), LEDGER);

    let entry = reopen_completed_feature(&ledger, "fix-leak", false).unwrap();
    assert_eq!(entry.status, LedgerStatus::Known(FeatureStatus::Pending));
    assert_eq!(
        status(&ledger, "fix-leak"),
        LedgerStatus::Known(FeatureStatus::Pending)
    );
    assert_eq!(
        status(&ledger, "other"),
        LedgerStatus::Known(FeatureStatus::Completed)
    );
}

#[test]
fn reopen_is_refused_while_a_run_of_the_project_is_in_its_implement_step() {
    let (ledger, _) = scratch("implementing", "{}", "{}");
    let implementing = [
        ("run.launched", None),
        ("stage.started", Some("implement_and_review")),
    ];
    let finished = [
        ("stage.started", Some("implement_and_review")),
        ("stage.completed", Some("implement_and_review")),
        ("stage.started", Some("gate")),
    ];
    let ended = [
        ("stage.started", Some("implement_and_review")),
        ("run.failed", None),
    ];

    assert!(in_implement_step(implementing));
    assert!(!in_implement_step(finished));
    assert!(!in_implement_step(ended));

    let refused = reopen_completed_feature(&ledger, "fix-leak", in_implement_step(implementing));
    assert!(
        matches!(refused, Err(PromoteError::Implementing)),
        "{refused:?}"
    );
    assert_eq!(fs::read_to_string(&ledger).unwrap(), LEDGER);

    reopen_completed_feature(&ledger, "fix-leak", in_implement_step(finished)).unwrap();
    assert_eq!(
        status(&ledger, "fix-leak"),
        LedgerStatus::Known(FeatureStatus::Pending)
    );
}

#[test]
fn a_run_whose_events_cannot_be_read_refuses_the_reopen_rather_than_counting_as_idle() {
    let event = |kind: &str, stage: Option<&str>| (kind.to_string(), stage.map(str::to_string));
    let idle = (
        "run-1".to_string(),
        Ok(vec![
            event("stage.started", Some("implement_and_review")),
            event("run.completed", None),
        ]),
    );
    let busy = (
        "run-2".to_string(),
        Ok(vec![event("stage.started", Some("implement_and_review"))]),
    );
    let unreadable = (
        "run-3".to_string(),
        Err("events.jsonl is not valid JSON".to_string()),
    );

    assert_eq!(implementing_run(vec![idle.clone()]), Ok(None));
    assert_eq!(
        implementing_run(vec![idle.clone(), busy.clone()]),
        Ok(Some("run-2".to_string()))
    );
    let refused = implementing_run(vec![idle, unreadable]).unwrap_err();
    assert!(
        refused.contains("run-3") && refused.contains("not valid JSON"),
        "{refused}"
    );
}

#[test]
fn the_runs_after_an_implementing_or_unreadable_one_are_not_read() {
    let busy: orq_features::RunEvents = (
        "run-1".to_string(),
        Ok(vec![(
            "stage.started".to_string(),
            Some("implement_and_review".to_string()),
        )]),
    );
    let unreadable: orq_features::RunEvents = ("run-1".to_string(), Err("unreadable".to_string()));
    let then_never = || {
        std::iter::from_fn(|| -> Option<orq_features::RunEvents> {
            panic!("a run after the deciding one was read")
        })
    };

    assert_eq!(
        implementing_run(std::iter::once(busy).chain(then_never())),
        Ok(Some("run-1".to_string()))
    );
    assert!(implementing_run(std::iter::once(unreadable).chain(then_never())).is_err());
}

#[test]
fn only_a_completed_feature_is_reopened_by_hand() {
    let (ledger, _) = scratch("only-completed", "{}", "{}");
    let in_progress = reopen_completed_feature(&ledger, "run-feature", false);
    assert!(
        matches!(in_progress, Err(PromoteError::IllegalTransition(_))),
        "{in_progress:?}"
    );
}
