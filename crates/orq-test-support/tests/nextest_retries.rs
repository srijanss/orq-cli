//! orq's `.config/nextest.toml` retries a failing test once: a race that passes on its retry does not
//! fail the gate, and nextest prints it as `FLAKY 2/2`, which the gate records as a flaky test.

/// The probe: under nextest with `ORQ_FLAKY_PROBE` set, it fails on its first attempt and passes on
/// any later one. Anywhere else it passes straight away.
#[test]
fn flaky_probe_fails_only_on_its_first_attempt() {
    if std::env::var_os("ORQ_FLAKY_PROBE").is_none() {
        return;
    }
    assert_ne!(std::env::var("NEXTEST_ATTEMPT").as_deref(), Ok("1"), "the probe's first attempt fails");
}

#[test]
fn orq_nextest_config_retries_a_failing_test_once_and_reports_it_flaky() {
    if std::env::var_os("ORQ_FLAKY_PROBE").is_some() {
        return;
    }
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let probe = std::process::Command::new(&cargo)
        .args(["nextest", "run", "-p", "orq-test-support", "--test", "nextest_retries", "--no-tests=fail", "-E", "test(=flaky_probe_fails_only_on_its_first_attempt)"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("ORQ_FLAKY_PROBE", "1")
        .output()
        .unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&probe.stdout), String::from_utf8_lossy(&probe.stderr));
    assert!(probe.status.success(), "a test that passes on its retry does not fail the run: {said}");
    assert!(said.contains("FLAKY 2/2"), "nextest names the test that needed its retry: {said}");
}
