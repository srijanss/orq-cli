//! The quick-fix lane in the queue: approving a quick fix queues it, it goes ahead of the other
//! entries and starts on top of the project's run limit and past runs waiting for review, one quick
//! fix at a time. Its dependencies and the queue's own holds (a pause) still hold it.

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
        let run = format!("run-{}-{feature}", started.len() + 1);
        started.push((feature.to_string(), run.clone()));
        seed_run(&self.state, repo, &run, feature);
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

#[test]
fn a_run_waiting_for_review_holds_the_normal_entries_but_not_a_quick_fix() {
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
        ["N-01", "Q-01"],
        "a quick fix does not wait for a review"
    );
    let held = entry(&s, "alpha", "N-02").unwrap();
    assert_ne!(held["state"], json!("running"), "{held}");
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
    assert_ne!(status, 202, "never two quick fixes at once: {body}");
    assert!(body.to_string().contains("Q-01"), "{body}");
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

    // Approving a quick fix queues it, and it starts in the next round, before the normal entries.
    approve(&s, "alpha", "Q-01");
    let queued = entry(&s, "alpha", "Q-01").expect("an approved quick fix is queued");
    assert_eq!(queued["quick_fix"], json!(true), "the page shows its badge");
    round(&s);
    assert_eq!(
        started(&s),
        ["Q-01"],
        "the quick fix goes on top of the limit"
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
}
