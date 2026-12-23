//! Files a session changed outside its features' files are named on the run page: a
//! `session.undeclared_files` event carries each file (redacted) and nothing else of its payload.

use crate::support::{self, git_repo, plain_provider, read_ok, setup, Setup};

use serde_json::{json, Value};

fn add_run(s: &Setup, run: &str, project: &str, events: &[(&str, Value)]) {
    support::add_run(s, run, project, Some("implement_and_review"), events);
}

fn ask(s: &Setup, path: &str) -> Value {
    read_ok(&s.roots, &plain_provider(s), path)
}

#[test]
fn an_undeclared_files_event_lists_each_file_and_no_other_event_has_them() {
    let s = setup("undeclared-files-shown");
    let alpha = git_repo(&s.scan, "alpha");
    let project = orq_git::project_id(&orq_git::resolve_project(&alpha).unwrap());
    let undeclared = json!({"files": ["src/other.rs", 7, "notes/ghp_0123456789abcdefghij0123.txt"], "stage": "implement_and_review", "secret": "token-0123"});
    add_run(
        &s,
        "r-1",
        &project,
        &[
            ("stage.started", json!({})),
            ("session.undeclared_files", undeclared),
            ("stage.completed", json!({"exit_code": 0})),
        ],
    );

    let page = ask(&s, "/api/projects/alpha/runs/r-1");

    let events = page["events"].as_array().unwrap();
    let event = events
        .iter()
        .find(|event| event["kind"] == "session.undeclared_files")
        .unwrap();
    let files = event["undeclared_files"].as_array().unwrap();
    assert_eq!(files.len(), 2, "{page}");
    assert_eq!(files[0], json!("src/other.rs"), "{page}");
    assert_eq!(files[1], json!("notes/[REDACTED].txt"), "{page}");
    assert!(
        !page.to_string().contains("token-0123") && !page.to_string().contains("ghp_0123"),
        "{page}"
    );
    assert!(
        events
            .iter()
            .filter(|event| event["kind"] != "session.undeclared_files")
            .all(|event| event.get("undeclared_files").is_none()),
        "{page}"
    );
}
