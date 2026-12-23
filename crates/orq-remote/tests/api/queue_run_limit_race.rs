//! A detached run the queue launched may not have written its record when the queue starts the next
//! entry, and its runner checks the run limits again on its own. A run the queue started earlier in a
//! round holds its slot for the rest of that round, record or not; a start its runner then refuses for
//! a run limit is recorded so, and the queue puts the entry back to wait instead of failing it. A run
//! with no record and no such refusal still fails its entry.

use crate::support::{self, git_repo_on_main, repo_run, write_pending, NOON};

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use orq_core::project_settings::ProjectSettings;
use orq_core::storage::StorageRoots;
use orq_orchestrator::RunStore;
use orq_remote::projects::{LaunchError, ResumeRequest, RunLauncher, StoreProjects};
use serde_json::{json, Value};

/// Starts detached runs: each launch returns its run id at once, and the run's record is written
/// only when `records` is on, as a runner that got going would.
struct Launcher {
    state: PathBuf,
    started: Mutex<Vec<(String, String)>>,
    records: Mutex<bool>,
}

impl RunLauncher for Launcher {
    fn start(&self, repo: &Path, feature: &str) -> Result<String, LaunchError> {
        let mut started = self.started.lock().unwrap();
        let run = format!("run-{}-{feature}", started.len() + 1);
        started.push((feature.to_string(), run.clone()));
        if *self.records.lock().unwrap() {
            seed_run(&self.state, repo, &run, feature);
        }
        Ok(run)
    }

    fn resume_with(
        &self,
        _repo: &Path,
        run: &str,
        _request: &ResumeRequest,
    ) -> Result<String, LaunchError> {
        Err(LaunchError::Failed(format!("{run} is not resumed here")))
    }
}

struct Setup {
    scan: PathBuf,
    roots: StorageRoots,
    launcher: Arc<Launcher>,
}

/// A machine whose config adds `runs`, with no project yet; its launches write no record.
fn setup(label: &str, runs: &str) -> Setup {
    let config = format!("remote_actions = true\n{runs}");
    let support::Setup { scan, roots } = support::setup_with_config(label, &config);
    let launcher = Arc::new(Launcher {
        state: roots.state.clone(),
        started: Mutex::default(),
        records: Mutex::new(false),
    });
    Setup {
        scan,
        roots,
        launcher,
    }
}

/// A repository `name` whose ledger holds the independent pending `features`, with at most
/// `max_active_runs` and stop on failure on.
fn git_repo(s: &Setup, name: &str, features: &[&str], max_active_runs: Option<u8>) -> PathBuf {
    let path = git_repo_on_main(&s.scan, name);
    write_pending(&path, features);
    let settings = ProjectSettings {
        max_active_runs,
        queue_stop_on_failure: true,
        ..ProjectSettings::default()
    };
    support::save_settings(&s.roots, &path, &settings);
    path
}

fn provider(s: &Setup) -> StoreProjects {
    StoreProjects::new(s.roots.clone(), s.scan.clone()).with_launcher(s.launcher.clone())
}

fn send(s: &Setup, method: &str, path: &str, body: &[u8]) -> (u16, Value) {
    support::send(&s.roots, &provider(s), method, path, body)
}

fn queue_add(s: &Setup, project: &str, features: &[&str]) {
    let (status, answer) = send(
        s,
        "POST",
        &format!("/api/projects/{project}/queue"),
        json!({"features": features}).to_string().as_bytes(),
    );
    assert_eq!(status, 200, "{answer}");
}

/// The queue as the page reads it.
fn queue(s: &Setup, project: &str) -> Value {
    let path = format!("/api/projects/{project}/queue");
    support::read_ok(&s.roots, &provider(s), &path)["queue"].clone()
}

/// The page's entry for `feature`.
fn entry(s: &Setup, project: &str, feature: &str) -> Value {
    let q = queue(s, project);
    q["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["feature"] == feature)
        .cloned()
        .unwrap_or_else(|| panic!("{feature} is not queued: {q}"))
}

/// One round of the queue at noon, with no restart pending.
fn round(s: &Setup) {
    provider(s).queue_round(&NOON);
}

/// The features launched so far, in order.
fn started(s: &Setup) -> Vec<String> {
    s.launcher
        .started
        .lock()
        .unwrap()
        .iter()
        .map(|(feature, _)| feature.clone())
        .collect()
}

fn event(store: &RunStore, run: &str, kind: &str, payload: Value) {
    support::event_counted(store, run, kind, payload, "2026-11-24T07:35");
}

/// A run of `feature` in the project at `repo`, started and still running.
fn seed_run(state: &Path, repo: &Path, run: &str, feature: &str) {
    let record = repo_run(repo, run, feature, "github", "a".repeat(40));
    support::seed_run(state, &record, "2026-11-24T07:35:00Z");
}

/// The run the queue launched for `feature`.
fn run_of(s: &Setup, feature: &str) -> String {
    s.launcher
        .started
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|(started, _)| started == feature)
        .map(|(_, run)| run.clone())
        .unwrap()
}

/// The runner of `run` refuses it, as `orq run` does, for the `limit` (`project` or `machine`) it found reached.
fn refuse(s: &Setup, run: &str, limit: orq_orchestrator::RunLimit) {
    let refusal = orq_orchestrator::LimitRefusal { reason: "alpha already has 1 active run (run-other, OTHER): wait for it to finish, or raise the limit in project settings".into(), limit };
    orq_orchestrator::record_limit_refusal(&RunStore::new(&s.roots.state), run, &refusal).unwrap();
}

/// The entry for `feature` waits again for a slot: no run, not failed, the queue not paused.
fn waits_for_a_slot(s: &Setup, project: &str, feature: &str) {
    let q = queue(s, project);
    assert_eq!(
        q["paused"],
        Value::Null,
        "a start its runner refused for a run limit waits: {q}"
    );
    let waiting = entry(s, project, feature);
    assert_eq!(
        (&waiting["run"], &waiting["state"], &waiting["reason"]),
        (&Value::Null, &json!("waiting"), &json!("run limit reached")),
        "{q}"
    );
}

#[test]
fn a_start_its_runner_refuses_on_the_project_limit_waits_for_a_slot() {
    let s = setup("qrlr-refused-project", "");
    let alpha = git_repo(&s, "alpha", &["A-01"], Some(1));
    queue_add(&s, "alpha", &["A-01"]);
    round(&s);
    // Another run took the slot before the runner of A-01 recorded its run, so the runner refused it.
    seed_run(&s.roots.state, &alpha, "run-other", "OTHER");
    refuse(&s, &run_of(&s, "A-01"), orq_orchestrator::RunLimit::Project);

    round(&s);
    waits_for_a_slot(&s, "alpha", "A-01");
    assert_eq!(started(&s), ["A-01"], "no start while the slot is taken");

    event(
        &RunStore::new(&s.roots.state),
        "run-other",
        "run.completed",
        json!({"ending": "merged"}),
    );
    *s.launcher.records.lock().unwrap() = true;
    round(&s);
    assert_eq!(
        started(&s),
        ["A-01", "A-01"],
        "started again once the slot freed"
    );
    let started_again = entry(&s, "alpha", "A-01");
    assert_eq!(
        (
            &started_again["run"],
            &started_again["state"],
            &started_again["reason"]
        ),
        (&json!(run_of(&s, "A-01")), &json!("running"), &Value::Null)
    );
}

#[test]
fn a_stale_slot_wait_does_not_hide_why_the_next_start_is_held() {
    let s = setup("qrlr-stale-wait-held", "");
    let alpha = git_repo(&s, "alpha", &["A-01"], Some(1));
    queue_add(&s, "alpha", &["A-01"]);
    round(&s);
    seed_run(&s.roots.state, &alpha, "run-other", "OTHER");
    refuse(&s, &run_of(&s, "A-01"), orq_orchestrator::RunLimit::Project);
    round(&s);
    event(
        &RunStore::new(&s.roots.state),
        "run-other",
        "run.completed",
        json!({"ending": "merged"}),
    );
    // The slot is free, but the queue's hours are now over: no round gets as far as the limit.
    let hours = format!(
        "{}-{}",
        crate::queue_held_status::local_time_in(2),
        crate::queue_held_status::local_time_in(3)
    );
    let settings = ProjectSettings {
        queue_hours: Some(hours),
        ..ProjectSettings::default()
    };
    orq_core::store::Store::open(&s.roots.database())
        .unwrap()
        .save_project_settings(&alpha, 1, &settings)
        .unwrap();

    let q = queue(&s, "alpha");
    let why = q["held"].as_str().unwrap_or_default();
    assert!(why.contains("queue hours"), "{q}");
}

#[test]
fn a_start_its_runner_refuses_on_the_machine_limit_waits_for_a_slot() {
    let s = setup("qrlr-refused-machine", "[runs]\nmax_active = 1\n");
    git_repo(&s, "alpha", &["A-01"], None);
    let beta = git_repo(&s, "beta", &[], None);
    queue_add(&s, "alpha", &["A-01"]);
    round(&s);
    // A run of another project took the machine's slot before the runner of A-01 recorded its run.
    seed_run(&s.roots.state, &beta, "run-other", "OTHER");
    refuse(&s, &run_of(&s, "A-01"), orq_orchestrator::RunLimit::Machine);

    round(&s);
    waits_for_a_slot(&s, "alpha", "A-01");
    assert_eq!(
        started(&s),
        ["A-01"],
        "no start while the machine's slot is taken"
    );

    event(
        &RunStore::new(&s.roots.state),
        "run-other",
        "run.completed",
        json!({"ending": "merged"}),
    );
    *s.launcher.records.lock().unwrap() = true;
    round(&s);
    assert_eq!(
        started(&s),
        ["A-01", "A-01"],
        "started again once the slot freed"
    );
    let started_again = entry(&s, "alpha", "A-01");
    assert_eq!(
        (&started_again["run"], &started_again["state"]),
        (&json!(run_of(&s, "A-01")), &json!("running"))
    );
}

/// The queue may read a refusal while the runner writes it: once the refusal's file is there, it
/// reads whole, never as a half-written file that would count as no refusal and fail the entry.
#[test]
fn a_refusal_being_recorded_never_reads_as_half_written() {
    let s = setup("qrlr-refusal-atomic", "");
    let runs = RunStore::new(&s.roots.state);
    let file = s
        .roots
        .state
        .join("runs")
        .join("run-refused")
        .join("logs")
        .join(orq_orchestrator::LIMIT_REFUSAL_FILE);
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = {
        let (done, runs, file) = (done.clone(), RunStore::new(&s.roots.state), file.clone());
        std::thread::spawn(move || {
            let mut torn = 0;
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                if file.exists()
                    && orq_orchestrator::recorded_limit_refusal(&runs, "run-refused").is_none()
                {
                    torn += 1;
                }
            }
            torn
        })
    };
    let long_reason = "alpha already has 1 active run ".repeat(4000);
    for _ in 0..300 {
        let refusal = orq_orchestrator::LimitRefusal {
            reason: long_reason.clone(),
            limit: orq_orchestrator::RunLimit::Project,
        };
        orq_orchestrator::record_limit_refusal(&runs, "run-refused", &refusal).unwrap();
    }
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(
        reader.join().unwrap(),
        0,
        "a refusal read while it was written must read whole"
    );
    let left: Vec<_> = std::fs::read_dir(file.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(
        left,
        [std::ffi::OsString::from(
            orq_orchestrator::LIMIT_REFUSAL_FILE
        )],
        "nothing but the refusal is left behind"
    );
}

#[test]
fn a_launched_run_with_no_record_and_no_refusal_still_fails_its_entry() {
    let s = setup("qrlr-missing", "");
    git_repo(&s, "alpha", &["A-01"], Some(1));
    queue_add(&s, "alpha", &["A-01"]);
    round(&s);

    round(&s);
    let q = queue(&s, "alpha");
    assert!(
        q["paused"]
            .as_str()
            .is_some_and(|why| why.contains("cannot be read")),
        "stop on failure pauses the queue: {q}"
    );
    let failed = entry(&s, "alpha", "A-01");
    assert_eq!(failed["state"], json!("failed"), "{q}");
    assert_eq!(started(&s), ["A-01"]);
}

#[test]
fn a_run_started_earlier_in_the_round_holds_the_project_slot_before_its_record_exists() {
    let s = setup("qrlr-round-project", "");
    git_repo(&s, "alpha", &["A-01", "A-02"], Some(1));
    queue_add(&s, "alpha", &["A-01", "A-02"]);

    round(&s);
    assert_eq!(
        started(&s),
        ["A-01"],
        "the second start waits for the slot the first holds"
    );
    let q = queue(&s, "alpha");
    assert_eq!(q["paused"], Value::Null, "{q}");
    let second = entry(&s, "alpha", "A-02");
    assert_eq!(
        (&second["run"], &second["state"]),
        (&Value::Null, &json!("next")),
        "{q}"
    );
}

#[test]
fn a_run_started_earlier_in_the_round_holds_the_machine_slot_before_its_record_exists() {
    let s = setup("qrlr-round-machine", "[runs]\nmax_active = 1\n");
    git_repo(&s, "alpha", &["A-01"], None);
    git_repo(&s, "beta", &["B-01"], None);
    queue_add(&s, "alpha", &["A-01"]);
    queue_add(&s, "beta", &["B-01"]);

    round(&s);
    assert_eq!(
        started(&s).len(),
        1,
        "the machine's one slot is held by the first start: {:?}",
        started(&s)
    );
    for project in ["alpha", "beta"] {
        assert_eq!(queue(&s, project)["paused"], Value::Null, "{project}");
    }
}
