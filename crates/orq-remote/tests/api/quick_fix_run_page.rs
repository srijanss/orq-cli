//! The run page of a quick fix that is ready to merge: what the person decides from (the diff, the related
//! tests and the review round) and the three ways on (merge it, send it back with a note, drop it). Only a
//! merge-local project's quick fix is merged here; one of a project that delivers by review offers its review.

use crate::web_deps;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orq_core::project_settings::Delivery;
use orq_core::remote_inbox::{handle_with_body, RemoteConfig, Request};
use orq_core::storage::StorageRoots;
use orq_orchestrator::{Event, RunRecord, RunStore};
use orq_remote::projects::{LaunchError, ResumeRequest, RunLauncher, StoreProjects};
use serde_json::{json, Value};

/// How a ready quick fix's run ends: waiting for the person to merge it.
pub(crate) const READY: &str =
    "ready to merge: the quick fix waits for you to merge it; a quick fix's gate runs only \
                     the tests for the files it changed; full suite left to CI";

/// Records the resumes it is asked for and starts nothing.
#[derive(Default)]
pub(crate) struct Launcher {
    resumed: Mutex<Vec<(String, Option<String>)>>,
    started: Mutex<Vec<String>>,
}

impl RunLauncher for Launcher {
    fn start(&self, _repo: &Path, feature: &str) -> Result<String, LaunchError> {
        self.started.lock().unwrap().push(feature.to_string());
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
        Ok(format!("{run}-again"))
    }
}

pub(crate) struct Setup {
    pub(crate) scan: PathBuf,
    pub(crate) roots: StorageRoots,
    launcher: Arc<Launcher>,
    tested: Arc<Mutex<Vec<String>>>,
}

pub(crate) fn setup(label: &str) -> Setup {
    let base = web_deps::private_temp_dir(label);
    let roots = StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    std::fs::write(roots.config_file(), "remote_actions = true\n").unwrap();
    Setup {
        scan: base.join("code"),
        roots,
        launcher: Arc::default(),
        tested: Arc::default(),
    }
}

fn provider(s: &Setup) -> StoreProjects {
    let tested = s.tested.clone();
    StoreProjects::new(s.roots.clone(), s.scan.clone())
        .with_launcher(s.launcher.clone())
        .with_accept_tests(Arc::new(move |worktree: &Path| {
            tested.lock().unwrap().push(worktree.display().to_string());
            Ok(())
        }))
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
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
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Project `alpha`, whose ledger holds the quick fixes `f-<run>` of `runs`, each in progress.
fn git_repo(s: &Setup, runs: &[&str]) -> PathBuf {
    let path = s.scan.join("alpha");
    std::fs::create_dir_all(&path).unwrap();
    git(&path, &["init", "-q", "-b", "main"]);
    std::fs::write(path.join(".gitignore"), ".tdd-*.json\n").unwrap();
    std::fs::write(path.join("page.css"), "body {\n  padding: 4px;\n}\n").unwrap();
    git(&path, &["add", "."]);
    git(&path, &["commit", "-q", "-m", "start"]);
    let path = std::fs::canonicalize(path).unwrap();
    let ledger: Vec<Value> = runs
        .iter()
        .map(|run| json!({"featureName": format!("f-{run}"), "dependsOn": [], "status": "in_progress", "quickFix": true}))
        .collect();
    std::fs::write(
        path.join(".tdd-features.json"),
        Value::from(ledger).to_string(),
    )
    .unwrap();
    path
}

pub(crate) fn event(
    project: &str,
    run: &str,
    n: usize,
    kind: &str,
    stage: Option<&str>,
    payload: Value,
) -> Event {
    Event {
        schema_version: 1,
        event_id: format!("{run}-{n}"),
        run_id: run.into(),
        project_id: project.into(),
        feature_id: format!("f-{run}"),
        kind: kind.into(),
        stage: stage.map(str::to_string),
        attempt: 1,
        occurred_at: format!("2026-12-01T10:00:0{n}Z"),
        payload,
    }
}

/// A quick fix `run` of `repo`, a merge-local project, ready to merge: one commit widening the page's padding, its
/// related tests passed at that head, and one review round whose medium finding was fixed and low one rejected.
fn ready_quick_fix(s: &Setup, repo: &Path, run: &str) {
    quick_fix_ended(s, repo, run, Delivery::MergeLocal, None);
}

/// A quick fix `run` of `repo` whose project delivers by `delivery`, as [`ready_quick_fix`] leaves it, except that
/// with `review` (its PR/MR's URL) it ended review ready with that review open rather than ready to merge.
fn quick_fix_ended(s: &Setup, repo: &Path, run: &str, delivery: Delivery, review: Option<&str>) {
    let project = orq_git::project_id(&orq_git::resolve_project(repo).unwrap());
    let base = git(repo, &["rev-parse", "HEAD"]);
    let worktree = repo.join(".claude").join("worktrees").join(run);
    let branch = format!("orq/{run}");
    git(
        repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            &branch,
            worktree.to_str().unwrap(),
        ],
    );
    std::fs::write(worktree.join("page.css"), "body {\n  padding: 8px;\n}\n").unwrap();
    git(
        &worktree,
        &["commit", "-q", "-am", &format!("fix of {run}")],
    );
    let head = git(&worktree, &["rev-parse", "HEAD"]);
    std::fs::write(
        worktree.join(".tdd-review-rounds.json"),
        json!({"review": [{"round": 1, "start": base, "head": head, "recordedAt": "2026-12-01T10:00:00Z",
            "findings": [
                {"id": "F1", "severity": "medium", "file": "page.css", "line": 2, "claim": "the padding is too wide",
                 "category": "correctness", "status": "open"},
                {"id": "F2", "severity": "low", "claim": "name the padding", "status": "open"}]}]})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        worktree.join(".tdd-review-findings.json"),
        json!({format!("review:{base}"): [{"id": "F2", "status": "rejected"}]}).to_string(),
    )
    .unwrap();
    let store = RunStore::new(&s.roots.state);
    store
        .create(&RunRecord {
            run_id: run.into(),
            project_id: project.clone(),
            feature_id: format!("f-{run}"),
            remote: String::new(),
            provider: String::new(),
            target_branch: "main".into(),
            base_sha: base,
            branch,
            worktree,
            repository: String::new(),
            profiles: Default::default(),
            delivery,
        })
        .unwrap();
    let mut events = vec![
        ("run.started", None, json!({})),
        (
            "stage.started",
            Some("verify"),
            json!({"log": "", "steps": [["cargo", "test", "--test", "page"]]}),
        ),
        (
            "stage.completed",
            Some("verify"),
            json!({"exit_code": 0, "log": "", "commands": [["cargo", "test", "--test", "page"]], "head_sha": head}),
        ),
    ];
    match review {
        Some(url) => events.extend([
            (
                "review.created",
                Some("review_request"),
                json!({"id": "7", "url": url}),
            ),
            ("run.completed", None, json!({"ending": "review_ready"})),
        ]),
        None => events.push((
            "run.completed",
            None,
            json!({"ending": "needs_review", "reason": READY}),
        )),
    }
    for (n, (kind, stage, payload)) in events.into_iter().enumerate() {
        store
            .append_event(&event(&project, run, n, kind, stage, payload))
            .unwrap();
    }
}

pub(crate) fn send(
    s: &Setup,
    provider: &StoreProjects,
    method: &str,
    path: &str,
    body: Value,
) -> (u16, Value) {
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
        body.to_string().into_bytes()
    };
    let r = handle_with_body(
        &s.roots,
        &config,
        "server-project",
        "server",
        &request,
        &body,
        provider,
    );
    (r.status, r.body)
}

fn ledger_status(repo: &Path, feature: &str) -> String {
    let ledger: Value =
        serde_json::from_str(&std::fs::read_to_string(repo.join(".tdd-features.json")).unwrap())
            .unwrap();
    ledger
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["featureName"] == feature)
        .map(|entry| entry["status"].as_str().unwrap().to_string())
        .unwrap()
}

/// The last ending `run` recorded, once it is `ending` or after a few seconds.
fn ending_once(s: &Setup, run: &str, ending: &str) -> Value {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let last = RunStore::new(&s.roots.state)
            .events(run)
            .unwrap()
            .into_iter()
            .rev()
            .find(|e| e.kind == "run.completed")
            .map(|e| e.payload)
            .unwrap_or(Value::Null);
        if last["ending"] == ending || Instant::now() > until {
            return last;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Run `qd` sent back with `note` as `qd-2`, which went round again in the same worktree and branch, changing
/// the padding to 6px, and is ready again.
fn sent_back(s: &Setup, note: &str) {
    sent_back_changing(s, note, true);
}

/// As `sent_back`, but the second round changes nothing when `change` is false.
fn sent_back_changing(s: &Setup, note: &str, change: bool) {
    let store = RunStore::new(&s.roots.state);
    let first = store.load("qd").unwrap();
    let project = first.project_id.clone();
    for (n, (kind, payload)) in [
        ("run.resumed", json!({"resumed_as": "qd-2", "answer": true})),
        (
            "run.completed",
            json!({"ending": "resumed", "reason": "continued as qd-2"}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        store
            .append_event(&event(&project, "qd", 4 + n, kind, None, payload))
            .unwrap();
    }
    if change {
        std::fs::write(
            first.worktree.join("page.css"),
            "body {\n  padding: 6px;\n}\n",
        )
        .unwrap();
        git(&first.worktree, &["commit", "-q", "-am", "the note"]);
    }
    let head = git(&first.worktree, &["rev-parse", "HEAD"]);
    store
        .create(&RunRecord {
            run_id: "qd-2".into(),
            ..first
        })
        .unwrap();
    let logs = s.roots.state.join("logs").join("qd-2");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(logs.join(orq_orchestrator::RESUME_ANSWER_LOG), note).unwrap();
    for (n, (kind, stage, payload)) in [
        ("run.launched", None, json!({"answer": true})),
        ("run.sessions_carried", None, json!({"from": "qd", "sessions": []})),
        ("run.started", None, json!({})),
        (
            "stage.completed",
            Some("verify"),
            json!({"exit_code": 0, "log": "", "commands": [["cargo", "test", "--test", "page"]], "head_sha": head}),
        ),
        ("run.completed", None, json!({"ending": "needs_review", "reason": READY})),
    ]
    .into_iter()
    .enumerate()
    {
        let mut event = event(&project, "qd-2", n, kind, stage, payload);
        event.feature_id = "f-qd".into();
        store.append_event(&event).unwrap();
    }
}

#[test]
fn a_quick_fix_sent_back_keeps_each_rounds_note_and_diff() {
    let s = setup("quick-fix-rounds");
    let repo = git_repo(&s, &["qd"]);
    ready_quick_fix(&s, &repo, "qd");
    sent_back(&s, "make it 6px");
    let provider = provider(&s);
    let (status, body) = send(
        &s,
        &provider,
        "GET",
        "/api/projects/alpha/runs/qd-2",
        Value::Null,
    );
    assert_eq!(status, 200, "{body}");
    let quick_fix = &body["run"]["quick_fix"];
    let hunk = |diff: &Value| diff[0]["hunks"][0].as_str().unwrap_or_default().to_string();
    assert!(
        hunk(&quick_fix["diff"]).contains("+  padding: 6px;"),
        "{quick_fix}"
    );
    let rounds = quick_fix["rounds"].as_array().cloned().unwrap_or_default();
    assert_eq!(rounds.len(), 2, "{quick_fix}");
    assert_eq!(rounds[0]["run"], "qd");
    assert_eq!(rounds[0]["note"], Value::Null);
    assert!(
        hunk(&rounds[0]["diff"]).contains("+  padding: 8px;"),
        "{quick_fix}"
    );
    assert_eq!(rounds[1]["run"], "qd-2");
    assert_eq!(rounds[1]["note"], "make it 6px");
    let second = hunk(&rounds[1]["diff"]);
    assert!(second.contains("-  padding: 8px;"), "{quick_fix}");
    assert!(second.contains("+  padding: 6px;"), "{quick_fix}");
}

#[test]
fn a_quick_fix_page_shows_at_most_a_mebibyte_of_diff_in_all() {
    let s = setup("quick-fix-diff-budget");
    let repo = git_repo(&s, &["qd"]);
    ready_quick_fix(&s, &repo, "qd");
    // Round two adds a file of 1.5 MiB: the whole diff and round two's diff both hold it.
    let worktree = RunStore::new(&s.roots.state).load("qd").unwrap().worktree;
    let line = format!("{}\n", "x".repeat(99));
    std::fs::write(worktree.join("big.txt"), line.repeat(15 * 1024 + 512)).unwrap();
    git(&worktree, &["add", "big.txt"]);
    sent_back(&s, "make it 6px");
    let provider = provider(&s);
    let (status, body) = send(
        &s,
        &provider,
        "GET",
        "/api/projects/alpha/runs/qd-2",
        Value::Null,
    );
    assert_eq!(status, 200, "{body}");
    let quick_fix = &body["run"]["quick_fix"];
    assert_eq!(quick_fix["diff"][0]["path"], "big.txt");
    let shown = |diff: &Value| -> usize {
        diff.as_array()
            .into_iter()
            .flatten()
            .flat_map(|file| file["hunks"].as_array().cloned().unwrap_or_default())
            .map(|hunk| hunk.as_str().unwrap_or_default().len())
            .sum()
    };
    let rounds = quick_fix["rounds"].as_array().cloned().unwrap_or_default();
    let in_all =
        shown(&quick_fix["diff"]) + rounds.iter().map(|r| shown(&r["diff"])).sum::<usize>();
    assert!(in_all > 0);
    assert!(
        in_all <= 1024 * 1024,
        "the page shows {in_all} bytes of diff"
    );
}

#[test]
fn a_quick_fix_page_says_when_the_diff_limit_cut_what_it_shows() {
    let s = setup("quick-fix-diff-cut");
    let repo = git_repo(&s, &["qd"]);
    ready_quick_fix(&s, &repo, "qd");
    // big.txt (1.5 MiB) sorts before page.css: it uses the whole budget and page.css is never reached.
    let worktree = RunStore::new(&s.roots.state).load("qd").unwrap().worktree;
    let line = format!("{}\n", "x".repeat(99));
    std::fs::write(worktree.join("big.txt"), line.repeat(15 * 1024 + 512)).unwrap();
    git(&worktree, &["add", "big.txt"]);
    sent_back(&s, "make it 6px");
    let provider = provider(&s);
    let (status, body) = send(
        &s,
        &provider,
        "GET",
        "/api/projects/alpha/runs/qd-2",
        Value::Null,
    );
    assert_eq!(status, 200, "{body}");
    let quick_fix = &body["run"]["quick_fix"];
    assert_eq!(quick_fix["truncated"], true, "{quick_fix}");
    assert_eq!(quick_fix["diff_state"], "truncated");
    let omitted: Vec<&str> = quick_fix["omitted"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(omitted.contains(&"page.css"), "{omitted:?}");
    assert_eq!(quick_fix["branch"], "orq/qd");
    for round in quick_fix["rounds"].as_array().unwrap() {
        assert_eq!(round["diff"], json!([]), "{round}");
        assert_eq!(round["diff_state"], "not_shown", "{round}");
        assert_eq!(round["diff_note"], "not shown: diff limit reached");
        assert_eq!(round["truncated"], true);
    }
}

#[test]
fn a_diff_git_cannot_read_is_unreadable_and_cut_never_no_changes() {
    let s = setup("quick-fix-diff-unreadable");
    let repo = git_repo(&s, &["qd"]);
    ready_quick_fix(&s, &repo, "qd");
    // The worktree's git link points nowhere, so every git command run in it fails.
    let worktree = RunStore::new(&s.roots.state).load("qd").unwrap().worktree;
    std::fs::write(
        worktree.join(".git"),
        "gitdir: /nonexistent/orq-test-gitdir\n",
    )
    .unwrap();
    let provider = provider(&s);
    let (status, body) = send(
        &s,
        &provider,
        "GET",
        "/api/projects/alpha/runs/qd",
        Value::Null,
    );
    assert_eq!(status, 200, "{body}");
    let quick_fix = &body["run"]["quick_fix"];
    assert_eq!(quick_fix["diff_state"], "unreadable", "{quick_fix}");
    assert_eq!(quick_fix["diff_note"], "could not read the diff");
    assert_eq!(quick_fix["truncated"], true, "{quick_fix}");
    assert_eq!(quick_fix["diff"], json!([]));
    let round = &quick_fix["rounds"][0];
    assert_eq!(round["diff_state"], "unreadable", "{round}");
    assert_eq!(round["truncated"], true, "{round}");
}

#[test]
fn the_files_not_shown_are_named_after_a_long_run_of_files_shown_whole() {
    let s = setup("quick-fix-diff-cut-late");
    let repo = git_repo(&s, &["qd"]);
    ready_quick_fix(&s, &repo, "qd");
    // 60 small files sort before big.txt, which cuts the read; page.css is never reached.
    let worktree = RunStore::new(&s.roots.state).load("qd").unwrap().worktree;
    for n in 0..60 {
        std::fs::write(worktree.join(format!("a{n:02}.txt")), "small\n").unwrap();
    }
    let line = format!("{}\n", "x".repeat(99));
    std::fs::write(worktree.join("big.txt"), line.repeat(15 * 1024 + 512)).unwrap();
    git(&worktree, &["add", "."]);
    git(&worktree, &["commit", "-q", "-m", "many files"]);
    let provider = provider(&s);
    let (status, body) = send(
        &s,
        &provider,
        "GET",
        "/api/projects/alpha/runs/qd",
        Value::Null,
    );
    assert_eq!(status, 200, "{body}");
    let omitted: Vec<&str> = body["run"]["quick_fix"]["omitted"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(omitted, vec!["big.txt", "page.css"], "{body}");
}

#[test]
fn a_small_quick_fix_is_complete_and_a_round_that_changed_nothing_says_so() {
    let s = setup("quick-fix-diff-complete");
    let repo = git_repo(&s, &["qd"]);
    ready_quick_fix(&s, &repo, "qd");
    sent_back_changing(&s, "nothing more", false);
    let provider = provider(&s);
    let (status, body) = send(
        &s,
        &provider,
        "GET",
        "/api/projects/alpha/runs/qd-2",
        Value::Null,
    );
    assert_eq!(status, 200, "{body}");
    let quick_fix = &body["run"]["quick_fix"];
    assert_eq!(quick_fix["truncated"], false, "{quick_fix}");
    assert_eq!(quick_fix["diff_state"], "complete");
    assert_eq!(quick_fix["omitted"], json!([]));
    let rounds = quick_fix["rounds"].as_array().unwrap();
    assert_eq!(rounds[0]["diff_state"], "complete", "{quick_fix}");
    assert_eq!(rounds[1]["diff_state"], "no_changes", "{quick_fix}");
    assert_eq!(rounds[1]["diff_note"], "no changes");
    assert_eq!(rounds[1]["truncated"], false);
}

#[test]
fn reading_the_page_runs_no_diff_driver_the_project_configures() {
    let s = setup("quick-fix-textconv");
    let repo = git_repo(&s, &["qt"]);
    ready_quick_fix(&s, &repo, "qt");
    // A textconv driver for page.css that leaves a mark when git runs it.
    let mark = repo.join("textconv-ran");
    git(
        &repo,
        &[
            "config",
            "diff.mark.textconv",
            &format!("touch '{}' && cat", mark.display()),
        ],
    );
    std::fs::write(
        repo.join(".git").join("info").join("attributes"),
        "page.css diff=mark\n",
    )
    .unwrap();
    let provider = provider(&s);
    let (status, body) = send(
        &s,
        &provider,
        "GET",
        "/api/projects/alpha/runs/qt",
        Value::Null,
    );
    assert_eq!(status, 200, "{body}");
    let quick_fix = &body["run"]["quick_fix"];
    assert_eq!(quick_fix["diff"][0]["path"], "page.css", "{quick_fix}");
    assert!(!mark.exists(), "the page ran the project's textconv driver");
}

#[test]
fn test_acceptance_quick_fix_merges_or_goes_back() {
    let s = setup("quick-fix-run-page");
    let repo = git_repo(&s, &["qa", "qb", "qc"]);
    for run in ["qa", "qb", "qc"] {
        ready_quick_fix(&s, &repo, run);
    }
    let provider = provider(&s);

    // The page has what the person decides from.
    let (status, body) = send(
        &s,
        &provider,
        "GET",
        "/api/projects/alpha/runs/qa",
        Value::Null,
    );
    assert_eq!(status, 200, "{body}");
    let quick_fix = &body["run"]["quick_fix"];
    assert_eq!(quick_fix["target"], "main", "{quick_fix}");
    assert_eq!(quick_fix["diff"][0]["path"], "page.css", "{quick_fix}");
    let hunk = quick_fix["diff"][0]["hunks"][0]
        .as_str()
        .unwrap_or_default();
    assert!(hunk.contains("-  padding: 4px;"), "{quick_fix}");
    assert!(hunk.contains("+  padding: 8px;"), "{quick_fix}");
    assert_eq!(quick_fix["tests"]["result"], "passed", "{quick_fix}");
    assert_eq!(
        quick_fix["tests"]["commands"],
        json!(["cargo test --test page"]),
        "{quick_fix}"
    );
    let settled: Vec<(String, String)> = quick_fix["review"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .map(|f| {
            (
                f["id"].as_str().unwrap_or_default().to_string(),
                f["status"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    assert_eq!(
        settled,
        [
            ("F1".into(), "fixed".into()),
            ("F2".into(), "rejected".into())
        ],
        "{quick_fix}"
    );
    assert_eq!(
        quick_fix["full_suite"], "full suite left to CI",
        "{quick_fix}"
    );
    // A merge-local project's quick fix, so it is merged here.
    assert_eq!(quick_fix["delivery"], "merge_local", "{quick_fix}");
    assert_eq!(
        quick_fix["actions"],
        json!(["merge", "send_back", "drop"]),
        "{quick_fix}"
    );

    // Merge into main lands it on its target, without the full suite, and the entry is done.
    let (status, body) = send(
        &s,
        &provider,
        "POST",
        "/api/projects/alpha/runs/qa/accept",
        Value::Null,
    );
    assert_eq!((status, body), (202, json!({"run": "qa"})));
    let ended = ending_once(&s, "qa", "merged");
    assert_eq!(ended["ending"], "merged", "{ended}");
    assert_eq!(
        git(&repo, &["show", "main:page.css"]),
        "body {\n  padding: 8px;\n}",
        "the fix is on main"
    );
    assert_eq!(ledger_status(&repo, "f-qa"), "completed");
    assert!(
        s.tested.lock().unwrap().is_empty(),
        "the full suite is left to CI"
    );

    // Send back with a note resumes the run with the note, and starts no second run.
    let (status, body) = send(
        &s,
        &provider,
        "POST",
        "/api/projects/alpha/runs/qb/resume",
        json!({"answer": "make it 6px"}),
    );
    assert_eq!((status, body), (202, json!({"run": "qb-again"})));
    assert_eq!(
        *s.launcher.resumed.lock().unwrap(),
        [("qb".to_string(), Some("make it 6px".to_string()))]
    );
    assert!(s.launcher.started.lock().unwrap().is_empty());
    assert_eq!(
        RunStore::new(&s.roots.state).run_ids().unwrap().len(),
        3,
        "no second run"
    );

    // Drop ends the run without merging: the entry is pending again and the branch is kept.
    let (status, body) = send(
        &s,
        &provider,
        "POST",
        "/api/projects/alpha/runs/qc/stop",
        Value::Null,
    );
    assert_eq!((status, body), (202, json!({"run": "qc"})));
    assert_eq!(ending_once(&s, "qc", "dropped")["ending"], "dropped");
    assert_eq!(ledger_status(&repo, "f-qc"), "pending");
    // The helper fails the test when git does not know the branch.
    git(&repo, &["rev-parse", "--verify", "refs/heads/orq/qc"]);
    assert_eq!(
        git(&repo, &["show", "main:page.css"]),
        "body {\n  padding: 8px;\n}",
        "only the merged fix is on main"
    );
}

#[test]
fn a_quick_fix_in_a_review_project_offers_its_review_and_never_a_local_merge() {
    let s = setup("quick-fix-review-project");
    let repo = git_repo(&s, &["qr", "qo"]);
    let mr = "https://gitlab.example/o/r/-/merge_requests/7";
    // One delivered by review: its MR is open. One that stopped ready to merge before such quick fixes opened theirs.
    quick_fix_ended(&s, &repo, "qr", Delivery::Review, Some(mr));
    quick_fix_ended(&s, &repo, "qo", Delivery::Review, None);
    let provider = provider(&s);
    let main_before = git(&repo, &["rev-parse", "main"]);
    let refusal = "this project delivers by review: merge its PR/MR instead";

    // The delivered one: its review link, and no merge.
    let (status, body) = send(
        &s,
        &provider,
        "GET",
        "/api/projects/alpha/runs/qr",
        Value::Null,
    );
    assert_eq!(status, 200, "{body}");
    let quick_fix = &body["run"]["quick_fix"];
    assert_eq!(quick_fix["delivery"], "review", "{quick_fix}");
    assert_eq!(quick_fix["review_url"], mr, "{quick_fix}");
    assert_eq!(quick_fix["actions"], json!([]), "{quick_fix}");
    let (status, body) = send(
        &s,
        &provider,
        "POST",
        "/api/projects/alpha/runs/qr/accept",
        Value::Null,
    );
    assert_eq!(status, 409, "{body}");
    let said = body["error"].as_str().unwrap_or_default();
    assert!(said.contains(refusal), "{body}");
    assert!(said.contains(mr), "the refusal names its review: {body}");

    // The older one: no merge, Drop offered, and the page says to open a review by hand.
    let (status, body) = send(
        &s,
        &provider,
        "GET",
        "/api/projects/alpha/runs/qo",
        Value::Null,
    );
    assert_eq!(status, 200, "{body}");
    let quick_fix = &body["run"]["quick_fix"];
    assert_eq!(quick_fix["delivery"], "review", "{quick_fix}");
    assert_eq!(quick_fix["actions"], json!(["drop"]), "{quick_fix}");
    let by_hand = quick_fix["merge_refused"].as_str().unwrap_or_default();
    assert!(by_hand.contains(refusal), "{quick_fix}");
    assert!(
        by_hand.contains("push its branch orq/qo and open a review by hand"),
        "{quick_fix}"
    );
    let (status, body) = send(
        &s,
        &provider,
        "POST",
        "/api/projects/alpha/runs/qo/accept",
        Value::Null,
    );
    assert_eq!(status, 409, "{body}");
    assert!(
        body["error"].as_str().unwrap_or_default().contains(refusal),
        "{body}"
    );
    let (status, body) = send(
        &s,
        &provider,
        "POST",
        "/api/projects/alpha/runs/qo/stop",
        Value::Null,
    );
    assert_eq!((status, body), (202, json!({"run": "qo"})));
    assert_eq!(ending_once(&s, "qo", "dropped")["ending"], "dropped");

    assert_eq!(
        git(&repo, &["rev-parse", "main"]),
        main_before,
        "nothing merged into the local main"
    );
    assert!(s.tested.lock().unwrap().is_empty());
}

/// What orq records of a quick fix's pages (`quick-fix-pages/screenshots.json`), with the PNGs it names written
/// beside it, and one PNG the record does not name.
fn write_screenshots(s: &Setup, run: &str) {
    let dir = s.roots.state.join("logs").join(run).join("quick-fix-pages");
    let folder = dir.join("design/round-1/desktop");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("wide.png"), b"png-bytes").unwrap();
    std::fs::write(folder.join("unlisted.png"), b"other").unwrap();
    let shot = |viewport: &str, width: u64, image: &str, image_width: u64| {
        json!({"viewport": viewport, "viewport_width": width, "viewport_height": 800, "image": image,
            "image_width": image_width, "scrolls_sideways": image_width > width})
    };
    std::fs::write(
        dir.join("screenshots.json"),
        json!({"status": "captured", "reason": null, "pages": [
            {"route": "/wide/", "not_captured": null, "screenshots": [
                shot("desktop", 1280, "design/round-1/desktop/wide.png", 1500)]},
            {"route": "/account/", "screenshots": [],
             "not_captured": "the page needs a signed-in user and the project has no design login, so it is not captured"},
            {"route": "/escape/", "not_captured": null, "screenshots": [
                shot("desktop", 1280, "../../../run.json", 1280)]}]})
        .to_string(),
    )
    .unwrap();
}

#[test]
fn a_quick_fix_page_shows_its_pages_screenshots_and_serves_only_the_images_the_record_names() {
    let s = setup("quick-fix-screenshots");
    let repo = git_repo(&s, &["qs", "qp", "qn"]);
    let mr = "https://gitlab.example/o/r/-/merge_requests/9";
    ready_quick_fix(&s, &repo, "qs");
    quick_fix_ended(&s, &repo, "qp", Delivery::Review, Some(mr));
    ready_quick_fix(&s, &repo, "qn");
    write_screenshots(&s, "qs");
    write_screenshots(&s, "qp");
    let provider = provider(&s);
    let get = |path: &str| send(&s, &provider, "GET", path, Value::Null);

    // The record is on the page of a quick fix ready to merge, and on that of one that opened its review.
    for run in ["qs", "qp"] {
        let (status, body) = get(&format!("/api/projects/alpha/runs/{run}"));
        assert_eq!(status, 200, "{body}");
        let shots = &body["run"]["quick_fix"]["screenshots"];
        assert_eq!(shots["status"], "captured", "{run}: {shots}");
        let pages = shots["pages"].as_array().unwrap();
        assert_eq!(pages[0]["route"], "/wide/", "{run}: {shots}");
        assert_eq!(
            pages[0]["screenshots"][0]["image"], "quick-fix-pages/design/round-1/desktop/wide.png",
            "{run}: {shots}"
        );
        assert_eq!(pages[0]["screenshots"][0]["scrolls_sideways"], true);
        assert_eq!(pages[0]["screenshots"][0]["viewport_width"], 1280);
        assert!(
            pages[1]["not_captured"]
                .as_str()
                .unwrap()
                .contains("signed-in"),
            "{run}: {shots}"
        );
        assert_eq!(pages[1]["screenshots"], json!([]));
        // A path that leaves the folder is never shown.
        assert_eq!(pages[2]["screenshots"], json!([]), "{run}: {shots}");
    }

    // A run with no record shows none, rather than an empty one.
    let (status, body) = get("/api/projects/alpha/runs/qn");
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["run"]["quick_fix"]["screenshots"], Value::Null);

    // The image is served through the design image route, and only what the record names.
    let image = |path: &str| {
        get(&format!(
            "/api/projects/alpha/runs/qs/design/image?path={}",
            path.replace('/', "%2F")
        ))
    };
    let (status, body) = image("quick-fix-pages/design/round-1/desktop/wide.png");
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["content_type"], "image/png");
    assert!(body["data"].as_str().is_some_and(|data| !data.is_empty()));
    for unlisted in [
        "quick-fix-pages/design/round-1/desktop/unlisted.png",
        "quick-fix-pages/screenshots.json",
        "quick-fix-pages/../run.json",
        "quick-fix-pages/design/round-1/desktop/missing.png",
    ] {
        let (status, body) = image(unlisted);
        assert_eq!(status, 404, "{unlisted}: {body}");
    }
}
