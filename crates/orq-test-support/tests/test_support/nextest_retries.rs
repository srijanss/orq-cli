//! orq's `.config/nextest.toml` retries a failing test once: a race that passes on its retry does not
//! fail the gate, and nextest prints it as `FLAKY 2/2`, which the gate records as a flaky test. A test
//! that fails both times still fails the run.

use std::path::{Path, PathBuf};

/// The probe: under nextest with `ORQ_FLAKY_PROBE` set, it appends its attempt number to the file
/// `ORQ_FLAKY_PROBE_LOG` names (when set), then fails on its first attempt (`first`) or on every
/// attempt (`always`). Anywhere else it passes straight away.
#[test]
fn flaky_probe_fails_only_on_its_first_attempt() {
    let Ok(mode) = std::env::var("ORQ_FLAKY_PROBE") else {
        return;
    };
    let attempt = std::env::var("NEXTEST_ATTEMPT").unwrap_or_default();
    if let Some(log) = std::env::var_os("ORQ_FLAKY_PROBE_LOG") {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .unwrap();
        writeln!(file, "{attempt}").unwrap();
    }
    assert!(mode != "always", "the probe fails on every attempt");
    assert_ne!(attempt, "1", "the probe's first attempt fails");
}

/// Runs the probe under nextest with orq's config, in `mode`, logging its attempts to `log` when given.
fn run_probe(mode: &str, log: Option<&Path>) -> (bool, String) {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = std::process::Command::new(&cargo);
    command
        .args([
            "nextest",
            "run",
            "-p",
            "orq-test-support",
            "--test",
            "test_support",
            "--no-tests=fail",
            "-E",
            "test(=nextest_retries::flaky_probe_fails_only_on_its_first_attempt)",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("ORQ_FLAKY_PROBE", mode);
    if let Some(log) = log {
        command.env("ORQ_FLAKY_PROBE_LOG", log);
    }
    let probe = command.output().unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&probe.stdout),
        String::from_utf8_lossy(&probe.stderr)
    );
    (probe.status.success(), said)
}

#[test]
fn orq_nextest_config_retries_a_failing_test_once_and_reports_it_flaky() {
    if std::env::var_os("ORQ_FLAKY_PROBE").is_some() {
        return;
    }
    let (passed, said) = run_probe("first", None);
    assert!(
        passed,
        "a test that passes on its retry does not fail the run: {said}"
    );
    assert!(
        said.contains("FLAKY 2/2"),
        "nextest names the test that needed its retry: {said}"
    );
}

#[test]
fn a_test_that_fails_both_attempts_fails_the_run_after_exactly_two_attempts() {
    if std::env::var_os("ORQ_FLAKY_PROBE").is_some() {
        return;
    }
    let log: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("flaky-probe-always-{}.log", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let (passed, said) = run_probe("always", Some(&log));
    let attempts = std::fs::read_to_string(&log).unwrap_or_default();
    let _ = std::fs::remove_file(&log);
    assert!(
        !passed,
        "a test that fails both times fails the run: {said}"
    );
    assert_eq!(
        attempts.lines().collect::<Vec<_>>(),
        ["1", "2"],
        "one try and exactly one retry: {said}"
    );
}
