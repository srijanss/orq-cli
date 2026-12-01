//! The web page's texts say what they mean: the not-pushed line names the forge it has, the review report's
//! link says where it goes and sits in the header, a report says "Reviewed 5 minutes ago", the server card's
//! restart row stays with its reason and says "Cancel restart", harness warnings look like warnings, counts are
//! real plurals, a design issue's Needs is only the path, a queue wish's button says "Don't queue", a run waiting
//! for design files without actions says to resume from the terminal, the design roles say "effort", the launch
//! picker says Project default applies to both roles, and with remote actions off Settings and a plan proposal
//! say to turn them on.

use crate::web_deps;

use serde_json::{json, Value};
use std::process::Command;

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";
const SELECTORS: [&str; 12] = [
    "[data-push-gitlab]",
    "[data-push-elsewhere]",
    ".review-report-head a[href]",
    "[data-restart-server]",
    "[data-restart-server]:disabled",
    "[data-restart-reason]",
    "[data-harness-warning].harness-warning",
    "[data-harness-warning] svg",
    "[data-queue-wish-cancel]",
    "[data-actions-off-hint]",
    "[data-launch-hint]",
    "[data-plan-replace]",
];

fn harness(mut scenario: Value) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    scenario["selectors"] = json!(SELECTORS);
    let dir = env!("CARGO_MANIFEST_DIR");
    let output = Command::new("node")
        .arg(format!("{dir}/tests/web_react_harness.mjs"))
        .arg(format!("{dir}/web/app.react.js"))
        .arg(scenario.to_string())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(serde_json::from_slice(&output.stdout).unwrap())
}

/// Signed in with the typed token, then `steps`.
fn as_token(
    url: &str,
    responses: Vec<Value>,
    todo: Vec<Value>,
    steps: Vec<Value>,
) -> Option<Value> {
    let mut all = vec![json!({"submit": TOKEN})];
    all.extend(steps);
    harness(json!({"url": url, "responses": responses, "todo": todo, "steps": all}))
}

/// Signed in with a passkey session.
fn as_session(url: &str, responses: Vec<Value>, steps: Vec<Value>) -> Option<Value> {
    let auth = json!({"passkeys": true, "signed_in": true, "csrf": "c-1"});
    let replies = json!({"/auth/passkeys": {"passkeys": [{"label": "phone", "id": "AAAAphoneID", "this_device": true}]}});
    harness(
        json!({"url": url, "responses": responses, "auth": auth, "auth_replies": replies, "steps": steps}),
    )
}

fn last(out: &Value) -> &Value {
    out["frames"].as_array().unwrap().last().unwrap()
}

fn texts(frame: &Value) -> Vec<String> {
    frame["settled"]["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .map(String::from)
        .collect()
}

fn shows(frame: &Value, wanted: &str) -> bool {
    texts(frame).iter().any(|t| t.contains(wanted))
}

fn buttons(frame: &Value) -> Vec<String> {
    frame["settled"]["buttons"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .map(|t| t.trim().to_string())
        .collect()
}

fn count(frame: &Value, selector: &str) -> u64 {
    frame["settled"]["matches"][selector]
        .as_u64()
        .unwrap_or_else(|| panic!("{selector} was not measured"))
}

fn ok(body: Value) -> Value {
    json!({"status": 200, "json": body})
}

fn projects(unpushed: Value) -> Value {
    let card = json!({"id": "alpha", "name": "alpha", "available": true, "features": 4, "active_runs": 0, "max_active_runs": null, "start_blocked": null, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24, "queue": null, "cleanup": [], "unpushed": unpushed});
    ok(json!({"projects": [card]}))
}

// 1. The not-pushed line.

fn unpushed(provider: Value) -> Value {
    json!({"target": "main", "count": 2, "message": "2 commits on main not pushed", "subjects": [], "provider": provider})
}

#[test]
fn a_project_with_no_github_or_gitlab_remote_is_told_to_push_from_the_machine() {
    for provider in [Value::Null, json!("bitbucket")] {
        let Some(out) = as_session(
            "/dashboard",
            vec![projects(unpushed(provider.clone()))],
            vec![],
        ) else {
            return;
        };
        let frame = last(&out);
        assert_eq!(
            (
                count(frame, "[data-push-gitlab]"),
                count(frame, "[data-push-elsewhere]")
            ),
            (0, 1),
            "{provider}: {out}"
        );
        assert!(
            shows(frame, "No GitHub or GitLab remote: push from the machine"),
            "{provider}: {:?}",
            texts(frame)
        );
        assert!(
            !shows(frame, "GitLab: deliver by MR review"),
            "{provider}: {:?}",
            texts(frame)
        );
    }
    let Some(out) = as_session(
        "/dashboard",
        vec![projects(unpushed(json!("gitlab")))],
        vec![],
    ) else {
        return;
    };
    let frame = last(&out);
    assert_eq!(
        (
            count(frame, "[data-push-gitlab]"),
            count(frame, "[data-push-elsewhere]")
        ),
        (1, 0),
        "{out}"
    );
    assert!(
        shows(frame, "GitLab: deliver by MR review"),
        "{:?}",
        texts(frame)
    );
}

// 2 and 3. The review report.

fn reviews(at: Value) -> Value {
    ok(
        json!({"reviews": [{"run_id": "a", "feature": "feature-a", "status": "ready", "stale": false, "generated_at": at}]}),
    )
}

fn report(link: &str, at: Value) -> Value {
    ok(
        json!({"stale": false, "freshness": "current", "link_allowed": true, "link": link, "summary": ["x"], "risks": [], "files": [], "tests": [], "rounds": [], "generated_at": at}),
    )
}

fn open_report(link: &str, at: Value) -> Option<Value> {
    as_token(
        "/reviews",
        vec![reviews(at.clone()), report(link, at)],
        vec![],
        vec![json!({"click": "button[data-open-run]"})],
    )
}

#[test]
fn the_reports_link_is_in_its_header_and_says_it_opens_the_pr_or_the_mr() {
    for (link, text) in [
        ("https://github.com/o/r/pull/7", "Open PR on GitHub"),
        (
            "https://gitlab.com/o/r/-/merge_requests/3",
            "Open MR on GitLab",
        ),
    ] {
        let Some(out) = open_report(link, Value::Null) else {
            return;
        };
        let frame = last(&out);
        assert_eq!(
            count(frame, ".review-report-head a[href]"),
            1,
            "{link}: {out}"
        );
        let found = frame["settled"]["links"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["href"] == link)
            .unwrap_or_else(|| panic!("{out}"));
        assert_eq!(found["text"].as_str().unwrap().trim(), text, "{out}");
        assert!(!shows(frame, "Provider:"), "{:?}", texts(frame));
    }
}

#[test]
fn a_report_says_reviewed_five_minutes_ago_not_reviewed_at() {
    let at = json!(iso(now() - 300));
    let Some(out) = open_report("https://github.com/o/r/pull/7", at) else {
        return;
    };
    let frame = last(&out);
    assert!(
        !texts(frame).iter().any(|t| t.contains("Reviewed at")),
        "{:?}",
        texts(frame)
    );
    let reviewed: Vec<&Value> = frame["settled"]["times"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["label"] == "Reviewed")
        .collect();
    assert!(!reviewed.is_empty(), "{out}");
    assert!(
        reviewed.iter().all(|t| t["text"] == "5 minutes ago"),
        "{reviewed:?}"
    );
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// A UTC time in seconds as RFC 3339.
fn iso(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    // Civil from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

// 4. The server card.

fn settings(on: bool, pending: bool, warnings: Value) -> Value {
    ok(json!({
        "settings": {"implementer": null, "reviewer": null, "models": [], "remote_actions": on, "version": "v-1"},
        "server": {"running": "orq 0.1.0", "installed": "orq 0.2.0", "newer_installed": true, "restart_pending": pending, "waiting_for": 1, "harness_warnings": warnings}
    }))
}

#[test]
fn the_restart_row_stays_with_a_disabled_button_and_its_reason() {
    let Some(out) = as_session("/settings", vec![settings(false, false, json!([]))], vec![]) else {
        return;
    };
    let frame = last(&out);
    assert_eq!(
        (
            count(frame, "[data-restart-server]"),
            count(frame, "[data-restart-server]:disabled"),
            count(frame, "[data-restart-reason]")
        ),
        (1, 1, 1),
        "{out}"
    );
    assert!(
        shows(
            frame,
            "Turn remote actions on in Settings to restart the server."
        ),
        "{:?}",
        texts(frame)
    );

    let Some(out) = as_token(
        "/settings",
        vec![settings(true, false, json!([]))],
        vec![],
        vec![],
    ) else {
        return;
    };
    let frame = last(&out);
    assert_eq!(
        (
            count(frame, "[data-restart-server]"),
            count(frame, "[data-restart-server]:disabled")
        ),
        (1, 1),
        "{out}"
    );
    assert!(
        shows(frame, "Restarting needs a passkey sign-in."),
        "{:?}",
        texts(frame)
    );

    let Some(out) = as_session("/settings", vec![settings(true, false, json!([]))], vec![]) else {
        return;
    };
    let frame = last(&out);
    assert_eq!(
        (
            count(frame, "[data-restart-server]"),
            count(frame, "[data-restart-server]:disabled"),
            count(frame, "[data-restart-reason]")
        ),
        (1, 0, 0),
        "{out}"
    );
}

#[test]
fn a_pending_restart_is_cancelled_with_cancel_restart() {
    let Some(out) = as_session("/settings", vec![settings(false, true, json!([]))], vec![]) else {
        return;
    };
    let frame = last(&out);
    assert!(
        buttons(frame).iter().any(|b| b == "Cancel restart"),
        "{:?}",
        buttons(frame)
    );
    assert!(
        !buttons(frame).iter().any(|b| b == "Cancel"),
        "{:?}",
        buttons(frame)
    );
}

#[test]
fn a_harness_warning_has_the_warning_colour_and_icon() {
    let warning = "runs will fail: claude is not on the PATH the service gets (/usr/bin:/bin)";
    let Some(out) = as_session(
        "/settings",
        vec![settings(false, false, json!([warning]))],
        vec![],
    ) else {
        return;
    };
    let frame = last(&out);
    assert_eq!(
        (
            count(frame, "[data-harness-warning].harness-warning"),
            count(frame, "[data-harness-warning] svg")
        ),
        (1, 1),
        "{out}"
    );
    assert!(shows(frame, warning), "{:?}", texts(frame));
    let css =
        std::fs::read_to_string(format!("{}/web/app.css", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let rule = css
        .split(".harness-warning")
        .nth(1)
        .expect("a .harness-warning rule");
    let rule = &rule[..rule.find('}').unwrap()];
    assert!(rule.contains("var(--warning)"), "{rule}");
}

// 5. Plurals.

#[test]
fn the_cleanup_question_uses_real_plurals() {
    let preview = |files: u64, runs: u64, metadata: u64| {
        ok(
            json!({"lines": ["x"], "files": files, "bytes": 2560, "size": "2.5 KiB", "runs": runs, "metadata": metadata, "hash": "h1"}),
        )
    };
    for ((files, runs, metadata), question) in [
        (
            (1, 1, 1),
            "Clean up 1 file, 2.5 KiB across 1 run, and the metadata of 1 run?",
        ),
        (
            (3, 4, 2),
            "Clean up 3 files, 2.5 KiB across 4 runs, and the metadata of 2 runs?",
        ),
    ] {
        let steps = vec![
            json!({"click": "[data-storage-preview]"}),
            json!({"click": "[data-storage-prune]"}),
        ];
        let Some(out) = as_token(
            "/settings",
            vec![
                settings(true, false, json!([])),
                preview(files, runs, metadata),
            ],
            vec![],
            steps,
        ) else {
            return;
        };
        let frame = last(&out);
        assert!(
            texts(frame).iter().any(|t| t == question),
            "{question}: {:?}",
            texts(frame)
        );
        assert!(!shows(frame, "(s)"), "{:?}", texts(frame));
    }
}

// 6. Design issues, the queue wish, and resuming a run waiting for files.

fn run_page(run: Value, actions: bool) -> Option<Value> {
    let body = json!({"run": run, "events": [], "next_cursor": null, "remote_actions": actions});
    let responses = vec![
        ok(body),
        projects(Value::Null),
        json!({"status": 200, "stream": [], "end": "hold"}),
    ];
    as_token(
        "/projects/alpha/orchestrations/r-1",
        responses,
        vec![],
        vec![],
    )
}

fn run(extra: Value) -> Value {
    let mut run = json!({"run_id": "r-1", "feature": "login", "state": "completed", "stage": null, "started_at": null, "updated_at": null, "target_branch": "main"});
    for (key, value) in extra.as_object().unwrap() {
        run[key] = value.clone();
    }
    run
}

#[test]
fn a_design_issues_needs_shows_only_the_path() {
    let issue = json!({"id": "signatures", "section": "Testimonials", "severity": "major", "status": "open", "expected": "e", "actual": "a", "needs_file": "assets/signatures.svg"});
    let design = json!({"of": null, "rounds": [{"round": 1, "verdict": "changes_required", "issues": [issue]}]});
    let Some(out) = run_page(run(json!({"design": design})), false) else {
        return;
    };
    let frame = last(&out);
    assert!(
        texts(frame).iter().any(|t| t == "assets/signatures.svg"),
        "{:?}",
        texts(frame)
    );
    assert!(!shows(frame, "needs a file"), "{:?}", texts(frame));
}

#[test]
fn a_run_waiting_for_design_files_without_actions_says_to_resume_from_the_terminal() {
    let needed = json!({"feature": "login", "files": [{"what": "DESIGN.md", "path": "designs/login/DESIGN.md"}]});
    let Some(out) = run_page(run(json!({"design_files_needed": needed})), false) else {
        return;
    };
    let frame = last(&out);
    assert!(
        shows(
            frame,
            "Add these to designs/login/, then resume from the terminal:"
        ),
        "{:?}",
        texts(frame)
    );
    assert!(
        texts(frame).iter().any(|t| t == "orq run resume r-1"),
        "{:?}",
        texts(frame)
    );
    assert!(
        !buttons(frame).iter().any(|b| b == "Resume"),
        "{:?}",
        buttons(frame)
    );

    let Some(out) = run_page(run(json!({"design_files_needed": needed})), true) else {
        return;
    };
    let frame = last(&out);
    assert!(
        texts(frame)
            .iter()
            .any(|t| t == "Add these to designs/login/, then resume."),
        "{:?}",
        texts(frame)
    );
    assert!(!shows(frame, "orq run resume"), "{:?}", texts(frame));
}

#[test]
fn the_queue_wish_button_says_dont_queue_and_then_wont_be_queued() {
    let feature = json!({"name": "sketch", "description": null, "status": "draft", "depends_on": [], "recorded_at": null});
    let ledger = ok(json!({"features": [feature], "remote_actions": true}));
    let runs = ok(json!({"runs": [], "next_cursor": null, "total": 0, "running": 0}));
    let todo = vec![
        ok(json!({"todos": [], "remote_actions": true})),
        ok(json!({"queue_when_approved": true})),
        ok(json!({"queue_when_approved": false})),
    ];
    let Some(out) = as_token(
        "/projects/alpha/features/sketch",
        vec![ledger, runs, projects(Value::Null)],
        todo,
        vec![json!({"click": "[data-queue-wish-cancel]"})],
    ) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    assert!(
        buttons(&frames[1]).iter().any(|b| b == "Don't queue"),
        "{:?}",
        buttons(&frames[1])
    );
    let done = last(&out);
    assert!(shows(done, "Won't be queued."), "{:?}", texts(done));
    assert_eq!(count(done, "[data-queue-wish-cancel]"), 0, "{out}");
}

// 7. The design roles say "effort".

fn project_settings() -> Value {
    ok(json!({"settings": {
        "implementer": {"project": null, "fallback": {"harness": "claude", "model": "opus", "effort": "high", "source": "machine_default"}},
        "reviewer": {"project": null, "fallback": {"harness": "pi", "model": "kimi", "effort": null, "source": "tdd_config"}},
        "design_preparer": null, "design_reviewer": null, "design_verifier": null,
        "delivery": "review", "revision": 2
    }}))
}

#[test]
fn the_design_roles_say_effort_and_the_help_names_the_reviewer_above() {
    let machine = ok(
        json!({"settings": {"implementer": null, "reviewer": null, "models": [], "remote_actions": true, "version": "v-1"}}),
    );
    let options = ok(
        json!({"options": [{"harness": "pi", "models": ["openai/gpt-6.1-sol"], "efforts": ["low", "medium", "high"]}]}),
    );
    let steps = vec![json!({"click": "[data-project-settings-edit]"})];
    let Some(out) = as_token(
        "/projects/alpha/settings",
        vec![project_settings(), projects(Value::Null), machine, options],
        vec![],
        steps,
    ) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    let viewing = &frames[1];
    assert!(
        texts(viewing)
            .iter()
            .any(|t| t == "Uses the design reviewer at effort high"),
        "{:?}",
        texts(viewing)
    );
    assert!(texts(viewing).iter().any(|t| t == "Used only by frontend features. The implementer and reviewer above build and review the code."), "{:?}", texts(viewing));
    let editing = last(&out);
    assert!(
        texts(editing)
            .iter()
            .any(|t| t == "Suggested: pi openai/gpt-6.1-sol, effort medium"),
        "{:?}",
        texts(editing)
    );
    for frame in [viewing, editing] {
        assert!(!shows(frame, "thinking"), "{:?}", texts(frame));
    }
}

// 8. The launch picker.

#[test]
fn the_launch_picker_says_project_default_applies_to_both_roles() {
    let feature = json!({"name": "next-one", "description": null, "status": "pending", "depends_on": [], "recorded_at": null});
    let ledger = ok(json!({"features": [feature], "remote_actions": true}));
    let runs = ok(json!({"runs": [], "next_cursor": null, "total": 0, "running": 0}));
    for (offered, hints) in [(true, 1), (false, 0)] {
        let profiles = ok(
            json!({"profiles": ["opus", "sonnet"], "implementer": "opus", "reviewer": "sonnet", "project_default": offered}),
        );
        let responses = vec![
            ledger.clone(),
            runs.clone(),
            projects(Value::Null),
            profiles,
        ];
        let Some(out) = as_token(
            "/projects/alpha/features/next-one",
            responses,
            vec![],
            vec![json!({"click": "[data-start-with]"})],
        ) else {
            return;
        };
        let frame = last(&out);
        assert_eq!(
            count(frame, "[data-launch-hint]"),
            hints,
            "{offered}: {out}"
        );
        assert_eq!(
            shows(frame, "Project default applies to both roles."),
            offered,
            "{:?}",
            texts(frame)
        );
    }
}

// 9. With remote actions off.

#[test]
fn with_actions_off_settings_says_to_turn_them_on_to_change_the_agents() {
    let Some(out) = as_session("/settings", vec![settings(false, false, json!([]))], vec![]) else {
        return;
    };
    let frame = last(&out);
    assert!(
        count(frame, "[data-actions-off-hint]") >= 3,
        "the Ask orq agent, the implementer and the reviewer: {out}"
    );
    assert!(
        shows(
            frame,
            "Turn remote actions on in Settings to change this agent."
        ),
        "{:?}",
        texts(frame)
    );
    let Some(out) = as_session("/settings", vec![settings(true, false, json!([]))], vec![]) else {
        return;
    };
    assert_eq!(count(last(&out), "[data-actions-off-hint]"), 0, "{out}");
}

#[test]
fn with_actions_off_a_plan_proposal_says_to_turn_them_on_to_decide() {
    let fields = |description: &str| json!({"name": "dark-mode", "description": description, "test_file": "tests/dark.rs", "target_files": ["src/theme.rs"], "depends_on": []});
    let plan = json!({"state": "completed", "source": "draft", "title": "dark-mode", "feature": "dark-mode", "reason": null, "proposal": fields("Proposed words"), "current": fields("Current words"), "decision": null});
    let plan_run = json!({"run_id": "r-1", "feature": "dark-mode", "state": "completed", "kind": "plan", "stage": null, "started_at": null, "updated_at": null, "target_branch": "", "plan": plan});
    let Some(out) = run_page(plan_run.clone(), false) else {
        return;
    };
    let frame = last(&out);
    assert_eq!(count(frame, "[data-plan-replace]"), 0, "{out}");
    assert!(
        shows(
            frame,
            "Turn remote actions on in Settings to replace or discard this draft."
        ),
        "{:?}",
        texts(frame)
    );
    let Some(out) = run_page(plan_run, true) else {
        return;
    };
    let frame = last(&out);
    assert_eq!(count(frame, "[data-plan-replace]"), 1, "{out}");
    assert!(
        !shows(frame, "Turn remote actions on"),
        "{:?}",
        texts(frame)
    );
}
