//! Parts removed to keep orq minimal answer like anything orq does not know: a removed command
//! prints the usage, which no longer lists it.

fn orq(args: &[&str]) -> std::process::Output {
    let mut command = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"));
    command.args(args);
    command.env_remove("HERDR_ACTIVE_PANE_CWD");
    command.output().unwrap()
}

#[test]
fn orq_review_backfill_prints_the_usage_like_an_unknown_command() {
    let unknown = orq(&["review", "no-such-command"]);
    let output = orq(&["review", "backfill"]);

    assert_eq!(output.status.code(), Some(2));
    assert!(
        output.stdout.is_empty(),
        "stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr,
        String::from_utf8_lossy(&unknown.stderr),
        "the same usage as an unknown command"
    );
    assert!(stderr.starts_with("usage: orq "), "{stderr}");
    assert!(!stderr.contains("orq review backfill"), "{stderr}");
}
