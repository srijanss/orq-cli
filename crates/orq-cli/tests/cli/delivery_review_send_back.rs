//! A run sent back from its delivery review: the owner picks some of its findings (and may add a
//! note), and the run is resumed with them as its session's task, as a quick fix is sent back. The
//! session fixes them on the run's branch, the gate runs, and the delivery review runs again on the
//! new diff: a merge-local run, already merged, lands the fix on top of its merged change, and a
//! review delivery pushes its branch, which updates its MR.

use std::path::Path;
use std::process::Output;

use orq_test_support::{git, write_executable, write_ledger, FakeAgent, LedgerEntry};
use serde_json::{json, Value};

use crate::delivery_review_stage::{answer, position, reviewer_answers};
use crate::support::{committing_agent, github, printed, ProviderWorld, World};

fn quote(path: &Path) -> String {
    path.display().to_string().replace('\'', "'\\''")
}

/// A project with one pending feature, a gate that passes, a remote and a forge. Its `claude` runs
/// the first session as a fake agent that adds feature.txt; a session sent back from the delivery
/// review keeps its arguments as `seen/fix-<n>` and commits fix-<n>.txt.
fn world(tag: &str) -> (ProviderWorld, FakeAgent) {
    let agent = committing_agent();
    let w = World::new("orq-delivery-send-back", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    w.run_settings("gate = [\"true\"]\n");
    std::fs::create_dir_all(w.base.join("seen")).unwrap();
    std::fs::create_dir_all(w.base.join("bin")).unwrap();
    write_executable(
        &w.base.join("bin/claude"),
        &format!(
            "#!/bin/sh\n\
             case \"$*\" in *'local gate failed'*) exit 0;; esac\n\
             case \"$*\" in *'sent this run back from its delivery review'*) ;; *) exec '{agent}' \"$@\";; esac\n\
             n=$(ls '{seen}' | grep -c '^fix-')\n\
             n=$((n + 1))\n\
             printf '%s\\n' \"$@\" > '{seen}'/fix-$n\n\
             echo $n > fix-$n.txt\n\
             export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1\n\
             git add fix-$n.txt\n\
             git -c user.name=t -c user.email=t@t -c core.hooksPath=/dev/null -c commit.gpgsign=false commit -q -m \"fix: delivery review findings $n\"\n",
            agent = quote(agent.path()),
            seen = quote(&w.base.join("seen")),
        ),
    );
    (w.with_provider(github().build()), agent)
}

/// Two findings: a critical one, and a medium one.
fn two_findings() -> Value {
    json!([
        {
            "area": "functional_correctness",
            "severity": "critical",
            "file": "feature.txt",
            "line": 1,
            "problem": "the feature deletes every order on save",
            "failure_scenario": "a shopper saves a cart and all orders are gone",
            "check": "saving keeps the orders",
        },
        {
            "area": "maintainability",
            "severity": "medium",
            "file": "feature.txt",
            "line": 1,
            "problem": "the file names no owner",
            "failure_scenario": "a reader cannot tell who wrote it",
            "check": "add the owner to feature.txt",
        }
    ])
}

fn run(w: &ProviderWorld, delivery: &str) -> Output {
    w.run_feature(&w.path, "COM-01")
        .args(["--no-ci-check", "--delivery", delivery])
        .output()
        .unwrap()
}

/// What the run page's send back does: record the chosen findings with the run, then resume it with
/// the task they make.
fn send_back(w: &ProviderWorld, run_id: &str, chosen: &[usize], note: &str) -> Output {
    let task = orq_orchestrator::send_back_delivery_review(&w.store(), run_id, chosen, note)
        .unwrap_or_else(|why| panic!("the send back is refused: {why}"));
    w.orq(&[
        "run",
        "resume",
        run_id,
        "--yes",
        "--repo",
        w.repo.root().to_str().unwrap(),
        "--no-ci-check",
        "--answer",
        &task,
    ])
}

fn fix_session(w: &World, n: usize, out: &Output) -> String {
    std::fs::read_to_string(w.base.join(format!("seen/fix-{n}")))
        .unwrap_or_else(|_| panic!("no fix session {n} ran\n{}", printed(out)))
}

#[test]
fn a_merged_merge_local_run_sent_back_fixes_the_chosen_findings_on_top_of_the_merged_change() {
    let (w, _agent) = world("merge-local");
    reviewer_answers(&w, &answer("hold", two_findings()));
    let merged = run(&w, "merge-local");
    assert_eq!(merged.status.code(), Some(0), "{}", printed(&merged));
    let run_id = w.only_run();
    let main_before = git(w.repo.root(), &["rev-parse", "main"]);
    reviewer_answers(&w, &answer("ready", json!([])));

    let out = send_back(&w, &run_id, &[0], "keep the orders table as it is");

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let task = fix_session(&w, 1, &out);
    assert!(
        task.contains("the feature deletes every order on save")
            && task.contains("a shopper saves a cart and all orders are gone")
            && task.contains("saving keeps the orders"),
        "the session is given the chosen finding: {task}"
    );
    assert!(
        !task.contains("the file names no owner"),
        "and no finding that was not chosen: {task}"
    );
    assert!(task.contains("keep the orders table as it is"), "{task}");
    assert!(task.contains("add a test"), "{task}");
    let kinds = w.stage_events(&w.resumed_run(&run_id));
    assert!(
        position(&kinds, "implement_and_review:stage.completed")
            < position(&kinds, "verify:stage.completed")
            && position(&kinds, "verify:stage.completed")
                < position(&kinds, "delivery_review:stage.started"),
        "the session, then the gate, then the delivery review: {kinds:#?}"
    );
    let heads = std::fs::read_to_string(w.base.join("bin/heads")).unwrap();
    let heads: Vec<&str> = heads.lines().collect();
    assert_eq!(heads.len(), 2, "the delivery review ran again: {heads:?}");
    let main = git(w.repo.root(), &["rev-parse", "main"]);
    assert_eq!(main.trim(), heads[1], "the reviewed fix landed");
    assert_eq!(
        git(w.repo.root(), &["rev-parse", "main~1"]),
        main_before,
        "on top of the merged change"
    );
    assert_eq!(
        git(w.repo.root(), &["log", "-1", "--format=%s", "main"]).trim(),
        "fix: delivery review findings 1"
    );
}

#[test]
fn a_review_delivery_sent_back_pushes_the_fix_to_its_mr_after_its_review_again() {
    let (w, _agent) = world("review");
    reviewer_answers(&w, &answer("check findings", two_findings()));
    let ready = run(&w, "review");
    assert_eq!(ready.status.code(), Some(0), "{}", printed(&ready));
    let run_id = w.only_run();
    let branch = w.store().load(&run_id).unwrap().branch;
    let pushed_before = git(&w.remote, &["rev-parse", &branch]);
    reviewer_answers(&w, &answer("ready", json!([])));

    let out = send_back(&w, &run_id, &[1], "");

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let task = fix_session(&w, 1, &out);
    assert!(task.contains("the file names no owner"), "{task}");
    assert!(!task.contains("the feature deletes every order"), "{task}");
    let heads = std::fs::read_to_string(w.base.join("bin/heads")).unwrap();
    let heads: Vec<&str> = heads.lines().collect();
    assert_eq!(heads.len(), 2, "the delivery review ran again: {heads:?}");
    let pushed = git(&w.remote, &["rev-parse", &branch]);
    assert_ne!(pushed, pushed_before, "the MR's branch is updated");
    assert_eq!(pushed.trim(), heads[1], "with the reviewed fix");
    assert_eq!(
        git(&w.remote, &["log", "-1", "--format=%s", &branch]).trim(),
        "fix: delivery review findings 1"
    );
    assert_eq!(
        git(&w.remote, &["rev-parse", "main"]),
        git(w.repo.root(), &["rev-parse", "main"]),
        "nothing lands on main"
    );
}
