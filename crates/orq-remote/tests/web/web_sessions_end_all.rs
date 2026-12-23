//! Signed in with a passkey, Settings has "Sign out every device". It asks "Sign out every device? You will
//! need your passkey or the token to sign in again." first; yes sends POST /auth/sessions/end-all with the
//! session's CSRF token and the page signs out. A refusal shows the server's reason. Signed in with the
//! token alone (no passkey session), it is not offered.

use crate::web_deps::{
    auth_posts as posts, count, last, machine_settings, passkey_settings, run, texts as shown,
};

use serde_json::{json, Value};

const SELECTORS: [&str; 4] = [
    "[data-sign-out-everywhere]",
    "[data-confirm]",
    "[data-cancel]",
    "[data-sign-out]",
];
const PATH: &str = "/auth/sessions/end-all";
const QUESTION: &str =
    "Sign out every device? You will need your passkey or the token to sign in again.";

fn as_session(replies: Value, failures: Value, steps: Value) -> Option<Value> {
    let passkeys = json!([{"label": "phone", "id": "AAAAphoneID", "this_device": true}]);
    passkey_settings(passkeys, replies, failures, steps, &SELECTORS)
}

#[test]
fn sign_out_everywhere_asks_first_then_ends_every_session_and_signs_the_page_out() {
    let steps = json!([{"click": "[data-sign-out-everywhere]"}, {"click": "[data-confirm]"}]);
    let Some(out) = as_session(
        json!({PATH: {"signed_out": true, "ended": 2}}),
        json!({}),
        steps,
    ) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    assert_eq!(count(&frames[0], "[data-sign-out-everywhere]"), 1, "{out}");
    assert!(shown(&frames[1]).iter().any(|t| t == QUESTION), "{out}");
    let sent = posts(&out);
    assert_eq!(
        sent.first().map(|r| r["url"].clone()),
        Some(json!(PATH)),
        "{out}"
    );
    assert_eq!(sent[0]["headers"]["X-CSRF-Token"], "c-1");
    assert!(
        sent.iter().any(|r| r["url"] == "/auth/logout"),
        "the page signs out: {out}"
    );
}

#[test]
fn cancel_sends_nothing() {
    let steps = json!([{"click": "[data-sign-out-everywhere]"}, {"click": "[data-cancel]"}]);
    let Some(out) = as_session(json!({}), json!({}), steps) else {
        return;
    };
    assert!(posts(&out).is_empty(), "{out}");
    assert_eq!(count(last(&out), "[data-sign-out-everywhere]"), 1, "{out}");
}

#[test]
fn a_refusal_shows_the_servers_reason_and_stays_signed_in() {
    let refused = json!({PATH: {"status": 403, "json": {"error": "not allowed"}}});
    let steps = json!([{"click": "[data-sign-out-everywhere]"}, {"click": "[data-confirm]"}]);
    let Some(out) = as_session(json!({}), refused, steps) else {
        return;
    };
    assert!(
        shown(last(&out)).iter().any(|t| t == "not allowed"),
        "{out}"
    );
    assert!(
        !posts(&out).iter().any(|r| r["url"] == "/auth/logout"),
        "{out}"
    );
}

#[test]
fn signed_in_with_the_token_alone_it_is_not_offered() {
    let Some(out) = run(json!({
        "url": "/settings", "token": "tok", "session": {"orq.token": "tok"}, "auth": {"passkeys": true, "signed_in": false},
        "responses": [machine_settings(false)], "steps": [], "selectors": SELECTORS
    })) else {
        return;
    };
    assert_eq!(count(last(&out), "[data-sign-out-everywhere]"), 0, "{out}");
    assert!(
        count(last(&out), "[data-sign-out]") >= 1,
        "Sign out is still there: {out}"
    );
}
