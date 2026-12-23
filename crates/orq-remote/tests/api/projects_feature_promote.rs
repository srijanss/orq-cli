//! Promoting a feature from the web goes through the ledger's own promote, the way the popup's Promote does:
//! a draft becomes pending under the ledger's lock, and anything else is refused in the CLI's words.

use crate::support::{git_repo, plain_provider, send, setup_with_actions as setup, Setup};

use std::path::Path;

use serde_json::{json, Value};

fn promote(s: &Setup, project: &str, feature: &str) -> (u16, Value) {
    let path = format!("/api/projects/{project}/features/{feature}/promote");
    send(&s.roots, &plain_provider(s), "POST", &path, b"")
}

fn statuses(repo: &Path) -> Vec<(String, String)> {
    let ledger: Value =
        serde_json::from_str(&std::fs::read_to_string(repo.join(".tdd-features.json")).unwrap())
            .unwrap();
    ledger
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["featureName"].as_str().unwrap().to_string(),
                e["status"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn a_draft_becomes_pending_and_any_other_feature_is_refused_in_the_clis_words() {
    let s = setup("promote");
    let alpha = git_repo(&s.scan, "alpha");
    let beta = git_repo(&s.scan, "beta");
    std::fs::write(alpha.join(".tdd-features.json"), r#"[{"featureName":"f-draft","status":"draft"},{"featureName":"f-done","status":"completed"},{"featureName":"f-odd","status":"someday"}]"#).unwrap();

    assert_eq!(
        promote(&s, "alpha", "f-draft"),
        (200, json!({"feature": "f-draft", "status": "pending"}))
    );
    assert_eq!(
        statuses(&alpha)[0],
        ("f-draft".to_string(), "pending".to_string())
    );
    assert_eq!(
        promote(&s, "alpha", "f-draft"),
        (
            409,
            json!({"error": "feature f-draft: Pending to Pending is not allowed"})
        )
    );
    assert_eq!(
        promote(&s, "alpha", "f-done"),
        (
            409,
            json!({"error": "feature f-done: Completed to Pending is not allowed"})
        )
    );
    assert_eq!(
        promote(&s, "alpha", "f-odd"),
        (
            409,
            json!({"error": "feature f-odd has unrecognised status \"someday\" and is left alone"})
        )
    );
    assert_eq!(
        statuses(&alpha)[1..],
        [
            ("f-done".to_string(), "completed".to_string()),
            ("f-odd".to_string(), "someday".to_string())
        ]
    );

    // A feature, project or ledger that is not there is not found.
    assert_eq!(promote(&s, "alpha", "f-none").0, 404);
    assert_eq!(promote(&s, "beta", "f-draft").0, 404, "beta has no ledger");
    assert_eq!(promote(&s, "gamma", "f-draft").0, 404);
    assert!(!beta.join(".tdd-features.json").exists());

    // A ledger that cannot be read is this machine's problem; the caller is only told it failed.
    std::fs::write(beta.join(".tdd-features.json"), "not json").unwrap();
    assert_eq!(
        promote(&s, "beta", "f-draft"),
        (500, json!({"error": "the feature could not be promoted"}))
    );
}
