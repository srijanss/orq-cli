//! A quick fix ready to merge in a merge-local project waits for the person: merged locally into its target,
//! without the full suite (left to CI).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use orq_orchestrator::{
    check_answer_reaches_session, drop_quick_fix, merge_quick_fix_check, merge_quick_fix_run,
    plan_resume, quick_fix_ready, summarize_run, Event, RunPhase, RunRecord, RunStore,
};
use serde_json::{json, Value};

const READY: &str =
    "ready to merge: the quick fix waits for you to merge it; a quick fix's gate runs only \
                     the tests for the files it changed; full suite left to CI";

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

struct Run {
    store: RunStore,
    repo: PathBuf,
}

/// Run `run-1` of feature `F`, one commit ahead of `main` in its own worktree, that ended `reason` (the
/// quick fix's ready ending, or another needs_review).
fn quick_fix(tag: &str, reason: &str) -> Run {
    quick_fix_gate(tag, reason, "stage.completed")
}

/// Like `quick_fix`, with the verify stage's closing event `gate_kind` (`stage.completed` or `stage.skipped`).
fn quick_fix_gate(tag: &str, reason: &str, gate_kind: &str) -> Run {
    let root = orq_test_support::process_temp_dir().join(format!(
        "orq-quick-fix-landing-{}-{tag}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("page.css"), "padding: 4px\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    let base_sha = git(&repo, &["rev-parse", "HEAD"]);
    let worktree = repo.join(".claude/worktrees/run-1");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "orq/run-1",
            worktree.to_str().unwrap(),
        ],
    );
    fs::write(worktree.join("page.css"), "padding: 8px\n").unwrap();
    git(&worktree, &["commit", "-q", "-am", "the fix"]);
    let head = git(&worktree, &["rev-parse", "HEAD"]);
    let store = RunStore::new(&root.join("state"));
    let record = RunRecord {
        // Only a merge-local project's quick fix is merged here; one that delivers by review is refused.
        delivery: orq_core::project_settings::Delivery::MergeLocal,
        run_id: "run-1".to_string(),
        project_id: "repo-1".to_string(),
        feature_id: "F".to_string(),
        remote: "origin".to_string(),
        provider: "gitlab".to_string(),
        target_branch: "main".to_string(),
        base_sha,
        branch: "orq/run-1".to_string(),
        worktree,
        repository: String::new(),
        profiles: BTreeMap::new(),
    };
    store.create(&record).unwrap();
    let events: Vec<(&str, Option<&str>, Value)> = vec![
        ("run.started", None, json!({})),
        ("stage.started", Some("implement_and_review"), json!({})),
        ("stage.completed", Some("implement_and_review"), json!({})),
        (
            "stage.started",
            Some("verify"),
            json!({"steps": [["cargo", "test"]]}),
        ),
        (
            gate_kind,
            Some("verify"),
            json!({"exit_code": 0, "commands": [["cargo", "test"]], "head_sha": head}),
        ),
        (
            "run.completed",
            None,
            json!({"ending": "needs_review", "reason": reason}),
        ),
    ];
    for (n, (kind, stage, payload)) in events.into_iter().enumerate() {
        store
            .append_event(&Event {
                schema_version: 1,
                event_id: format!("run-1-{n}"),
                run_id: "run-1".to_string(),
                project_id: "repo-1".to_string(),
                feature_id: "F".to_string(),
                kind: kind.to_string(),
                stage: stage.map(str::to_string),
                attempt: 1,
                occurred_at: format!("2026-12-18T10:00:{n:02}Z"),
                payload,
            })
            .unwrap();
    }
    Run { store, repo }
}

fn last_ending(store: &RunStore) -> Value {
    store
        .events("run-1")
        .unwrap()
        .into_iter()
        .rev()
        .find(|e| e.kind == "run.completed")
        .map(|e| e.payload)
        .unwrap()
}

#[test]
fn a_ready_quick_fix_merges_into_its_target_without_the_full_suite() {
    let run = quick_fix("merge", READY);
    merge_quick_fix_check(&run.store, "run-1").expect("a ready quick fix can be merged");
    let tested = RefCell::new(0);
    let tests = |_: &Path| -> Result<(), String> {
        *tested.borrow_mut() += 1;
        Ok(())
    };
    let completed = RefCell::new(Vec::new());
    let complete = |project: &str, features: &[String], _: &str| {
        completed
            .borrow_mut()
            .push((project.to_string(), features.to_vec()));
        Ok(features.to_vec())
    };
    let said =
        merge_quick_fix_run(&run.store, "run-1", "web", &tests, &complete).expect("it merges");
    assert!(said.contains("merged into main"), "{said}");
    assert_eq!(git(&run.repo, &["show", "main:page.css"]), "padding: 8px");
    assert_eq!(*tested.borrow(), 0, "the full suite is left to CI");
    assert_eq!(
        *completed.borrow(),
        [("repo-1".to_string(), vec!["F".to_string()])]
    );
    let ending = last_ending(&run.store);
    assert_eq!(ending["ending"], "merged", "{ending}");
    assert_eq!(ending["by"], "web", "{ending}");
    let events = run.store.events("run-1").unwrap();
    assert_eq!(summarize_run(&events).phase, RunPhase::Completed);
}

#[test]
fn a_dropped_quick_fix_ends_unmerged_its_entry_pending_and_its_branch_kept() {
    let run = quick_fix("drop", READY);
    let reopened = RefCell::new(Vec::new());
    let reopen = |project: &str, features: &[String]| {
        reopened
            .borrow_mut()
            .push((project.to_string(), features.to_vec()));
        Ok(features.to_vec())
    };
    let said = drop_quick_fix(&run.store, "run-1", "web", &reopen).expect("it drops");
    assert!(said.contains("orq/run-1 is kept"), "{said}");
    assert_eq!(
        *reopened.borrow(),
        [("repo-1".to_string(), vec!["F".to_string()])]
    );
    let ending = last_ending(&run.store);
    assert_eq!(ending["ending"], "dropped", "{ending}");
    assert_eq!(ending["by"], "web", "{ending}");
    let events = run.store.events("run-1").unwrap();
    assert_eq!(summarize_run(&events).phase, RunPhase::Completed);
    assert_eq!(git(&run.repo, &["show", "main:page.css"]), "padding: 4px");
    git(
        &run.repo,
        &["rev-parse", "--verify", "refs/heads/orq/run-1"],
    );

    let other = quick_fix("drop-not-ready", "the review escalated: 1 finding open");
    let refused = drop_quick_fix(&other.store, "run-1", "web", &reopen).unwrap_err();
    assert!(
        refused.contains("not a quick fix ready to merge"),
        "{refused}"
    );
    assert_eq!(reopened.borrow().len(), 1, "nothing else is reopened");
}

/// Append `kind` with `payload` to `run` at `at`.
fn append(store: &RunStore, run: &str, n: usize, at: &str, kind: &str, payload: Value) {
    let feature = store.load(run).unwrap().feature_id;
    store
        .append_event(&Event {
            schema_version: 1,
            event_id: format!("{run}-extra-{n}"),
            run_id: run.to_string(),
            project_id: "repo-1".to_string(),
            feature_id: feature,
            kind: kind.to_string(),
            stage: None,
            attempt: 1,
            occurred_at: at.to_string(),
            payload,
        })
        .unwrap();
}

#[test]
fn a_dropped_quick_fix_reopens_only_the_features_no_later_run_took() {
    let run = quick_fix("drop-taken", READY);
    // run-1 went for F and G; run-2, started after it in its own worktree, took G.
    append(
        &run.store,
        "run-1",
        0,
        "2026-12-18T10:00:00Z",
        "run.grouped",
        json!({"features": ["F", "G"]}),
    );
    let first = run.store.load("run-1").unwrap();
    run.store
        .create(&RunRecord {
            run_id: "run-2".to_string(),
            feature_id: "G".to_string(),
            branch: "orq/run-2".to_string(),
            worktree: run.repo.join(".claude/worktrees/run-2"),
            ..first
        })
        .unwrap();
    append(
        &run.store,
        "run-2",
        0,
        "2026-12-18T11:00:00Z",
        "run.started",
        json!({}),
    );
    let reopened = RefCell::new(Vec::new());
    let reopen = |_: &str, features: &[String]| {
        reopened.borrow_mut().push(features.to_vec());
        Ok(features.to_vec())
    };
    drop_quick_fix(&run.store, "run-1", "web", &reopen).expect("it drops");
    assert_eq!(*reopened.borrow(), [vec!["F".to_string()]], "G is run-2's");
    assert_eq!(last_ending(&run.store)["reopened"], json!(["F"]));
}

#[test]
fn a_drop_whose_entries_cannot_be_reopened_is_not_recorded_as_dropped() {
    let run = quick_fix("drop-reopen-fails", READY);
    let reopen = |_: &str, _: &[String]| Err("the ledger cannot be written".to_string());
    let refused = drop_quick_fix(&run.store, "run-1", "web", &reopen).unwrap_err();
    assert_eq!(refused, "the ledger cannot be written");
    let events = run.store.events("run-1").unwrap();
    assert!(
        !events
            .iter()
            .any(|event| event.kind == "run.completed" && event.payload["ending"] == "dropped"),
        "a failed drop is not recorded as dropped"
    );
    assert!(quick_fix_ready(&events), "it stays ready to merge");
}

#[test]
fn a_quick_fix_sent_back_with_a_note_starts_its_session_again_in_the_same_worktree() {
    let run = quick_fix("send-back", READY);
    let plan = plan_resume(&run.store, &run.repo, "repo-1", "F")
        .expect("a ready quick fix can be sent back");
    assert_eq!(plan.from.run_id, "run-1");
    assert_eq!(plan.from.branch, "orq/run-1", "the same branch");
    assert!(!plan.skip_implement, "the session works on the note");
    assert!(
        plan.review_again.is_none(),
        "its review round runs as it did"
    );
    check_answer_reaches_session(&plan, Some("make it 6px")).expect("the note reaches the session");
}

#[test]
fn a_quick_fix_with_commits_after_its_gate_is_not_merged_untested() {
    let run = quick_fix("stale-gate", READY);
    let worktree = run.repo.join(".claude/worktrees/run-1");
    fs::write(worktree.join("page.css"), "padding: 99px\n").unwrap();
    git(&worktree, &["commit", "-q", "-am", "after the gate"]);
    let refused = merge_quick_fix_check(&run.store, "run-1").unwrap_err();
    assert!(refused.starts_with("run-1 is "), "{refused}");
    assert!(refused.contains("after its related tests ran"), "{refused}");
    let complete = |_: &str, features: &[String], _: &str| Ok(features.to_vec());
    let refused =
        merge_quick_fix_run(&run.store, "run-1", "web", &|_| Ok(()), &complete).unwrap_err();
    assert!(refused.contains("after its related tests ran"), "{refused}");
    assert_eq!(git(&run.repo, &["show", "main:page.css"]), "padding: 4px");
}

#[test]
fn a_quick_fix_whose_gate_was_skipped_at_its_head_merges() {
    let run = quick_fix_gate("skipped-gate", READY, "stage.skipped");
    merge_quick_fix_check(&run.store, "run-1").expect("a skipped gate at the head is accepted");
    let complete = |_: &str, features: &[String], _: &str| Ok(features.to_vec());
    merge_quick_fix_run(&run.store, "run-1", "web", &|_| Ok(()), &complete).expect("it merges");
    assert_eq!(git(&run.repo, &["show", "main:page.css"]), "padding: 8px");
}

#[test]
fn a_quick_fix_with_commits_after_a_skipped_gate_is_not_merged() {
    let run = quick_fix_gate("skipped-stale", READY, "stage.skipped");
    let worktree = run.repo.join(".claude/worktrees/run-1");
    fs::write(worktree.join("page.css"), "padding: 99px\n").unwrap();
    git(&worktree, &["commit", "-q", "-am", "after the skip"]);
    let refused = merge_quick_fix_check(&run.store, "run-1").unwrap_err();
    assert!(refused.contains("after its related tests ran"), "{refused}");
}

#[test]
fn a_quick_fix_its_target_cannot_take_yet_stays_ready_to_merge() {
    let run = quick_fix("blocked", READY);
    // The target's checkout has its own uncommitted change to the file the fix changes.
    fs::write(run.repo.join("page.css"), "padding: 5px\n").unwrap();
    let complete = |_: &str, features: &[String], _: &str| Ok(features.to_vec());
    merge_quick_fix_run(&run.store, "run-1", "web", &|_| Ok(()), &complete)
        .expect_err("the target cannot take it now");
    let events = run.store.events("run-1").unwrap();
    assert!(
        quick_fix_ready(&events),
        "it stays ready to merge: {:?}",
        summarize_run(&events)
    );
    assert!(
        events.iter().any(|event| event.kind == "run.accept_failed"),
        "the refused merge is shown"
    );

    git(&run.repo, &["checkout", "--", "page.css"]);
    merge_quick_fix_run(&run.store, "run-1", "web", &|_| Ok(()), &complete)
        .expect("merged once the checkout is clean");
    assert_eq!(git(&run.repo, &["show", "main:page.css"]), "padding: 8px");
}

#[test]
fn only_a_ready_quick_fix_is_merged_so() {
    let run = quick_fix("not-ready", "the review escalated: 1 finding open");
    let refused = merge_quick_fix_check(&run.store, "run-1").unwrap_err();
    assert!(
        refused.contains("not a quick fix ready to merge"),
        "{refused}"
    );
    let complete = |_: &str, features: &[String], _: &str| Ok(features.to_vec());
    let refused =
        merge_quick_fix_run(&run.store, "run-1", "web", &|_| Ok(()), &complete).unwrap_err();
    assert!(
        refused.contains("not a quick fix ready to merge"),
        "{refused}"
    );
    assert_eq!(git(&run.repo, &["show", "main:page.css"]), "padding: 4px");
}
