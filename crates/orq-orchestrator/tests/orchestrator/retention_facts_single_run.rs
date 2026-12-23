use std::path::Path;

use orq_orchestrator::{collect_run_facts, collect_run_facts_for, RunRecord};

use crate::support::{append_event, bare_record, facts_world, FactsWorld as Fixture};

fn fixture(tag: &str) -> Fixture {
    facts_world("orq-facts1", tag)
}

fn add_failed_run(f: &Fixture, run_id: &str, worktree: &Path) {
    let record = RunRecord {
        worktree: worktree.to_path_buf(),
        ..bare_record(run_id)
    };
    f.runs.create(&record).unwrap();
    append_event(&f.runs, run_id, "run.failed", serde_json::json!({}));
}

#[test]
fn one_runs_facts_equal_what_the_full_collection_says_about_it() {
    let f = fixture("same");
    add_failed_run(&f, "run-1", &f.base.join("gone"));
    add_failed_run(&f, "run-2", &f.base.join("gone"));
    let all = collect_run_facts(&f.runs, &f.store).unwrap();
    for id in ["run-1", "run-2"] {
        let one = collect_run_facts_for(&f.runs, &f.store, id)
            .unwrap()
            .expect("the run is known");
        let from_all = &all[id];
        assert_eq!(
            (one.state, one.ended_at, one.worktree_in_use),
            (from_all.state, from_all.ended_at, from_all.worktree_in_use)
        );
    }
}

#[test]
fn an_unknown_or_unsafe_run_id_has_no_facts() {
    let f = fixture("unknown");
    assert!(collect_run_facts_for(&f.runs, &f.store, "no-such-run")
        .unwrap()
        .is_none());
    assert!(collect_run_facts_for(&f.runs, &f.store, "../escape")
        .unwrap()
        .is_none());
}
