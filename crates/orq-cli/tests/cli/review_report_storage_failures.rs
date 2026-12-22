use orq_test_support::GitFixture;

use crate::review_report_cli::Sandbox;
use crate::support::{head_of, stderr};

#[test]
fn a_failed_markdown_write_publishes_nothing_and_a_retry_succeeds() {
    let sandbox = Sandbox::new("orq-review-fail", "md");
    let fixture = GitFixture::new();
    let head = head_of(fixture.root());
    let blocker = sandbox.report_dir("run-6", &head).join("review.md");
    std::fs::create_dir_all(blocker.join("occupied")).unwrap();

    let failed = sandbox.build("run-6", fixture.root(), "feat", &head, &[]);
    assert!(!failed.status.success());
    assert!(
        stderr(&failed).contains("readable report"),
        "{}",
        stderr(&failed)
    );
    let shown = sandbox.orq(&["review", "show", "run-6"]);
    assert!(!shown.status.success());
    assert!(
        stderr(&shown).contains("no review report"),
        "{}",
        stderr(&shown)
    );
    assert!(!sandbox
        .report_dir("run-6", &head)
        .join("review.json")
        .exists());

    std::fs::remove_dir_all(&blocker).unwrap();
    let retried = sandbox.build("run-6", fixture.root(), "feat", &head, &[]);
    assert!(retried.status.success(), "{}", stderr(&retried));
    assert!(sandbox.orq(&["review", "show", "run-6"]).status.success());
}

#[test]
fn a_corrupt_stored_report_is_a_clear_error_in_both_formats() {
    let sandbox = Sandbox::new("orq-review-fail", "corrupt");
    let fixture = GitFixture::new();
    let head = head_of(fixture.root());
    assert!(sandbox
        .build("run-7", fixture.root(), "feat", &head, &[])
        .status
        .success());
    std::fs::write(
        sandbox.report_dir("run-7", &head).join("review.json"),
        "{ not json",
    )
    .unwrap();

    for extra in [&[][..], &["--json"][..]] {
        let mut args = vec!["review", "show", "run-7"];
        args.extend_from_slice(extra);
        let shown = sandbox.orq(&args);
        assert!(!shown.status.success());
        assert!(
            stderr(&shown).contains("unreadable") && stderr(&shown).contains("run-7"),
            "{}",
            stderr(&shown)
        );
        assert!(shown.stdout.is_empty());
    }
}
