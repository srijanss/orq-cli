use std::time::Duration;

use orq_core::test_timing::shortened;

#[test]
fn a_zero_does_not_turn_a_wait_off() {
    const NAME: &str = "ORQ_TEST_TIMING_ZERO_MS";
    // curl, for one, reads a time limit of zero as no limit at all.
    if orq_test_support::in_own_process_with_env(
        "test_timing::a_zero_does_not_turn_a_wait_off",
        &[(NAME, "0".as_ref())],
    ) {
        return;
    }

    let default = Duration::from_secs(10);

    assert_eq!(shortened(NAME, default), default);
}
