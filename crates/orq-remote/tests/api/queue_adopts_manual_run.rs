//! A queued feature started by hand (the web's Start, a group run, or a run the queue finds in the run
//! store, started by the CLI or an older orq) counts as its queue entry: the entry takes the run, so it
//! leaves when the run is done, is marked failed when it fails and holds the starts below while it waits
//! for review, as the queue's own starts do. Each round is driven here with a fake launcher.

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

/// Starts a run the way `orq run` records one.
struct Launcher {
    state: PathBuf,
    started: Mutex<Vec<String>>,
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
        Ok(self.next(repo, feature, feature.to_string()))
    }

    fn start_group(
        &self,
        repo: &Path,
        features: &[String],
        _profiles: Option<&LaunchProfiles>,
    ) -> Result<String, LaunchError> {
        let run = self.next(repo, &features[0], features.join("+"));
        event(
            &RunStore::new(&self.state),
            &run,
            "run.grouped",
            json!({"features": features}),
        );
        Ok(run)
    }
}

struct Setup {
    scan: PathBuf,
    roots: StorageRoots,
    launcher: Arc<Launcher>,
    repo: PathBuf,
}

/// A project `alpha` with three independent approved features, COM-01, COM-02 and COM-03, of which
/// `queued` are queued in that order, delivered by `delivery`, at most two runs active, and `settings`
/// changed further by `change`.
fn setup(
    label: &str,
    queued: &[&str],
    delivery: Delivery,
    change: impl FnOnce(&mut ProjectSettings),
) -> Setup {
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
    let scan = base.join("code");
    let path = scan.join("alpha");
    std::fs::create_dir_all(&path).unwrap();
    git(&path, &["init", "-q", "-b", "main"]);
    git(&path, &["commit", "-q", "--allow-empty", "-m", "start"]);
    let repo = std::fs::canonicalize(path).unwrap();
    let ledger = json!([
        {"featureName": "COM-01", "dependsOn": [], "status": "pending"},
        {"featureName": "COM-02", "dependsOn": [], "status": "pending"},
        {"featureName": "COM-03", "dependsOn": [], "status": "pending"}
    ]);
    std::fs::write(repo.join(".tdd-features.json"), ledger.to_string()).unwrap();
    let mut settings = ProjectSettings {
        delivery,
        max_active_runs: Some(2),
        ..ProjectSettings::default()
    };
    change(&mut settings);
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

/// Starts `feature` through the web's Start, with `body`; the run it started.
fn start(s: &Setup, feature: &str, body: Value) -> String {
    let (status, reply) = send(
        s,
        "POST",
        &format!("/api/projects/alpha/features/{feature}/runs"),
        body.to_string().as_bytes(),
    );
    assert_eq!(status, 202, "{reply}");
    reply["run"].as_str().unwrap().to_string()
}

/// The queue as the page reads it.
fn queue(s: &Setup) -> Value {
    let (status, body) = send(s, "GET", "/api/projects/alpha/queue", b"");
    assert_eq!(status, 200, "{body}");
    body["queue"].clone()
}

/// Each entry's feature, state and run, in queue order.
fn states(s: &Setup) -> Vec<(String, String, Option<String>)> {
    queue(s)["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["feature"].as_str().unwrap().to_string(),
                e["state"].as_str().unwrap().to_string(),
                e["run"].as_str().map(String::from),
            )
        })
        .collect()
}

/// The entries as [`states`] gives them, by feature: running entries are listed by when their run
/// started, which the fake launcher's run ids do not tell.
fn by_feature(s: &Setup) -> Vec<(String, String, Option<String>)> {
    let mut rows = states(s);
    rows.sort();
    rows
}

fn rows(list: &[(&str, &str, Option<&str>)]) -> Vec<(String, String, Option<String>)> {
    list.iter()
        .map(|(a, b, c)| (a.to_string(), b.to_string(), c.map(String::from)))
        .collect()
}

/// One round of the queue at noon, with no restart pending.
fn round(s: &Setup) {
    provider(s).queue_round(&QueueRound {
        minute_of_day: 12 * 60,
        restart_pending: false,
    });
}

fn started(s: &Setup) -> Vec<String> {
    s.launcher.started.lock().unwrap().clone()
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
            occurred_at: "2026-11-18T10:00:00Z".into(),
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
        provider: "gitlab".into(),
        target_branch: "main".into(),
        base_sha: git(repo, &["rev-parse", "HEAD"]),
        branch: format!("orq/{run}"),
        worktree: repo.join(".claude/worktrees").join(run),
        repository: String::new(),
        profiles: Default::default(),
    };
    store.create(&record).unwrap();
    event(&store, run, "stage.started", json!({}));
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
fn a_queued_feature_started_through_the_web_holds_its_entry_and_the_queue_does_not_start_it() {
    let s = setup(
        "adopt-web-start",
        &["COM-01", "COM-02"],
        Delivery::Review,
        |_| {},
    );
    let run = start(&s, "COM-01", json!({}));
    assert_eq!(
        states(&s),
        rows(&[("COM-01", "running", Some(&run)), ("COM-02", "next", None)]),
        "the entry holds the run right away"
    );

    round(&s);
    assert_eq!(
        started(&s),
        ["COM-01", "COM-02"],
        "the queue starts only COM-02"
    );
    assert_eq!(
        states(&s)[0],
        ("COM-01".into(), "running".into(), Some(run))
    );
}

/// The `queue.adopted` events recorded on `run`, as their payloads.
fn adopted_events(s: &Setup, run: &str) -> Vec<Value> {
    RunStore::new(&s.roots.state)
        .events(run)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "queue.adopted")
        .map(|event| event.payload)
        .collect()
}

/// The audit log's `queue.adopted` lines, newest first.
fn adopted_audit(s: &Setup) -> Vec<Value> {
    orq_core::remote_audit::read(&s.roots, 50)
        .unwrap()
        .into_iter()
        .filter(|line| line["action"] == "queue.adopted")
        .collect()
}

#[test]
fn an_entry_that_took_a_run_started_by_hand_says_so_and_the_run_and_the_audit_log_record_it() {
    let s = setup(
        "adopt-shown",
        &["COM-01", "COM-02"],
        Delivery::Review,
        |_| {},
    );
    let run = start(&s, "COM-01", json!({}));
    let shown = queue(&s);
    let entry = |shown: &Value, feature: &str| {
        shown["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["feature"] == feature)
            .unwrap()
            .clone()
    };
    assert_eq!(entry(&shown, "COM-01")["started_by_hand"], "web", "{shown}");
    assert_eq!(entry(&shown, "COM-02")["started_by_hand"], Value::Null);
    assert_eq!(
        adopted_events(&s, &run),
        [json!({"feature": "COM-01", "by": "web"})]
    );
    let audit = adopted_audit(&s);
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0]["identity"], "web");
    assert_eq!(audit[0]["project"], "alpha");
    assert_eq!(audit[0]["run"], run.as_str());
    assert_eq!(audit[0]["outcome"], "allowed");
    assert_eq!(
        audit[0]["reason"],
        "COM-01 started by hand from the web counts as its queue entry"
    );

    // A run the queue finds in the run store was started from the CLI.
    let late = run_id_at(now());
    seed_run(&s.roots.state, &s.repo, &late, "COM-02");
    round(&s);
    assert_eq!(started(&s), ["COM-01"], "the queue started nothing");
    assert_eq!(entry(&queue(&s), "COM-02")["started_by_hand"], "cli");
    assert_eq!(
        adopted_events(&s, &late),
        [json!({"feature": "COM-02", "by": "cli"})]
    );
    let audit = adopted_audit(&s);
    assert_eq!(audit.len(), 2, "{audit:?}");
    assert_eq!(audit[0]["run"], late.as_str());
    assert_eq!(
        audit[0]["reason"],
        "COM-02 started by hand from the CLI counts as its queue entry"
    );

    let git = orq_git::resolve_project(&s.repo).unwrap();
    let listed = orq_remote::projects::project_queue_json(
        &Store::open(&s.roots.database()).unwrap(),
        &RunStore::new(&s.roots.state),
        &git,
        &s.repo,
    )
    .unwrap();
    assert_eq!(listed, queue(&s), "orq queue list shows the same");
}

/// The id `orq run` gives a run started `seconds` after the epoch.
fn run_id_at(seconds: u64) -> String {
    format!("run-{seconds}-4242-1")
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[test]
fn a_run_started_outside_serve_after_the_entry_was_added_is_adopted_on_the_next_round() {
    let s = setup(
        "adopt-late",
        &["COM-01", "COM-02"],
        Delivery::Review,
        |_| {},
    );
    let run = run_id_at(now());
    seed_run(&s.roots.state, &s.repo, &run, "COM-01");

    round(&s);
    assert_eq!(started(&s), ["COM-02"], "the queue starts only COM-02");
    assert_eq!(
        by_feature(&s),
        rows(&[
            ("COM-01", "running", Some(&run)),
            ("COM-02", "running", Some("run-1-COM-02"))
        ])
    );
}

/// Ends `run` with `ending`, as `orq run` records it.
fn end_run(s: &Setup, run: &str, ending: &str) {
    event(
        &RunStore::new(&s.roots.state),
        run,
        "run.completed",
        json!({ "ending": ending }),
    );
}

/// Each entry's feature and state, in queue order.
fn pairs(s: &Setup) -> Vec<(String, String)> {
    states(s)
        .into_iter()
        .map(|(feature, state, _)| (feature, state))
        .collect()
}

fn named(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

/// Whether the features list says each feature waits in the queue, by feature: `true`, or no `queued`
/// at all for a feature that does not.
fn queued_flags(s: &Setup) -> Vec<(String, Value)> {
    let (status, body) = send(s, "GET", "/api/projects/alpha/features", b"");
    assert_eq!(status, 200, "{body}");
    body["features"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["name"].as_str().unwrap().to_string(), f["queued"].clone()))
        .collect()
}

#[test]
fn the_features_list_says_which_features_wait_in_the_queue_for_a_start() {
    let s = setup(
        "adopt-features-queued",
        &["COM-01", "COM-02"],
        Delivery::Review,
        |_| {},
    );
    let flags = |list: [bool; 3]| {
        ["COM-01", "COM-02", "COM-03"]
            .iter()
            .zip(list)
            .map(|(name, queued)| (name.to_string(), queued.then_some(true).into()))
            .collect::<Vec<_>>()
    };
    assert_eq!(queued_flags(&s), flags([true, true, false]));

    start(&s, "COM-01", json!({}));
    assert_eq!(
        queued_flags(&s),
        flags([false, true, false]),
        "an entry that holds a run waits for no start"
    );
}

#[test]
fn an_adopted_run_that_completes_takes_its_entry_out_of_the_queue_on_the_next_round() {
    let s = setup("adopt-done", &["COM-01"], Delivery::Review, |_| {});
    let run = start(&s, "COM-01", json!({}));
    end_run(&s, &run, "merged");

    round(&s);
    assert_eq!(started(&s), ["COM-01"], "the queue started nothing");
    assert_eq!(pairs(&s), named(&[]), "the entry left");
}

#[test]
fn an_adopted_run_that_fails_marks_its_entry_failed_and_pauses_a_queue_that_stops_on_failure() {
    let s = setup(
        "adopt-failed",
        &["COM-01", "COM-02"],
        Delivery::Review,
        |settings| settings.queue_stop_on_failure = true,
    );
    let run = start(&s, "COM-01", json!({}));
    end_run(&s, &run, "failed");

    round(&s);
    assert_eq!(started(&s), ["COM-01"], "the paused queue starts nothing");
    assert_eq!(
        pairs(&s),
        named(&[("COM-01", "failed"), ("COM-02", "next")])
    );
    let paused = queue(&s)["paused"].as_str().unwrap_or_default().to_string();
    assert!(
        paused.starts_with(&format!("the run {run} of COM-01 failed")),
        "{paused}"
    );
}

#[test]
fn an_adopted_run_that_waits_for_review_holds_the_starts_below_it() {
    let s = setup(
        "adopt-review",
        &["COM-01", "COM-02"],
        Delivery::Review,
        |settings| settings.queue_wait_for_review = true,
    );
    let run = start(&s, "COM-01", json!({}));
    end_run(&s, &run, "needs_review");

    round(&s);
    round(&s);
    assert_eq!(started(&s), ["COM-01"], "COM-02 waits for COM-01's review");
    assert_eq!(
        pairs(&s),
        named(&[("COM-01", "review"), ("COM-02", "next")])
    );
}

#[test]
fn a_run_that_ended_before_the_entry_was_added_is_not_adopted() {
    let s = setup("adopt-ended-before", &[], Delivery::Review, |_| {});
    let old = run_id_at(100);
    seed_run(&s.roots.state, &s.repo, &old, "COM-01");
    end_run(&s, &old, "merged");
    let (status, body) = send(
        &s,
        "POST",
        "/api/projects/alpha/queue",
        json!({ "features": ["COM-01"] }).to_string().as_bytes(),
    );
    assert_eq!(status, 200, "{body}");

    round(&s);
    assert_eq!(started(&s), ["COM-01"], "the queue starts COM-01 itself");
    assert_eq!(
        states(&s),
        rows(&[("COM-01", "running", Some("run-1-COM-01"))])
    );
    assert_eq!(adopted_events(&s, &old), Vec::<Value>::new());
}

/// When `feature`'s queue entry was added, in seconds since the epoch.
fn added_at(s: &Setup, feature: &str) -> i64 {
    Store::open(&s.roots.database())
        .unwrap()
        .queue(&s.repo)
        .unwrap()
        .entries
        .into_iter()
        .find(|entry| entry.feature == feature)
        .unwrap()
        .added_at
}

#[test]
fn a_run_of_the_second_its_entry_was_added_in_is_adopted_only_while_it_is_still_going() {
    let s = setup(
        "adopt-same-second",
        &["COM-01", "COM-02"],
        Delivery::Review,
        |_| {},
    );
    // Run ids tell the second a run started in, not whether it came before the entry in that second.
    let ended = format!("run-{}-4242-1", added_at(&s, "COM-01"));
    seed_run(&s.roots.state, &s.repo, &ended, "COM-01");
    end_run(&s, &ended, "merged");
    let going = format!("run-{}-4243-1", added_at(&s, "COM-02"));
    seed_run(&s.roots.state, &s.repo, &going, "COM-02");

    round(&s);
    assert_eq!(
        started(&s),
        ["COM-01"],
        "a run already ended then may have ended before the entry was added"
    );
    assert_eq!(adopted_events(&s, &ended), Vec::<Value>::new());
    assert_eq!(
        by_feature(&s),
        rows(&[
            ("COM-01", "running", Some("run-1-COM-01")),
            ("COM-02", "running", Some(&going))
        ]),
        "a run still going then is taken"
    );
}

#[test]
fn a_group_run_started_by_hand_adopts_each_member_entry() {
    let s = setup(
        "adopt-group",
        &["COM-01", "COM-02", "COM-03"],
        Delivery::Review,
        |_| {},
    );
    let run = start(&s, "COM-01", json!({"group": ["COM-01", "COM-02"]}));
    assert_eq!(
        by_feature(&s),
        rows(&[
            ("COM-01", "running", Some(&run)),
            ("COM-02", "running", Some(&run)),
            ("COM-03", "next", None)
        ])
    );
    assert_eq!(
        adopted_events(&s, &run),
        [
            json!({"feature": "COM-01", "by": "web"}),
            json!({"feature": "COM-02", "by": "web"})
        ]
    );
}

/// The queue's entry for `feature` itself (not a queued action on one of its runs): the run it holds.
fn entry_run(s: &Setup, feature: &str) -> Option<String> {
    Store::open(&s.roots.database())
        .unwrap()
        .queue(&s.repo)
        .unwrap()
        .entries
        .into_iter()
        .find(|entry| entry.feature == feature && entry.action.is_none())
        .unwrap()
        .run
}

/// The id of a run started `later` seconds from now, after every entry of the queue was added.
fn later_run(later: u64) -> String {
    run_id_at(now() + later)
}

#[test]
fn a_run_whose_start_a_run_limit_refused_is_not_adopted() {
    let s = setup("adopt-refused", &["COM-01"], Delivery::Review, |_| {});
    let refused = later_run(1);
    seed_run(&s.roots.state, &s.repo, &refused, "COM-01");
    orq_orchestrator::record_limit_refusal(
        &RunStore::new(&s.roots.state),
        &refused,
        &orq_orchestrator::LimitRefusal {
            reason: "alpha has 2 runs active, its limit".into(),
            limit: orq_orchestrator::RunLimit::Project,
        },
    )
    .unwrap();

    round(&s);
    assert_eq!(started(&s), ["COM-01"], "the queue starts COM-01 itself");
    assert_eq!(entry_run(&s, "COM-01").as_deref(), Some("run-1-COM-01"));
    assert_eq!(adopted_events(&s, &refused), Vec::<Value>::new());
}

#[test]
fn a_skipped_entry_takes_no_run_started_by_hand() {
    let s = setup(
        "adopt-skipped",
        &["COM-01", "COM-02"],
        Delivery::Review,
        |_| {},
    );
    Store::open(&s.roots.database())
        .unwrap()
        .queue_skip(&s.repo, "COM-01", "its tests need a person")
        .unwrap();
    let run = later_run(1);
    seed_run(&s.roots.state, &s.repo, &run, "COM-01");

    round(&s);
    assert_eq!(entry_run(&s, "COM-01"), None);
    assert_eq!(adopted_events(&s, &run), Vec::<Value>::new());
    assert_eq!(adopted_audit(&s), Vec::<Value>::new());
}

#[test]
fn a_run_a_queued_action_holds_is_not_adopted_and_the_action_is_unchanged() {
    let s = setup("adopt-held", &["COM-01"], Delivery::Review, |_| {});
    let stopped = later_run(1);
    seed_run(&s.roots.state, &s.repo, &stopped, "COM-01");
    end_run(&s, &stopped, "blocked");
    let resume = orq_core::store::run_queue::QueueAction {
        kind: orq_core::store::run_queue::QueueKind::Resume,
        run: stopped.clone(),
        answer: None,
    };
    Store::open(&s.roots.database())
        .unwrap()
        .queue_add_action(&s.repo, &resume, "web", now() as i64)
        .unwrap();

    round(&s);
    assert_ne!(entry_run(&s, "COM-01"), Some(stopped.clone()));
    assert_eq!(adopted_events(&s, &stopped), Vec::<Value>::new());
    assert_eq!(adopted_audit(&s), Vec::<Value>::new());
    let actions: Vec<_> = Store::open(&s.roots.database())
        .unwrap()
        .queue(&s.repo)
        .unwrap()
        .entries
        .into_iter()
        .filter_map(|entry| entry.action)
        .collect();
    assert_eq!(actions, [resume], "the Resume still names its own run");
}

#[test]
fn a_group_run_the_queue_finds_late_is_taken_by_each_member_entry() {
    let s = setup(
        "adopt-late-group",
        &["COM-01", "COM-02", "COM-03"],
        Delivery::Review,
        |_| {},
    );
    let run = later_run(1);
    seed_run(&s.roots.state, &s.repo, &run, "COM-01");
    event(
        &RunStore::new(&s.roots.state),
        &run,
        "run.grouped",
        json!({"features": ["COM-01", "COM-02"]}),
    );

    round(&s);
    assert_eq!(entry_run(&s, "COM-01").as_deref(), Some(run.as_str()));
    assert_eq!(entry_run(&s, "COM-02").as_deref(), Some(run.as_str()));
    assert_eq!(
        adopted_events(&s, &run),
        [
            json!({"feature": "COM-01", "by": "cli"}),
            json!({"feature": "COM-02", "by": "cli"})
        ]
    );
    assert!(
        !started(&s)
            .iter()
            .any(|what| what == "COM-01" || what == "COM-02"),
        "{:?}",
        started(&s)
    );
}

#[test]
fn of_several_runs_started_by_hand_the_entry_takes_the_newest() {
    let s = setup("adopt-newest", &["COM-01"], Delivery::Review, |_| {});
    let older = later_run(1);
    seed_run(&s.roots.state, &s.repo, &older, "COM-01");
    end_run(&s, &older, "failed");
    let newer = later_run(2);
    seed_run(&s.roots.state, &s.repo, &newer, "COM-01");

    round(&s);
    assert_eq!(entry_run(&s, "COM-01").as_deref(), Some(newer.as_str()));
    assert_eq!(adopted_events(&s, &older), Vec::<Value>::new());
    assert_eq!(
        started(&s),
        Vec::<String>::new(),
        "the queue started nothing"
    );
}

#[test]
fn a_run_of_a_feature_not_in_the_queue_changes_nothing() {
    let s = setup("adopt-not-queued", &["COM-01"], Delivery::Review, |_| {});
    let run = start(&s, "COM-03", json!({}));
    assert_eq!(states(&s), rows(&[("COM-01", "next", None)]));
    assert_eq!(adopted_events(&s, &run), Vec::<Value>::new());
    assert_eq!(adopted_audit(&s), Vec::<Value>::new());
}
