//! A device whose passkey cannot sign in is never locked out: the sign-in page always offers the
//! access token as a secondary way in, and its error lines read as errors.

use crate::web_deps;

// The tests sit in a module named after the file so a run filtered by that name finds them.
mod web_signin_token_fallback {
    use super::web_deps;
    use serde_json::{json, Value};
    use std::process::Command;

    const TOKEN: &str = "typed-token-0123456789abcdef0123456789";
    const TOKEN_OPTION: &str = "button.token-instead";

    fn run_with(scenario: Value) -> Option<Value> {
        if !web_deps::ready() {
            return None;
        }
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

    fn shown(frame: &Value) -> String {
        frame["settled"]["texts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.as_str())
            .collect::<Vec<_>>()
            .join(" | ")
    }

    fn buttons(frame: &Value) -> Vec<String> {
        frame["settled"]["buttons"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.as_str())
            .map(String::from)
            .collect()
    }

    fn inputs(frame: &Value) -> usize {
        frame["settled"]["inputs"].as_array().unwrap().len()
    }

    fn inbox() -> Value {
        json!({"status": 200, "json": {"reviews": [{"run_id": "run-1", "feature": "alpha", "status": "approved", "stale": false}]}})
    }

    #[test]
    fn with_passkeys_enrolled_the_page_offers_the_token_and_pressing_it_shows_the_token_field() {
        let scenario = json!({
            "url": "/reviews", "token": TOKEN, "auth": {"passkeys": true, "signed_in": false}, "webauthn": {"secure": true, "api": true},
            "responses": [inbox()], "steps": [{"click": TOKEN_OPTION}, {"submit": TOKEN}]
        });
        let Some(out) = run_with(scenario) else {
            return;
        };
        let first = &out["frames"][0];
        assert!(
            buttons(first)
                .iter()
                .any(|b| b.contains("Sign in with a passkey")),
            "{out}"
        );
        assert!(
            buttons(first)
                .iter()
                .any(|b| b == "Use the access token instead"),
            "{out}"
        );
        assert_eq!(
            inputs(first),
            0,
            "no token field before it is asked for: {out}"
        );
        assert_eq!(
            inputs(&out["frames"][1]),
            1,
            "pressing it shows the token field: {out}"
        );
        assert!(
            shown(&out["frames"][2]).contains("alpha"),
            "signed in with the token: {out}"
        );
    }

    const FAILED: &str = "Could not sign in with a passkey.";

    fn failed_passkey(steps: Value) -> Option<Value> {
        run_with(json!({
            "url": "/reviews", "token": TOKEN, "auth": {"passkeys": true, "signed_in": false},
            "webauthn": {"secure": true, "api": true, "cancel": true},
            "responses": [inbox()], "steps": steps
        }))
    }

    #[test]
    fn a_failed_passkey_sign_in_shows_the_failure_and_the_token_option_and_keeps_the_note_by_the_token_field(
    ) {
        let Some(out) = failed_passkey(
            json!([{"click": "button"}, {"click": TOKEN_OPTION}, {"submit": TOKEN}]),
        ) else {
            return;
        };
        let failed = &out["frames"][1];
        assert!(shown(failed).contains(FAILED), "{out}");
        assert!(
            buttons(failed)
                .iter()
                .any(|b| b == "Use the access token instead"),
            "the token option: {out}"
        );
        assert!(
            buttons(failed)
                .iter()
                .any(|b| b.contains("Sign in with a passkey")),
            "retry is still possible: {out}"
        );
        let asked = &out["frames"][2];
        assert_eq!(inputs(asked), 1, "the token field: {out}");
        assert!(
            shown(asked).contains(FAILED),
            "the failure note stays by the token field: {out}"
        );
        assert!(
            shown(&out["frames"][3]).contains("alpha"),
            "signed in with the token: {out}"
        );
    }

    const ALERTS: &str = ".signin [role=alert]";
    const PLAIN_ALERTS: &str = ".signin [role=alert]:not(.error-text)";

    fn css() -> String {
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/web/app.css"))
            .unwrap()
            .to_lowercase()
    }

    #[test]
    fn the_sign_in_alerts_carry_the_error_style() {
        let css = css();
        let rule_start = css.find("\n.error-text {").expect("an .error-text rule");
        let rule = css[rule_start..].split('}').next().unwrap();
        assert!(rule.contains("color: var(--status-failed)"), "{rule}");

        let Some(failed) = run_with(json!({
            "url": "/reviews", "token": TOKEN, "auth": {"passkeys": true, "signed_in": false},
            "webauthn": {"secure": true, "api": true, "cancel": true},
            "responses": [], "steps": [{"click": "button"}, {"click": TOKEN_OPTION}], "selectors": [ALERTS, PLAIN_ALERTS]
        })) else {
            return;
        };
        for frame in [&failed["frames"][1], &failed["frames"][2]] {
            assert!(shown(frame).contains(FAILED), "{failed}");
            assert_eq!(
                frame["settled"]["matches"][ALERTS], 2,
                "the failure note and the token message: {failed}"
            );
            assert_eq!(
                frame["settled"]["matches"][PLAIN_ALERTS], 0,
                "every alert is red: {failed}"
            );
        }

        let Some(unreachable) = run_with(json!({
            "url": "/dashboard", "token": TOKEN, "webauthn": {"secure": true, "api": true},
            "auth_failures": {"/auth/status": "reject"}, "responses": [], "steps": [], "selectors": [ALERTS, PLAIN_ALERTS]
        })) else {
            return;
        };
        let frame = &unreachable["frames"][0];
        assert!(shown(frame).contains("Can't reach orq"), "{unreachable}");
        assert_eq!(frame["settled"]["matches"][ALERTS], 1, "{unreachable}");
        assert_eq!(
            frame["settled"]["matches"][PLAIN_ALERTS], 0,
            "{unreachable}"
        );
    }
}
