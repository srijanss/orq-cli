//! A review a finished session left with blocking findings open counts as left open whatever its
//! round number: a crate sweep's own review round is the first of its scope, and what it leaves
//! open is drafted or stops the run as a review at its round limit does.

use std::path::{Path, PathBuf};

use orq_orchestrator::{escalated_review, review_left_open};
use serde_json::{json, Value};

use crate::support::{commit, git, scratch, write_review};

/// A repository with a base commit and one commit of the run's work on top: the base and the head.
fn repo(tag: &str) -> (PathBuf, String, String) {
    let dir = scratch("orq-review-open-round", tag);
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
    write_review(dir, start, head, 1, &findings);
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
