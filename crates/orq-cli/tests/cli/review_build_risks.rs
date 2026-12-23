use orq_test_support::GitFixture;

use crate::review_report_cli::{commit, Sandbox};
use crate::support::{head_of, stderr, text};

/// Build a report for a change that touches an auth file, with the given review input text.
fn built(tag: &str, review_input: &str) -> (Sandbox, serde_json::Value, String) {
    let sandbox = Sandbox::new("orq-build-risks", tag);
    let fixture = GitFixture::new();
    let base = head_of(fixture.root());
    std::fs::create_dir_all(fixture.root().join("src/auth")).unwrap();
    std::fs::write(fixture.root().join("src/auth/login.rs"), "fn x() {}\n").unwrap();
    commit(fixture.root(), "auth");
    let input = sandbox.home.join("review-input.json");
    std::fs::write(&input, review_input).unwrap();
    let out = sandbox.build(
        "run-1",
        fixture.root(),
        "feat",
        &base,
        &["--review-input", input.to_str().unwrap()],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let json = sandbox.orq(&["review", "show", "run-1", "--json"]);
    let shown = sandbox.orq(&["review", "show", "run-1"]);
    let value = serde_json::from_slice(&json.stdout).unwrap();
    (sandbox, value, text(&shown.stdout))
}

#[test]
fn imported_findings_become_risks_and_the_changed_files_are_ranked() {
    let (_s, value, text) = built(
        "ok",
        r#"{"schema_version":1,"rounds":[{"findings":[{"id":"a","severity":"high","file":"src/auth/login.rs","line":1,"category":"security","claim":"token logged","status":"open","verdict":"CONFIRMED"}]}]}"#,
    );
    assert_eq!(value["risks"][0]["id"], "a");
    assert_eq!(value["risks"][0]["standing"], "confirmed");
    assert_eq!(value["file_risks"]["files"][0]["path"], "src/auth/login.rs");
    assert_eq!(value["file_risks"]["files"][0]["level"], "high");
    assert!(
        text.contains("token logged") && text.contains("Files needing attention"),
        "{text}"
    );
    assert!(!text.contains("No findings are recorded"), "{text}");
}

#[test]
fn unreadable_findings_are_a_named_gap_not_a_clean_report() {
    let (_s, value, text) = built(
        "bad",
        r#"{"schema_version":1,"rounds":[{"findings":[{"claim":"no id"}]}]}"#,
    );
    assert_eq!(value["status"], "incomplete");
    assert!(
        value["gaps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g.as_str().unwrap().contains("findings")),
        "{value}"
    );
    assert!(text.contains("findings"), "{text}");
}
