//! The quick-fix lane in the queue: approving a quick fix queues it, it goes ahead of the other
//! entries, one quick fix at a time, and counts as one active run against the project's run limit
//! like any other. Its dependencies, the run limits, a run waiting for review and the queue's own
//! holds (a pause) still hold it.

use crate::web_deps;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use orq_core::project_settings::ProjectSettings;
use orq_core::remote_inbox::{handle_with_body, RemoteConfig, Request};
use orq_core::storage::StorageRoots;
use orq_core::store::Store;
use orq_orchestrator::{Event, RunRecord, RunStore};
use orq_remote::projects::{LaunchError, QueueRound, ResumeRequest, RunLauncher, StoreProjects};
use serde_json::{json, Value};

/// Starts runs that record themselves at once, as a runner that got going would.
struct Launcher {
    state: PathBuf,
    started: Mutex<Vec<(String, String)>>,
}

impl RunLauncher for Launcher {
    fn start(&self, repo: &Path, feature: &str) -> Result<String, LaunchError> {
        let mut started = self.started.lock().unwrap();
        // As a real id reads, `run-<seconds>-<pid>-<sequence>`: all started in the same second. The
        // feature goes in by its id, as a name may hold a space no run id may.
        let run = format!(
            "run-1000-1-{}-{}",
            started.len() + 1,
            orq_orchestrator::feature_id(feature)
        );
        started.push((feature.to_string(), run.clone()));
        seed_run(
            &self.state,
            repo,
            &run,
            &orq_orchestrator::feature_id(feature),
        );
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

fn setup(label: &str) -> Setup {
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
    });
    Setup {
        scan: base.join("code"),
        roots,
        launcher,
    }
}

/// A repository `name` whose ledger holds `ledger`, with at most `max_active_runs`.
fn git_repo(s: &Setup, name: &str, ledger: Value, max_active_runs: Option<u8>) -> PathBuf {
    let path = s.scan.join(name);
    std::fs::create_dir_all(&path).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "start",
        ],
    ] {
        let out = Command::new("git")
            .args(args)
            .current_dir(&path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let path = std::fs::canonicalize(path).unwrap();
    std::fs::write(path.join(".tdd-features.json"), ledger.to_string()).unwrap();
    let settings = ProjectSettings {
        max_active_runs,
        ..ProjectSettings::default()
    };
    Store::open(&s.roots.database())
        .unwrap()
        .save_project_settings(&path, 0, &settings)
        .unwrap();
    path
}

/// A ledger entry: `status` (`pending` or `draft`), a quick fix or not, depending on `depends_on`.
fn feature(name: &str, status: &str, quick_fix: bool, depends_on: &[&str]) -> Value {
    json!({"featureName": name, "dependsOn": depends_on, "status": status, "quickFix": quick_fix})
}

fn provider(s: &Setup) -> StoreProjects {
    StoreProjects::new(s.roots.clone(), s.scan.clone()).with_launcher(s.launcher.clone())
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
    let r = handle_with_body(
        &s.roots,
        &config,
        "server-project",
        "server",
        &request,
        body,
        &provider(s),
    );
    (r.status, r.body)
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

/// Approves draft `feature` from the web.
fn approve(s: &Setup, project: &str, feature: &str) {
    let (status, answer) = send(
        s,
        "POST",
        &format!("/api/projects/{project}/features/{feature}/promote"),
        b"",
    );
    assert_eq!(status, 200, "{answer}");
}

fn queue_control(s: &Setup, project: &str, what: &str) {
    let (status, answer) = send(
        s,
        "POST",
        &format!("/api/projects/{project}/queue/{what}"),
        b"",
    );
    assert_eq!(status, 200, "{answer}");
}

/// The queue as the page reads it.
fn queue(s: &Setup, project: &str) -> Value {
    let (status, body) = send(s, "GET", &format!("/api/projects/{project}/queue"), b"");
    assert_eq!(status, 200, "{body}");
    body["queue"].clone()
}

/// The page's entry for `feature`, if it is queued.
fn entry(s: &Setup, project: &str, feature: &str) -> Option<Value> {
    queue(s, project)["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["feature"] == feature)
        .cloned()
}

/// One round of the queue at noon, with no restart pending.
fn round(s: &Setup) {
    provider(s).queue_round(&QueueRound {
        minute_of_day: 12 * 60,
        restart_pending: false,
    });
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

fn event(store: &RunStore, run: &str, kind: &str, payload: Value) {
    let record = store.load(run).unwrap();
    let n = store.events(run).unwrap().len();
    store
        .append_event(&Event {
            schema_version: 1,
            event_id: format!("{run}-{n}"),
            run_id: run.into(),
            project_id: record.project_id.clone(),
            feature_id: record.feature_id.clone(),
            kind: kind.into(),
            stage: Some("implement".into()),
            attempt: 1,
            occurred_at: format!("2026-12-09T07:35:{n:02}Z"),
            payload,
        })
        .unwrap();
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
        provider: "github".into(),
        target_branch: "main".into(),
        base_sha: "a".repeat(40),
        branch: format!("orq/{run}"),
        worktree: repo.join(".claude/worktrees").join(run),
        repository: String::new(),
        profiles: Default::default(),
    };
    store.create(&record).unwrap();
    event(&store, run, "stage.started", json!({}));
}

/// Run `run` ends merged.
fn merged(s: &Setup, run: &str) {
    end_run(s, run, "merged");
}

/// Run `run` ends with `ending` (`merged`, `needs_review`, ...).
fn end_run(s: &Setup, run: &str, ending: &str) {
    event(
        &RunStore::new(&s.roots.state),
        run,
        "run.completed",
        json!({"ending": ending}),
    );
}

#[test]
fn approving_a_quick_fix_from_the_web_queues_it_and_a_normal_entry_not() {
    let s = setup("qfq-approve");
    git_repo(
        &s,
        "alpha",
        json!([
            feature("Q-01", "draft", true, &[]),
            feature("N-01", "draft", false, &[]),
        ]),
        None,
    );
    approve(&s, "alpha", "Q-01");
    approve(&s, "alpha", "N-01");
    let q = queue(&s, "alpha");
    let names: Vec<&str> = q["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["feature"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Q-01"], "{q}");
    assert_eq!(q["entries"][0]["added_by"], json!("web"), "{q}");
}

/// With `queue_wait_for_review` on (the default), a run waiting for review holds a queued quick fix as
/// it holds the other entries; once the review is done the quick fix starts first.
#[test]
fn a_run_waiting_for_review_holds_a_quick_fix_too() {
    let s = setup("qfq-review");
    git_repo(
        &s,
        "alpha",
        json!([
            feature("N-01", "pending", false, &[]),
            feature("N-02", "pending", false, &[]),
            feature("Q-01", "draft", true, &[]),
        ]),
        None,
    );
    queue_add(&s, "alpha", &["N-01"]);
    round(&s);
    assert_eq!(started(&s), ["N-01"]);
    end_run(&s, &run_of(&s, "N-01"), "needs_review");
    queue_add(&s, "alpha", &["N-02"]);
    round(&s);
    assert_eq!(started(&s), ["N-01"], "N-02 waits for N-01's review");

    approve(&s, "alpha", "Q-01");
    round(&s);
    assert_eq!(
        started(&s),
        ["N-01"],
        "a quick fix waits for the review like the other entries"
    );
    let listed = queue(&s, "alpha");
    assert_eq!(
        listed["waiting_for_review"]["feature"],
        json!("N-01"),
        "{listed}"
    );
    let quick = entry(&s, "alpha", "Q-01").unwrap();
    assert_eq!(quick["run"], Value::Null, "{quick}");
    assert_ne!(quick["state"], json!("running"), "{quick}");

    merged(&s, &run_of(&s, "N-01"));
    round(&s);
    assert_eq!(
        started(&s),
        ["N-01", "Q-01", "N-02"],
        "once the review is done, the quick fix starts first"
    );
}

#[test]
fn under_the_machine_limit_a_quick_fix_is_the_next_start_and_still_waits_for_a_slot() {
    let s = setup("qfq-machine");
    std::fs::write(
        s.roots.config_file(),
        "remote_actions = true\n[runs]\nmax_active = 1\n",
    )
    .unwrap();
    let alpha = git_repo(
        &s,
        "alpha",
        json!([
            feature("RUNNING", "pending", false, &[]),
            feature("N-01", "pending", false, &[]),
        ]),
        None,
    );
    git_repo(
        &s,
        "beta",
        json!([feature("Q-01", "draft", true, &[])]),
        None,
    );
    seed_run(&s.roots.state, &alpha, "run-running", "RUNNING");
    queue_add(&s, "alpha", &["N-01"]);
    approve(&s, "beta", "Q-01");
    round(&s);
    assert!(
        started(&s).is_empty(),
        "the machine's one slot holds the quick fix too"
    );

    merged(&s, "run-running");
    round(&s);
    assert_eq!(
        started(&s),
        ["Q-01"],
        "the quick fix takes the free slot ahead of an older entry"
    );
}

#[test]
fn a_project_with_no_run_limit_refuses_starting_a_second_quick_fix_by_hand() {
    let s = setup("qfq-unlimited");
    let alpha = git_repo(
        &s,
        "alpha",
        json!([
            feature("Q-01", "pending", true, &[]),
            feature("Q-02", "pending", true, &[]),
            feature("N-01", "pending", false, &[]),
        ]),
        None,
    );
    seed_run(&s.roots.state, &alpha, "run-quick", "Q-01");
    let (status, body) = send(&s, "POST", "/api/projects/alpha/features/Q-02/runs", b"");
    assert_eq!(status, 202, "{body}");
    assert_eq!(
        body["queued"], "queued first",
        "never two quick fixes at once: {body}"
    );
    assert!(body["reason"].to_string().contains("Q-01"), "{body}");
    assert!(started(&s).is_empty());

    let (status, body) = send(&s, "POST", "/api/projects/alpha/features/N-01/runs", b"");
    assert_eq!(status, 202, "a normal start is not held: {body}");
}

#[test]
fn test_acceptance_approved_quick_fix_starts_first() {
    let s = setup("qfq-acceptance");
    let alpha = git_repo(
        &s,
        "alpha",
        json!([
            feature("RUNNING", "pending", false, &[]),
            feature("N-01", "pending", false, &[]),
            feature("N-02", "pending", false, &[]),
            feature("Q-01", "draft", true, &[]),
            feature("Q-02", "draft", true, &[]),
            feature("Q-03", "draft", true, &["N-01"]),
            feature("N-03", "draft", false, &[]),
        ]),
        Some(1),
    );
    // A running feature holds the project's one slot, and two normal entries wait behind it.
    seed_run(&s.roots.state, &alpha, "run-running", "RUNNING");
    queue_add(&s, "alpha", &["N-01", "N-02"]);
    round(&s);
    assert!(started(&s).is_empty(), "the project is at its limit");

    // Approving a quick fix queues it; it counts against the limit like any run, so it waits for a
    // free slot, and says so.
    approve(&s, "alpha", "Q-01");
    let queued = entry(&s, "alpha", "Q-01").expect("an approved quick fix is queued");
    assert_eq!(queued["quick_fix"], json!(true), "the page shows its badge");
    round(&s);
    assert!(
        started(&s).is_empty(),
        "the quick fix waits for the project's one slot: {:?}",
        started(&s)
    );
    let waiting = entry(&s, "alpha", "Q-01").unwrap();
    assert_eq!(
        (&waiting["state"], &waiting["reason"]),
        (&json!("waiting"), &json!("run limit reached")),
        "it waits for a free slot: {waiting}"
    );

    // Once the running run ends, the quick fix takes the free slot before the normal entries.
    merged(&s, "run-running");
    round(&s);
    assert_eq!(
        started(&s),
        ["Q-01"],
        "the quick fix starts first once a slot frees"
    );

    // A second quick fix waits for the first, and says so.
    approve(&s, "alpha", "Q-02");
    round(&s);
    assert_eq!(started(&s), ["Q-01"], "never two quick fixes at once");
    let waiting = entry(&s, "alpha", "Q-02").unwrap();
    assert_eq!(waiting["state"], json!("waiting"), "{waiting}");
    assert!(
        waiting["reason"]
            .as_str()
            .is_some_and(|why| why.contains("Q-01")),
        "it names the quick fix it waits for: {waiting}"
    );

    // A quick fix whose dependency has not landed waits like any entry.
    approve(&s, "alpha", "Q-03");
    let blocked = entry(&s, "alpha", "Q-03").unwrap();
    assert_eq!(blocked["state"], json!("waiting"), "{blocked}");

    // A paused queue starts nothing, not even a quick fix.
    queue_control(&s, "alpha", "pause");
    merged(&s, &run_of(&s, "Q-01"));
    round(&s);
    assert_eq!(started(&s), ["Q-01"], "a paused queue starts nothing");
    queue_control(&s, "alpha", "resume");
    round(&s);
    assert_eq!(started(&s), ["Q-01", "Q-02"], "the next quick fix starts");

    // Approving a normal entry does not queue it.
    approve(&s, "alpha", "N-03");
    assert_eq!(
        entry(&s, "alpha", "N-03"),
        None,
        "a normal entry is approved, then queued"
    );
}

/// A quick fix the project's run limit holds is listed waiting for a free slot, still the entry to
/// start next, the others queued behind it; once it starts, it no longer says it waits.
#[test]
fn a_quick_fix_held_by_the_run_limit_is_listed_waiting_for_a_free_slot() {
    let s = setup("qfq-limit-wait");
    let alpha = git_repo(
        &s,
        "alpha",
        json!([
            feature("RUNNING", "pending", false, &[]),
            feature("N-01", "pending", false, &[]),
            feature("Q-01", "draft", true, &[]),
        ]),
        Some(1),
    );
    seed_run(&s.roots.state, &alpha, "run-running", "RUNNING");
    queue_add(&s, "alpha", &["N-01"]);
    approve(&s, "alpha", "Q-01");
    round(&s);
    let listed = queue(&s, "alpha");
    let shown: Vec<(&str, &str, &Value)> = listed["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["feature"].as_str().unwrap(),
                e["state"].as_str().unwrap(),
                &e["reason"],
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("Q-01", "waiting", &json!("run limit reached")),
            ("N-01", "queued", &Value::Null),
        ],
        "{listed}"
    );

    merged(&s, "run-running");
    round(&s);
    assert_eq!(started(&s), ["Q-01"]);
    let going = entry(&s, "alpha", "Q-01").unwrap();
    assert_eq!(
        (&going["state"], &going["reason"]),
        (&json!("running"), &Value::Null),
        "{going}"
    );
}

/// The list shows the entries with a run going first, in the order they started, and then the
/// ones not started, in the order the queue starts them: the order of the start itself is the same.
#[test]
fn the_queue_list_shows_the_running_entries_first() {
    let s = setup("qfq-list-order");
    git_repo(
        &s,
        "alpha",
        json!([
            feature("N-01", "pending", false, &[]),
            feature("N-02", "pending", false, &[]),
            feature("N-03", "pending", false, &[]),
            feature("Q-01", "draft", true, &[]),
            feature("Q-02", "draft", true, &[]),
        ]),
        Some(2),
    );
    queue_add(&s, "alpha", &["N-01"]);
    round(&s);
    approve(&s, "alpha", "Q-01");
    round(&s);
    queue_add(&s, "alpha", &["N-02", "N-03"]);
    approve(&s, "alpha", "Q-02");
    round(&s);
    assert_eq!(started(&s), ["N-01", "Q-01"], "the second quick fix waits");

    let listed = queue(&s, "alpha");
    let order: Vec<(&str, &str)> = listed["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["feature"].as_str().unwrap(), e["state"].as_str().unwrap()))
        .collect();
    assert_eq!(
        order,
        [
            ("N-01", "running"),
            ("Q-01", "running"),
            ("Q-02", "waiting"),
            ("N-02", "next"),
            ("N-03", "queued"),
        ],
        "{listed}"
    );
    let waiting = entry(&s, "alpha", "Q-02").unwrap();
    assert!(
        waiting["reason"]
            .as_str()
            .is_some_and(|why| why.contains("Q-01")),
        "{waiting}"
    );
}

/// The page's wait comes from the project's active runs, the set a start is checked against: a
/// quick fix started by hand outside the queue holds the queued one, which says so.
#[test]
fn a_quick_fix_started_outside_the_queue_makes_the_queued_one_wait_for_it() {
    let s = setup("qfq-unqueued");
    let alpha = git_repo(
        &s,
        "alpha",
        json!([
            feature("Q-01", "pending", true, &[]),
            feature("Q-02", "draft", true, &[]),
        ]),
        None,
    );
    seed_run(&s.roots.state, &alpha, "run-by-hand", "Q-01");
    approve(&s, "alpha", "Q-02");
    let waiting = entry(&s, "alpha", "Q-02").unwrap();
    assert_eq!(waiting["state"], json!("waiting"), "{waiting}");
    assert!(
        waiting["reason"]
            .as_str()
            .is_some_and(|why| why.contains("Q-01")),
        "it names the quick fix it waits for: {waiting}"
    );
    round(&s);
    assert!(started(&s).is_empty(), "never two quick fixes at once");
}

/// Under the machine's limit each project is ranked by the entry it may start now: a queued quick fix
/// whose project's quick-fix lane is taken does not put that project ahead of another's quick fix.
#[test]
fn under_the_machine_limit_a_project_whose_quick_fix_lane_is_taken_is_ranked_by_what_it_may_start()
{
    let s = setup("qfq-rank");
    std::fs::write(
        s.roots.config_file(),
        "remote_actions = true\n[runs]\nmax_active = 2\n",
    )
    .unwrap();
    let alpha = git_repo(
        &s,
        "alpha",
        json!([
            feature("Q-01", "pending", true, &[]),
            feature("Q-02", "pending", true, &[]),
            feature("N-01", "pending", false, &[]),
        ]),
        None,
    );
    git_repo(
        &s,
        "beta",
        json!([feature("Q-03", "pending", true, &[])]),
        None,
    );
    seed_run(&s.roots.state, &alpha, "run-quick", "Q-01");
    queue_add(&s, "alpha", &["Q-02", "N-01"]);
    queue_add(&s, "beta", &["Q-03"]);
    round(&s);
    assert_eq!(
        started(&s),
        ["Q-03"],
        "beta's quick fix gets the last slot, not alpha's normal entry"
    );
}

/// A group is never a quick fix, though a quick fix leads it: in the queue it holds a slot and leaves
/// the quick-fix lane free, so a quick fix takes the project's other slot, ahead of a normal entry.
#[test]
fn a_group_led_by_a_quick_fix_holds_a_normal_slot_and_not_the_quick_fix_lane() {
    let s = setup("qfq-group");
    let alpha = git_repo(
        &s,
        "alpha",
        json!([
            feature("Q-01", "pending", true, &[]),
            feature("N-01", "pending", false, &[]),
            feature("N-02", "pending", false, &[]),
            feature("Q-02", "pending", true, &[]),
        ]),
        Some(2),
    );
    seed_run(&s.roots.state, &alpha, "run-group", "Q-01");
    let runs = RunStore::new(&s.roots.state);
    let members = ["Q-01".to_string(), "N-01".to_string()];
    orq_orchestrator::record_group(&runs, &runs.load("run-group").unwrap(), &members).unwrap();
    queue_add(&s, "alpha", &["N-02", "Q-02"]);
    round(&s);
    assert_eq!(
        started(&s),
        ["Q-02"],
        "the group holds the normal slot and not the quick-fix lane"
    );
    let held = entry(&s, "alpha", "N-02").unwrap();
    assert_ne!(held["state"], json!("running"), "{held}");
}

/// A quick fix is told by one id on its runs and in the ledger: a run of `Fix button` is filed under
/// the id every side gives it, and is still that quick fix.
#[test]
fn a_quick_fix_whose_name_has_a_space_is_known_by_its_run() {
    let s = setup("qfq-space");
    let alpha = git_repo(
        &s,
        "alpha",
        json!([
            feature("Fix button", "pending", true, &[]),
            feature("Q-02", "pending", true, &[]),
            feature("N-01", "pending", false, &[]),
        ]),
        Some(1),
    );
    let run_feature = orq_orchestrator::feature_id("Fix button");
    assert_eq!(run_feature, "Fix_button");
    seed_run(&s.roots.state, &alpha, "run-fix", &run_feature);
    queue_add(&s, "alpha", &["Q-02", "N-01"]);
    let waiting = entry(&s, "alpha", "Q-02").unwrap();
    assert_eq!(waiting["state"], json!("waiting"), "{waiting}");
    assert!(
        waiting["reason"]
            .as_str()
            .is_some_and(|why| why.contains("Fix button")),
        "it names the quick fix as the ledger does: {waiting}"
    );
    round(&s);
    assert!(
        started(&s).is_empty(),
        "the quick fix's run holds the lane and the project's one slot: {:?}",
        started(&s)
    );
}

/// A normal feature whose name gives the same id as a quick fix's (`Fix_button` and `Fix button`)
/// cannot be told from it on a run, so the normal one is not a quick fix: a running quick fix does
/// not hold it as a second quick fix, and it takes a free slot like any entry.
#[test]
fn a_normal_feature_whose_id_a_quick_fix_shares_is_not_a_quick_fix() {
    let s = setup("qfq-collide");
    let alpha = git_repo(
        &s,
        "alpha",
        json!([
            feature("Fix button", "pending", true, &[]),
            feature("Fix_button", "pending", false, &[]),
            feature("Q-01", "pending", true, &[]),
        ]),
        Some(2),
    );
    seed_run(&s.roots.state, &alpha, "run-quick", "Q-01");
    queue_add(&s, "alpha", &["Fix_button"]);
    let listed = entry(&s, "alpha", "Fix_button").unwrap();
    assert_eq!(listed["quick_fix"], json!(false), "{listed}");
    round(&s);
    assert_eq!(
        started(&s),
        ["Fix_button"],
        "no quick fix, it takes the free slot though a quick fix runs"
    );
}

/// A quick fix approved from the web whose queue cannot be reached stays approved, and the answer
/// says it was approved but not queued and how to queue it; an approval that is queued answers as
/// before.
#[test]
fn a_web_approval_whose_queue_cannot_be_reached_says_it_was_approved_but_not_queued() {
    let s = setup("qfq-unqueued");
    let repo = git_repo(
        &s,
        "alpha",
        json!([feature("Q-01", "draft", true, &[])]),
        None,
    );
    // A folder where the queue's database should be: it cannot be opened.
    let database = s.roots.database();
    std::fs::remove_file(&database).unwrap();
    std::fs::create_dir(&database).unwrap();
    let (status, answer) = send(&s, "POST", "/api/projects/alpha/features/Q-01/promote", b"");
    assert_eq!(status, 200, "the approval stands: {answer}");
    assert_eq!(answer["status"], "pending", "{answer}");
    let ledger: Value = std::fs::read_to_string(repo.join(".tdd-features.json"))
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(ledger[0]["status"], "pending", "{ledger}");
    let warning = answer["warning"].as_str().unwrap_or_default();
    assert!(
        warning.contains("quick fix Q-01 was approved but could not be queued"),
        "{answer}"
    );
    assert!(
        warning.contains("orq queue add Q-01"),
        "it says how to queue it: {answer}"
    );

    let s = setup("qfq-queued");
    git_repo(
        &s,
        "alpha",
        json!([feature("Q-01", "draft", true, &[])]),
        None,
    );
    let (status, answer) = send(&s, "POST", "/api/projects/alpha/features/Q-01/promote", b"");
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer, json!({"feature": "Q-01", "status": "pending"}));
}

/// The web is told only that a quick fix was approved but not queued and how to queue it: why the
/// queue failed can name this machine's paths, so it stays in the server's log.
#[test]
fn a_web_approval_not_queued_tells_nothing_of_this_machine() {
    let s = setup("qfq-unqueued-private");
    git_repo(
        &s,
        "alpha",
        json!([feature("Q-01", "draft", true, &[])]),
        None,
    );
    let database = s.roots.database();
    std::fs::remove_file(&database).unwrap();
    std::fs::create_dir(&database).unwrap();
    let (status, answer) = send(&s, "POST", "/api/projects/alpha/features/Q-01/promote", b"");
    assert_eq!(status, 200, "{answer}");
    let warning = answer["warning"].as_str().unwrap_or_default();
    assert!(
        !warning.contains(s.roots.data.to_str().unwrap()),
        "no local path: {warning}"
    );
    assert_eq!(
        warning,
        "The quick fix Q-01 was approved but could not be queued. Queue it from the project's \
         queue page, or with `orq queue add Q-01 --repo <path>`",
        "{answer}"
    );
}

mod page {
    //! On the queue page a quick fix shows its badge, and one that waits says why.

    use super::web_deps;
    use serde_json::{json, Value};

    const TOKEN: &str = "typed-token-0123456789abcdef0123456789";
    const SELECTORS: [&str; 2] = ["[data-queue-entry]", "[data-quick-fix]"];

    fn entry(feature: &str, state: &str, reason: Value, quick_fix: bool) -> Value {
        json!({"feature": feature, "state": state, "run": null, "reason": reason, "added_at": 1, "added_by": "web", "implementer": null, "reviewer": null, "mr_url": null, "quick_fix": quick_fix})
    }

    #[test]
    fn the_queue_page_shows_quick_fixes_with_the_badge_and_why_one_waits() {
        if !web_deps::ready() {
            return;
        }
        let entries = vec![
            entry("Q-01", "next", Value::Null, true),
            entry(
                "Q-02",
                "waiting",
                json!("waiting for the quick fix Q-01 to finish"),
                true,
            ),
            entry("N-01", "waiting", json!("waiting for Q-01"), false),
        ];
        let queue =
            json!({"entries": entries, "count": 3, "paused": null, "waiting_for_review": null});
        let responses = vec![
            json!({"status": 200, "json": {"queue": queue, "remote_actions": true}}),
            json!({"status": 200, "json": {"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 3, "active_runs": 0, "max_active_runs": null, "start_blocked": null, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24, "queue": null}]}}),
        ];
        let scenario = json!({"url": "/projects/alpha/queue", "responses": responses, "steps": [{"submit": TOKEN}], "selectors": SELECTORS});
        let dir = env!("CARGO_MANIFEST_DIR");
        let output =
            web_deps::react_harness(format!("{dir}/web/app.react.js"), scenario.to_string())
                .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let out: Value = serde_json::from_slice(&output.stdout).unwrap();
        let frame = out["frames"].as_array().unwrap().last().unwrap();
        let count = |selector: &str| frame["settled"]["matches"][selector].as_u64().unwrap();
        assert_eq!(count("[data-queue-entry]"), 3, "{out}");
        assert_eq!(count("[data-quick-fix]"), 2, "only the quick fixes: {out}");
        let texts: Vec<&str> = frame["settled"]["texts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(texts.iter().any(|t| t.contains("Quick fix")), "{texts:?}");
        assert!(
            texts
                .iter()
                .any(|t| t.contains("waiting for the quick fix Q-01 to finish")),
            "{texts:?}"
        );
    }

    /// A quick fix's Promote whose answer says it was approved but not queued shows that warning.
    #[test]
    fn a_promote_approved_but_not_queued_shows_the_warning() {
        if !web_deps::ready() {
            return;
        }
        let warning = "The quick fix Q-01 was approved but could not be queued: no database. Queue it from the project's queue page, or with `orq queue add Q-01 --repo <path>`";
        let feature = json!({"name": "Q-01", "description": null, "status": "draft", "depends_on": [], "recorded_at": null, "quick_fix": true});
        let responses = vec![
            json!({"status": 200, "json": {"features": [feature], "remote_actions": true}}),
            json!({"status": 200, "json": {"runs": [], "next_cursor": null, "total": 0, "running": 0}}),
            json!({"status": 200, "json": {"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]}}),
            json!({"status": 200, "json": {"feature": "Q-01", "status": "pending", "warning": warning}}),
        ];
        let steps = vec![
            json!({"submit": TOKEN}),
            json!({"click": "[data-promote]"}),
            json!({"click": "[data-confirm]"}),
        ];
        let scenario = json!({"url": "/projects/alpha/features/Q-01", "responses": responses, "steps": steps, "selectors": ["[data-promote]", "[data-confirm]"]});
        let dir = env!("CARGO_MANIFEST_DIR");
        let output =
            web_deps::react_harness(format!("{dir}/web/app.react.js"), scenario.to_string())
                .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let out: Value = serde_json::from_slice(&output.stdout).unwrap();
        let frame = out["frames"].as_array().unwrap().last().unwrap();
        let texts: Vec<&str> = frame["settled"]["texts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(
            texts.iter().any(|t| t.contains(warning)),
            "the warning is shown: {texts:?}"
        );
    }
}
