//! The run page's endpoint includes the delivery review stored with the run, redacted, and nothing of
//! one for a run that has none (the setting off).

use crate::web_deps;

use std::path::{Path, PathBuf};
use std::process::Command;

use orq_core::project_settings::Delivery;
use orq_core::remote_inbox::{handle_with, RemoteConfig, Request};
use orq_core::review_lifecycle::ReviewLifecycle;
use orq_core::storage::StorageRoots;
use orq_core::store::Store;
use orq_orchestrator::{Event, RunRecord, RunStore, DELIVERY_REVIEW_FILE};
use orq_remote::projects::StoreProjects;
use serde_json::{json, Value};

struct Setup {
    scan: PathBuf,
    roots: StorageRoots,
    project: String,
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
    let scan = base.join("code");
    let alpha = git_repo(&scan, "alpha");
    let project = orq_git::project_id(&orq_git::resolve_project(&alpha).unwrap());
    Setup {
        scan,
        roots,
        project,
    }
}

fn git_repo(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    std::fs::create_dir_all(&path).unwrap();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&path)
        .status()
        .unwrap()
        .success());
    path
}

fn add_run(s: &Setup, run: &str, review: Option<&Value>) {
    add_run_delivering(s, run, review, Delivery::default());
}

fn add_run_delivering(s: &Setup, run: &str, review: Option<&Value>, delivery: Delivery) {
    let store = RunStore::new(&s.roots.state);
    store
        .create(&RunRecord {
            run_id: run.into(),
            project_id: s.project.clone(),
            feature_id: format!("f-{run}"),
            remote: String::new(),
            provider: String::new(),
            target_branch: "main".into(),
            base_sha: "a".repeat(40),
            branch: format!("orq/{run}"),
            worktree: s.scan.join(run),
            repository: String::new(),
            profiles: Default::default(),
            delivery,
        })
        .unwrap();
    store
        .append_event(&Event {
            schema_version: 1,
            event_id: format!("{run}-0"),
            run_id: run.into(),
            project_id: s.project.clone(),
            feature_id: format!("f-{run}"),
            kind: "stage.started".into(),
            stage: Some("delivery_review".into()),
            attempt: 1,
            occurred_at: "2026-11-01T10:00:00Z".into(),
            payload: json!({}),
        })
        .unwrap();
    if let Some(review) = review {
        store
            .write_run_file(
                run,
                DELIVERY_REVIEW_FILE,
                &serde_json::to_vec(review).unwrap(),
            )
            .unwrap();
    }
}

fn run_page(s: &Setup, run: &str) -> Value {
    let provider = StoreProjects::new(s.roots.clone(), s.scan.clone());
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let path = format!("/api/projects/alpha/runs/{run}");
    let request = Request {
        method: "GET",
        path: &path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let r = handle_with(
        &s.roots,
        &config,
        "server-project",
        "server",
        &request,
        &provider,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    r.body["run"].clone()
}

#[test]
fn the_run_endpoint_includes_the_stored_delivery_review_redacted() {
    let s = setup("delivery-review-endpoint");
    let areas = json!([{"area": "security", "title": "Security", "severity": "critical", "verdict": "findings", "checked": "the token handling"}]);
    let stored = json!({
        "status": "reviewed",
        "base_sha": "a".repeat(40),
        "head_sha": "b".repeat(40),
        "review": {
            "verdict": "hold",
            "areas": areas,
            "findings": [{"area": "security", "severity": "critical", "file": "src/a.rs", "line": 3,
                "problem": "logs ghp_0123456789abcdefghij0123", "failure_scenario": "the log is read", "check": "the log line"}],
            "where_to_look": [{"file": "src/a.rs", "line": 1, "why": "permissions"}],
        },
    });
    add_run(&s, "r-1", Some(&stored));
    add_run(
        &s,
        "r-2",
        Some(&json!({"status": "unavailable", "reason": "the reviewer timed out"})),
    );
    add_run(&s, "r-3", None);

    let shown = run_page(&s, "r-1")["delivery_review"].clone();

    assert_eq!(shown["status"], "reviewed", "{shown}");
    assert_eq!(shown["verdict"], "hold", "{shown}");
    assert_eq!(shown["areas"], areas, "{shown}");
    assert_eq!(shown["findings"][0]["line"], 3, "{shown}");
    assert_eq!(
        shown["findings"][0]["problem"], "logs [REDACTED]",
        "{shown}"
    );
    assert_eq!(shown["where_to_look"][0]["why"], "permissions", "{shown}");
    let unavailable = run_page(&s, "r-2")["delivery_review"].clone();
    assert_eq!(unavailable["status"], "unavailable", "{unavailable}");
    assert_eq!(
        unavailable["reason"], "the reviewer timed out",
        "{unavailable}"
    );
    let none = run_page(&s, "r-3");
    assert!(none.get("delivery_review").is_none(), "{none}");
}

#[test]
fn the_run_endpoint_says_why_the_delivery_review_was_not_posted() {
    let s = setup("delivery-review-not-posted");
    add_run(
        &s,
        "r-1",
        Some(
            &json!({"status": "reviewed", "not_posted": "OrqReviews: glab exited with 1",
            "review": {"verdict": "ready", "areas": [], "findings": [], "where_to_look": []}}),
        ),
    );

    let shown = run_page(&s, "r-1")["delivery_review"].clone();

    assert_eq!(
        shown["not_posted"], "OrqReviews: glab exited with 1",
        "{shown}"
    );
}

#[test]
fn the_run_endpoint_names_the_commits_made_after_the_in_run_review() {
    let s = setup("delivery-review-fix-commits");
    let fixes = json!([{"sha": "c".repeat(40), "stage": "gate_fix", "subject": "fix the gate"}]);
    add_run(
        &s,
        "r-1",
        Some(&json!({"status": "reviewed", "fix_commits": fixes,
            "review": {"verdict": "ready", "areas": [], "findings": [], "where_to_look": []}})),
    );

    let shown = run_page(&s, "r-1")["delivery_review"].clone();

    assert_eq!(shown["fix_commits"], fixes, "{shown}");
}

fn block_run(s: &Setup, run: &str, reason: &str) {
    RunStore::new(&s.roots.state)
        .append_event(&Event {
            schema_version: 1,
            event_id: format!("{run}-1"),
            run_id: run.into(),
            project_id: s.project.clone(),
            feature_id: format!("f-{run}"),
            kind: "run.completed".into(),
            stage: None,
            attempt: 1,
            occurred_at: "2026-11-01T10:01:00Z".into(),
            payload: json!({"ending": "blocked", "reason": reason}),
        })
        .unwrap();
}

#[test]
fn the_run_endpoint_marks_a_merge_local_run_the_delivery_review_holds() {
    let s = setup("delivery-review-held");
    let review = json!({"status": "reviewed",
        "review": {"verdict": "hold", "areas": [], "findings": [], "where_to_look": []}});
    let hold = "held by delivery review: 1 critical finding; the branch and worktree are kept";
    for (run, delivery, reason) in [
        ("r-held", Delivery::MergeLocal, hold),
        ("r-gate", Delivery::MergeLocal, "the gate failed"),
        ("r-mr", Delivery::Review, hold),
    ] {
        add_run_delivering(&s, run, Some(&review), delivery);
        block_run(&s, run, reason);
    }

    let held = |run: &str| run_page(&s, run)["delivery_review"]["held"].clone();

    assert_eq!(held("r-held"), true);
    assert_eq!(held("r-gate"), false);
    assert_eq!(held("r-mr"), false);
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

/// A merge-local run of alpha with one commit in its worktree, reviewed at that head and ended blocked with
/// `reason`; the head.
fn blocked_work(s: &Setup, run: &str, reason: &str) -> String {
    let alpha = s.scan.join("alpha");
    if git(&alpha, &["branch", "--list"]).is_empty() {
        git(&alpha, &["checkout", "-q", "-b", "main"]);
        git(&alpha, &["commit", "-q", "--allow-empty", "-m", "start"]);
    }
    let worktree = s.scan.parent().unwrap().join("worktrees").join(run);
    let branch = format!("orq/{run}");
    git(
        &alpha,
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
    let head = git(&worktree, &["rev-parse", "HEAD"]);
    let store = RunStore::new(&s.roots.state);
    store
        .create(&RunRecord {
            run_id: run.into(),
            project_id: s.project.clone(),
            feature_id: format!("f-{run}"),
            remote: String::new(),
            provider: String::new(),
            target_branch: "main".into(),
            base_sha: git(&alpha, &["rev-parse", "main"]),
            branch,
            worktree,
            repository: String::new(),
            profiles: Default::default(),
            delivery: Delivery::MergeLocal,
        })
        .unwrap();
    let review = json!({"status": "reviewed", "head_sha": head,
        "review": {"verdict": "hold", "areas": [], "findings": [], "where_to_look": []}});
    store
        .write_run_file(
            run,
            DELIVERY_REVIEW_FILE,
            &serde_json::to_vec(&review).unwrap(),
        )
        .unwrap();
    block_run(s, run, reason);
    head
}

#[test]
fn merge_anyway_lands_a_held_run_and_refuses_one_that_is_not_held() {
    let s = setup("delivery-review-merge-anyway");
    std::fs::write(s.roots.config_file(), "remote_actions = true\n").unwrap();
    blocked_work(&s, "r-gate", "the gate failed");
    let head = blocked_work(
        &s,
        "r-held",
        "held by delivery review: 1 critical finding; the branch and worktree are kept",
    );
    let provider = StoreProjects::new(s.roots.clone(), s.scan.clone())
        .with_accept_tests(std::sync::Arc::new(|_: &Path| Ok(())));
    let post = |run: &str| {
        let config = RemoteConfig {
            token: "tok".into(),
        };
        let path = format!("/api/projects/alpha/runs/{run}/merge-anyway");
        let request = Request {
            method: "POST",
            path: &path,
            peer: "127.0.0.1".parse().unwrap(),
            authorization: Some("Bearer tok"),
        };
        let r = handle_with(
            &s.roots,
            &config,
            "server-project",
            "server",
            &request,
            &provider,
        );
        (r.status, r.body)
    };

    assert_eq!(
        post("r-gate"),
        (
            409,
            json!({"error": "r-gate is not held by the delivery review"})
        )
    );
    assert_eq!(post("r-held"), (202, json!({"run": "r-held"})));

    let alpha = s.scan.join("alpha");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while RunStore::new(&s.roots.state)
        .events("r-held")
        .unwrap()
        .iter()
        .filter(|e| e.kind == "run.completed")
        .count()
        < 2
        && std::time::Instant::now() < until
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(git(&alpha, &["rev-parse", "main"]), head);
    let audit = orq_core::remote_audit::read(&s.roots, 10).unwrap();
    assert_eq!(audit[0]["action"], "run.merge_anyway", "{audit:?}");
    assert_eq!(audit[0]["outcome"], "allowed", "{audit:?}");
}

#[test]
fn the_provider_merges_anyway_only_a_run_it_has_that_the_review_holds() {
    use orq_core::remote_inbox::{ProjectsProvider, RunControl, RunControlOutcome};
    let s = setup("delivery-review-merge-anyway-provider");
    blocked_work(&s, "r-gate", "the gate failed");
    let provider = StoreProjects::new(s.roots.clone(), s.scan.clone());
    let merge = |run: &str| provider.control_run("alpha", run, RunControl::MergeAnyway);

    assert!(matches!(merge("r-none"), Ok(RunControlOutcome::Unknown)));
    let Ok(RunControlOutcome::Refused(why)) = merge("r-gate") else {
        panic!("a run the review does not hold is refused");
    };
    assert_eq!(why, "r-gate is not held by the delivery review");
}

#[test]
fn the_page_of_a_held_run_shows_the_verdict_and_merges_it_anyway_after_asking() {
    let s = setup("delivery-review-page");
    blocked_work(
        &s,
        "r-held",
        "held by delivery review: 1 critical finding; the branch and worktree are kept",
    );
    if !web_deps::ready() {
        return;
    }
    let body = json!({"run": run_page(&s, "r-held"), "events": [], "next_cursor": null, "remote_actions": true});
    let projects = json!({"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]});
    let scenario = json!({
        "url": "/projects/alpha/orchestrations/r-held",
        "responses": [
            {"status": 200, "json": body},
            {"status": 200, "json": projects},
            {"status": 200, "stream": [], "end": "hold"},
            {"status": 202, "json": {"run": "r-held"}},
        ],
        "steps": [
            {"submit": "typed-token-0123456789abcdef0123456789"},
            {"click": "[data-merge-anyway]"},
            {"click": "[data-confirm]"},
        ],
        "selectors": ["[data-delivery-review] [data-delivery-verdict=\"hold\"]"],
    });
    let dir = env!("CARGO_MANIFEST_DIR");
    let output = Command::new("node")
        .arg(format!("{dir}/tests/web_react_harness.mjs"))
        .arg(format!("{dir}/web/app.react.js"))
        .arg(scenario.to_string())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let out: Value = serde_json::from_slice(&output.stdout).unwrap();

    assert_eq!(
        out["frames"][1]["settled"]["matches"]
            ["[data-delivery-review] [data-delivery-verdict=\"hold\"]"],
        1,
        "{out}"
    );
    let posts: Vec<&Value> = out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["method"] == "POST")
        .map(|r| &r["url"])
        .collect();
    assert_eq!(posts, ["/api/projects/alpha/runs/r-held/merge-anyway"]);
}

#[test]
fn the_reviews_list_gives_each_run_the_verdict_of_its_delivery_review() {
    let s = setup("delivery-review-list");
    let store = Store::open(&s.roots.database()).unwrap();
    for (run, delivery) in [
        (
            "r-hold",
            json!({"status": "reviewed", "review": {"verdict": "hold"}}),
        ),
        (
            "r-out",
            json!({"status": "unavailable", "reason": "the reviewer timed out"}),
        ),
        ("r-none", Value::Null),
    ] {
        let mut report = json!({"status": "current", "summary": {"files_changed": 1, "added": 1, "deleted": 0}, "files": [], "tests": {"status": "passed", "commands": []}, "risks": [], "rounds": [], "gaps": []});
        if !delivery.is_null() {
            report["delivery_review"] = delivery;
        }
        store
            .save_review(
                &s.roots.data,
                run,
                &s.project,
                &format!("f-{run}"),
                &"a".repeat(40),
                &serde_json::to_vec(&report).unwrap(),
            )
            .unwrap();
    }
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let request = Request {
        method: "GET",
        path: "/api/reviews",
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };

    let list = orq_core::remote_inbox::handle(&s.roots, &config, "p", "p", &request).body;

    let verdict = |run: &str| {
        list["reviews"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["run_id"] == run)
            .unwrap()["delivery_verdict"]
            .clone()
    };
    assert_eq!(verdict("r-hold"), "hold", "{list}");
    assert_eq!(verdict("r-out"), "unavailable", "{list}");
    assert_eq!(verdict("r-none"), Value::Null, "{list}");
}

const DIFF: &str = "diff --git a/src/a.rs b/src/a.rs
index 1111111..2222222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,3 +1,4 @@
 fn first() {
+    log(token);
 }
 fn second() {}
@@ -20,2 +21,3 @@ fn far() {
     one();
+++counter;
     two();
diff --git a/gone file.rs b/gone file.rs
deleted file mode 100644
--- a/gone file.rs\t
+++ /dev/null
@@ -1 +0,0 @@
-fn removed() {}
";

fn reviewed_at(file_lines: &[(&str, u64)]) -> Value {
    let findings: Vec<Value> = file_lines
        .iter()
        .map(|(file, line)| {
            json!({"area": "security", "severity": "critical", "file": file, "line": line,
                "problem": "p", "failure_scenario": "f", "check": "c"})
        })
        .collect();
    json!({
        "status": "reviewed",
        "base_sha": "a".repeat(40),
        "head_sha": "b".repeat(40),
        "review": {"verdict": "hold", "areas": [], "findings": findings,
            "where_to_look": [{"file": "src/a.rs", "line": 22, "why": "w"}]},
    })
}

fn add_review_request(s: &Setup, run: &str, provider: &str, url: &str) {
    let lifecycle = ReviewLifecycle::associate(provider, "12", url, &"b".repeat(40));
    Store::open(&s.roots.database())
        .unwrap()
        .save_lifecycle(run, &lifecycle)
        .unwrap();
}

#[test]
fn a_deleted_file_is_linked_at_the_commit_that_still_had_it() {
    let s = setup("delivery-review-deleted-link");
    add_run(&s, "r-github", Some(&reviewed_at(&[("gone file.rs", 1)])));
    RunStore::new(&s.roots.state)
        .write_run_file("r-github", "delivery-review.diff", DIFF.as_bytes())
        .unwrap();
    add_review_request(
        &s,
        "r-github",
        "github",
        "https://github.com/o/alpha/pull/12",
    );

    let page = run_page(&s, "r-github")["delivery_review"].clone();

    assert_eq!(
        page["findings"][0]["link"],
        format!(
            "https://github.com/o/alpha/blob/{}/gone%20file.rs#L1",
            "a".repeat(40)
        ),
        "{page}"
    );
}

#[test]
fn each_place_links_to_the_review_request_line_or_carries_its_hunk_without_one() {
    let s = setup("delivery-review-links");
    let review = reviewed_at(&[
        ("src/a.rs", 2),
        ("gone file.rs", 1),
        ("src/a.rs", 400),
        ("other.rs", 1),
    ]);
    for run in ["r-local", "r-gitlab", "r-github"] {
        add_run(&s, run, Some(&review));
        RunStore::new(&s.roots.state)
            .write_run_file(run, "delivery-review.diff", DIFF.as_bytes())
            .unwrap();
    }
    add_review_request(
        &s,
        "r-gitlab",
        "gitlab",
        "https://gitlab.example/g/alpha/-/merge_requests/12",
    );
    add_review_request(
        &s,
        "r-github",
        "github",
        "https://github.com/o/alpha/pull/12",
    );

    let local = run_page(&s, "r-local")["delivery_review"].clone();
    let gitlab = run_page(&s, "r-gitlab")["delivery_review"].clone();
    let github = run_page(&s, "r-github")["delivery_review"].clone();

    assert_eq!(
        local["findings"][0]["hunk"],
        "@@ -1,3 +1,4 @@\n fn first() {\n+    log(token);\n }\n fn second() {}",
        "{local}"
    );
    assert_eq!(
        local["findings"][1]["hunk"], "@@ -1 +0,0 @@\n-fn removed() {}",
        "{local}"
    );
    assert!(local["findings"][2].get("hunk").is_none(), "{local}");
    assert!(local["findings"][3].get("hunk").is_none(), "{local}");
    assert_eq!(
        local["where_to_look"][0]["hunk"],
        "@@ -20,2 +21,3 @@ fn far() {\n     one();\n+++counter;\n     two();",
        "{local}"
    );
    assert!(local["findings"][0].get("link").is_none(), "{local}");
    let sha = "b".repeat(40);
    assert_eq!(
        gitlab["findings"][0]["link"],
        format!("https://gitlab.example/g/alpha/-/blob/{sha}/src/a.rs#L2"),
        "{gitlab}"
    );
    // A deleted file is not there at the reviewed head: its line is the one it had before.
    let base = "a".repeat(40);
    assert_eq!(
        gitlab["findings"][1]["link"],
        format!("https://gitlab.example/g/alpha/-/blob/{base}/gone%20file.rs#L1"),
        "{gitlab}"
    );
    assert!(gitlab["findings"][0].get("hunk").is_none(), "{gitlab}");
    assert_eq!(
        github["where_to_look"][0]["link"],
        format!("https://github.com/o/alpha/blob/{sha}/src/a.rs#L22"),
        "{github}"
    );
}
