//! `agy` is offered for the role the server offers it for, and for no other, in each place an agent is
//! chosen: a start, a switch of a paused run, the project's settings and the machine's.

use crate::web_deps::{
    count, last, ledger_feature, machine_settings, no_runs, ok, posted, projects, run, run_row,
    with_token,
};

use serde_json::{json, Value};

const OWN: &str = "agy/Gemini Neon/high";

/// Runs `steps` on the page at `url`, and counts `selectors` in each frame.
fn page(url: &str, responses: Vec<Value>, steps: Value, selectors: &[&str]) -> Option<Value> {
    run(
        json!({"url": url, "responses": responses, "steps": with_token(steps), "selectors": selectors}),
    )
}

fn feature_page(offer: Value, steps: Value, selectors: &[&str]) -> Option<Value> {
    let ledger =
        ok(json!({"features": [ledger_feature("next-one", "pending")], "remote_actions": true}));
    let started = json!({"status": 202, "json": {"run": "run-7"}});
    let url = "/projects/alpha/features/next-one";
    let responses = vec![ledger, no_runs(), projects(), ok(offer), started];
    page(url, responses, steps, selectors)
}

#[test]
fn a_start_offers_it_for_the_reviewer_and_sends_it() {
    let implementer = "[data-launch-implementer] option[value^=\"agy/\"]";
    let reviewer = "[data-launch-reviewer] option[value^=\"agy/\"]";
    let offer = json!({
        "profiles": ["opus"], "reviewer_profiles": [OWN],
        "implementer": "opus", "reviewer": OWN, "project_default": false
    });
    let steps = json!([{"click": "[data-start-with]"}, {"click": "[data-confirm]"}]);
    let Some(out) = feature_page(offer, steps, &[implementer, reviewer]) else {
        return;
    };
    let asking = &out["frames"][2];
    assert_eq!(
        (count(asking, implementer), count(asking, reviewer)),
        (0, 1),
        "{out}"
    );
    let sent = posted(&out);
    assert_eq!(sent[0].1, json!({"implementer": "opus", "reviewer": OWN}));

    // A start names both agents or neither, so with no profile for the implementer only Project default is left.
    let offer = json!({
        "profiles": [], "reviewer_profiles": [OWN],
        "implementer": null, "reviewer": null, "project_default": true
    });
    let steps = json!([{"click": "[data-start-with]"}, {"click": "[data-confirm]"}]);
    let Some(out) = feature_page(offer, steps, &[implementer, reviewer]) else {
        return;
    };
    assert_eq!(count(&out["frames"][2], reviewer), 0, "{out}");
    assert_eq!(posted(&out)[0].1, json!({}));
}

#[test]
fn a_switch_offers_it_once_the_role_is_the_reviewer() {
    let option = "[data-model-profile] option[value^=\"agy/\"]";
    let implementer = "[data-model-role] option[value=\"implementer\"]";
    let switch = |profiles: Value, steps: Value| {
        let runs = json!({
            "runs": [run_row("r-paused", "paused")], "next_cursor": null, "total": 1, "running": 0,
            "remote_actions": true
        });
        let offer = json!({"profiles": profiles, "reviewer_profiles": [OWN], "implementer": null, "reviewer": null});
        let done = json!({"status": 202, "json": {}});
        let responses = vec![ok(runs), projects(), ok(offer), done];
        let url = "/projects/alpha/orchestrations";
        page(url, responses, steps, &[option, implementer])
    };
    let steps = json!([
        {"click": "[data-model]"},
        {"set": "[data-model-role]", "value": "reviewer"},
        {"set": "[data-model-profile]", "value": OWN},
        {"click": "[data-confirm]"}
    ]);
    let Some(out) = switch(json!(["opus"]), steps) else {
        return;
    };
    let offered = |frame: usize| count(&out["frames"][frame], option);
    assert_eq!((offered(2), offered(3)), (0, 1), "{out}");
    let chosen = json!({"role": "reviewer", "profile": OWN});
    assert_eq!(posted(&out)[0].1, chosen);

    // With no profile for the implementer, the reviewer is the one role left to switch.
    let steps = json!([{"click": "[data-model]"}, {"click": "[data-confirm]"}]);
    let Some(out) = switch(json!([]), steps) else {
        return;
    };
    assert_eq!(count(&out["frames"][2], implementer), 0, "{out}");
    assert_eq!(posted(&out)[0].1, chosen);
}

/// Only `agy` has profiles here, for both roles and then for the implementer alone.
#[test]
fn a_start_and_a_switch_offer_it_for_the_implementer_and_send_it() {
    let offer = json!({
        "profiles": [], "implementer_profiles": [OWN], "reviewer_profiles": [OWN],
        "implementer": null, "reviewer": null, "project_default": false
    });
    let steps = json!([{"click": "[data-start-with]"}, {"click": "[data-confirm]"}]);
    let Some(out) = feature_page(offer, steps, &[]) else {
        return;
    };
    let sent = posted(&out);
    assert_eq!(sent[0].1, json!({"implementer": OWN, "reviewer": OWN}));

    let runs = json!({
        "runs": [run_row("r-paused", "paused")], "next_cursor": null, "total": 1, "running": 0,
        "remote_actions": true
    });
    let offer = json!({"profiles": [], "implementer_profiles": [OWN], "implementer": null, "reviewer": null});
    let done = json!({"status": 202, "json": {}});
    let responses = vec![ok(runs), projects(), ok(offer), done];
    let steps = json!([{"click": "[data-model]"}, {"click": "[data-confirm]"}]);
    let Some(out) = page("/projects/alpha/orchestrations", responses, steps, &[]) else {
        return;
    };
    let chosen = json!({"role": "implementer", "profile": OWN});
    assert_eq!(posted(&out)[0].1, chosen);
}

#[test]
fn the_settings_of_a_project_and_of_the_machine_offer_it_for_the_reviewer() {
    let options = || {
        ok(json!({"options": [
            {"harness": "claude", "models": ["opus"], "efforts": ["low", "high"]},
            {"harness": "agy", "models": ["Gemini Neon"], "efforts": ["low", "medium", "high"], "roles": ["reviewer"]}
        ]}))
    };
    let implementer = "[data-role-harness=\"implementer\"] option[value=\"agy\"]";
    let reviewer = "[data-role-harness=\"reviewer\"] option[value=\"agy\"]";
    let role = json!({"project": null, "fallback": null});
    let settings = json!({"settings": {
        "implementer": role, "reviewer": role, "delivery": "review", "revision": 3
    }});
    let responses = vec![ok(settings), projects(), machine_settings(true), options()];
    let steps = json!([{"click": "[data-project-settings-edit]"}]);
    let url = "/projects/alpha/settings";
    let Some(out) = page(url, responses, steps, &[implementer, reviewer]) else {
        return;
    };
    let editing = last(&out);
    assert_eq!(
        (count(editing, implementer), count(editing, reviewer)),
        (0, 1),
        "{out}"
    );

    let harness = "[data-agent-harness] option[value=\"agy\"]";
    let agent = json!({"harness": "claude", "model": "opus", "effort": null});
    let machine = json!({"settings": {
        "implementer": agent, "reviewer": agent, "models": [], "remote_actions": true, "version": "v-1"
    }});
    for (role, offered) in [("implementer", 0), ("reviewer", 1)] {
        let steps = json!([{"click": format!("[data-agent-edit=\"{role}\"]")}]);
        let responses = vec![ok(machine.clone()), options()];
        let Some(out) = page("/settings", responses, steps, &[harness]) else {
            return;
        };
        assert_eq!(count(last(&out), harness), offered, "{role}: {out}");
    }
}
