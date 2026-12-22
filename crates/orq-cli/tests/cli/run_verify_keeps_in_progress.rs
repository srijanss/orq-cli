//! A feature the implement session marked `completed` is not done until its run delivers: while the
//! gate (verify), its fix sessions and the review run, the ledger shows it `awaiting_delivery`.

use std::path::{Path, PathBuf};
use std::process::Output;

use orq_test_support::{write_ledger, FakeAgent, LedgerEntry};

use crate::support::{
    agent_script, committing_agent, github, path_with, printed, status_of, stderr, text, World,
};

/// Where the gate copies the ledger as it finds it.
fn seen(w: &World) -> PathBuf {
    w.base.join("seen.json")
}

/// The status the ledger at `path` records for `name`.
fn status_in(path: &Path, name: &str) -> String {
    let ledger: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let entry = ledger
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["featureName"] == name)
        .unwrap();
    entry["status"].as_str().unwrap().to_string()
}

/// How the gate and the gate's fix sessions behave.
struct Gate {
    /// The gate's shell body; `$LEDGER` and `$SEEN` name the main ledger and the file it copies to.
    body: &'static str,
    /// What a fix session after a red gate does (shell) before it exits 0.
    fix: &'static str,
}

/// A gate that copies the ledger and exits `exit`; its fix sessions change nothing.
fn plain_gate(exit: i32) -> Gate {
    Gate {
        body: if exit == 0 {
            "cp \"$LEDGER\" \"$SEEN\""
        } else {
            "cp \"$LEDGER\" \"$SEEN\"; exit 1"
        },
        fix: ":",
    }
}

/// A repository with a pushed `main` whose ledger has `entries`, a `claude` that marks every
/// `pending` feature `completed` in the main ledger, as the TDD workflow does when the session
/// finishes, before it runs `agent`, and the `gate`.
fn world(tag: &str, agent: &FakeAgent, entries: &[LedgerEntry], gate: Gate) -> World {
    let w = World::new("orq-run-verify-held", tag);
    let ledger = write_ledger(w.repo.root(), entries);
    let marking = format!(
        "LEDGER='{ledger}'\ncase \"$*\" in *'local gate failed'*) {fix}; exit 0;; esac\nsed -i 's/\"pending\"/\"completed\"/' \"$LEDGER\"",
        ledger = ledger.display(),
        fix = gate.fix,
    );
    agent_script(&w.base.join("bin/claude"), &marking, agent);
    let body = format!(
        "LEDGER='{}'; SEEN='{}'; COUNT='{}'; {}",
        ledger.display(),
        seen(&w).display(),
        w.base.join("gate-runs").display(),
        gate.body
    );
    w.run_settings(&format!(
        "gate = [\"sh\", \"-c\", {}]\nexplain_failures = false\n",
        serde_json::to_string(&body).unwrap()
    ));
    w
}

fn single(tag: &str, agent: &FakeAgent, gate: Gate) -> World {
    world(
        tag,
        agent,
        &[
            LedgerEntry::new("COM-01", "pending"),
            LedgerEntry::new("COM-02", "in_progress"),
        ],
        gate,
    )
}

fn run(w: &World, which: &[&str]) -> Output {
    let provider = github().build();
    w.orq(&path_with(&[w.base.join("bin"), provider.bin_dir()]))
        .args(["run", "--repo"])
        .arg(w.repo.root())
        .args(which)
        .args(["--remote", "origin", "--target", "main", "--no-ci-check"])
        .env_remove("TDD_FEATURES_PATH")
        .output()
        .unwrap()
}

#[test]
fn a_feature_the_session_completed_awaits_delivery_while_verify_runs() {
    let agent = committing_agent();
    let w = single("verify", &agent, plain_gate(0));

    let output = run(&w, &["--feature", "COM-01"]);

    assert!(seen(&w).exists(), "the gate ran: {}", printed(&output));
    assert_eq!(
        status_in(&seen(&w), "COM-01"),
        "awaiting_delivery",
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_delivered_run_completes_the_feature_after_verify() {
    let agent = committing_agent();
    let w = single("delivered", &agent, plain_gate(0));

    let output = run(&w, &["--feature", "COM-01"]);

    assert!(
        text(&output.stdout).contains("state: review_ready"),
        "{}",
        printed(&output)
    );
    assert_eq!(status_of(w.repo.root(), "COM-01"), "completed");
    assert_eq!(
        status_of(w.repo.root(), "COM-02"),
        "in_progress",
        "a feature outside the run is left alone"
    );
}

#[test]
fn a_run_whose_verify_fails_leaves_the_feature_awaiting_delivery() {
    let agent = committing_agent();
    let w = single("verify-fails", &agent, plain_gate(1));

    let output = run(&w, &["--feature", "COM-01"]);

    assert!(
        text(&output.stdout).contains("failed"),
        "{}",
        printed(&output)
    );
    assert_eq!(
        status_of(w.repo.root(), "COM-01"),
        "awaiting_delivery",
        "{}",
        stderr(&output)
    );
    assert_eq!(
        status_of(w.repo.root(), "COM-02"),
        "in_progress",
        "a feature outside the run is left alone"
    );
}

#[test]
fn a_group_feature_the_session_completed_still_counts_for_the_group() {
    let agent = committing_agent();
    let w = world(
        "group",
        &agent,
        &[
            LedgerEntry::new("COM-01", "pending"),
            LedgerEntry::new("COM-02", "pending"),
        ],
        plain_gate(0),
    );

    let output = run(&w, &["--group", "COM-01,COM-02"]);

    let said = printed(&output);
    assert!(!said.contains("ended before"), "{said}");
    assert!(
        text(&output.stdout).contains("state: review_ready"),
        "{said}"
    );
    assert_eq!(
        status_in(&seen(&w), "COM-01"),
        "awaiting_delivery",
        "held while verify ran"
    );
    assert_eq!(
        status_in(&seen(&w), "COM-02"),
        "awaiting_delivery",
        "held while verify ran"
    );
    assert_eq!(status_of(w.repo.root(), "COM-01"), "completed");
    assert_eq!(status_of(w.repo.root(), "COM-02"), "completed");
}

/// A gate fix session that marks the run's feature `completed` again does not finish it either:
/// the gate that runs after it sees it `awaiting_delivery` again.
#[test]
fn a_feature_a_gate_fix_session_completed_awaits_delivery_when_the_gate_runs_again() {
    let agent = committing_agent();
    let gate = Gate {
        body:
            "if [ -e \"$COUNT\" ]; then cp \"$LEDGER\" \"$SEEN\"; else touch \"$COUNT\"; exit 1; fi",
        fix: "sed -i -E 's/\"(in_progress|awaiting_delivery)\"/\"completed\"/' \"$LEDGER\"",
    };
    let w = world(
        "gate-fix",
        &agent,
        &[LedgerEntry::new("COM-01", "pending")],
        gate,
    );

    let output = run(&w, &["--feature", "COM-01"]);

    assert!(
        seen(&w).exists(),
        "the gate ran again: {}",
        printed(&output)
    );
    assert_eq!(
        status_in(&seen(&w), "COM-01"),
        "awaiting_delivery",
        "{}",
        stderr(&output)
    );
}
