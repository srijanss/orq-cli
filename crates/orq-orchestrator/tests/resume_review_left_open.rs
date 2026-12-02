//! A run that needs review because its finished session's last review round left a blocking finding
//! open, though that review never escalated (its own round 1, such as the one run on a crate sweep's
//! fixes), is reviewed again from that review; an escalated review still wins, and a run with
//! neither is refused as before.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use orq_orchestrator::{plan_resume, Event, RunRecord, RunStore};
use serde_json::{json, Value};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit(dir: &Path, file: &str, message: &str) -> String {
    fs::write(dir.join(file), message).unwrap();
    git(dir, &["add", file]);
    git(dir, &["commit", "-q", "-m", message]);
    git(dir, &["rev-parse", "HEAD"])
}

struct World {
    store: RunStore,
    repo: PathBuf,
    /// The head the review looked at.
    reviewed: String,
}

fn event(record: &RunRecord, n: u32, kind: &str, stage: Option<&str>, payload: Value) -> Event {
    Event {
        schema_version: 1,
        event_id: format!("{}-{n}", record.run_id),
        run_id: record.run_id.clone(),
        project_id: record.project_id.clone(),
        feature_id: record.feature_id.clone(),
        kind: kind.to_string(),
        stage: stage.map(str::to_string),
        attempt: 1,
        occurred_at: format!("2026-12-03T10:00:{n:02}Z"),
        payload,
    }
}

/// A run whose implement step finished, its work committed and, when `round` is given, reviewed by
/// one review whose round number `round` left a high finding open, and that then ended needing review.
fn world(tag: &str, round: Option<u64>) -> World {
    let root = orq_test_support::process_temp_dir()
        .join(format!("orq-resume-left-open-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    commit(&repo, "a.txt", "base");
    let worktree = repo.join(".claude/worktrees/fix--F");
    fs::create_dir_all(worktree.parent().unwrap()).unwrap();
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "fix--F",
            worktree.to_str().unwrap(),
        ],
    );
    let base = git(&repo, &["rev-parse", "main"]);
    let reviewed = commit(&worktree, "work.txt", "the work");
    if let Some(number) = round {
        let scope = format!("review:{base}");
        let finding = json!({
            "id": "leak", "severity": "high", "file": "src/lib.rs", "line": 7, "category": "bugs",
            "claim": "claim of leak", "suggestion": "fix it", "status": "open", "reviewer": "pi", "model": "m",
        });
        let round = json!({
            "start": base, "head": reviewed, "reviewer": "pi", "model": "m", "findings": [finding.clone()],
            "round": number, "recordedAt": "2026-12-03T09:00:00+00:00",
        });
        fs::write(
            worktree.join(".tdd-review-rounds.json"),
            json!({ &scope: [round] }).to_string(),
        )
        .unwrap();
        fs::write(
            worktree.join(".tdd-review-findings.json"),
            json!({ &scope: [finding] }).to_string(),
        )
        .unwrap();
    }
    let store = RunStore::new(&root.join("state"));
    let record = RunRecord {
        delivery: Default::default(),
        run_id: "run-1".to_string(),
        project_id: "repo-1".to_string(),
        feature_id: "F".to_string(),
        remote: "origin".to_string(),
        provider: "github".to_string(),
        target_branch: "main".to_string(),
        base_sha: base,
        branch: "fix--F".to_string(),
        worktree,
        repository: "https://github.example/o/r".to_string(),
        profiles: BTreeMap::new(),
    };
    store.create(&record).unwrap();
    let stage = Some("implement_and_review");
    for (n, kind, stage, payload) in [
        (1, "run.started", None, json!({})),
        (2, "stage.started", stage, json!({})),
        (3, "stage.completed", stage, json!({})),
        (
            4,
            "run.completed",
            None,
            json!({ "ending": "needs_review", "reason": "the review left 1 finding open: leak (high, bugs)" }),
        ),
    ] {
        store
            .append_event(&event(&record, n, kind, stage, payload))
            .unwrap();
    }
    World {
        store,
        repo,
        reviewed,
    }
}

#[test]
fn a_needs_review_run_whose_round_one_left_a_high_finding_open_is_reviewed_again_from_that_review()
{
    let w = world("round-one", Some(1));

    let plan = plan_resume(&w.store, &w.repo, "repo-1", "F")
        .expect("a run its left-open review stopped is reviewed again");

    let review = plan
        .review_again
        .as_ref()
        .expect("the left-open review is reviewed again");
    assert_eq!(review.rounds, 1);
    assert_eq!(review.reviewed_head, w.reviewed);
    let open: Vec<(&str, &str, &str)> = review
        .findings
        .iter()
        .map(|f| (f.id.as_str(), f.severity.as_str(), f.status.as_str()))
        .collect();
    assert_eq!(
        open,
        [("leak", "high", "open")],
        "its open findings go with it"
    );
}

#[test]
fn a_needs_review_run_with_no_review_is_refused_as_having_no_escalated_review() {
    let w = world("no-review", None);

    let refused = plan_resume(&w.store, &w.repo, "repo-1", "F")
        .map(|_| ())
        .unwrap_err();

    assert_eq!(
        refused,
        "run-1: its worktree has no escalated review to review again; accept or discard it"
    );
}

#[test]
fn a_needs_review_run_whose_review_escalated_is_reviewed_again_from_the_escalated_review() {
    // Round 3 is the default round limit: this review escalated, and left its finding open too.
    let w = world("escalated", Some(3));

    let plan = plan_resume(&w.store, &w.repo, "repo-1", "F").expect("an escalated review resumes");

    let review = plan
        .review_again
        .as_ref()
        .expect("the escalated review is reviewed again");
    assert_eq!(review.rounds, 3, "the round that escalated");
    assert_eq!(review.reviewed_head, w.reviewed);
    assert_eq!(review.findings.len(), 1);
}
