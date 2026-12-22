//! Stopping and resuming a run from the web: stop goes through the orchestrator, resume through the launcher.
//! Pause and Review again are gone: their paths answer 404.

use crate::support::{
    add_run_of_kinds as add_run, git_repo, project_id, provider_with, send,
    setup_with_actions as setup, Setup,
};

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use orq_orchestrator::RunStore;
use orq_remote::projects::{LaunchError, RunLauncher};
use serde_json::{json, Value};

#[derive(Default)]
struct Launcher {
    resumed: Mutex<Vec<(PathBuf, String)>>,
}

impl RunLauncher for Launcher {
    fn start(&self, _repo: &Path, _feature: &str) -> Result<String, LaunchError> {
        Err(LaunchError::Failed("not used".into()))
    }

    fn resume(&self, repo: &Path, run: &str) -> Result<String, LaunchError> {
        self.resumed
            .lock()
            .unwrap()
            .push((repo.to_path_buf(), run.to_string()));
        match run {
            "r-stale" => Err(LaunchError::Refused(
                "the checkpoint no longer matches the checkout".into(),
            )),
            "r-crash" => Err(LaunchError::Failed("cannot find /usr/local/bin/orq".into())),
            _ => Ok("run-2".into()),
        }
    }
}

fn post(s: &Setup, launcher: Option<&Arc<Launcher>>, path: &str) -> (u16, Value) {
    let provider = provider_with(s, launcher);
    send(&s.roots, &provider, "POST", path, b"")
}

fn kinds(s: &Setup, run: &str) -> Vec<String> {
    RunStore::new(&s.roots.state)
        .events(run)
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect()
}

#[test]
fn pausing_a_run_or_reviewing_it_again_answers_404_and_changes_nothing() {
    let s = setup("removed-run-controls");
    let alpha = git_repo(&s.scan, "alpha");
    add_run(&s, "r-run", &project_id(&alpha), &["run.started"]);
    add_run(
        &s,
        "r-fail",
        &project_id(&alpha),
        &["run.started", "run.failed"],
    );
    let launcher = Arc::new(Launcher::default());

    for (run, action) in [("r-run", "pause"), ("r-fail", "review-again")] {
        assert_eq!(
            post(
                &s,
                Some(&launcher),
                &format!("/api/projects/alpha/runs/{run}/{action}")
            ),
            (404, json!({"error": "not found"})),
            "{action}"
        );
    }
    assert_eq!(kinds(&s, "r-run"), ["run.started"]);
    assert_eq!(kinds(&s, "r-fail"), ["run.started", "run.failed"]);
    assert!(launcher.resumed.lock().unwrap().is_empty());
}

#[test]
fn a_resume_goes_to_the_launcher_for_a_run_of_the_project_and_its_refusal_is_the_reason() {
    let s = setup("resume");
    let alpha = git_repo(&s.scan, "alpha");
    let beta = git_repo(&s.scan, "beta");
    for run in ["r-ok", "r-stale", "r-crash"] {
        add_run(&s, run, &project_id(&alpha), &["run.started", "run.paused"]);
    }
    add_run(&s, "r-other", &project_id(&beta), &["run.started"]);
    let launcher = Arc::new(Launcher::default());
    let resume = |run: &str| {
        post(
            &s,
            Some(&launcher),
            &format!("/api/projects/alpha/runs/{run}/resume"),
        )
    };

    assert_eq!(resume("r-ok"), (202, json!({"run": "run-2"})));
    assert_eq!(
        *launcher.resumed.lock().unwrap(),
        [(alpha.clone(), "r-ok".to_string())]
    );
    assert_eq!(
        resume("r-stale"),
        (
            409,
            json!({"error": "the checkpoint no longer matches the checkout"})
        )
    );
    assert_eq!(
        resume("r-crash"),
        (500, json!({"error": "the run could not be resumed"}))
    );
    assert_eq!(resume("r-other").0, 404);
    assert_eq!(resume("r-nothing").0, 404);
    assert_eq!(
        launcher.resumed.lock().unwrap().len(),
        3,
        "a run that is not this project's never reaches the launcher"
    );

    // A server with no launcher says so instead of pretending.
    assert_eq!(
        post(&s, None, "/api/projects/alpha/runs/r-ok/resume"),
        (409, json!({"error": "this server cannot resume runs"}))
    );
}

#[test]
fn a_running_run_is_stopped_through_the_orchestrator_and_any_other_run_is_refused_with_its_words() {
    let s = setup("stop");
    let alpha = git_repo(&s.scan, "alpha");
    let beta = git_repo(&s.scan, "beta");
    add_run(&s, "r-run", &project_id(&alpha), &["run.started"]);
    add_run(
        &s,
        "r-asked",
        &project_id(&alpha),
        &["run.started", "run.pause_requested"],
    );
    add_run(
        &s,
        "r-done",
        &project_id(&alpha),
        &["run.started", "run.failed"],
    );
    add_run(&s, "r-other", &project_id(&beta), &["run.started"]);
    let stop = |run: &str| post(&s, None, &format!("/api/projects/alpha/runs/{run}/stop"));

    assert_eq!(stop("r-run"), (202, json!({"run": "r-run"})));
    assert_eq!(kinds(&s, "r-run"), ["run.started", "run.failed"]);
    assert_eq!(stop("r-asked"), (202, json!({"run": "r-asked"})));
    assert_eq!(
        stop("r-done"),
        (
            409,
            json!({"error": "r-done is failed; only a running run can be stopped"})
        )
    );
    assert_eq!(kinds(&s, "r-done"), ["run.started", "run.failed"]);
    assert_eq!(stop("r-other").0, 404);
    assert_eq!(
        kinds(&s, "r-other"),
        ["run.started"],
        "another project's run is untouched"
    );
}
