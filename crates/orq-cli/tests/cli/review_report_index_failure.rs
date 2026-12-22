use std::path::Path;

use orq_test_support::GitFixture;

use crate::review_report_cli::Sandbox;
use crate::support::head_of;

fn reject_inserts(db: &Path) {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.execute_batch("CREATE TRIGGER no_inserts BEFORE INSERT ON reviews BEGIN SELECT RAISE(ABORT, 'index unavailable'); END;").unwrap();
}

#[test]
fn an_indexing_failure_on_rebuild_keeps_the_published_report_unchanged() {
    let sandbox = Sandbox::new("orq-review-index", "rebuild");
    let fixture = GitFixture::new();
    let head = head_of(fixture.root());
    assert!(sandbox
        .build("run-10", fixture.root(), "first", &head, &[])
        .status
        .success());
    let dir = sandbox.report_dir("run-10", &head);
    let json_before = std::fs::read(dir.join("review.json")).unwrap();
    let markdown_before = std::fs::read(dir.join("review.md")).unwrap();
    let shown_before = sandbox.orq(&["review", "show", "run-10"]);

    reject_inserts(&sandbox.data().join("orq.db"));
    let failed = sandbox.build("run-10", fixture.root(), "second", &head, &[]);

    assert!(!failed.status.success());
    assert_eq!(std::fs::read(dir.join("review.json")).unwrap(), json_before);
    assert_eq!(
        std::fs::read(dir.join("review.md")).unwrap(),
        markdown_before
    );
    assert_eq!(
        sandbox.orq(&["review", "show", "run-10"]).stdout,
        shown_before.stdout
    );
}

#[test]
fn an_indexing_failure_on_a_first_build_publishes_nothing() {
    let sandbox = Sandbox::new("orq-review-index", "first");
    let fixture = GitFixture::new();
    let head = head_of(fixture.root());
    // Create the database, then make it refuse the index insert.
    assert!(sandbox
        .orq(&["review", "show", "run-11"])
        .status
        .code()
        .is_some());
    reject_inserts(&sandbox.data().join("orq.db"));

    let failed = sandbox.build("run-11", fixture.root(), "first", &head, &[]);

    assert!(!failed.status.success());
    let dir = sandbox.report_dir("run-11", &head);
    assert!(!dir.join("review.json").exists());
    assert!(!dir.join("review.md").exists());
}
