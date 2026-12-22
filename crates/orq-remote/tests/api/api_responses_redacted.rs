//! Every web response leaves out tokens, headers, session transcripts and local credential
//! paths: one fixture holds a secret of each kind and every GET endpoint is read.

use crate::support::{git_repo, plain_provider, project_id, send, setup};

use orq_orchestrator::{Event, RunRecord, RunStore};
use serde_json::{json, Value};

const BEARER: &str = "Authorization: Bearer abcdefghijklmnop12345";
const GITHUB: &str = "ghp_abcdefghijklmnopqrstuvwx";

#[test]
fn no_endpoint_returns_a_token_a_header_a_transcript_or_a_credential_path() {
    let s = setup("redacted");
    let roots = &s.roots;
    let alpha = git_repo(&s.scan, "alpha");
    let id = project_id(&alpha);
    let store = RunStore::new(&roots.state);
    store
        .create(&RunRecord {
            run_id: "r1".into(),
            project_id: id,
            feature_id: "f1".into(),
            remote: format!("https://user:{GITHUB}@example.com/x.git"),
            provider: String::new(),
            target_branch: "main".into(),
            base_sha: "a".repeat(40),
            branch: "orq/r1".into(),
            worktree: roots.config.join("worktree"),
            repository: String::new(),
            profiles: Default::default(),
            delivery: Default::default(),
        })
        .unwrap();
    let payload = json!({"header": BEARER, "note": format!("GITHUB_TOKEN={GITHUB}"), "token": "plainsecretvalue987", "path": roots.config.join("remote-token"), "transcript": "session transcript line"});
    let event = Event {
        schema_version: 1,
        event_id: "r1-0".into(),
        run_id: "r1".into(),
        project_id: String::new(),
        feature_id: "f1".into(),
        kind: "run.started".into(),
        stage: None,
        attempt: 1,
        occurred_at: "2026-11-01T10:00:00Z".into(),
        payload,
    };
    store.append_event(&event).unwrap();
    let second = Event {
        event_id: "r1-1".into(),
        kind: "gate.passed".into(),
        payload: json!({"transcript": "session transcript line"}),
        ..event.clone()
    };
    store.append_event(&second).unwrap();
    let logs = roots.state.join("logs/r1");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(
        logs.join("gate.log"),
        format!("{BEARER}\nGITHUB_TOKEN={GITHUB}\n"),
    )
    .unwrap();
    std::fs::write(alpha.join(".tdd-features.json"), json!([{"featureName": "f1", "description": format!("uses {GITHUB}"), "status": "draft"}, {"featureName": "f2", "dependsOn": [format!("after-{GITHUB}")], "status": format!("odd-{GITHUB}"), "recordedAt": format!("at-{GITHUB}")}]).to_string()).unwrap();

    let provider = plain_provider(&s);
    // Each endpoint with the status it must answer and a value proving it returned real content.
    let expected: [(&str, &str); 10] = [
        ("/api/projects", "\"alpha\""),
        ("/api/projects/alpha/features", "\"f1\""),
        ("/api/projects/alpha/runs", "\"r1\""),
        ("/api/projects/alpha/runs/r1", "\"run.started\""),
        ("/api/projects/alpha/runs/r1/after/r1-0", "\"gate.passed\""),
        ("/api/projects/alpha/runs/r1/logs", "\"gate.log\""),
        ("/api/projects/alpha/runs/r1/logs/gate.log", "[REDACTED]"),
        ("/api/settings", "\"settings\""),
        ("/api/reviews", "\"reviews\""),
        ("/api/projects/alpha/reviews", "\"reviews\""),
    ];
    let forbidden = [
        "abcdefghijklmnop12345",
        GITHUB,
        "plainsecretvalue987",
        "session transcript line",
        "Bearer a",
        "remote-token",
        "passkeys",
        &roots.config.display().to_string(),
    ];
    for (path, content) in expected {
        let (status, body) = send(roots, &provider, "GET", path, b"");
        let text: String = serde_json::to_string::<Value>(&body).unwrap();
        assert_eq!(
            status, 200,
            "{path} must succeed so the leak check is not vacuous: {text}"
        );
        assert!(
            text.contains(content),
            "{path} returned no {content}: {text}"
        );
        for secret in &forbidden {
            assert!(!text.contains(secret), "{path} leaks {secret}: {text}");
        }
    }
}
