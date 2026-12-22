//! A design group member's gate says its scope in its verify step on the Timeline: the apps whose tests it
//! ran and the member it ran after. The full gate over the whole branch says nothing more.

use crate::web_deps::{self, count, projects, texts, TOKEN};

use serde_json::{json, Value};

const SCOPE: &str = "[data-step-gate-scope]";

/// The run page after signing in, with one verify step whose start says `scope`: its settled frame.
fn open_run(scope: Option<Value>) -> Option<Value> {
    let mut start = json!({"event_id": "e0", "kind": "stage.started", "stage": "verify", "attempt": 1, "occurred_at": "2026-11-16T15:27:21Z"});
    if let Some(scope) = scope {
        start["gate_scope"] = scope;
    }
    let events = json!([start, {"event_id": "e1", "kind": "stage.completed", "stage": "verify", "attempt": 1, "occurred_at": "2026-11-16T15:35:08Z"}]);
    let run = json!({"run_id": "run-1", "feature": "login", "target_branch": "main", "state": "completed", "stage": "verify", "started_at": "2026-11-16T15:05:49Z", "updated_at": "2026-11-16T15:35:11Z"});
    let page = json!({"status": 200, "json": {"run": run, "events": events, "next_cursor": null}});
    let selectors = [SCOPE, ".run-step [data-step-gate-scope]"];
    let scenario = json!({"url": "/projects/alpha/orchestrations/run-1", "responses": [page, projects()], "steps": [{"submit": TOKEN}], "selectors": selectors});
    web_deps::run(scenario).map(|out| out["frames"][1].clone())
}

#[test]
fn a_member_gates_step_names_the_apps_it_tested_and_the_member_it_ran_after() {
    for (scope, line) in [
        (
            json!({"scope": "member", "member": "std", "apps": ["landingpage"]}),
            "Member gate: landingpage tests (after std)",
        ),
        (
            json!({"scope": "member", "member": "fa", "apps": ["blog", "shop"]}),
            "Member gate: blog, shop tests (after fa)",
        ),
        (
            json!({"scope": "member", "member": "fa", "apps": []}),
            "Member gate: no app tests (after fa)",
        ),
        (
            json!({"scope": "member", "member": "std"}),
            "Member gate (after std)",
        ),
    ] {
        let Some(frame) = open_run(Some(scope)) else {
            return;
        };
        assert_eq!(
            count(&frame, ".run-step [data-step-gate-scope]"),
            1,
            "{line}: {frame}"
        );
        assert!(
            texts(&frame).iter().any(|t| t == line),
            "{line}: {:?}",
            texts(&frame)
        );
    }
}

#[test]
fn the_full_gates_step_and_a_gate_with_no_scope_say_nothing_more() {
    for scope in [Some(json!({"scope": "full"})), None] {
        let Some(frame) = open_run(scope) else { return };
        assert_eq!(count(&frame, SCOPE), 0, "{frame}");
        assert!(
            !texts(&frame).iter().any(|t| t.starts_with("Member gate")),
            "{:?}",
            texts(&frame)
        );
    }
}
