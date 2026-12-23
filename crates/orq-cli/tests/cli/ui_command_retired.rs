use crate::removed_parts::orq;
use crate::support::text;

#[test]
fn orq_ui_is_an_unknown_command_with_a_usage_error_that_no_longer_lists_it() {
    for args in [&["ui"][..], &["ui", "--snapshot"][..]] {
        let output = orq(args);

        assert!(!output.status.success(), "orq {args:?} should fail");
        assert!(output.stdout.is_empty(), "stdout: {}", text(&output.stdout));
        let stderr = text(&output.stderr);
        assert!(
            stderr.starts_with("usage: orq "),
            "expected the usage error, got: {stderr}"
        );
        assert!(
            !stderr.contains("orq ui"),
            "usage still lists orq ui: {stderr}"
        );
    }
}
