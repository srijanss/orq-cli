use orq_core::review_lifecycle::ReviewLifecycle;
use orq_core::store::Store;
use orq_test_support::{git, GitFixture};

use crate::review_report_cli::{commit, passing, Sandbox};
use crate::support::{head_of, stderr};

const INPUT: &str = r#"{"schema_version":1,"head_sha":"HEAD","rounds":[{"findings":[
{"id":"a","severity":"high","file":"src/auth/login.rs","line":1,"category":"security","claim":"x","status":"open","verdict":"CONFIRMED"},
{"id":"b","severity":"low","file":"README.md","line":1,"category":"bugs","claim":"y","status":"open"}]}]}"#;

/// Builds a current report; the stored provider review (if any) is saved before the second build.
fn build(tag: &str, provider_review: Option<(&str, &str)>) -> (serde_json::Value, String) {
    let sandbox = Sandbox::new("orq-permalinks", tag);
    let fixture = GitFixture::new();
    let base = head_of(fixture.root());
    std::fs::create_dir_all(fixture.root().join("src/auth")).unwrap();
    std::fs::write(fixture.root().join("src/auth/login.rs"), "fn x() {}\n").unwrap();
    // The commit deletes README.md, so it is a changed file that is absent from the reviewed tree.
    git(fixture.root(), &["rm", "--quiet", "README.md"]);
    let head = commit(fixture.root(), "auth");
    // Present again in the working tree, but not in the reviewed commit.
    std::fs::write(fixture.root().join("README.md"), "back\n").unwrap();

    sandbox.write_run_file("run-1", "tests.json", &passing(&head));
    let input = sandbox.home.join("review-input.json");
    std::fs::write(&input, INPUT.replace("HEAD", &head)).unwrap();
    let review = ["--review-input", input.to_str().unwrap()];
    let build = || sandbox.build("run-1", fixture.root(), "feat", &base, &review);

    assert!(build().status.success());
    if let Some((provider, url)) = provider_review {
        let store = Store::open(&sandbox.data().join("orq.db")).unwrap();
        store
            .save_lifecycle(
                "run-1",
                &ReviewLifecycle::associate(provider, "12", url, &head),
            )
            .unwrap();
    }
    let out = build();
    assert!(out.status.success(), "{}", stderr(&out));
    let shown = sandbox.orq(&["review", "show", "run-1", "--json"]);
    (serde_json::from_slice(&shown.stdout).unwrap(), head)
}

#[test]
fn a_file_in_the_reviewed_commit_links_and_one_only_in_the_working_tree_does_not() {
    let (value, head) = build(
        "linked",
        Some(("github", "https://github.example/o/r/pull/12")),
    );
    assert_eq!(value["status"], "current", "{value}");
    assert_eq!(
        value["file_risks"]["files"][0]["link"],
        format!("https://github.example/o/r/blob/{head}/src/auth/login.rs")
    );
    assert_eq!(
        value["risks"][0]["link"],
        format!("https://github.example/o/r/blob/{head}/src/auth/login.rs#L1")
    );
    assert!(value["risks"][1]["link"].is_null());
    assert!(value["risks"][1]["link_reason"]
        .as_str()
        .unwrap()
        .contains("cannot be linked"));
}

#[test]
fn without_a_stored_provider_review_the_report_builds_with_no_links_and_a_reason() {
    let (value, _) = build("unlinked", None);
    assert!(value["file_risks"]["files"][0]["link"].is_null());
    assert!(value["file_risks"]["files"][0]["link_reason"]
        .as_str()
        .unwrap()
        .contains("no provider review"));
}
