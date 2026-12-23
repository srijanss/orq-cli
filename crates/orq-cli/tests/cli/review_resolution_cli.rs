//! A run delivered by a local merge resolves its review as merged. Resolving, dismissing, reopening and
//! refreshing a review moved to the web: `orq review resolve|dismiss|reopen|refresh` only say so.

use std::process::Output;

use orq_core::store::Store;
use orq_orchestrator::RunRecord;
use orq_test_support::{git, write_ledger, FakeAgent, FakeProvider, LedgerEntry};

use crate::support::{
    agent_script, committing_agent, printed, stderr, text, ProviderWorld, World, SKIP_GATE_FIX,
};

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OLD: &str = "1111111111111111111111111111111111111111";

fn world(tag: &str) -> (ProviderWorld, FakeAgent) {
    let world = World::new("orq-review-resolution", tag);
    write_ledger(world.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    let agent = committing_agent();
    agent_script(&world.base.join("bin/claude"), SKIP_GATE_FIX, &agent);
    let provider = FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .build();
    (world.with_provider(provider), agent)
}

fn orq(w: &ProviderWorld, args: &[&str]) -> Output {
    World::orq(w, &w.path)
        .args(args)
        .env("USER", "dana")
        .output()
        .unwrap()
}

#[test]
fn a_run_delivered_by_a_local_merge_resolves_its_review_as_merged() {
    let (w, _agent) = world("merged");
    let repo = w.repo.root().to_str().unwrap().to_string();
    let out = orq(
        &w,
        &[
            "run",
            "--repo",
            &repo,
            "--feature",
            "COM-01",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
            "--delivery",
            "merge-local",
        ],
    );
    assert!(
        text(&out.stdout).contains("state: merged"),
        "{}",
        printed(&out)
    );
    let id = w.only_run();
    let main = git(w.repo.root(), &["rev-parse", "refs/heads/main"]);
    let head = main.trim();

    let store = Store::open(&w.roots().database()).unwrap();
    let lifecycles = store.lifecycles_for_run(&id).unwrap();
    let merged = lifecycles
        .iter()
        .find(|l| l.reported_head_sha == head)
        .unwrap_or_else(|| panic!("the delivered head's review is resolved: {lifecycles:?}"));
    assert_eq!(
        (
            merged.provider.as_str(),
            merged.state.as_str(),
            merged.review_id.as_str()
        ),
        ("local", "merged", head)
    );
}

/// What the removed `orq review resolve|dismiss|reopen|refresh` say instead of doing anything.
const DONE_FROM_THE_WEB: &str = "this is done from the web's Reviews page now (resolve, dismiss and reopen need remote actions on); `orq serve` refreshes reviews itself";

/// A project's run `run-1` reported at OLD and then at HEAD, with its run record in the run store.
fn reported(tag: &str) -> (ProviderWorld, FakeAgent) {
    let (w, agent) = world(tag);
    let id = orq_git::project_id(&orq_git::resolve_project(w.repo.root()).unwrap());
    let store = Store::open(&w.roots().database()).unwrap();
    for (run, head) in [("run-1", OLD), ("run-1", HEAD), ("run-2", HEAD)] {
        store
            .save_review(
                &w.roots().data,
                run,
                &id,
                "COM-01",
                head,
                br#"{"status":"current","risks":[]}"#,
            )
            .unwrap();
    }
    for run in ["run-1", "run-2"] {
        w.store()
            .create(&RunRecord {
                delivery: Default::default(),
                run_id: run.into(),
                project_id: id.clone(),
                feature_id: format!("feat-{run}"),
                remote: String::new(),
                provider: String::new(),
                target_branch: "main".into(),
                base_sha: "c".repeat(40),
                branch: format!("orq/{run}"),
                worktree: w.base.join(run),
                repository: String::new(),
                profiles: Default::default(),
            })
            .unwrap();
    }
    (w, agent)
}

#[test]
fn the_removed_review_commands_point_to_the_web_and_change_nothing() {
    let (w, _agent) = reported("removed");
    let events_before = w.store().events("run-1").unwrap().len();
    for args in [
        &["review", "resolve", "run-1", "--head", HEAD][..],
        &["review", "resolve", "run-1"][..],
        &["review", "dismiss", "run-1"][..],
        &["review", "reopen", "run-1"][..],
        &["review", "refresh", "run-1"][..],
        &["review", "refresh"][..],
        &["review", "dismiss", "run-9"][..],
    ] {
        let out = orq(&w, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", stderr(&out));
        assert!(out.stdout.is_empty(), "{args:?}: {}", text(&out.stdout));
        assert_eq!(
            stderr(&out).trim_end(),
            format!("orq: {DONE_FROM_THE_WEB}"),
            "{args:?}"
        );
    }
    assert!(
        Store::open(&w.roots().database())
            .unwrap()
            .lifecycles_for_run("run-1")
            .unwrap()
            .is_empty(),
        "the review index is unchanged"
    );
    assert_eq!(
        w.store().events("run-1").unwrap().len(),
        events_before,
        "the run's events are unchanged"
    );
}

#[test]
fn the_usage_keeps_build_and_show_and_drops_the_removed_commands() {
    let (w, _agent) = world("usage");
    let usage = stderr(&orq(&w, &["review"]));
    for kept in ["orq review build", "orq review show"] {
        assert!(usage.contains(kept), "{kept}: {usage}");
    }
    for gone in [
        "orq review refresh",
        "orq review resolve",
        "orq review backfill",
    ] {
        assert!(!usage.contains(gone), "{gone}: {usage}");
    }
}
