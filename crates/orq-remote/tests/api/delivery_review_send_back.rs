//! The run page's Send back of a delivery review: the chosen findings (and a note) become the task of the
//! session the run is resumed with, at most twice for a run with the runs it carries on, and the page says how
//! many send backs are left.

use crate::web_deps;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use orq_core::project_settings::Delivery;
use orq_core::remote_inbox::{handle_with_body, RemoteConfig, Request};
use orq_core::storage::StorageRoots;
use orq_orchestrator::{Event, RunRecord, RunStore, DELIVERY_REVIEW_FILE};
use orq_remote::projects::{LaunchError, ResumeRequest, RunLauncher, StoreProjects};
use serde_json::{json, Value};

/// How a merge-local run its delivery review held ends: merged, the hold in its detail.
const HELD: (&str, &str) = ("merged", "delivery review: hold, 2 findings");
const GATE_FAILED: (&str, &str) = ("blocked", "the gate failed");

/// Records the resumes it is asked for and starts nothing; the resume of `r-refused` is refused and that
/// of `r-failed` fails.
#[derive(Default)]
struct Launcher {
    resumed: Mutex<Vec<(String, Option<String>)>>,
}

impl RunLauncher for Launcher {
    fn start(&self, _repo: &Path, _feature: &str) -> Result<String, LaunchError> {
        Err(LaunchError::Failed("nothing is started here".into()))
    }

    fn resume_with(
        &self,
        _repo: &Path,
        run: &str,
        request: &ResumeRequest,
    ) -> Result<String, LaunchError> {
        self.resumed
            .lock()
            .unwrap()
            .push((run.to_string(), request.answer.map(str::to_string)));
        match run {
            "r-refused" => Err(LaunchError::Refused("the run's checks said no".into())),
            "r-failed" => Err(LaunchError::Failed("orq could not be run".into())),
            _ => Ok(format!("{run}-again")),
        }
    }
}

struct Setup {
    scan: PathBuf,
    roots: StorageRoots,
    alpha: PathBuf,
    project: String,
    launcher: Arc<Launcher>,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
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
    let scan = base.join("code");
    let alpha = scan.join("alpha");
    std::fs::create_dir_all(&alpha).unwrap();
    git(&alpha, &["init", "-q", "-b", "main"]);
    git(&alpha, &["commit", "-q", "--allow-empty", "-m", "start"]);
    let alpha = std::fs::canonicalize(alpha).unwrap();
    let project = orq_git::project_id(&orq_git::resolve_project(&alpha).unwrap());
    Setup {
        scan,
        roots,
        alpha,
        project,
        launcher: Arc::default(),
    }
}

fn event(s: &Setup, run: &str, n: usize, kind: &str, payload: Value) -> Event {
    Event {
        schema_version: 1,
        event_id: format!("{run}-{n}"),
        run_id: run.into(),
        project_id: s.project.clone(),
        feature_id: format!("f-{run}"),
        kind: kind.into(),
        stage: None,
        attempt: 1,
        occurred_at: format!("2026-12-01T10:00:0{n}Z"),
        payload,
    }
}

/// A merge-local run of alpha with one commit in its worktree, its delivery review with two findings, ended
/// with `(ending, reason)`, after `before` (kind and payload) events.
fn ended(s: &Setup, run: &str, (ending, reason): (&str, &str), before: &[(&str, Value)]) {
    let worktree = s.alpha.join(".claude").join("worktrees").join(run);
    let branch = format!("orq/{run}");
    git(
        &s.alpha,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            &branch,
            worktree.to_str().unwrap(),
        ],
    );
    git(&worktree, &["commit", "-q", "--allow-empty", "-m", "work"]);
    let store = RunStore::new(&s.roots.state);
    store
        .create(&RunRecord {
            run_id: run.into(),
            project_id: s.project.clone(),
            feature_id: format!("f-{run}"),
            remote: String::new(),
            provider: String::new(),
            target_branch: "main".into(),
            base_sha: git(&s.alpha, &["rev-parse", "main"]),
            branch,
            worktree,
            repository: String::new(),
            profiles: Default::default(),
            delivery: Delivery::MergeLocal,
        })
        .unwrap();
    let finding = |problem: &str| {
        json!({"area": "correctness", "severity": "high", "file": "src/a.rs", "line": 3,
            "problem": problem, "failure_scenario": "an order is placed", "check": "the order total"})
    };
    let review = json!({"status": "reviewed", "review": {"verdict": "hold", "areas": [],
        "findings": [finding("the total drops the tax"), finding("the total rounds down")],
        "where_to_look": []}});
    store
        .write_run_file(
            run,
            DELIVERY_REVIEW_FILE,
            &serde_json::to_vec(&review).unwrap(),
        )
        .unwrap();
    let mut n = 0;
    for (kind, payload) in before {
        store
            .append_event(&event(s, run, n, kind, payload.clone()))
            .unwrap();
        n += 1;
    }
    store
        .append_event(&event(
            s,
            run,
            n,
            "run.completed",
            json!({"ending": ending, "reason": reason}),
        ))
        .unwrap();
}

fn provider(s: &Setup) -> StoreProjects {
    StoreProjects::new(s.roots.clone(), s.scan.clone()).with_launcher(s.launcher.clone())
}

fn call(s: &Setup, method: &str, path: &str, body: &Value) -> (u16, Value) {
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let request = Request {
        method,
        path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let body = if body.is_null() {
        Vec::new()
    } else {
        serde_json::to_vec(body).unwrap()
    };
    let r = handle_with_body(
        &s.roots,
        &config,
        "server-project",
        "server",
        &request,
        &body,
        &provider(s),
    );
    (r.status, r.body)
}

fn send_back(s: &Setup, run: &str, body: Value) -> (u16, Value) {
    call(
        s,
        "POST",
        &format!("/api/projects/alpha/runs/{run}/send-back"),
        &body,
    )
}

fn shown_send_back(s: &Setup, run: &str) -> Value {
    let (status, body) = call(
        s,
        "GET",
        &format!("/api/projects/alpha/runs/{run}"),
        &Value::Null,
    );
    assert_eq!(status, 200, "{body}");
    body["run"]["delivery_review"]["send_back"].clone()
}

#[test]
fn a_merged_held_run_is_resumed_with_exactly_the_chosen_findings_at_most_twice_and_its_page_says_how_many_are_left(
) {
    let s = setup("delivery-review-send-back-api");
    ended(&s, "r-gate", GATE_FAILED, &[]);
    ended(&s, "r-held", HELD, &[]);
    let sent = |n: usize| {
        (
            "delivery_review.sent_back",
            json!({"findings": [n], "note": ""}),
        )
    };
    ended(&s, "r-1", HELD, &[sent(0)]);
    ended(
        &s,
        "r-2",
        HELD,
        &[("run.sessions_carried", json!({"from": "r-1"})), sent(1)],
    );
    ended(
        &s,
        "r-3",
        HELD,
        &[("run.sessions_carried", json!({"from": "r-2"}))],
    );

    assert_eq!(shown_send_back(&s, "r-held"), json!({"left": 2}));
    assert_eq!(shown_send_back(&s, "r-2"), json!({"left": 1}));
    assert_eq!(shown_send_back(&s, "r-3"), json!({"left": 0}));
    assert_eq!(shown_send_back(&s, "r-gate"), Value::Null);

    assert_eq!(
        send_back(
            &s,
            "r-held",
            json!({"findings": [1], "note": "  keep the rounding rule  "})
        ),
        (202, json!({"run": "r-held-again"}))
    );
    let resumed = s.launcher.resumed.lock().unwrap().clone();
    assert_eq!(resumed.len(), 1, "{resumed:?}");
    assert_eq!(resumed[0].0, "r-held");
    let task = resumed[0].1.clone().unwrap();
    assert!(task.contains("the total rounds down"), "{task}");
    assert!(!task.contains("the total drops the tax"), "{task}");
    assert!(task.contains("keep the rounding rule"), "{task}");

    assert_eq!(
        send_back(&s, "r-3", json!({"findings": [0]})),
        (
            409,
            json!({"error": "r-3 was already sent back twice; merge or stop it"})
        )
    );
    assert_eq!(
        send_back(&s, "r-gate", json!({"findings": [0]})),
        (
            409,
            json!({"error": "r-gate is not waiting on its delivery review"})
        )
    );
    assert_eq!(
        send_back(&s, "r-1", json!({"findings": [5]})).0,
        409,
        "a finding the review lacks"
    );
    assert_eq!(send_back(&s, "r-none", json!({"findings": [0]})).0, 404);
    assert_eq!(s.launcher.resumed.lock().unwrap().len(), 1);
    let audit = orq_core::remote_audit::read(&s.roots, 10).unwrap();
    assert!(
        audit
            .iter()
            .any(|row| row["action"] == "run.send_back" && row["outcome"] == "allowed"),
        "{audit:?}"
    );
}

#[test]
fn a_send_back_whose_resume_is_refused_or_fails_leaves_the_run_not_sent_back() {
    let s = setup("delivery-review-send-back-launch");
    ended(&s, "r-refused", HELD, &[]);
    ended(&s, "r-failed", HELD, &[]);

    assert_eq!(
        send_back(&s, "r-refused", json!({"findings": [0]})),
        (409, json!({"error": "the run's checks said no"}))
    );
    assert_eq!(send_back(&s, "r-failed", json!({"findings": [0]})).0, 500);

    let store = RunStore::new(&s.roots.state);
    for run in ["r-refused", "r-failed"] {
        let events = store.events(run).unwrap();
        assert!(
            !orq_orchestrator::sent_back_since_ending(&events),
            "{run}: a later resume must not take the send back's path without its findings"
        );
        assert_eq!(shown_send_back(&s, run), json!({"left": 2}), "{run}");
    }
    assert_eq!(s.launcher.resumed.lock().unwrap().len(), 2);
}
