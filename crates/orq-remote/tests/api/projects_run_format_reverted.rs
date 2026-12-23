//! Files whose formatting orq undid after a session, outside its features' files, are named on the
//! run page: a `session.format_reverted` event carries each file (redacted) and nothing else of its
//! payload.

use crate::support::{self, git_repo, plain_provider, read_ok, setup, Setup};

use serde_json::{json, Value};

fn add_run(s: &Setup, run: &str, project: &str, events: &[(&str, Value)]) {
    support::add_run(s, run, project, Some("implement_and_review"), events);
}

fn ask(s: &Setup, path: &str) -> Value {
    read_ok(&s.roots, &plain_provider(s), path)
}

#[test]
fn a_format_reverted_event_lists_each_file_and_no_other_event_has_them() {
    let s = setup("format-reverted-shown");
    let alpha = git_repo(&s.scan, "alpha");
    let project = orq_git::project_id(&orq_git::resolve_project(&alpha).unwrap());
    let reverted = json!({"files": ["src/other.rs", 7, "src/ghp_0123456789abcdefghij0123.rs"], "stage": "implement_and_review", "secret": "token-0123"});
    add_run(
        &s,
        "r-1",
        &project,
        &[
            ("stage.started", json!({})),
            ("session.format_reverted", reverted),
            ("stage.completed", json!({"exit_code": 0})),
        ],
    );

    let page = ask(&s, "/api/projects/alpha/runs/r-1");

    let events = page["events"].as_array().unwrap();
    let event = events
        .iter()
        .find(|event| event["kind"] == "session.format_reverted")
        .unwrap();
    let files = event["format_reverted"].as_array().unwrap();
    assert_eq!(files.len(), 2, "{page}");
    assert_eq!(files[0], json!("src/other.rs"), "{page}");
    assert_eq!(files[1], json!("src/[REDACTED].rs"), "{page}");
    assert!(
        !page.to_string().contains("token-0123") && !page.to_string().contains("ghp_0123"),
        "{page}"
    );
    assert!(
        events
            .iter()
            .filter(|event| event["kind"] != "session.format_reverted")
            .all(|event| event.get("format_reverted").is_none()),
        "{page}"
    );
}
