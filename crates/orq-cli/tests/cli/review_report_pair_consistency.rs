use orq_test_support::GitFixture;

use crate::review_report_cli::Sandbox;
use crate::support::head_of;

#[test]
fn a_failed_rebuild_leaves_the_published_pair_unchanged() {
    let sandbox = Sandbox::new("orq-review-pair", "rebuild");
    let fixture = GitFixture::new();
    let head = head_of(fixture.root());
    assert!(sandbox
        .build("run-8", fixture.root(), "first", &head, &[])
        .status
        .success());
    let dir = sandbox.report_dir("run-8", &head);
    let markdown_before = std::fs::read_to_string(dir.join("review.md")).unwrap();

    // Make publishing the JSON fail after the Markdown has been written.
    std::fs::remove_file(dir.join("review.json")).unwrap();
    std::fs::create_dir_all(dir.join("review.json").join("occupied")).unwrap();

    let failed = sandbox.build("run-8", fixture.root(), "second", &head, &[]);
    assert!(!failed.status.success());
    assert_eq!(
        std::fs::read_to_string(dir.join("review.md")).unwrap(),
        markdown_before
    );
}

#[test]
fn a_failed_first_build_leaves_no_markdown_behind() {
    let sandbox = Sandbox::new("orq-review-pair", "first");
    let fixture = GitFixture::new();
    let head = head_of(fixture.root());
    let dir = sandbox.report_dir("run-9", &head);
    std::fs::create_dir_all(dir.join("review.json").join("occupied")).unwrap();

    let failed = sandbox.build("run-9", fixture.root(), "first", &head, &[]);
    assert!(!failed.status.success());
    assert!(!dir.join("review.md").exists());
}
