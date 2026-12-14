//! The Dashboard's and Settings' cards say what is so: the Reviews waiting tile is red only when some wait,
//! the Todos tile opens its list, project cards read the same with and without a run limit, the Passkeys card
//! says when it is loading or empty, and the passkey prompt sits in the page where it can be put off.

use crate::web_deps;

use serde_json::{json, Value};

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";

fn project(fields: Value) -> Value {
    let mut project = json!({"id": "alpha", "name": "alpha", "available": true, "features": 4, "active_runs": 1, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24, "queue": {"count": 3, "paused": false, "waiting_for_review": null}});
    for (key, value) in fields.as_object().unwrap() {
        project[key] = value.clone();
    }
    project
}

fn projects(project: Value) -> Value {
    json!({"status": 200, "json": {"projects": [project]}})
}

/// The page drawn by `scenario`, or None without node.
fn harness(scenario: Value) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let dir = env!("CARGO_MANIFEST_DIR");
    let output =
        web_deps::react_harness(format!("{dir}/web/app.react.js"), scenario.to_string()).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(serde_json::from_slice(&output.stdout).unwrap())
}

/// The Dashboard with one `project`, then `steps` after signing in.
fn dashboard(project: Value, steps: Vec<Value>, selectors: &[&str]) -> Option<Value> {
    let mut all = vec![json!({"submit": TOKEN})];
    all.extend(steps);
    let filler = json!({"status": 200, "json": {}});
    harness(
        json!({"url": "/dashboard", "responses": [projects(project), filler, filler, filler], "steps": all, "selectors": selectors}),
    )
}

fn last(out: &Value) -> &Value {
    &out["frames"].as_array().unwrap().last().unwrap()["settled"]
}

fn count(frame: &Value, selector: &str) -> u64 {
    frame["matches"][selector].as_u64().unwrap()
}

#[test]
fn the_reviews_waiting_tile_is_red_only_when_reviews_wait() {
    let red = "[data-stat-link=\"reviews\"] > .stat-icon.tone-failed";
    for (waiting, expected) in [(0, 0), (2, 1)] {
        let Some(out) = dashboard(project(json!({"reviews_waiting": waiting})), vec![], &[red])
        else {
            return;
        };
        assert_eq!(count(last(&out), red), expected, "{waiting} waiting: {out}");
    }
}

#[test]
fn the_todos_tile_opens_the_todos_page() {
    let Some(out) = dashboard(
        project(json!({})),
        vec![json!({"click": ".stats > [data-stat-link=\"todos\"]"})],
        &[],
    ) else {
        return;
    };
    assert_eq!(last(&out)["path"], "/todos", "{out}");
}

/// The page's texts, in order.
fn texts(frame: &Value) -> Vec<String> {
    frame["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .map(String::from)
        .collect()
}

/// Whether `value` is followed by `label`, as a card stat reads.
fn reads(frame: &Value, value: &str, label: &str) -> bool {
    texts(frame).windows(2).any(|w| w == [value, label])
}

#[test]
fn a_project_card_says_active_runs_with_and_without_a_limit() {
    for (fields, value) in [(json!({"max_active_runs": 3}), "1 of 3"), (json!({}), "1")] {
        let Some(out) = dashboard(project(fields), vec![], &[]) else {
            return;
        };
        let frame = last(&out);
        assert!(reads(frame, value, "Active runs"), "{:?}", texts(frame));
    }
}

#[test]
fn the_third_slot_is_always_queued_and_waiting_reviews_are_a_badge() {
    let queue = ".card-stats > [data-card-stat=\"alpha/queue\"]:nth-child(3)";
    let badge = ".project > [data-card-stat=\"alpha/reviews\"][aria-label=\"2 reviews waiting\"]";
    for (waiting, badges) in [(0, 0), (2, 1)] {
        let Some(out) = dashboard(
            project(json!({"reviews_waiting": waiting})),
            vec![],
            &[queue, badge, ".card-stat"],
        ) else {
            return;
        };
        let frame = last(&out);
        assert_eq!(count(frame, queue), 1, "{waiting} waiting: {out}");
        assert!(reads(frame, "3", "Queued"), "{:?}", texts(frame));
        assert_eq!(count(frame, ".card-stat"), 3, "{waiting} waiting: {out}");
        assert_eq!(count(frame, badge), badges, "{waiting} waiting: {out}");
    }
    let Some(out) = dashboard(
        project(json!({"reviews_waiting": 2})),
        vec![json!({"click": badge})],
        &[],
    ) else {
        return;
    };
    assert_eq!(
        last(&out)["path"],
        "/projects/alpha/reviews?status=waiting",
        "{out}"
    );
}

/// Settings, signed in with a passkey session; `extra`'s keys are added to the scenario.
fn settings(extra: Value, steps: Vec<Value>, selectors: &[&str]) -> Option<Value> {
    let reply = json!({"status": 200, "json": {"settings": {"implementer": null, "reviewer": null, "models": [], "remote_actions": false, "version": "v-1"}}});
    let mut scenario = json!({"url": "/settings", "responses": [reply], "auth": {"passkeys": true, "signed_in": true, "csrf": "c-1"}, "steps": steps, "selectors": selectors});
    for (key, value) in extra.as_object().unwrap() {
        scenario[key] = value.clone();
    }
    harness(scenario)
}

#[test]
fn the_passkeys_card_shows_a_skeleton_while_it_loads() {
    let loading = ".passkeys > .skeleton[aria-busy=\"true\"]";
    let Some(out) = settings(
        json!({"auth_failures": {"/auth/passkeys": "hold"}}),
        vec![],
        &[loading],
    ) else {
        return;
    };
    assert_eq!(count(last(&out), loading), 1, "{out}");
}

/// The scenario keys that make the passkey list answer `passkeys`.
fn listing(passkeys: Value) -> Value {
    json!({"auth_replies": {"/auth/passkeys": {"passkeys": passkeys}}})
}

#[test]
fn a_passkeys_card_with_none_says_so() {
    let Some(out) = settings(listing(json!([])), vec![], &[".passkeys"]) else {
        return;
    };
    let frame = last(&out);
    assert_eq!(count(frame, ".passkeys"), 1, "{out}");
    assert!(
        texts(frame).iter().any(|t| t == "No passkeys yet"),
        "{:?}",
        texts(frame)
    );
}

#[test]
fn a_passkey_row_keeps_its_name_left_its_actions_right_and_its_id_in_a_title() {
    let selectors = [
        ".passkeys li > .passkey-name[title=\"AbC-123_xyz\"] > strong",
        ".passkeys li > .passkey-name > .status-pill",
        ".passkeys li > .passkey-actions > [data-passkey-rename]",
        ".passkeys li > .passkey-actions > [data-passkey-remove]",
    ];
    let passkeys = json!([{"id": "AbC-123_xyz", "label": "Laptop", "this_device": true}]);
    let Some(out) = settings(listing(passkeys), vec![], &selectors) else {
        return;
    };
    let frame = last(&out);
    for selector in selectors {
        assert_eq!(count(frame, selector), 1, "{selector}: {out}");
    }
    assert!(
        !texts(frame).iter().any(|t| t == "AbC-123_xyz"),
        "{:?}",
        texts(frame)
    );
}

#[test]
fn removing_a_push_device_asks_first() {
    let device = json!({"id": 1, "label": "Safari on iPhone", "created_at": 1_790_000_000});
    let extra = json!({"push": {"permission": "default", "subscription": null}, "push_replies": {
        "GET /api/push/subscriptions": [{"subscriptions": [device]}, {"subscriptions": []}],
        "GET /api/push/kinds": {"kinds": []},
        "DELETE /api/push/subscriptions/1": {"removed": true},
    }});
    let steps = vec![
        json!({"click": "[data-push-remove=\"1\"]"}),
        json!({"click": "[data-push-device] [data-cancel]"}),
        json!({"click": "[data-push-remove=\"1\"]"}),
        json!({"click": "[data-push-device] [data-confirm]"}),
    ];
    let Some(out) = settings(
        extra,
        steps,
        &["[data-push-device]", "[data-push-device] [data-confirm]"],
    ) else {
        return;
    };
    let deletes = out["pushRequests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["method"] == "DELETE")
        .count();
    let frames = out["frames"].as_array().unwrap();
    let asked = &frames[1]["settled"];
    assert_eq!(
        count(asked, "[data-push-device] [data-confirm]"),
        1,
        "{out}"
    );
    assert_eq!(
        count(&frames[2]["settled"], "[data-push-device]"),
        1,
        "cancel keeps it: {out}"
    );
    assert_eq!(deletes, 1, "only the confirmed one: {out}");
    assert_eq!(count(last(&out), "[data-push-device]"), 0, "{out}");
}

/// Signed in with the token while no passkey exists yet, so adding one is offered; the Dashboard first,
/// then `steps`. `extra`'s keys are added to the scenario.
fn enrolling(extra: Value, steps: Vec<Value>, selectors: &[&str]) -> Option<Value> {
    let mut responses = vec![projects(project(json!({})))];
    responses.resize(8, json!({"status": 200, "json": {}}));
    let mut scenario = json!({"url": "/dashboard", "session": {"orq.token": TOKEN}, "auth": {"passkeys": false, "signed_in": false}, "webauthn": {"secure": true, "api": true}, "responses": responses, "steps": steps, "selectors": selectors});
    for (key, value) in extra.as_object().unwrap() {
        scenario[key] = value.clone();
    }
    harness(scenario)
}

#[test]
fn the_enrol_banner_sits_in_the_content_of_the_dashboard_and_settings_only() {
    let card = ".content .banner > .passkey-enrol";
    let note = ".content .banner > .passkey-blocker";
    let insecure = json!({"webauthn": {"secure": false, "api": true}});
    for (extra, shown) in [(json!({}), card), (insecure, note)] {
        let steps = vec![json!({"go": "/reviews"}), json!({"go": "/settings"})];
        let Some(out) = enrolling(extra, steps, &[card, note, ".banner"]) else {
            return;
        };
        // On the Dashboard, then Reviews, then Settings.
        for (frame, expected) in [(0, 1), (1, 0), (2, 1)] {
            let settled = &out["frames"][frame]["settled"];
            assert_eq!(count(settled, shown), expected, "frame {frame}: {out}");
            let offered = settled["enrolButtons"].as_array().unwrap().len()
                + settled["passkeyNotes"].as_array().unwrap().len();
            assert_eq!(offered as u64, expected, "frame {frame}: {out}");
        }
    }
}

#[test]
fn not_now_puts_the_enrol_banner_off_for_the_session() {
    let offer = ".passkey-enrol";
    let steps = vec![
        json!({"click": ".banner > [data-enrol-later]"}),
        json!({"go": "/settings"}),
    ];
    let Some(out) = enrolling(json!({}), steps, &[offer]) else {
        return;
    };
    assert_eq!(count(&out["frames"][0]["settled"], offer), 1, "{out}");
    for frame in [1, 2] {
        let settled = &out["frames"][frame]["settled"];
        assert_eq!(count(settled, offer), 0, "frame {frame}: {out}");
    }
    // A reload of the tab keeps it put off.
    assert!(
        last(&out)["sessionKept"]["orq.enrol-later"].is_string(),
        "{out}"
    );
    let kept = json!({"session": {"orq.token": TOKEN, "orq.enrol-later": "1"}});
    let Some(reloaded) = enrolling(kept, vec![], &[offer]) else {
        return;
    };
    assert_eq!(count(last(&reloaded), offer), 0, "{reloaded}");
}
