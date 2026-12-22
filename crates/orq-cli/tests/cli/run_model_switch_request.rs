use std::path::{Path, PathBuf};
use std::process::Output;

use orq_orchestrator::{Event, RunStore};
use orq_test_support::sandboxed_command;

use crate::support::stderr;

/// A run in `kind`'s state, in a repository whose `.orq.toml` defines the profiles `fast-claude` and `team-pi`.
fn seed(tag: &str, kind: &str, pause: bool) -> (PathBuf, RunStore, PathBuf) {
    let (home, store, repo) =
        crate::run_resume_paused_command::seed("orq-switch-req", tag, kind, pause);
    std::fs::write(
        repo.join(".orq.toml"),
        "[models.fast-claude]\nharness = \"claude\"\nmodel = \"sonnet\"\n\n[models.team-pi]\nharness = \"pi\"\nmodel = \"team/model\"\n",
    )
    .unwrap();
    (home, store, repo)
}

fn switch(home: &Path, repo: &Path, run: &str, role: &str, profile: &str) -> Output {
    sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["run", "switch", run, "--role", role, "--profile", profile])
        .arg("--repo")
        .arg(repo)
        .env("XDG_STATE_HOME", home)
        .env("XDG_CONFIG_HOME", home.join("no-config"))
        .output()
        .unwrap()
}

fn switch_requests(store: &RunStore) -> Vec<Event> {
    store
        .events("run-1")
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "run.model_switch_requested")
        .collect()
}

#[test]
fn a_paused_run_records_the_requested_profile_for_the_role() {
    let (home, store, repo) = seed("ok", "stage.started", true);
    let out = switch(&home, &repo, "run-1", "reviewer", "team-pi");
    assert!(out.status.success(), "{}", stderr(&out));
    let requests = switch_requests(&store);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].payload["role"], "reviewer");
    assert_eq!(requests[0].payload["profile"], "team-pi");
}

#[test]
fn a_run_that_is_not_paused_or_does_not_exist_is_refused_and_records_nothing() {
    for (tag, kind) in [("running", "stage.started"), ("failed", "run.failed")] {
        let (home, store, repo) = seed(tag, kind, false);
        let before = store.events("run-1").unwrap().len();
        let out = switch(&home, &repo, "run-1", "reviewer", "team-pi");
        assert!(!out.status.success());
        let stderr = stderr(&out);
        assert!(stderr.contains("only a paused run"), "{stderr}");
        assert_eq!(store.events("run-1").unwrap().len(), before);
    }
    let (home, store, repo) = seed("unknown-run", "stage.started", true);
    let before = store.events("run-1").unwrap().len();
    let out = switch(&home, &repo, "run-404", "reviewer", "team-pi");
    assert!(!out.status.success());
    assert_eq!(store.events("run-1").unwrap().len(), before);
}

#[test]
fn an_unknown_role_or_profile_is_refused_and_records_nothing() {
    let (home, store, repo) = seed("badargs", "stage.started", true);
    let before = store.events("run-1").unwrap().len();

    for (role, profile, reason) in [
        ("janitor", "team-pi", "implementer or reviewer"),
        ("reviewer", "nope", "nope"),
    ] {
        let out = switch(&home, &repo, "run-1", role, profile);
        assert!(!out.status.success());
        let stderr = stderr(&out);
        assert!(stderr.contains(reason), "{stderr}");
    }

    assert_eq!(store.events("run-1").unwrap().len(), before);
    assert!(switch_requests(&store).is_empty());
}
