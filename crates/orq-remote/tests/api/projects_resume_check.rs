//! The web's resume check asks the orchestrator the popup's question: where would this run continue?

use crate::support::{
    add_checkout_run as add_run, git, git_repo_on_main as git_repo, plain_provider, project_id,
    run_event, run_record, send, setup_with_actions as setup, Setup,
};

use orq_orchestrator::{RunRecord, RunStore};
use serde_json::{json, Value};

fn check(s: &Setup, path: &str) -> (u16, Value) {
    send(&s.roots, &plain_provider(s), "GET", path, b"")
}

#[test]
fn a_stopped_run_continues_where_it_stopped_and_a_finished_one_is_refused_in_the_orchestrators_words(
) {
    let s = setup("resume-check");
    let alpha = git_repo(&s.scan, "alpha");
    let beta = git_repo(&s.scan, "beta");
    add_run(&s, &alpha, "r-fail", &["run.started", "run.failed"]);
    add_run(&s, &alpha, "r-done", &["run.started", "run.completed"]);
    add_run(&s, &beta, "r-beta", &["run.started", "run.failed"]);

    assert_eq!(
        check(&s, "/api/projects/alpha/runs/r-fail/resume-check"),
        (200, json!({"run": "r-fail", "next": "where it stopped"}))
    );
    let (status, body) = check(&s, "/api/projects/alpha/runs/r-done/resume-check");
    assert_eq!(status, 409, "{body}");
    assert!(
        body["error"].as_str().unwrap().starts_with("r-done "),
        "{body}"
    );
    assert_eq!(
        check(&s, "/api/projects/alpha/runs/r-beta/resume-check").0,
        404,
        "a run of another project is not this project's"
    );
    assert_eq!(
        check(&s, "/api/projects/alpha/runs/r-none/resume-check").0,
        404
    );
}

#[test]
fn a_refusal_names_a_worktree_within_the_project_or_by_its_directory_name_never_by_its_path_on_this_machine(
) {
    let s = setup("resume-check-paths");
    let alpha = git_repo(&s.scan, "alpha");
    add_run(&s, &alpha, "r-gone", &["run.started", "run.failed"]);
    git(
        &alpha,
        &["worktree", "remove", "--force", ".claude/worktrees/r-gone"],
    );
    let (status, body) = check(&s, "/api/projects/alpha/runs/r-gone/resume-check");
    let said = body["error"].as_str().unwrap_or_default().to_string();
    assert_eq!(status, 409, "{body}");
    assert!(
        said.contains(".claude/worktrees/r-gone"),
        "named within the project: {said}"
    );
    assert!(
        said.contains("no longer exists"),
        "a deleted worktree is said to be gone: {said}"
    );

    // A run whose recorded worktree is a checkout outside the project.
    let outside = s.scan.join("elsewhere").join("r-out");
    git(
        &alpha,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "orq/r-out",
            outside.to_str().unwrap(),
        ],
    );
    let base = git(&alpha, &["rev-parse", "HEAD"]);
    let store = RunStore::new(&s.roots.state);
    let record = RunRecord {
        base_sha: base,
        worktree: outside,
        ..run_record(&s.scan, &project_id(&alpha), "r-out")
    };
    store.create(&record).unwrap();
    for (n, kind) in ["run.started", "run.failed"].iter().enumerate() {
        let at = format!("2026-11-01T10:00:0{n}Z");
        store
            .append_event(&run_event(&record, n, kind, None, &at, json!({})))
            .unwrap();
    }
    let (status, body) = check(&s, "/api/projects/alpha/runs/r-out/resume-check");
    let said_out = body["error"].as_str().unwrap_or_default().to_string();
    assert_eq!(status, 409, "{body}");
    for said in [&said, &said_out] {
        assert!(
            !said.contains(s.scan.to_str().unwrap()),
            "no path on this machine: {said}"
        );
    }
}
