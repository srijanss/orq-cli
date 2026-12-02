//! A review a finished session left with blocking findings open counts as left open whatever its
//! round number: a crate sweep's own review round is the first of its scope, and what it leaves
//! open is drafted or stops the run as a review at its round limit does.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use orq_orchestrator::{escalated_review, review_left_open};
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

/// A repository with a base commit and one commit of the run's work on top: the base and the head.
fn repo(tag: &str) -> (PathBuf, String, String) {
    let dir = orq_test_support::process_temp_dir().join(format!(
        "orq-review-open-round-{}-{tag}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    let base = commit(&dir, "base.txt", "base");
    let head = commit(&dir, "work.txt", "work");
    (dir, base, head)
}

fn finding(id: &str, severity: &str) -> Value {
    json!({
        "id": id, "severity": severity, "file": "src/lib.rs", "line": 7, "category": "bugs",
        "claim": format!("claim of {id}"), "status": "open", "reviewer": "pi", "model": "m",
    })
}

/// A ledger whose one review, from `start` to `head`, ran one round that left `findings` open.
fn first_round(dir: &Path, start: &str, head: &str, findings: Vec<Value>) {
    let scope = format!("review:{start}");
    let live: Vec<Value> = findings.clone();
    let round = json!({
        "start": start, "head": head, "reviewer": "pi", "model": "m", "findings": findings,
        "round": 1, "recordedAt": "2026-11-07T12:01:00+00:00",
    });
    fs::write(
        dir.join(".tdd-review-rounds.json"),
        json!({ &scope: [round] }).to_string(),
    )
    .unwrap();
    fs::write(
        dir.join(".tdd-review-findings.json"),
        json!({ &scope: live }).to_string(),
    )
    .unwrap();
}

#[test]
fn a_first_round_with_a_medium_finding_open_is_left_open_though_it_did_not_escalate() {
    let (dir, base, head) = repo("medium");
    first_round(&dir, &base, &head, vec![finding("leak", "medium")]);

    let review = review_left_open(&dir, &base)
        .unwrap()
        .expect("a review left open");

    assert_eq!(review.rounds, 1);
    assert_eq!(review.reviewed_head, head);
    let ids: Vec<(&str, &str, &str)> = review
        .findings
        .iter()
        .map(|f| (f.id.as_str(), f.severity.as_str(), f.status.as_str()))
        .collect();
    assert_eq!(ids, [("leak", "medium", "open")]);
    assert_eq!(
        escalated_review(&dir, &base).unwrap(),
        None,
        "a first round under the limit still did not escalate"
    );
}

#[test]
fn a_first_round_that_ended_done_or_left_only_low_findings_open_is_not_left_open() {
    let (dir, base, head) = repo("done");
    first_round(&dir, &base, &head, vec![]);
    assert_eq!(review_left_open(&dir, &base).unwrap(), None, "ended done");

    first_round(&dir, &base, &head, vec![finding("naming", "low")]);
    assert_eq!(review_left_open(&dir, &base).unwrap(), None, "only low");
}
