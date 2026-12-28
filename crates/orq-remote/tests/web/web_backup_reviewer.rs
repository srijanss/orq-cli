//! A project's backup reviewer on the web: its settings offer one with none as the default, and a run's
//! page names who reviewed, and says when that was the backup and why.

use crate::web_deps::{
    count, last, machine_settings, ok, posted, projects, run, shows, texts, with_token,
};

use serde_json::{json, Value};

#[test]
fn the_settings_offer_a_backup_reviewer_none_by_default_and_save_sends_the_chosen_one() {
    let settings = |backup: Value| {
        let role = json!({"project": null, "fallback": {"harness": "claude", "model": "opus", "effort": null, "source": "machine_default"}});
        ok(json!({"settings": {
            "implementer": role, "reviewer": role,
            "backup_reviewer": {"project": backup, "fallback": null},
            "delivery": "review", "revision": 3
        }}))
    };
    let options = ok(json!({"options": [
        {"harness": "claude", "models": ["opus"]},
        {"harness": "agy", "models": ["Gemini Neon"], "efforts": ["low", "high"], "roles": ["reviewer"]}
    ]}));
    let chosen = json!({"harness": "agy", "model": "Gemini Neon", "effort": "high"});
    let harness = "[data-role-harness=\"backup_reviewer\"]";
    let value = "[data-project-role=\"backup_reviewer\"] [data-project-role-value]";
    let scenario = json!({
        "url": "/projects/alpha/settings",
        "responses": [settings(Value::Null), projects(), machine_settings(true), options, ok(json!({"settings": {}})), settings(chosen.clone())],
        "steps": with_token(json!([
            {"click": "[data-project-settings-edit]"},
            {"set": harness, "value": "agy"},
            {"set": "[data-role-effort=\"backup_reviewer\"]", "value": "high"},
            {"click": "[data-project-settings-save]"},
            {"click": "[data-confirm]"},
        ])),
        "selectors": [harness, value],
    });
    let Some(out) = run(scenario) else {
        return;
    };
    let first = &out["frames"][1];
    assert_eq!(count(first, value), 3, "{out}");
    assert!(shows(first, "None"), "{:?}", texts(first));
    assert_eq!(posted(&out)[0].1["backup_reviewer"], chosen, "{out}");
    assert!(shows(last(&out), "Gemini Neon"), "{:?}", texts(last(&out)));
}

#[test]
fn a_runs_page_names_who_reviewed_and_says_when_it_was_the_backup_and_why() {
    let why = "pi (main) reached its usage limit";
    let backup = json!({"harness": "agy", "model": "Gemini Neon", "backup": true, "why": why});
    let shown = json!({
        "run_id": "run-7", "feature": "COM-01", "state": "needs_review", "stage": null, "started_at": null,
        "updated_at": null, "target_branch": "main",
        "reviewer": {"harness": "pi", "model": "main"},
        "delivery_review": {
            "status": "reviewed", "verdict": "ready", "areas": [], "findings": [], "where_to_look": [],
            "reviewed_by": {"harness": "pi", "model": "main", "backup": false},
            "second_look": {"status": "answered", "reviewed_by": backup}
        }
    });
    let event = |kind: &str, about: Value| json!({"event_id": format!("run-7-{kind}"), "kind": kind, "stage": null, "attempt": 1, "occurred_at": "2026-12-28T10:00:00Z", "backup_reviewer": about});
    let events = json!([
        event(
            "backup_reviewer.dropped",
            json!({"harness": "agy", "model": "Gemini Neon", "message": "agy is not installed", "rounds": null})
        ),
        event(
            "backup_reviewer.used",
            json!({"harness": "agy", "model": "Gemini Neon", "message": null, "rounds": 2})
        ),
    ]);
    let body =
        ok(json!({"run": shown, "events": events, "next_cursor": null, "remote_actions": true}));
    let selectors = [
        "[data-run-reviewer]",
        "[data-run-backup-reviewer=\"dropped\"]",
        "[data-run-backup-reviewer=\"used\"]",
        "[data-reviewed-by=\"reviewer\"]",
        "[data-reviewed-by=\"backup\"]",
    ];
    let Some(out) = run(json!({
        "url": "/projects/alpha/orchestrations/run-7",
        "responses": [body, projects(), {"status": 200, "stream": [], "end": "hold"}],
        "steps": with_token(json!([])),
        "selectors": selectors,
    })) else {
        return;
    };
    let frame = last(&out);
    for selector in selectors {
        assert_eq!(count(frame, selector), 1, "{selector}: {:?}", texts(frame));
    }
    let all = texts(frame).join("\n");
    for fact in ["pi main", "agy is not installed", "2 review rounds", why] {
        assert!(all.contains(fact), "{fact}: {all}");
    }
}
