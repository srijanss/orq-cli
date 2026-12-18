//! The run page of a quick fix ready to merge: at the top, the diff, the related tests and the review round,
//! "full suite left to CI", each round's note and diff, and the three ways on: Merge into {target}, Send back
//! with a note, Drop. A quick fix of a project that delivers by review is never merged here: it shows its PR/MR's
//! link, or, stopped ready to merge before such quick fixes opened one, why it is not merged and Drop.

use crate::web_deps;

use serde_json::{json, Value};

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";
const MR: &str = "https://gitlab.example/o/r/-/merge_requests/7";
const SELECTORS: [&str; 20] = [
    "[data-quick-fix-push-ci]",
    "[data-quick-fix-ci]",
    "[data-quick-fix-ci-log]",
    "[data-quick-fix-screenshots]",
    "[data-quick-fix-page]",
    "[data-quick-fix-shot]",
    "[data-quick-fix-scrolls-sideways]",
    "[data-quick-fix-not-captured]",
    "img[src^='blob:']",
    "[data-quick-fix-cut]",
    "[data-quick-fix]",
    "[data-quick-fix-file]",
    "[data-quick-fix-merge]",
    "[data-quick-fix-send-back]",
    "[data-quick-fix-drop]",
    "[data-quick-fix-note]",
    "[data-quick-fix-round]",
    "a[data-quick-fix-review]",
    "a[data-quick-fix-review][href=\"https://gitlab.example/o/r/-/merge_requests/7\"]",
    "[data-quick-fix-merge-refused]",
];

fn quick_fix() -> Value {
    json!({
        "ready": true,
        "target": "main",
        "diff": [{"path": "page.css", "hunks": ["@@ -1,3 +1,3 @@\n body {\n-  padding: 4px;\n+  padding: 8px;\n }"]}],
        "tests": {"result": "passed", "commands": ["cargo test --test page"], "reason": null},
        "review": [
            {"id": "F1", "severity": "medium", "category": "bug", "file": "page.css", "line": 2, "claim": "too wide", "status": "fixed"},
            {"id": "F2", "severity": "low", "category": "style", "file": "page.css", "line": 1, "claim": "a nit", "status": "rejected"},
        ],
        "full_suite": "full suite left to CI",
        "rounds": [
            {"run": "q-1", "note": null, "diff": [{"path": "page.css", "hunks": ["@@ -2 +2 @@\n-  padding: 4px;\n+  padding: 6px;"]}]},
            {"run": "q-2", "note": "make it 8px", "diff": [{"path": "page.css", "hunks": ["@@ -2 +2 @@\n-  padding: 6px;\n+  padding: 8px;"]}]},
        ],
        "actions": ["merge", "send_back", "drop"],
    })
}

/// The page of ready quick fix `q-2` after `steps`, with the replies to its actions after the page's own;
/// `None` when the web dependencies are not installed.
fn page(steps: Vec<Value>, replies: Vec<Value>) -> Option<Value> {
    page_with(|_| {}, steps, replies)
}

/// As `page`, with the quick fix changed by `change` first.
fn page_with(
    change: impl FnOnce(&mut Value),
    steps: Vec<Value>,
    replies: Vec<Value>,
) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let mut fix = quick_fix();
    change(&mut fix);
    let run = json!({"run_id": "q-2", "feature": "f-q", "state": "needs_review", "stage": null, "started_at": null,
        "updated_at": null, "target_branch": "main", "quick_fix": fix});
    let projects = json!({"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]});
    let mut responses = vec![
        json!({"status": 200, "json": {"run": run, "events": [], "next_cursor": null, "remote_actions": true}}),
        json!({"status": 200, "json": projects}),
    ];
    // The page asks for each screenshot's image before it follows the run's events.
    let shots: usize = run["quick_fix"]["screenshots"]["pages"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|page| page["screenshots"].as_array().map_or(0, Vec::len))
        .sum();
    let png =
        json!({"status": 200, "json": {"content_type": "image/png", "data": base64(SHOT_PNG)}});
    responses.extend(std::iter::repeat(png).take(shots));
    responses.push(json!({"status": 200, "stream": [], "end": "hold"}));
    responses.extend(replies);
    let mut all = vec![json!({"submit": TOKEN})];
    all.extend(steps);
    let scenario = json!({"url": "/projects/alpha/orchestrations/q-2", "responses": responses, "steps": all, "selectors": SELECTORS});
    let dir = env!("CARGO_MANIFEST_DIR");
    let output =
        crate::web_deps::react_harness(format!("{dir}/web/app.react.js"), scenario.to_string())
            .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(serde_json::from_slice(&output.stdout).unwrap())
}

fn last(out: &Value) -> &Value {
    out["frames"].as_array().unwrap().last().unwrap()
}

fn count(out: &Value, selector: &str) -> u64 {
    last(out)["settled"]["matches"][selector].as_u64().unwrap()
}

fn texts(out: &Value) -> Vec<String> {
    last(out)["settled"]["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .map(String::from)
        .collect()
}

fn posts(out: &Value) -> Vec<(String, Value)> {
    out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["method"] == "POST")
        .map(|r| {
            (
                r["url"].as_str().unwrap().to_string(),
                serde_json::from_str(r["body"].as_str().unwrap_or("null")).unwrap(),
            )
        })
        .collect()
}

#[test]
fn a_ready_quick_fix_page_shows_the_diff_and_the_three_actions() {
    let Some(out) = page(Vec::new(), Vec::new()) else {
        return;
    };

    assert_eq!(count(&out, "[data-quick-fix]"), 1);
    assert_eq!(count(&out, "[data-quick-fix-merge]"), 1);
    assert_eq!(count(&out, "[data-quick-fix-send-back]"), 1);
    assert_eq!(count(&out, "[data-quick-fix-drop]"), 1);
    assert_eq!(count(&out, "[data-quick-fix-round]"), 2);
    let shown = texts(&out);
    for wanted in [
        "Merge into main",
        "Send back",
        "Drop",
        "page.css",
        "@@ -1,3 +1,3 @@\n body {\n-  padding: 4px;\n+  padding: 8px;\n }",
        "Related tests passed: cargo test --test page",
        "full suite left to CI",
        "F1 (medium): too wide — fixed",
        "F2 (low): a nit — rejected",
        "make it 8px",
    ] {
        assert!(
            shown.iter().any(|text| text == wanted),
            "{wanted:?} not in {shown:?}"
        );
    }
}

#[test]
fn a_cut_diff_is_warned_of_next_to_merge_and_a_whole_one_is_not() {
    let Some(whole) = page(Vec::new(), Vec::new()) else {
        return;
    };
    assert_eq!(count(&whole, "[data-quick-fix-cut]"), 0);

    let Some(cut) = page_with(
        |fix| {
            fix["truncated"] = json!(true);
            fix["diff_state"] = json!("truncated");
            fix["omitted"] = json!(["page.css", "z.txt"]);
            fix["base"] = json!("abc1234");
            fix["branch"] = json!("orq/q-2");
            fix["rounds"][0]["diff"] = json!([]);
            fix["rounds"][0]["diff_state"] = json!("not_shown");
        },
        Vec::new(),
        Vec::new(),
    ) else {
        return;
    };
    assert_eq!(count(&cut, "[data-quick-fix-cut]"), 1);
    assert_eq!(count(&cut, "[data-quick-fix-merge]"), 1);
    let shown = texts(&cut);
    let warning = shown
        .iter()
        .find(|text| text.contains("Not shown: page.css, z.txt."))
        .unwrap_or_else(|| panic!("no warning in {shown:?}"));
    assert!(warning.contains("git diff abc1234..orq/q-2"), "{warning}");
    assert!(
        shown
            .iter()
            .any(|text| text == "Not shown: diff limit reached."),
        "{shown:?}"
    );
}

#[test]
fn a_round_the_limit_cut_before_any_file_never_says_no_changes() {
    let Some(out) = page_with(
        |fix| {
            fix["rounds"][0]["diff"] = json!([]);
            fix["rounds"][0]["diff_state"] = json!("truncated");
            fix["rounds"][0]["truncated"] = json!(true);
        },
        Vec::new(),
        Vec::new(),
    ) else {
        return;
    };
    let shown = texts(&out);
    assert!(
        shown
            .iter()
            .any(|text| text == "Not shown: diff limit reached."),
        "{shown:?}"
    );
    assert!(!shown.iter().any(|text| text == "No changes."), "{shown:?}");
    assert_eq!(count(&out, "[data-quick-fix-cut]"), 1);
}

#[test]
fn an_unreadable_diff_says_so_warns_next_to_merge_and_never_says_no_changes() {
    let Some(out) = page_with(
        |fix| {
            fix["diff"] = json!([]);
            fix["diff_state"] = json!("unreadable");
            fix["truncated"] = json!(true);
            fix["base"] = json!("abc1234");
            fix["branch"] = json!("orq/q-2");
            fix["rounds"][0]["diff"] = json!([]);
            fix["rounds"][0]["diff_state"] = json!("unreadable");
            fix["rounds"][0]["truncated"] = json!(true);
        },
        Vec::new(),
        Vec::new(),
    ) else {
        return;
    };
    let shown = texts(&out);
    assert!(
        shown.iter().any(|text| text == "Could not read the diff."),
        "{shown:?}"
    );
    assert!(!shown.iter().any(|text| text == "No changes."), "{shown:?}");
    assert_eq!(count(&out, "[data-quick-fix-cut]"), 1);
    assert_eq!(count(&out, "[data-quick-fix-merge]"), 1);
    let warning = shown
        .iter()
        .find(|text| text.contains("do not merge on what is here alone"))
        .unwrap_or_else(|| panic!("no warning in {shown:?}"));
    assert!(warning.contains("git diff abc1234..orq/q-2"), "{warning}");
}

#[test]
fn send_back_needs_a_note_and_resumes_the_run_with_it() {
    let Some(out) = page(
        vec![
            json!({"click": "[data-quick-fix-send-back]"}),
            json!({"set": "[data-quick-fix-note]", "value": "make it 6px"}),
            json!({"click": "[data-confirm]"}),
        ],
        vec![json!({"status": 202, "json": {"run": "q-3"}})],
    ) else {
        return;
    };

    assert_eq!(
        posts(&out),
        vec![(
            "/api/projects/alpha/runs/q-2/resume".to_string(),
            json!({"answer": "make it 6px"})
        )]
    );
    let shown = texts(&out);
    assert!(
        shown
            .iter()
            .any(|text| text == "Sent back with your note as run q-3."),
        "{shown:?}"
    );
}

#[test]
fn a_review_projects_quick_fix_offers_its_review_and_never_merge() {
    // One that opened its MR: the link to it, and no way to merge it here.
    let Some(open) = page_with(
        |fix| {
            *fix = json!({"ready": false, "delivery": "review", "target": "main", "branch": "orq/q-2",
                "review_url": MR, "full_suite": "full suite left to CI", "actions": []});
        },
        Vec::new(),
        Vec::new(),
    ) else {
        return;
    };
    assert_eq!(count(&open, "[data-quick-fix]"), 1);
    assert_eq!(count(&open, "a[data-quick-fix-review]"), 1);
    assert_eq!(
        count(
            &open,
            "a[data-quick-fix-review][href=\"https://gitlab.example/o/r/-/merge_requests/7\"]"
        ),
        1
    );
    assert_eq!(count(&open, "[data-quick-fix-merge]"), 0);
    assert_eq!(count(&open, "[data-quick-fix-send-back]"), 0);
    assert_eq!(count(&open, "[data-quick-fix-drop]"), 0);
    let shown = texts(&open);
    assert!(shown.iter().any(|text| text == "Open MR"), "{shown:?}");
    assert!(!shown.iter().any(|text| text == "No changes."), "{shown:?}");

    // One that stopped ready to merge before such quick fixes opened theirs: why it is not merged, and Drop.
    let refused =
        "q-2 is not merged here: this project delivers by review: merge its PR/MR instead; it has \
                   none yet: push its branch orq/q-2 and open a review by hand, or drop it";
    let Some(old) = page_with(
        |fix| {
            fix["delivery"] = json!("review");
            fix["actions"] = json!(["drop"]);
            fix["merge_refused"] = json!(refused);
        },
        Vec::new(),
        Vec::new(),
    ) else {
        return;
    };
    assert_eq!(count(&old, "[data-quick-fix-merge]"), 0);
    assert_eq!(count(&old, "[data-quick-fix-send-back]"), 0);
    assert_eq!(count(&old, "[data-quick-fix-drop]"), 1);
    assert_eq!(count(&old, "a[data-quick-fix-review]"), 0);
    assert_eq!(count(&old, "[data-quick-fix-merge-refused]"), 1);
    let shown = texts(&old);
    assert!(shown.iter().any(|text| text == refused), "{shown:?}");
    assert!(
        !shown.iter().any(|text| text.starts_with("Merge into")),
        "{shown:?}"
    );
}

#[test]
fn merge_accepts_the_run_and_drop_stops_it() {
    let Some(out) = page(
        vec![
            json!({"click": "[data-quick-fix-merge]"}),
            json!({"click": "[data-confirm]"}),
        ],
        vec![json!({"status": 202, "json": {"run": "q-2"}})],
    ) else {
        return;
    };
    assert_eq!(
        posts(&out),
        vec![("/api/projects/alpha/runs/q-2/accept".to_string(), json!({}))]
    );

    let Some(out) = page(
        vec![
            json!({"click": "[data-quick-fix-drop]"}),
            json!({"click": "[data-confirm]"}),
        ],
        vec![json!({"status": 202, "json": {"run": "q-2"}})],
    ) else {
        return;
    };
    assert_eq!(
        posts(&out),
        vec![("/api/projects/alpha/runs/q-2/stop".to_string(), json!({}))]
    );
}

/// A quick fix that changed `.gitlab-ci.yml`, in CI `state`, offering `actions`.
fn ci_change(fix: &mut Value, state: &str, actions: Value) {
    fix["actions"] = actions;
    fix["ci"] = json!({"files": [".gitlab-ci.yml"], "state": state, "failing": [], "log_tail": "", "reason": "", "send_back_note": ""});
}

#[test]
fn a_quick_fix_that_changed_ci_files_offers_push_and_watch_instead_of_merge() {
    let Some(out) = page_with(
        |fix| {
            ci_change(
                fix,
                "not_pushed",
                json!(["push_and_watch_ci", "send_back", "drop"]),
            )
        },
        vec![
            json!({"click": "[data-quick-fix-push-ci]"}),
            json!({"click": "[data-confirm]"}),
        ],
        vec![json!({"status": 202, "json": {"run": "q-2"}})],
    ) else {
        return;
    };

    assert_eq!(count(&out, "[data-quick-fix-merge]"), 0);
    assert_eq!(count(&out, "[data-quick-fix-ci]"), 1);
    let shown = texts(&out);
    assert!(
        shown
            .iter()
            .any(|text| text.contains(".gitlab-ci.yml") && text.contains("watch")),
        "{shown:?}"
    );
    assert_eq!(
        posts(&out),
        vec![(
            "/api/projects/alpha/runs/q-2/push-ci".to_string(),
            json!({})
        )]
    );
}

#[test]
fn a_failed_pipeline_shows_the_job_log_tail_and_sends_back_with_the_note_filled_in() {
    let note = "The CI pipeline failed after the branch was pushed: pipeline 4.\n\nFix it so the pipeline passes.";
    let Some(out) = page_with(
        |fix| {
            ci_change(fix, "failed", json!(["send_back", "drop"]));
            fix["ci"]["failing"] = json!(["pipeline 4"]);
            fix["ci"]["log_tail"] = json!("error: unknown key `scrip`");
            fix["ci"]["send_back_note"] = json!(note);
        },
        vec![
            json!({"click": "[data-quick-fix-send-back]"}),
            json!({"click": "[data-confirm]"}),
        ],
        vec![json!({"status": 202, "json": {"run": "q-3"}})],
    ) else {
        return;
    };

    assert_eq!(count(&out, "[data-quick-fix-merge]"), 0);
    assert_eq!(count(&out, "[data-quick-fix-push-ci]"), 0);
    assert_eq!(count(&out, "[data-quick-fix-ci-log]"), 1);
    let shown = texts(&out);
    assert!(
        shown
            .iter()
            .any(|text| text.contains("unknown key `scrip`")),
        "{shown:?}"
    );
    assert_eq!(
        posts(&out),
        vec![(
            "/api/projects/alpha/runs/q-2/resume".to_string(),
            json!({"answer": note})
        )]
    );
}

const SHOT_PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake-image-bytes";

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for at in 0..4 {
            out.push(if at <= chunk.len() {
                ALPHABET[(n >> (18 - 6 * at) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

fn screenshots() -> Value {
    let shot = |viewport: &str, width: u64, image_width: u64| {
        json!({"viewport": viewport, "viewport_width": width, "viewport_height": 800,
            "image": format!("quick-fix-pages/design/round-1/{viewport}/dashboard.png"),
            "image_width": image_width, "scrolls_sideways": image_width > width})
    };
    json!({"status": "captured", "reason": null, "pages": [
        {"route": "/account/dashboard/", "not_captured": null,
         "screenshots": [shot("desktop", 1280, 1280), shot("mobile", 375, 430)]},
        {"route": "/account/sign-in-security/", "screenshots": [],
         "not_captured": "the page needs a signed-in user and the project has no design login, so it is not captured"}]})
}

#[test]
fn the_run_page_shows_the_pages_screenshots_beside_the_diff_flags_a_wide_one_and_says_why_one_is_missing(
) {
    let Some(out) = page_with(
        |fix| fix["screenshots"] = screenshots(),
        Vec::new(),
        Vec::new(),
    ) else {
        return;
    };

    // Two pages: one with a desktop and a mobile screenshot, one that says why it has none.
    assert_eq!(count(&out, "[data-quick-fix-screenshots]"), 1, "{out}");
    assert_eq!(count(&out, "[data-quick-fix-page]"), 2, "{out}");
    assert_eq!(count(&out, "[data-quick-fix-shot]"), 2, "{out}");
    assert_eq!(count(&out, "img[src^='blob:']"), 2, "{out}");
    // Only the mobile one is wider than its viewport.
    assert_eq!(count(&out, "[data-quick-fix-scrolls-sideways]"), 1, "{out}");
    assert_eq!(count(&out, "[data-quick-fix-not-captured]"), 1, "{out}");
    let shown = texts(&out);
    for wanted in [
        "/account/dashboard/",
        "/account/sign-in-security/",
        "Scrolls sideways",
        "Not captured: the page needs a signed-in user and the project has no design login, so it is not captured",
    ] {
        assert!(
            shown.iter().any(|text| text.contains(wanted)),
            "{wanted:?} not in {shown:?}"
        );
    }
    // Fetched through the design image route.
    let asked: Vec<&str> = out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["url"].as_str())
        .filter(|url| url.contains("/design/image"))
        .collect();
    for path in [
        "quick-fix-pages%2Fdesign%2Fround-1%2Fdesktop%2Fdashboard.png",
        "quick-fix-pages%2Fdesign%2Fround-1%2Fmobile%2Fdashboard.png",
    ] {
        assert!(
            asked.contains(
                &format!("/api/projects/alpha/runs/q-2/design/image?path={path}").as_str()
            ),
            "{path} not asked: {asked:?}"
        );
    }

    // A run with no record shows no section; one whose record says why nothing was captured says why.
    let Some(none) = page(Vec::new(), Vec::new()) else {
        return;
    };
    assert_eq!(count(&none, "[data-quick-fix-screenshots]"), 0, "{none}");
    let Some(why) = page_with(
        |fix| {
            fix["screenshots"] = json!({"status": "not_captured", "pages": [],
                "reason": "the project has no [design].start_command, so its pages are not captured"});
        },
        Vec::new(),
        Vec::new(),
    ) else {
        return;
    };
    assert_eq!(count(&why, "[data-quick-fix-screenshots]"), 1, "{why}");
    assert_eq!(count(&why, "[data-quick-fix-shot]"), 0, "{why}");
    assert!(
        texts(&why)
            .iter()
            .any(|text| text.contains("the project has no [design].start_command")),
        "{why}"
    );
}
