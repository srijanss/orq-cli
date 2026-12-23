//! A run the queue took or started writes its record a few seconds after its launch. Until then it
//! is still starting, not failed; it fails once its process ended without a record, or none appears
//! in time.

use crate::support::{self, git, git_repo_on_main, repo_run, write_ledger, NOON};

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use orq_core::project_settings::{Delivery, ProjectSettings};
use orq_core::storage::StorageRoots;
use orq_orchestrator::RunStore;
use orq_remote::projects::{LaunchError, RunLauncher, StoreProjects};
use serde_json::Value;

/// A stand-in for a run's detached process, which names its run as `orq run` does, until dropped.
struct Runner(Child);

impl Runner {
    fn of(run: &str) -> Self {
        let child = Command::new("sh")
            .args(["-c", "read line", "orq", "--run-id", run])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        Runner(child)
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Launches runs that write no record: their ids say they were named `age` seconds ago, and each
/// has a process when `alive`.
struct Launcher {
    age: u64,
    alive: bool,
    runners: Mutex<Vec<(String, Option<Runner>)>>,
}

impl RunLauncher for Launcher {
    fn start(&self, _repo: &Path, _feature: &str) -> Result<String, LaunchError> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let mut runners = self.runners.lock().unwrap();
        // Unique across the tests of this process: `has_process` looks at every process.
        static SEQUENCE: AtomicU32 = AtomicU32::new(1);
        let run = format!(
            "run-{}-{}-{}",
            now - self.age,
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        runners.push((run.clone(), self.alive.then(|| Runner::of(&run))));
        Ok(run)
    }
}

struct Setup {
    scan: PathBuf,
    roots: StorageRoots,
    launcher: Arc<Launcher>,
    repo: PathBuf,
}

/// A project `alpha` with the approved features COM-01 and COM-02, at most `max_active` runs, whose
/// launched runs are `age` seconds old and `alive` or not.
fn setup(label: &str, max_active: u8, age: u64, alive: bool) -> Setup {
    let support::Setup { scan, roots } = support::setup_with_actions(label);
    let repo = git_repo_on_main(&scan, "alpha");
    write_ledger(
        &repo,
        &[("COM-01", "pending", &[]), ("COM-02", "pending", &[])],
    );
    let settings = ProjectSettings {
        delivery: Delivery::Review,
        max_active_runs: Some(max_active),
        queue_stop_on_failure: true,
        ..ProjectSettings::default()
    };
    support::save_settings(&roots, &repo, &settings);
    let launcher = Arc::new(Launcher {
        age,
        alive,
        runners: Mutex::default(),
    });
    Setup {
        scan,
        roots,
        launcher,
        repo,
    }
}

/// A server of the setup's state; a new one each time, as after a restart.
fn provider(s: &Setup) -> StoreProjects {
    StoreProjects::new(s.roots.clone(), s.scan.clone()).with_launcher(s.launcher.clone())
}

/// Starts COM-01 through the web's Start; the run it started.
fn start(s: &Setup) -> String {
    let path = "/api/projects/alpha/features/COM-01/runs";
    let (status, reply) = support::send(&s.roots, &provider(s), "POST", path, b"{}");
    assert_eq!(status, 202, "{reply}");
    reply["run"].as_str().unwrap().to_string()
}

fn round(s: &Setup) {
    provider(s).queue_round(&NOON);
}

fn queue(s: &Setup) -> Value {
    support::queue(&s.roots, &provider(s))
}

/// COM-01's state in the queue, and why the queue is paused.
fn state(s: &Setup) -> (String, Value) {
    let shown = queue(s);
    let entry = &shown["entries"][0];
    assert_eq!(entry["feature"], "COM-01", "{shown}");
    (
        entry["state"].as_str().unwrap().to_string(),
        shown["paused"].clone(),
    )
}

/// The record `run` writes once it is under way.
fn record(s: &Setup, run: &str) {
    let head = git(&s.repo, &["rev-parse", "HEAD"]);
    let record = repo_run(&s.repo, run, "COM-01", "gitlab", head);
    support::seed_run(&s.roots.state, &record, "2026-11-18T10:00:00Z");
}

#[test]
fn a_run_whose_record_appears_late_is_running_and_noted_once() {
    let s = setup("record-late", 2, 0, true);
    let run = start(&s);

    round(&s);
    assert_eq!(state(&s), ("running".to_string(), Value::Null));

    record(&s, &run);
    round(&s);
    round(&s);
    assert_eq!(state(&s), ("running".to_string(), Value::Null));
    assert_eq!(
        support::events_of(&s.roots, &run, "queue.adopted").len(),
        1,
        "noted once"
    );

    // A record that was there and is gone is a failure, however young the run.
    std::fs::remove_file(s.roots.state.join("runs").join(&run).join("run.json")).unwrap();
    assert!(RunStore::new(&s.roots.state).events(&run).is_err());
    round(&s);
    let (entry, paused) = state(&s);
    assert_eq!(entry, "failed");
    assert!(
        paused.as_str().unwrap().contains("cannot be read"),
        "{paused}"
    );
}

#[test]
fn a_run_still_starting_holds_its_slot() {
    let s = setup("record-slot", 1, 0, true);
    support::queue_features(&s.roots, &provider(&s), &["COM-01", "COM-02"]);

    round(&s);
    round(&s);

    assert_eq!(s.launcher.runners.lock().unwrap().len(), 1);
    assert_eq!(state(&s), ("running".to_string(), Value::Null));
}

#[test]
fn a_run_still_starting_holds_the_machine_slot_against_a_web_start() {
    let s = setup("record-machine", 2, 0, true);
    std::fs::write(
        s.roots.config_file(),
        "remote_actions = true\n[runs]\nmax_active = 1\n",
    )
    .unwrap();
    let beta = git_repo_on_main(&s.scan, "beta");
    write_ledger(&beta, &[("COM-03", "pending", &[])]);
    start(&s);

    let path = "/api/projects/beta/features/COM-03/runs";
    let (status, reply) = support::send(&s.roots, &provider(&s), "POST", path, b"{}");

    assert_eq!(status, 202, "{reply}");
    assert_eq!(s.launcher.runners.lock().unwrap().len(), 1, "{reply}");
}

#[test]
fn a_record_written_while_the_run_is_looked_at_is_not_a_failure() {
    let s = setup("record-meanwhile", 2, 0, true);
    let run = start(&s);
    // The round reads for a refusal after it found no record: a pipe there holds it at that point.
    let logs = s.roots.state.join("runs").join(&run).join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let pipe = logs.join(orq_orchestrator::LIMIT_REFUSAL_FILE);
    assert!(Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap()
        .success());

    std::thread::scope(|scope| {
        scope.spawn(|| round(&s));
        // Opens once the round reads it.
        let held = std::fs::OpenOptions::new().write(true).open(&pipe).unwrap();
        record(&s, &run);
        std::fs::remove_file(&pipe).unwrap();
        drop(held);
    });

    assert_eq!(state(&s), ("running".to_string(), Value::Null));
}

#[test]
fn a_run_that_never_writes_a_record_fails_and_pauses_the_queue() {
    // Past the limit with its process still there, or young with its process gone.
    for (label, age, alive) in [
        ("record-never-late", 120, true),
        ("record-never-ended", 0, false),
    ] {
        let s = setup(label, 2, age, alive);
        let run = start(&s);

        round(&s);

        let (entry, paused) = state(&s);
        assert_eq!(entry, "failed", "{label}");
        let paused = paused.as_str().unwrap_or_default();
        assert!(
            paused.contains(&run) && paused.contains("never started"),
            "{label}: {paused}"
        );
    }
}
