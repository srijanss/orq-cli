//! The web's Start goes through the project's queue: the feature (or the group, as one entry) goes to
//! the front of the queue, and the queue starts it at once when the run limits and the disk allow,
//! otherwise it waits there first, saying why. Driven with a fake launcher.

use crate::web_deps;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use orq_core::project_settings::{Delivery, ProjectSettings};
use orq_core::remote_inbox::{handle_with_body, LaunchProfiles, RemoteConfig, Request};
use orq_core::storage::StorageRoots;
use orq_core::store::Store;
use orq_orchestrator::{Event, RunRecord, RunStore};
use orq_remote::projects::{LaunchError, QueueRound, RunLauncher, StoreProjects};
use serde_json::{json, Value};

/// Starts a run the way `orq run` records one, and remembers what it started.
struct Launcher {
    state: PathBuf,
    started: Mutex<Vec<String>>,
    /// The features whose run refuses to start, as `orq run`'s own checks may.
    refusing: Mutex<Vec<String>>,
}

impl Launcher {
    fn next(&self, repo: &Path, feature: &str, what: String) -> String {
        let mut started = self.started.lock().unwrap();
        started.push(what);
        let run = format!("run-{}-{feature}", started.len());
        seed_run(&self.state, repo, &run, feature);
        run
    }
}

impl RunLauncher for Launcher {
    fn start(&self, repo: &Path, feature: &str) -> Result<String, LaunchError> {
        if self.refusing.lock().unwrap().iter().any(|f| f == feature) {
            return Err(LaunchError::Refused(format!("{feature} is not ready")));
        }
        Ok(self.next(repo, feature, feature.to_string()))
    }

    fn start_group(
        &self,
        repo: &Path,
        features: &[String],
        _profiles: Option<&LaunchProfiles>,
    ) -> Result<String, LaunchError> {
        let what = features.join("+");
        if self.refusing.lock().unwrap().contains(&what) {
            return Err(LaunchError::Refused(format!("{what} is not ready")));
        }
        Ok(self.next(repo, &features[0], what))
    }
}

struct Setup {
    scan: PathBuf,
    roots: StorageRoots,
    launcher: Arc<Launcher>,
    repo: PathBuf,
}

/// A project `alpha` with three approved features, COM-01, COM-02 and COM-03, COM-03 depending on
/// COM-02, of which `queued` are queued in that order; at most two runs active.
fn setup(label: &str, queued: &[&str]) -> Setup {
    let base = web_deps::private_temp_dir(label);
    let roots = StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    std::fs::write(roots.config_file(), "remote_actions = true\n").unwrap();
    let launcher = Arc::new(Launcher {
        state: roots.state.clone(),
        started: Mutex::default(),
        refusing: Mutex::default(),
    });
    let scan = base.join("code");
    let path = scan.join("alpha");
    std::fs::create_dir_all(&path).unwrap();
    git(&path, &["init", "-q", "-b", "main"]);
    git(&path, &["commit", "-q", "--allow-empty", "-m", "start"]);
    let repo = std::fs::canonicalize(path).unwrap();
    let ledger = json!([
        {"featureName": "COM-01", "dependsOn": [], "status": "pending"},
        {"featureName": "COM-02", "dependsOn": [], "status": "pending"},
        {"featureName": "COM-03", "dependsOn": ["COM-02"], "status": "pending"}
    ]);
    std::fs::write(repo.join(".tdd-features.json"), ledger.to_string()).unwrap();
    let settings = ProjectSettings {
        delivery: Delivery::Review,
        max_active_runs: Some(2),
        ..ProjectSettings::default()
    };
    let mut store = Store::open(&roots.database()).unwrap();
    store.save_project_settings(&repo, 0, &settings).unwrap();
    let s = Setup {
        scan,
        roots,
        launcher,
        repo,
    };
    if !queued.is_empty() {
        let (status, body) = send(
            &s,
            "POST",
            "/api/projects/alpha/queue",
            json!({ "features": queued }).to_string().as_bytes(),
        );
        assert_eq!(status, 200, "{body}");
    }
    s
}

fn send(s: &Setup, method: &str, path: &str, body: &[u8]) -> (u16, Value) {
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let request = Request {
        method,
        path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let provider =
        StoreProjects::new(s.roots.clone(), s.scan.clone()).with_launcher(s.launcher.clone());
    let r = handle_with_body(
        &s.roots,
        &config,
        "server-project",
        "server",
        &request,
        body,
        &provider,
    );
    (r.status, r.body)
}

/// The web's Start on `feature`, with `body`: the status and the reply.
fn start(s: &Setup, feature: &str, body: Value) -> (u16, Value) {
    send(
        s,
        "POST",
        &format!("/api/projects/alpha/features/{feature}/runs"),
        body.to_string().as_bytes(),
    )
}

/// The queue's entries as the page reads them, in queue order.
fn entries(s: &Setup) -> Vec<Value> {
    let (status, body) = send(s, "GET", "/api/projects/alpha/queue", b"");
    assert_eq!(status, 200, "{body}");
    body["queue"]["entries"].as_array().unwrap().clone()
}

fn started(s: &Setup) -> Vec<String> {
    s.launcher.started.lock().unwrap().clone()
}

/// A run of `feature` in the project at `repo`, started and still running.
fn seed_run(state: &Path, repo: &Path, run: &str, feature: &str) {
    let store = RunStore::new(state);
    let record = RunRecord {
        delivery: Default::default(),
        run_id: run.into(),
        project_id: orq_git::project_id(&orq_git::resolve_project(repo).unwrap()),
        feature_id: feature.into(),
        remote: "origin".into(),
        provider: "gitlab".into(),
        target_branch: "main".into(),
        base_sha: git(repo, &["rev-parse", "HEAD"]),
        branch: format!("orq/{run}"),
        worktree: repo.join(".claude/worktrees").join(run),
        repository: String::new(),
        profiles: Default::default(),
    };
    store.create(&record).unwrap();
    store
        .append_event(&Event {
            schema_version: 1,
            event_id: format!("{run}-0"),
            run_id: run.into(),
            project_id: record.project_id.clone(),
            feature_id: record.feature_id.clone(),
            kind: "stage.started".into(),
            stage: Some("implement".into()),
            attempt: 1,
            occurred_at: "2026-11-18T10:00:00Z".into(),
            payload: json!({}),
        })
        .unwrap();
}

/// Runs git in `repo` and gives back what it printed, trimmed.
fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn a_start_with_a_free_slot_starts_the_run_through_the_queue_which_no_longer_waits_on_it() {
    let s = setup("web-start-free-slot", &["COM-02"]);

    let (status, reply) = start(&s, "COM-01", json!({}));

    assert_eq!(status, 202, "{reply}");
    let run = reply["run"].as_str().expect("the run id").to_string();
    assert_eq!(started(&s), ["COM-01"]);
    let entries = entries(&s);
    let entry = &entries[0];
    assert_eq!(entry["feature"], "COM-01", "{entries:?}");
    assert_eq!(entry["state"], "running", "{entries:?}");
    assert_eq!(entry["run"], run.as_str());
    assert_eq!(entry["started_by_hand"], "web");
    assert_eq!(entries[1]["feature"], "COM-02");
    assert_eq!(entries[1]["state"], "next", "COM-02 still waits its turn");
}

#[test]
fn a_start_at_the_run_limit_puts_the_feature_first_in_the_queue_waiting_for_a_slot() {
    let s = setup("web-start-at-limit", &["COM-02"]);
    seed_run(&s.roots.state, &s.repo, "run-busy-1", "OTHER-1");
    seed_run(&s.roots.state, &s.repo, "run-busy-2", "OTHER-2");

    let (status, reply) = start(&s, "COM-01", json!({}));

    assert_eq!(status, 202, "{reply}");
    assert_eq!(reply["queued"], "queued first", "{reply}");
    assert_eq!(reply["run"], Value::Null, "{reply}");
    assert!(
        reply["reason"]
            .as_str()
            .is_some_and(|why| why.contains("limit")),
        "{reply}"
    );
    assert!(started(&s).is_empty(), "nothing started");
    let entries = entries(&s);
    assert_eq!(entries[0]["feature"], "COM-01", "{entries:?}");
    assert_eq!(entries[0]["state"], "waiting", "{entries:?}");
    assert_eq!(entries[0]["run"], Value::Null);
    assert!(
        entries[0]["reason"]
            .as_str()
            .is_some_and(|why| why.contains("limit")),
        "{entries:?}"
    );
    assert_eq!(entries[1]["feature"], "COM-02");
}

#[test]
fn a_group_start_is_one_queue_entry_started_as_one_group_run_of_the_members_in_order() {
    let s = setup("web-start-group", &["COM-01", "COM-03"]);

    let (status, reply) = start(&s, "COM-03", json!({"group": ["COM-03", "COM-02"]}));

    assert_eq!(status, 202, "{reply}");
    let run = reply["run"].as_str().expect("the run id").to_string();
    assert_eq!(started(&s), ["COM-02+COM-03"], "one group run, in order");
    let entries = entries(&s);
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert_eq!(entries[0]["members"], json!(["COM-02", "COM-03"]));
    assert_eq!(entries[0]["state"], "running", "{entries:?}");
    assert_eq!(entries[0]["run"], run.as_str());
    assert_eq!(entries[1]["feature"], "COM-01");
    assert_eq!(entries[1]["members"], Value::Null);
}

#[test]
fn a_start_the_run_itself_refuses_says_why_and_leaves_the_queue_as_it_was() {
    let s = setup("web-start-refused", &["COM-02"]);
    s.launcher.refusing.lock().unwrap().push("COM-01".into());

    let (status, reply) = start(&s, "COM-01", json!({}));

    assert_eq!(status, 409, "{reply}");
    assert!(
        reply["error"]
            .as_str()
            .is_some_and(|why| why.contains("not ready")),
        "{reply}"
    );
    let entries = entries(&s);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["feature"], "COM-02");
}

#[test]
fn a_group_start_the_run_itself_refuses_leaves_each_members_own_entry_as_it_was() {
    let s = setup("web-start-group-refused", &["COM-02", "COM-03", "COM-01"]);
    s.launcher
        .refusing
        .lock()
        .unwrap()
        .push("COM-02+COM-03".into());

    let (status, reply) = start(&s, "COM-03", json!({"group": ["COM-03", "COM-02"]}));

    assert_eq!(status, 409, "{reply}");
    let entries = entries(&s);
    let features: Vec<&str> = entries
        .iter()
        .map(|e| e["feature"].as_str().unwrap())
        .collect();
    assert_eq!(features, ["COM-02", "COM-03", "COM-01"], "{entries:?}");
    assert!(
        entries.iter().all(|e| e["members"].is_null()),
        "no entry became a group: {entries:?}"
    );
}

/// This machine's own settings: `runs` is its `[runs]` table, as written in its config.
fn machine(s: &Setup, runs: &str) {
    std::fs::write(
        s.roots.config_file(),
        format!("remote_actions = true\n{runs}"),
    )
    .unwrap();
}

/// A start that waits first in the queue: the reason it gives, after checking nothing started and
/// the feature heads the queue.
fn queued_first(s: &Setup, reply: &Value) -> String {
    assert_eq!(reply["queued"], "queued first", "{reply}");
    assert!(started(s).is_empty(), "nothing started");
    let entries = entries(s);
    assert_eq!(entries[0]["feature"], "COM-01", "{entries:?}");
    assert_eq!(entries[0]["run"], Value::Null, "{entries:?}");
    assert_eq!(entries[1]["feature"], "COM-02", "{entries:?}");
    reply["reason"].as_str().expect("the reason").to_string()
}

/// Why the queue is paused, if it is.
fn paused(s: &Setup) -> Option<String> {
    let (status, body) = send(s, "GET", "/api/projects/alpha/queue", b"");
    assert_eq!(status, 200, "{body}");
    body["queue"]["paused"].as_str().map(String::from)
}

#[test]
fn a_start_on_a_full_machine_waits_first_in_the_queue_with_the_machines_reason() {
    let s = setup("web-start-machine-full", &["COM-02"]);
    machine(&s, "[runs]\nmax_active = 1\n");
    seed_run(&s.roots.state, &s.repo, "run-busy-1", "OTHER-1");

    let (status, reply) = start(&s, "COM-01", json!({}));

    assert_eq!(status, 202, "{reply}");
    let why = queued_first(&s, &reply);
    assert!(why.contains("this machine"), "{why}");
    assert_eq!(paused(&s), None, "a full machine is waited out");
}

#[test]
fn a_start_with_a_malformed_runs_setting_waits_first_in_a_queue_paused_naming_the_key() {
    let s = setup("web-start-malformed-runs", &["COM-02"]);
    machine(&s, "[runs]\nmax_active = 0\n");
    const KEY: &str = "[runs] max_active must be empty or a whole number of at least 1";

    let (status, reply) = start(&s, "COM-01", json!({}));

    assert_eq!(status, 202, "{reply}");
    let why = queued_first(&s, &reply);
    assert!(why.contains(KEY), "{why}");
    assert!(
        paused(&s).is_some_and(|paused| paused.contains(KEY)),
        "the queue pauses as a round would"
    );
}

#[test]
fn a_start_on_a_paused_queue_still_starts_the_feature_recorded_as_started_from_the_web() {
    let s = setup("web-start-paused", &["COM-02"]);
    let (status, body) = send(&s, "POST", "/api/projects/alpha/queue/pause", b"");
    assert_eq!(status, 200, "{body}");

    let (status, reply) = start(&s, "COM-01", json!({}));

    assert_eq!(status, 202, "{reply}");
    let run = reply["run"].as_str().expect("the run id").to_string();
    assert_eq!(started(&s), ["COM-01"]);
    let entries = entries(&s);
    assert_eq!(entries[0]["feature"], "COM-01", "{entries:?}");
    assert_eq!(entries[0]["run"], run.as_str());
    assert_eq!(entries[0]["started_by_hand"], "web");
    assert_eq!(entries[1]["feature"], "COM-02");
    assert_eq!(
        entries[1]["run"],
        Value::Null,
        "the paused queue starts nothing else"
    );
}

#[test]
fn a_group_start_waiting_at_the_run_limit_is_started_by_the_queue_as_one_group_run_once_a_slot_frees(
) {
    let s = setup("web-start-group-waits", &["COM-01"]);
    seed_run(&s.roots.state, &s.repo, "run-busy-1", "OTHER-1");
    seed_run(&s.roots.state, &s.repo, "run-busy-2", "OTHER-2");
    let (status, reply) = start(&s, "COM-03", json!({"group": ["COM-03", "COM-02"]}));
    assert_eq!(status, 202, "{reply}");
    assert_eq!(reply["queued"], "queued first", "{reply}");
    assert!(started(&s).is_empty(), "nothing started");
    let settings = ProjectSettings {
        delivery: Delivery::Review,
        max_active_runs: Some(3),
        ..ProjectSettings::default()
    };
    let mut store = Store::open(&s.roots.database()).unwrap();
    store.save_project_settings(&s.repo, 1, &settings).unwrap();

    StoreProjects::new(s.roots.clone(), s.scan.clone())
        .with_launcher(s.launcher.clone())
        .queue_round(&QueueRound {
            minute_of_day: 12 * 60,
            restart_pending: false,
        });

    assert_eq!(started(&s), ["COM-02+COM-03"], "one group run, in order");
    let entries = entries(&s);
    assert_eq!(
        entries[0]["members"],
        json!(["COM-02", "COM-03"]),
        "{entries:?}"
    );
    assert_eq!(entries[0]["state"], "running", "{entries:?}");
    assert_eq!(entries[1]["feature"], "COM-01");
}
