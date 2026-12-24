//! A finding orq reopened, which a session then decided to leave as it is, does not stay a pending
//! feature once the run is delivered: here by a resumed run, whose worktree is gone by then.

use orq_test_support::{write_executable, write_ledger, LedgerEntry};

use crate::support::{committing_agent, github, printed, status_of, text, World};

#[test]
fn a_reopened_finding_then_deferred_is_completed_when_the_resumed_run_is_delivered() {
    let w = World::new("orq-run-settled", "deferred");
    w.run_settings("explain_failures = false\n");
    write_ledger(
        w.repo.root(),
        &[
            LedgerEntry::new("COM-01", "pending"),
            LedgerEntry::new("leak", "completed"),
        ],
    );
    std::fs::create_dir_all(w.repo.root().join(".git/info")).unwrap();
    std::fs::write(
        w.repo.root().join(".git/info/exclude"),
        ".tdd-review-findings.json\n",
    )
    .unwrap();
    std::fs::create_dir_all(w.base.join("bin")).unwrap();
    // The first session leaves the finding open and reports a problem; the second defers it.
    let agent = committing_agent();
    write_executable(
        &w.base.join("bin/claude"),
        &format!(
            r#"#!/bin/sh
for a; do last=$a; done
marker=$(printf '%s' "$last" | grep -o '/[^ `]*implement\.done' | head -n 1)
[ -n "$marker" ] || exec '{agent}' "$@"
if [ -e '{first}' ]; then
  status=deferred; said='OK\n'
else
  status=open; said='PROBLEM\nstopped\n'; touch '{first}'
  '{agent}' "$@" || exit $?
fi
printf '{{"review:%s":[{{"id":"leak","severity":"medium","status":"%s"}}]}}' "$(git rev-parse HEAD~1)" "$status" > .tdd-review-findings.json
printf "$said" > "$marker"
"#,
            agent = agent.path().display(),
            first = w.base.join("first-session").display(),
        ),
    );
    let w = w.with_provider(github().build());
    let orq = |args: &[&str]| {
        World::orq(&w, &w.path)
            .args(args)
            .arg("--repo")
            .arg(w.repo.root())
            .arg("--no-ci-check")
            .env_remove("TDD_FEATURES_PATH")
            .output()
            .unwrap()
    };

    let first = orq(&[
        "run",
        "--feature",
        "COM-01",
        "--remote",
        "origin",
        "--target",
        "main",
    ]);
    assert!(
        text(&first.stdout).contains("state: failed"),
        "{}",
        printed(&first)
    );
    let from = w.only_run();

    let resumed = orq(&["run", "resume", &from, "--yes"]);

    assert!(
        text(&resumed.stdout).contains("state: review_ready"),
        "{}",
        printed(&resumed)
    );
    let next = w.resumed_run(&from);
    let events = w.store().events(&next).unwrap();
    assert!(
        events.iter().any(|e| e.kind == "ledger.finding_reopened"),
        "{}",
        printed(&resumed)
    );
    assert_eq!(status_of(w.repo.root(), "leak"), "completed");
    assert!(
        events
            .iter()
            .filter(|e| e.kind == "ledger.completed_by_run")
            .any(|e| e.payload["features"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f == "leak")),
        "the run's record names it with the others it completed"
    );
}
