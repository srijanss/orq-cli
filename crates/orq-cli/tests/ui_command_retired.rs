fn orq(args: &[&str]) -> std::process::Output {
    let mut command = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"));
    command.args(args);
    command.env_remove("HERDR_ACTIVE_PANE_CWD");
    command.output().unwrap()
}

#[test]
fn orq_ui_is_an_unknown_command_with_a_usage_error_that_no_longer_lists_it() {
    for args in [&["ui"][..], &["ui", "--snapshot"][..]] {
        let output = orq(args);

        assert!(!output.status.success(), "orq {args:?} should fail");
        assert!(
            output.stdout.is_empty(),
            "stdout: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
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
