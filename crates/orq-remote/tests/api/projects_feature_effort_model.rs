//! The web's feature editor reads and saves a feature's implementer effort and model, as `orq feature add/edit
//! --effort --model` do: each is checked against the harness of the implementer a run would use, and one sent
//! empty is cleared.

use crate::support::{self, git_repo, plain_provider, setup_with_config, sha256, Setup};

use serde_json::{json, Value};

/// This machine's settings: actions allowed, and an implementer on claude.
const CONFIG: &str = r#"remote_actions = true

[models.opus]
harness = "claude"
model = "opus"

[roles]
implementer = "opus"
"#;

const LEDGER: &str = r#"[{"featureName":"f-one","status":"draft"}]"#;

fn send(s: &Setup, method: &str, path: &str, body: &str) -> (u16, Value) {
    support::send(&s.roots, &plain_provider(s), method, path, body.as_bytes())
}

#[test]
fn the_editor_reads_and_saves_the_effort_and_model_and_refuses_ones_the_implementer_does_not_take()
{
    let s = setup_with_config("effort-model", CONFIG);
    let alpha = git_repo(&s.scan, "alpha");
    let file = alpha.join(".tdd-features.json");
    std::fs::write(&file, LEDGER).unwrap();
    let version = || sha256(&std::fs::read(&file).unwrap());
    let entries = || serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap();
    let post = |path: &str, body: Value| send(&s, "POST", path, &body.to_string());
    let fields = || send(&s, "GET", "/api/projects/alpha/features/f-two/fields", "").1;

    let add = json!({"fields": {"name": "f-two", "effort": "high", "model": "opus"}, "version": version()});
    assert_eq!(
        post("/api/projects/alpha/features", add),
        (200, json!({"feature": "f-two"}))
    );
    assert_eq!(
        entries()[1],
        json!({"featureName": "f-two", "status": "draft", "effort": "high", "model": "opus"})
    );
    assert_eq!(fields()["fields"]["effort"], "high");
    assert_eq!(fields()["fields"]["model"], "opus");

    let edit =
        json!({"fields": {"effort": "max", "model": "claude-sonnet-4-5"}, "version": version()});
    assert_eq!(post("/api/projects/alpha/features/f-two", edit).0, 200);
    assert_eq!(entries()[1]["effort"], "max");
    assert_eq!(entries()[1]["model"], "claude-sonnet-4-5");

    let before = std::fs::read(&file).unwrap();
    let refused = |error: &str| (422, json!({"error": error}));
    let effort = json!({"fields": {"effort": "minimal"}, "version": version()});
    assert_eq!(
        post("/api/projects/alpha/features/f-two", effort),
        refused("minimal is not a thinking level claude takes")
    );
    let model = json!({"fields": {"name": "f-three", "model": "gpt-6"}, "version": version()});
    assert_eq!(
        post("/api/projects/alpha/features", model),
        refused("claude does not offer gpt-6")
    );
    assert_eq!(
        std::fs::read(&file).unwrap(),
        before,
        "a refusal writes nothing"
    );

    let cleared = json!({"fields": {"effort": "", "model": ""}, "version": version()});
    assert_eq!(post("/api/projects/alpha/features/f-two", cleared).0, 200);
    assert_eq!(
        entries()[1],
        json!({"featureName": "f-two", "status": "draft"})
    );
    assert_eq!(fields()["fields"]["effort"], Value::Null);
    assert_eq!(fields()["fields"]["model"], Value::Null);
}
