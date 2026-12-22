//! orq tells which ledger features a run's sessions added by comparing the ledger before and after
//! each session. The ledger is shared, so a person may add or approve features while a session runs;
//! only a new entry the session itself started (`in_progress` or `completed`, as the TDD workflow's
//! `init_feature` and `complete_feature` leave it) is the session's. The features credited in the
//! ending note are further limited to those the run's own session log names (see
//! run_credits_own_features.rs).

use std::path::PathBuf;
use std::process::Output;

use orq_test_support::{write_ledger, LedgerEntry};

use crate::support::{
    agent_script, committing_agent, github, printed, status_of, text, ProviderWorld, World,
};

/// A repository with a pushed `main`, a pending COM-01, and `run_toml` as its run settings.
fn world(tag: &str, run_toml: &str) -> ProviderWorld {
    let w = World::new("orq-session-added", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    w.run_settings(run_toml);
    w.with_provider(github().build())
}

/// A ledger file in the world's scratch space holding `entries`, to be copied over the main ledger.
fn ledger_file(w: &World, tag: &str, entries: &[(&str, &str)]) -> PathBuf {
    let dir = w.base.join(format!("ledger-{tag}"));
    std::fs::create_dir_all(&dir).unwrap();
    let entries: Vec<LedgerEntry> = entries
        .iter()
        .map(|(name, status)| LedgerEntry::new(name, status))
        .collect();
    write_ledger(&dir, &entries)
}

/// `orq run` of COM-01 with a `claude` that runs `script` (a shell fragment) and then commits the
/// feature.
fn run(w: &ProviderWorld, script: &str) -> Output {
    let agent = committing_agent();
    agent_script(&w.base.join("bin/claude"), script, &agent);
    w.run_feature(&w.path, "COM-01")
        .arg("--no-ci-check")
        .env_remove("TDD_FEATURES_PATH")
        .output()
        .unwrap()
}

/// A run whose implement session starts and finishes COM-02 while drafts, a pending entry and an
/// abandoned one appear in the ledger beside it.
fn run_with_others_added(tag: &str) -> (ProviderWorld, Output) {
    let w = world(tag, "explain_failures = false\n");
    let after = ledger_file(
        &w,
        "implement",
        &[
            ("COM-01", "in_progress"),
            ("COM-02", "completed"),
            ("DRAFT-01", "draft"),
            ("PEND-01", "pending"),
            ("GONE-01", "abandoned"),
        ],
    );
    let ledger = w.repo.root().join(".tdd-features.json");
    // The session's TDD server logs the feature it starts in the worktree, as the run reads it.
    let log =
        r#"printf '%s\n' '{"event": "init_feature", "featureName": "COM-02"}' >> .tdd-session.log"#;
    let output = run(
        &w,
        &format!("{log}\ncp '{}' '{}'", after.display(), ledger.display()),
    );
    (w, output)
}

#[test]
fn the_implement_session_is_credited_only_with_the_feature_it_started() {
    let (w, output) = run_with_others_added("implement");

    let stderr = text(&output.stderr);
    assert!(
        text(&output.stdout).contains("state: review_ready"),
        "{}\n{stderr}",
        text(&output.stdout)
    );
    assert_eq!(
        w.payloads_of("ledger.extra_features"),
        vec![serde_json::json!({"features": ["COM-02"]})]
    );
    assert!(
        stderr.contains("the session also added: COM-02"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("DRAFT-01") && !stderr.contains("PEND-01") && !stderr.contains("GONE-01"),
        "{stderr}"
    );
}

#[test]
fn entries_someone_else_added_during_the_implement_session_keep_their_status() {
    let (w, output) = run_with_others_added("implement-statuses");

    assert!(
        text(&output.stdout).contains("state: review_ready"),
        "{}",
        printed(&output)
    );
    assert_eq!(status_of(w.repo.root(), "DRAFT-01"), "draft");
    assert_eq!(status_of(w.repo.root(), "PEND-01"), "pending");
    assert_eq!(status_of(w.repo.root(), "GONE-01"), "abandoned");
}

/// A run whose gate fails until its gate fix session commits `fixed.txt`; that session starts FIX-01
/// while a draft, DRAFT-02, is added beside it.
fn run_whose_fix_session_runs_beside_a_draft(tag: &str) -> (ProviderWorld, Output) {
    let w = world(
        tag,
        "gate = [\"sh\", \"-c\", \"test -e fixed.txt\"]\nexplain_failures = false\n",
    );
    let after = ledger_file(
        &w,
        "fix",
        &[
            ("COM-01", "completed"),
            ("FIX-01", "in_progress"),
            ("DRAFT-02", "draft"),
        ],
    );
    let ledger = w.repo.root().join(".tdd-features.json");
    let script = format!(
        "case \"$*\" in *'local gate failed'*)\n  cp '{}' '{}'\n  echo fixed > fixed.txt\n  git add fixed.txt\n  exec git -c user.name=Fixer -c user.email=fixer@example.invalid commit -q -m fix\nesac",
        after.display(),
        ledger.display()
    );
    let output = run(&w, &script);
    (w, output)
}

#[test]
fn a_gate_fix_session_is_credited_only_with_the_feature_it_started() {
    let (w, output) = run_whose_fix_session_runs_beside_a_draft("gate-fix");

    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let added: Vec<serde_json::Value> = w
        .payloads_of("fix.features_added")
        .into_iter()
        .map(|p| p["features"].clone())
        .collect();
    assert_eq!(added, vec![serde_json::json!(["FIX-01"])]);
    assert_eq!(
        status_of(w.repo.root(), "FIX-01"),
        "completed",
        "the run closed the feature its fix session started"
    );
    assert_eq!(
        status_of(w.repo.root(), "DRAFT-02"),
        "draft",
        "a draft added during the session is not the run's"
    );
}
