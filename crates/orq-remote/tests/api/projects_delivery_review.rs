//! The run page's endpoint includes the delivery review stored with the run, redacted, and nothing of
//! one for a run that has none (the setting off).

use crate::support::{
    self, plain_provider, project_id, read_ok, setup_with_project as setup, Setup,
};

use orq_core::remote_inbox::{RemoteConfig, Request};
use orq_core::review_lifecycle::ReviewLifecycle;
use orq_core::store::Store;
use orq_orchestrator::{RunStore, DELIVERY_REVIEW_FILE};
use serde_json::{json, Value};

fn alpha_id(s: &Setup) -> String {
    project_id(&s.scan.join("alpha"))
}

/// A run in its delivery review, with `review` as what that stored, if anything.
fn add_run(s: &Setup, run: &str, review: Option<&Value>) {
    let events = [("stage.started", json!({}))];
    support::add_run(s, run, &alpha_id(s), Some("delivery_review"), &events);
    if let Some(review) = review {
        RunStore::new(&s.roots.state)
            .write_run_file(
                run,
                DELIVERY_REVIEW_FILE,
                &serde_json::to_vec(review).unwrap(),
            )
            .unwrap();
    }
}

fn run_page(s: &Setup, run: &str) -> Value {
    let path = format!("/api/projects/alpha/runs/{run}");
    read_ok(&s.roots, &plain_provider(s), &path)["run"].clone()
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
fn the_run_endpoint_gives_the_summary_the_recommendation_and_the_fix_now_findings_to_preselect() {
    let s = setup("delivery-review-recommended");
    let finding = |action: &str, why: &str| {
        json!({"area": "security", "severity": "high", "action": action, "why": why, "file": "src/a.rs",
            "line": 3, "problem": "a problem", "failure_scenario": "it fails", "check": "a check"})
    };
    let stored = json!({
        "status": "reviewed",
        "review": {
            "summary": "Adds the export. One real 500 to fix.",
            "recommendation": "fix now",
            "recommendation_reason": "A user meets the 500.",
            "verdict": "hold",
            "areas": [],
            "findings": [finding("optional", "tidier"), finding("fix now", "a real 500")],
            "where_to_look": [],
        },
    });
    add_run(&s, "r-1", Some(&stored));

    let shown = run_page(&s, "r-1")["delivery_review"].clone();

    assert_eq!(
        shown["summary"], "Adds the export. One real 500 to fix.",
        "{shown}"
    );
    assert_eq!(shown["recommendation"], "fix now", "{shown}");
    assert_eq!(
        shown["recommendation_reason"], "A user meets the 500.",
        "{shown}"
    );
    assert_eq!(shown["findings"][1]["action"], "fix now", "{shown}");
    assert_eq!(shown["findings"][1]["why"], "a real 500", "{shown}");
    assert_eq!(shown["preselected"], json!([1]), "{shown}");
}

#[test]
fn the_run_endpoint_gives_the_second_look_beside_its_findings_and_its_tokens_apart() {
    let s = setup("delivery-review-second-look");
    let finding = json!({"area": "security", "severity": "high", "action": "fix now", "why": "a real 500",
        "file": "src/a.rs", "line": 3, "problem": "a problem", "failure_scenario": "it fails", "check": "a check"});
    let (used, looked) = (
        json!({"input": 1200, "cached_input": 800, "output": 90}),
        json!({"input": 300, "cached_input": 20, "output": 10}),
    );
    let stored = |second_look: Value| {
        json!({
            "status": "reviewed",
            "usage": used,
            "second_look": second_look,
            "review": {"recommendation": "fix now", "verdict": "hold", "areas": [],
                "findings": [finding, finding], "where_to_look": []},
        })
    };
    let answers = json!([
        {"finding": 0, "answer": "skip", "reason": "the caller checks it"},
        {"finding": 1, "answer": "worth fixing", "reason": "nothing catches ghp_0123456789abcdefghij0123"},
    ]);
    let answered = json!({"status": "answered", "answers": answers, "usage": looked});
    add_run(&s, "r-1", Some(&stored(answered)));
    let missing = json!({"status": "missing", "reason": "it ran out of time"});
    add_run(&s, "r-2", Some(&stored(missing)));

    let shown = run_page(&s, "r-1")["delivery_review"].clone();

    assert_eq!(
        shown["findings"][0]["second_look"],
        json!({"answer": "skip", "reason": "the caller checks it"}),
        "{shown}"
    );
    assert_eq!(shown["findings"][0]["action"], "fix now", "{shown}");
    assert_eq!(
        shown["findings"][1]["second_look"]["reason"], "nothing catches [REDACTED]",
        "{shown}"
    );
    assert_eq!(shown["preselected"], json!([1]), "{shown}");
    assert_eq!(
        shown["second_look"]["worth_fixing"], "1 of 2 worth fixing",
        "{shown}"
    );
    assert_eq!(shown["second_look"]["usage"], looked, "{shown}");
    assert_eq!(shown["usage"], used, "{shown}");
    let shown = run_page(&s, "r-2")["delivery_review"].clone();
    assert_eq!(shown["second_look"]["status"], "missing", "{shown}");
    assert_eq!(
        shown["second_look"]["reason"], "it ran out of time",
        "{shown}"
    );
    assert_eq!(shown["preselected"], json!([0, 1]), "{shown}");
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
fn the_run_endpoint_gives_the_tokens_the_delivery_review_used() {
    let s = setup("delivery-review-usage");
    let usage = json!({"input": 1200, "cached_input": 800, "output": 90, "cost_usd": 0.25});
    add_run(
        &s,
        "r-1",
        Some(&json!({"status": "reviewed", "usage": usage,
            "review": {"verdict": "ready", "areas": [], "findings": [], "where_to_look": []}})),
    );

    let shown = run_page(&s, "r-1")["delivery_review"].clone();

    assert_eq!(shown["usage"], usage, "{shown}");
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
        (
            "r-rec",
            json!({"status": "reviewed", "review": {"verdict": "hold", "recommendation": "fix now",
                "summary": "Adds the export with ghp_abcdefghijklmnopqrstuvwxyz0123.",
                "recommendation_reason": "A user meets the 500."}}),
        ),
    ] {
        let mut report = json!({"status": "current", "summary": {"files_changed": 1, "added": 1, "deleted": 0}, "files": [], "tests": {"status": "passed", "commands": []}, "risks": [], "rounds": [], "gaps": []});
        if !delivery.is_null() {
            report["delivery_review"] = delivery;
        }
        store
            .save_review(
                &s.roots.data,
                run,
                &alpha_id(&s),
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
    for (run, recommendation, summary, reason) in [
        (
            "r-rec",
            json!("fix now"),
            json!(orq_core::redact::redact(
                "Adds the export with ghp_abcdefghijklmnopqrstuvwxyz0123."
            )),
            json!("A user meets the 500."),
        ),
        ("r-hold", Value::Null, Value::Null, Value::Null),
    ] {
        let row = list["reviews"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["run_id"] == run)
            .unwrap()
            .as_object()
            .unwrap();
        assert_eq!(
            row.get("delivery_recommendation"),
            Some(&recommendation),
            "{list}"
        );
        assert_eq!(row.get("delivery_summary"), Some(&summary), "{list}");
        assert_eq!(
            row.get("delivery_recommendation_reason"),
            Some(&reason),
            "{list}"
        );
    }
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
