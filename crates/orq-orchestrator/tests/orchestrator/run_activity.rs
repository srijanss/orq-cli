use std::time::Duration;

use orq_orchestrator::{
    activity_line, expected_to_move, newest_log_tail, run_activity, Event, LogTail, RunPhase,
};

use crate::support::{self, run_record, scratch};

fn event(kind: &str, stage: Option<&str>) -> Event {
    Event {
        stage: stage.map(str::to_string),
        ..support::event(&run_record("COM-02", "/w"), kind, serde_json::json!({}))
    }
}

fn tail(line: &str, quiet_secs: u64) -> LogTail {
    LogTail {
        size: 120,
        quiet_for: Duration::from_secs(quiet_secs),
        last_line: Some(line.to_string()),
        tests: None,
    }
}

const STUCK_AFTER: Duration = Duration::from_secs(300);

#[test]
fn a_running_stage_shows_its_name_and_the_last_line_of_output() {
    let events = [event("stage.started", Some("verify"))];

    let activity = run_activity(&events, Some(&tail("running tests", 3)), STUCK_AFTER);

    assert_eq!(activity.phase, RunPhase::Running);
    assert_eq!(activity.stage.as_deref(), Some("verify"));
    assert_eq!(activity.last_output.as_deref(), Some("running tests"));
    assert!(!activity.may_be_stuck);
}

#[test]
fn a_running_stage_silent_for_too_long_may_be_stuck() {
    let events = [event("stage.started", Some("verify"))];

    let activity = run_activity(&events, Some(&tail("running tests", 301)), STUCK_AFTER);

    assert!(activity.may_be_stuck);
}

#[test]
fn between_stages_the_run_is_never_stuck_and_names_no_finished_stage() {
    let events = [
        event("stage.started", Some("implement_and_review")),
        event("stage.completed", Some("implement_and_review")),
    ];

    let activity = run_activity(
        &events,
        Some(&tail("old implement output", 9999)),
        STUCK_AFTER,
    );

    assert_eq!(activity.phase, RunPhase::Running);
    assert!(
        !activity.may_be_stuck,
        "nothing runs between stages, so nothing can be stuck"
    );
    assert_eq!(activity.stage, None, "a finished stage is not repeated");
}

#[test]
fn a_run_is_expected_to_move_unless_it_ended_or_waits_for_a_person_or_ci() {
    let ended = |ending: &str| {
        let payload = serde_json::json!({ "ending": ending });
        support::event(&run_record("COM-02", "/w"), "run.completed", payload)
    };
    let launched_as = |pid: u32| {
        let payload = serde_json::json!({ "pid": pid });
        support::event(&run_record("COM-02", "/w"), "run.launched", payload)
    };
    let alive = |pid: u32, _: Option<u64>| pid == 1;
    let launched = launched_as(1);
    let gone = launched_as(2);
    let working = event("stage.started", Some("implement"));
    let ci = event("stage.started", Some("ci"));
    let asked = event("run.needs_input", None);
    let cases = [
        ("working", vec![working.clone()], true),
        (
            "between stages",
            vec![working.clone(), event("stage.completed", Some("implement"))],
            true,
        ),
        (
            "asked to pause, still working",
            vec![working.clone(), event("run.pause_requested", None)],
            true,
        ),
        (
            "fixing a failed stage",
            vec![launched.clone(), event("stage.failed", Some("verify"))],
            true,
        ),
        (
            "its live process waiting for CI",
            vec![launched, ci.clone()],
            false,
        ),
        (
            "waiting for CI with its process gone, and the time limit with it",
            vec![gone, ci.clone()],
            true,
        ),
        (
            "asked a person",
            vec![working.clone(), asked.clone()],
            false,
        ),
        (
            "answered",
            vec![working.clone(), asked, event("run.input_given", None)],
            true,
        ),
        ("waiting for CI", vec![ci.clone()], false),
        (
            "waiting for CI again after a flaky job",
            vec![ci.clone(), event("ci.flaky", Some("ci"))],
            false,
        ),
        (
            "past CI",
            vec![ci.clone(), event("stage.completed", Some("ci"))],
            true,
        ),
        (
            "fixing CI",
            vec![ci, event("stage.started", Some("ci_fix"))],
            true,
        ),
        (
            "paused",
            vec![
                working.clone(),
                event("run.pause_requested", None),
                event("run.paused", None),
            ],
            false,
        ),
        (
            "failed",
            vec![working.clone(), event("run.failed", None)],
            false,
        ),
        (
            "finished",
            vec![working.clone(), ended("review_ready")],
            false,
        ),
        ("blocked", vec![working.clone(), ended("blocked")], false),
        (
            "waiting for a review",
            vec![working.clone(), ended("needs_review")],
            false,
        ),
        (
            "being accepted",
            vec![
                working,
                ended("needs_review"),
                event("run.accept_started", None),
            ],
            false,
        ),
    ];

    for (what, events, moves) in cases {
        assert_eq!(expected_to_move(&events, &alive), moves, "{what}");
    }
}

#[test]
fn a_finished_run_is_never_stuck_however_quiet() {
    let events = [
        event("stage.started", Some("verify")),
        event("worktree.removed", None),
    ];

    let activity = run_activity(&events, Some(&tail("done", 9999)), STUCK_AFTER);

    assert!(!activity.may_be_stuck);
}

#[test]
fn secrets_in_the_last_line_are_redacted() {
    let events = [event("stage.started", Some("push"))];

    let activity = run_activity(
        &events,
        Some(&tail("token ghp_abcdefghijklmnopqrstuvwxyz0123456789", 1)),
        STUCK_AFTER,
    );

    assert!(!activity
        .last_output
        .unwrap()
        .contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"));
}

#[test]
fn the_newest_log_of_a_run_is_read_for_its_last_nonblank_line() {
    let dir = log_dir("newest");
    std::fs::write(dir.join("old.log"), "ancient\n").unwrap();
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(dir.join("stage.log"), "first\nsecond line\n\n  \n").unwrap();

    let tail = newest_log_tail(&dir).unwrap();

    assert_eq!(tail.last_line.as_deref(), Some("second line"));
    assert_eq!(tail.size, 22);
    assert!(tail.quiet_for < Duration::from_secs(60));
    assert!(newest_log_tail(&dir.join("missing")).is_none());
}

fn log_dir(tag: &str) -> std::path::PathBuf {
    scratch("orq-activity", tag)
}

#[test]
fn a_secret_cut_by_the_display_length_is_redacted_before_it_is_cut() {
    let dir = log_dir("cut");
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    std::fs::write(
        dir.join("stage.log"),
        format!("{} {token}\n", "x".repeat(190)),
    )
    .unwrap();

    let line = newest_log_tail(&dir).unwrap().last_line.unwrap();

    assert!(!line.contains("ghp_"), "{line}");
}

#[test]
fn what_a_tail_cannot_vouch_for_is_never_shown() {
    use std::os::unix::fs::symlink;
    let dir = log_dir("edges");
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    // The tail window (8 KiB) opens in the middle of the token's line, then one whole line follows.
    let long = format!("{}{token}\n", "y".repeat(8 * 1024 - 20));
    std::fs::write(dir.join("stage.log"), format!("{long}last whole line\n")).unwrap();
    assert_eq!(
        newest_log_tail(&dir).unwrap().last_line.as_deref(),
        Some("last whole line")
    );

    // A tail that is only the middle of one line shows nothing rather than a fragment.
    std::fs::write(
        dir.join("stage.log"),
        format!("{}\n", "z".repeat(20 * 1024)),
    )
    .unwrap();
    assert_eq!(newest_log_tail(&dir).unwrap().last_line, None);

    // Blank-only, directories named like logs, and links are not output.
    std::fs::write(dir.join("stage.log"), "\n  \n").unwrap();
    std::thread::sleep(Duration::from_millis(20));
    std::fs::create_dir(dir.join("newer.log")).unwrap();
    std::fs::write(dir.join("secret.txt"), "from elsewhere\n").unwrap();
    symlink(dir.join("secret.txt"), dir.join("link.log")).unwrap();
    let tail = newest_log_tail(&dir).unwrap();
    assert_eq!(tail.last_line, None);
    assert_eq!(tail.size, 4);
}

#[test]
fn a_token_cut_by_the_start_of_the_tail_is_not_shown() {
    let dir = log_dir("straddle");
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    // One unterminated line: the tail window opens inside the token and nothing whole follows.
    std::fs::write(
        dir.join("stage.log"),
        format!("{}{token}{}", "p".repeat(100), "q".repeat(8 * 1024 - 20)),
    )
    .unwrap();
    assert_eq!(newest_log_tail(&dir).unwrap().last_line, None);

    // The window opening inside a multi-byte character is no different.
    std::fs::write(dir.join("stage.log"), format!("{}x", "é".repeat(8 * 1024))).unwrap();
    assert_eq!(newest_log_tail(&dir).unwrap().last_line, None);
}

fn seen(events: &[Event], line: &str, quiet: u64) -> orq_orchestrator::RunActivity {
    run_activity(events, Some(&tail(line, quiet)), STUCK_AFTER)
}

#[test]
fn the_round_of_the_latest_stage_event_is_carried_on_the_activity() {
    let mut first = event("stage.started", Some("verify"));
    first.attempt = 1;
    let mut second = event("stage.started", Some("verify"));
    second.attempt = 2;

    assert_eq!(seen(&[first.clone()], "running", 1).attempt, 1);
    assert_eq!(seen(&[first, second], "running", 1).attempt, 2);
    assert_eq!(
        seen(&[], "running", 1).attempt,
        0,
        "no stage has started yet"
    );
}

#[test]
fn the_tests_finished_in_the_newest_log_reach_the_activity_with_the_name_redacted() {
    let dir = log_dir("tests");
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let mut log = format!(
        "{}\nrunning 4 tests\n",
        orq_orchestrator::test_total_line(Some(4))
    );
    for n in 0..2 {
        log.push_str(&format!("test t{n} ... ok\n"));
    }
    log.push_str(&format!("test with::{token} ... ok\n"));
    std::fs::write(dir.join("gate.log"), log).unwrap();

    let tail = newest_log_tail(&dir).unwrap();
    let progress = tail.tests.clone().unwrap();
    assert_eq!((progress.done, progress.total), (3, 4));
    assert!(!progress.current.unwrap().contains("ghp_"));

    let events = [event("stage.started", Some("verify"))];
    let activity = run_activity(&events, Some(&tail), STUCK_AFTER);
    assert_eq!(activity.tests.map(|t| (t.done, t.total)), Some((3, 4)));
    assert_eq!(
        seen(&events, "x", 1).tests,
        None,
        "a log without tests has no progress"
    );
}

#[test]
fn the_gate_and_ci_are_shown_as_a_step_with_its_round_and_percentage() {
    use orq_orchestrator::step_lines;
    let mut verify = event("stage.started", Some("verify"));
    verify.attempt = 2;
    let ci = {
        let mut e = event("stage.started", Some("ci"));
        e.attempt = 1;
        e
    };

    let testing = seen(&[verify.clone()], "x", 1);
    let with_tests = orq_orchestrator::RunActivity {
        tests: Some(orq_orchestrator::TestProgress {
            done: 1,
            total: 2,
            current: Some("a::one\u{1b}[31m".to_string()),
        }),
        ..testing.clone()
    };
    assert_eq!(
        step_lines(&with_tests),
        Some(vec![
            "Tests (Round 2) - 50%".to_string(),
            "  - a::one".to_string()
        ])
    );
    assert_eq!(
        step_lines(&testing),
        Some(vec!["Checks (Round 2)".to_string()])
    );

    let waiting = seen(
        &[ci.clone()],
        "CI waiting: no checks reported for abc1234 yet (5s of 600s)",
        1,
    );
    assert_eq!(step_lines(&waiting), Some(vec!["CI pending".to_string()]));
    let running = seen(
        &[ci],
        "CI waiting: checks of abc1234 still running (5s of 600s)",
        1,
    );
    assert_eq!(
        step_lines(&running),
        Some(vec!["CI running (Round 1)".to_string()])
    );

    assert_eq!(
        step_lines(&seen(&[event("stage.started", Some("push"))], "x", 1)),
        None,
        "other stages keep their plain line"
    );
}

#[test]
fn test_progress_carries_the_count_across_test_binaries_up_to_the_whole_suite() {
    use orq_orchestrator::{test_progress, test_total_line, TestProgress};
    let total = test_total_line(Some(60));

    let mut log = format!("{total}\n");
    let mut percentages = Vec::new();
    for (binary, tests) in [10, 20, 30].into_iter().enumerate() {
        log.push_str(&format!("\nrunning {tests} tests\n"));
        percentages.push(test_progress(&log).map(|t| t.done * 100 / t.total));
        for n in 0..tests {
            log.push_str(&format!("test b{binary}::t{n} ... ok\n"));
            percentages.push(test_progress(&log).map(|t| t.done * 100 / t.total));
        }
    }
    let percentages: Vec<u64> = percentages.into_iter().map(Option::unwrap).collect();
    assert!(
        percentages.windows(2).all(|pair| pair[0] <= pair[1]),
        "{percentages:?}"
    );
    assert_eq!(
        percentages.iter().filter(|p| **p == 100).count(),
        1,
        "only the last test reaches 100%: {percentages:?}"
    );
    assert_eq!(percentages.last(), Some(&100));

    // The count carries over a new header; every kind of result counts.
    let two = format!("{total}\nrunning 2 tests\ntest x ... ok\ntest y ... FAILED\n\nrunning 10 tests\ntest z ... ignored\n");
    assert_eq!(
        test_progress(&two),
        Some(TestProgress {
            done: 3,
            total: 60,
            current: Some("z".to_string())
        })
    );
    assert_eq!(
        test_progress(&format!("{total}\n")),
        Some(TestProgress {
            done: 0,
            total: 60,
            current: None
        })
    );
    // Never more than the total, however many lines look like results.
    let one = test_total_line(Some(1));
    assert_eq!(
        test_progress(&format!("{one}\ntest a ... ok\ntest b ... ok\n"))
            .unwrap()
            .done,
        1
    );
}

#[test]
fn test_progress_has_no_percentage_without_a_known_total() {
    use orq_orchestrator::{test_progress, test_total_line};
    assert_eq!(test_progress("compiling\n"), None, "no test run has begun");
    assert_eq!(
        test_progress("running 4 tests\ntest a ... ok\n"),
        None,
        "one binary's header is not the suite"
    );
    assert_eq!(
        test_progress(&format!("{}\n", test_total_line(Some(0)))),
        None,
        "nothing to measure"
    );
    assert_eq!(
        test_progress(&format!(
            "{}\nrunning 4 tests\ntest a ... ok\n",
            test_total_line(None)
        )),
        None
    );

    // A later round of the gate in the same log starts from its own total, or from none.
    let round_one = format!(
        "{}\nrunning 2 tests\ntest a ... ok\ntest b ... ok\n",
        test_total_line(Some(2))
    );
    let known = format!(
        "{round_one}{}\nrunning 3 tests\ntest c ... ok\n",
        test_total_line(Some(3))
    );
    assert_eq!(
        test_progress(&known).map(|t| (t.done, t.total)),
        Some((1, 3))
    );
    let unknown = format!(
        "{round_one}{}\nrunning 3 tests\ntest c ... ok\n",
        test_total_line(None)
    );
    assert_eq!(test_progress(&unknown), None);
}

#[test]
fn a_line_is_shown_when_the_stage_or_output_changes_and_not_otherwise() {
    let verify = [event("stage.started", Some("verify"))];
    let push = [event("stage.started", Some("push"))];
    let none = Duration::ZERO;
    let heartbeat = Duration::from_secs(60);

    let first = activity_line(None, &seen(&verify, "running tests", 1), none, heartbeat).unwrap();
    assert!(
        first.contains("verify") && first.contains("running tests"),
        "{first}"
    );

    let same = seen(&verify, "running tests", 2);
    assert_eq!(
        activity_line(
            Some(&seen(&verify, "running tests", 1)),
            &same,
            Duration::from_secs(5),
            heartbeat
        ),
        None
    );

    let more = seen(&verify, "42 passed", 1);
    assert!(
        activity_line(Some(&same), &more, Duration::from_secs(5), heartbeat)
            .unwrap()
            .contains("42 passed")
    );

    let next = seen(&push, "42 passed", 1);
    assert!(
        activity_line(Some(&more), &next, Duration::from_secs(5), heartbeat)
            .unwrap()
            .contains("push")
    );
}

#[test]
fn a_quiet_stage_says_it_is_still_running_once_the_heartbeat_has_passed() {
    let verify = [event("stage.started", Some("verify"))];
    let quiet = seen(&verify, "running tests", 130);
    let heartbeat = Duration::from_secs(60);

    let line = activity_line(Some(&quiet), &quiet, Duration::from_secs(61), heartbeat).unwrap();

    assert!(
        line.contains("verify") && line.contains("still running") && line.contains("130"),
        "{line}"
    );
    assert_eq!(
        activity_line(Some(&quiet), &quiet, Duration::from_secs(59), heartbeat),
        None
    );
}

#[test]
fn control_sequences_in_output_never_reach_the_line_shown_on_a_terminal() {
    let verify = [event("stage.started", Some("verify"))];
    let hostile = "ok\u{1b}[2J\u{1b}]52;c;aGk=\u{7}\rfake: all passed\u{8}\u{8}";

    let line = activity_line(
        None,
        &seen(&verify, hostile, 1),
        Duration::ZERO,
        Duration::from_secs(60),
    )
    .unwrap();

    assert!(!line.chars().any(char::is_control), "{line:?}");
    assert!(
        line.contains("ok") && line.contains("fake: all passed"),
        "{line:?}"
    );
}

/// A worktree and store for one gate run, and a `cargo` on the returned PATH running `script`.
fn gate_with_cargo(
    tag: &str,
    script: &str,
) -> (
    orq_orchestrator::RunStore,
    std::path::PathBuf,
    Vec<(String, String)>,
) {
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("orq-run-activity-gate", tag);
    let (bin, logs, worktree) = (root.join("bin"), root.join("logs"), root.join("worktree"));
    for dir in [&bin, &logs, &worktree] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let cargo = bin.join("cargo");
    std::fs::write(&cargo, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
    let store = orq_orchestrator::RunStore::new(&root.join("state"));
    store.create(&run_record("COM-02", worktree)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    (store, logs, vec![("PATH".to_string(), path)])
}

#[test]
fn the_percentage_of_a_cargo_gate_covers_every_test_binary() {
    let script = r#"case "$*" in
metadata*) echo '{"packages":[]}' ;;
*--list*) printf 'a: test\n10 tests, 0 benchmarks\n20 tests, 0 benchmarks\n30 tests, 0 benchmarks\n' ;;
*) printf 'running 10 tests\n'; i=0; while [ $i -lt 10 ]; do echo "test a$i ... ok"; i=$((i+1)); done
   printf 'running 20 tests\ntest b ... ok\n' ;;
esac"#;
    let (store, logs, env) = gate_with_cargo("whole", script);
    let gate = orq_orchestrator::Gate::Steps {
        steps: vec![vec![
            "cargo".to_string(),
            "test".to_string(),
            "--workspace".to_string(),
        ]],
        notes: Vec::new(),
    };

    let outcome = orq_orchestrator::run_gate_stage_with_env(
        &store,
        "run-1",
        &gate,
        true,
        &logs.join("gate.log"),
        &env,
    )
    .unwrap();

    assert_eq!(outcome, orq_orchestrator::GateOutcome::Passed);
    let tests = newest_log_tail(&logs).unwrap().tests.unwrap();
    assert_eq!((tests.done, tests.total), (11, 60));
}

#[test]
fn test_progress_reads_a_verbose_pytest_run_after_its_collection_line() {
    use orq_orchestrator::{test_progress, TestProgress};
    let log = "\
collecting ... collected 3336 items / 40 deselected / 3296 selected

promotions/tests/test_a.py::test_one PASSED [  0%]
promotions/tests/test_a.py::test_two PASSED [  0%]
promotions/tests/test_views_staff_only.py::test_every_promotions_view_denies_a_customer[get-/promotions/giftcarddiscount-list] PASSED [  0%]
";
    assert_eq!(
        test_progress(log),
        Some(TestProgress {
            done: 3,
            total: 3296,
            current: Some("promotions/tests/test_views_staff_only.py::test_every_promotions_view_denies_a_customer[get-/promotions/giftcarddiscount-list]".to_string()),
        })
    );
}

#[test]
fn every_pytest_outcome_counts_as_a_finished_test() {
    use orq_orchestrator::test_progress;
    let log = "\
collected 5 items

a.py::t1 FAILED [ 20%]
a.py::t2 SKIPPED [ 40%]
a.py::t3 ERROR [ 60%]
a.py::t4 XFAIL [ 80%]
a.py::t5 PASSED [100%]
";
    assert_eq!(test_progress(log).map(|t| (t.done, t.total)), Some((5, 5)));
}

#[test]
fn xdist_pytest_lines_count_with_the_test_id_after_the_outcome() {
    use orq_orchestrator::test_progress;
    let log = "\
collected 10 items
[gw0] [ 20%] PASSED a.py::t1
[gw1] [ 40%] FAILED b.py::t2
";
    let progress = test_progress(log).unwrap();
    assert_eq!(
        (progress.done, progress.current.as_deref()),
        (2, Some("b.py::t2"))
    );
}

#[test]
fn quiet_pytest_output_is_counted_from_its_own_percentage() {
    use orq_orchestrator::{test_progress, TestProgress};
    let log = "collected 10 items\n\n....F.                                                                   [ 60%]\n";
    assert_eq!(
        test_progress(log),
        Some(TestProgress {
            done: 6,
            total: 10,
            current: None
        })
    );
}

#[test]
fn coloured_pytest_lines_count_the_same_as_plain_ones() {
    use orq_orchestrator::{test_progress, TestProgress};
    let log = "\
\u{1b}[1mcollecting ... \u{1b}[0mcollected 4 items\u{1b}[0m
a.py::t1 \u{1b}[32mPASSED\u{1b}[0m\u{1b}[32m [ 25%]\u{1b}[0m
\u{1b}[31mb.py::t2 \u{1b}[31mFAILED\u{1b}[0m\u{1b}[31m [ 50%]\u{1b}[0m
";
    assert_eq!(
        test_progress(log),
        Some(TestProgress {
            done: 2,
            total: 4,
            current: Some("b.py::t2".to_string())
        })
    );
}

#[test]
fn a_later_pytest_collection_or_cargo_total_starts_the_count_again() {
    use orq_orchestrator::{test_progress, test_total_line, TestProgress};
    let first = "collected 3 items\na.py::t1 PASSED [ 33%]\na.py::t2 PASSED [ 66%]\n";
    let second = format!("{first}collected 4 items\nb.py::t1 PASSED [ 25%]\n");
    assert_eq!(
        test_progress(&second),
        Some(TestProgress {
            done: 1,
            total: 4,
            current: Some("b.py::t1".to_string())
        })
    );

    let then_cargo = format!(
        "{first}{}\ntest x ... ok\ntest y ... FAILED\n",
        test_total_line(Some(4))
    );
    assert_eq!(
        test_progress(&then_cargo),
        Some(TestProgress {
            done: 2,
            total: 4,
            current: Some("y".to_string())
        })
    );
}

#[test]
fn a_pytest_run_with_nothing_selected_has_no_progress() {
    use orq_orchestrator::test_progress;
    assert_eq!(test_progress("collected 0 items\n"), None);
    assert_eq!(
        test_progress("collected 5 items / 5 deselected / 0 selected\n"),
        None
    );
    assert_eq!(
        test_progress("collected 3 items\na.py::t1 PASSED [ 33%]\ncollected 0 items\n"),
        None,
        "a new run with nothing to measure"
    );
}

#[test]
fn a_pytest_gate_halfway_through_shows_its_percentage() {
    use orq_orchestrator::{step_lines, test_progress};
    let log = "collected 4 items\na.py::t1 PASSED [ 25%]\na.py::t2 PASSED [ 50%]\n";
    let activity = orq_orchestrator::RunActivity {
        tests: test_progress(log),
        ..seen(&[event("stage.started", Some("verify"))], "x", 1)
    };
    assert_eq!(
        step_lines(&activity),
        Some(vec![
            "Tests (Round 1) - 50%".to_string(),
            "  - a.py::t2".to_string()
        ])
    );
}

#[test]
fn a_pytest_test_id_in_the_newest_log_is_redacted_and_cut() {
    let dir = log_dir("pytest-tests");
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let long = "x".repeat(300);
    std::fs::write(
        dir.join("gate.log"),
        format!("collected 3 items\na.py::t[{token}] PASSED [ 33%]\n"),
    )
    .unwrap();
    let current = newest_log_tail(&dir)
        .unwrap()
        .tests
        .unwrap()
        .current
        .unwrap();
    assert!(!current.contains("ghp_"), "{current}");

    std::fs::write(
        dir.join("gate.log"),
        format!("collected 3 items\na.py::t[{long}] PASSED [ 33%]\n"),
    )
    .unwrap();
    assert_eq!(
        newest_log_tail(&dir)
            .unwrap()
            .tests
            .unwrap()
            .current
            .unwrap()
            .chars()
            .count(),
        200
    );
}

#[test]
fn an_xdist_run_takes_its_total_from_the_workers_line() {
    use orq_orchestrator::{test_progress, TestProgress};
    let log = "\
============================= test session starts ==============================
created: 2/2 workers
2 workers [10 items]

[gw0] [ 10%] PASSED a.py::t1
[gw1] [ 20%] FAILED b.py::t2
";
    assert_eq!(
        test_progress(log),
        Some(TestProgress {
            done: 2,
            total: 10,
            current: Some("b.py::t2".to_string())
        })
    );
    assert_eq!(
        test_progress("1 worker [1 item]\n[gw0] [100%] PASSED a.py::t1\n")
            .map(|t| (t.done, t.total)),
        Some((1, 1))
    );
    assert_eq!(test_progress("2 workers [0 items]\n"), None);
}

#[test]
fn an_xdist_workers_line_starts_a_count_of_its_items() {
    use orq_orchestrator::{test_progress, TestProgress};
    assert_eq!(
        test_progress("8 workers [312 items]\n"),
        Some(TestProgress {
            done: 0,
            total: 312,
            current: None
        })
    );
    assert_eq!(test_progress("8 workers [312 things]\n"), None);
}

#[test]
fn a_verbose_result_with_a_reason_after_its_outcome_counts() {
    use orq_orchestrator::{test_progress, TestProgress};
    let log = "\
collected 4 items
a.py::t1 SKIPPED (unsupported platform) [ 25%]
a.py::t2 XFAIL (known bug [#12]) [ 50%]
";
    assert_eq!(
        test_progress(log),
        Some(TestProgress {
            done: 2,
            total: 4,
            current: Some("a.py::t2".to_string())
        })
    );
}

#[test]
fn a_reason_with_brackets_of_its_own_still_ends_at_the_outcome() {
    use orq_orchestrator::test_progress;
    let log = "collected 2 items\na.py::t[x (y)] SKIPPED (needs (gpu) driver) [ 50%]\n";
    assert_eq!(
        test_progress(log).and_then(|t| t.current),
        Some("a.py::t[x (y)]".to_string())
    );
    assert_eq!(
        test_progress("collected 2 items\na.py::t1 (not a reason) [ 50%]\n").map(|t| t.done),
        Some(0)
    );
}

#[test]
fn a_quiet_pytest_run_without_a_collection_line_shows_its_own_percentage() {
    use orq_orchestrator::{step_lines, test_progress};
    // `pytest -q` prints no `collected N items` line.
    let log = "\
........................................................................ [ 21%]
........F............................................................... [ 43%]
";
    let activity = orq_orchestrator::RunActivity {
        tests: test_progress(log),
        ..seen(&[event("stage.started", Some("verify"))], "x", 1)
    };
    assert_eq!(
        step_lines(&activity),
        Some(vec!["Tests (Round 1) - 43%".to_string()])
    );
}

#[test]
fn quiet_rows_with_no_known_total_count_in_hundredths() {
    use orq_orchestrator::{test_progress, TestProgress};
    assert_eq!(
        test_progress("..F. [ 21%]\n.... [ 43%]\n"),
        Some(TestProgress {
            done: 43,
            total: 100,
            current: None
        })
    );
    assert_eq!(
        test_progress("..F. [ 21%]\ncollected 3 items\n").map(|t| (t.done, t.total)),
        Some((0, 3)),
        "a later collection starts again"
    );
}

/// What vitest's default reporter prints off a terminal for two finished test files.
const VITEST_FILES: &str = " ✓ src/cart/total.test.ts (12 tests | 1 skipped) 34ms\n ❯ src/cart/coupon.test.ts (5 tests | 2 failed) 12ms\n";

#[test]
fn vitest_file_lines_after_a_total_add_their_test_counts() {
    use orq_orchestrator::{test_progress, test_total_line, TestProgress};
    let log = format!(
        "{}\n RUN  v5.0.0 /w\n\n{VITEST_FILES}",
        test_total_line(Some(17))
    );
    assert_eq!(
        test_progress(&log),
        Some(TestProgress {
            done: 17,
            total: 17,
            current: Some("src/cart/coupon.test.ts".to_string())
        })
    );
    let one = format!(
        "{}\n{}",
        test_total_line(Some(17)),
        VITEST_FILES.lines().next().unwrap()
    );
    assert_eq!(
        test_progress(&one).map(|t| (t.done, t.total, t.current)),
        Some((12, 17, Some("src/cart/total.test.ts".to_string())))
    );
}

#[test]
fn a_vitest_summary_sets_done_to_the_total_and_coloured_lines_count_the_same() {
    use orq_orchestrator::{test_progress, test_total_line};
    let coloured = " \u{1b}[32m✓\u{1b}[39m src/cart/total.test.ts \u{1b}[2m(\u{1b}[22m\u{1b}[2m12 tests\u{1b}[22m\u{1b}[2m | \u{1b}[22m\u{1b}[33m1 skipped\u{1b}[39m\u{1b}[2m)\u{1b}[22m\u{1b}[32m 34\u{1b}[2mms\u{1b}[22m\u{1b}[39m";
    let log = format!("{}\n{coloured}\n", test_total_line(Some(17)));
    assert_eq!(
        test_progress(&log).map(|t| (t.done, t.current)),
        Some((12, Some("src/cart/total.test.ts".to_string())))
    );
    let files = format!("{log}\u{1b}[2m Test Files \u{1b}[22m \u{1b}[1m\u{1b}[31m1 failed\u{1b}[39m\u{1b}[22m\u{1b}[2m | \u{1b}[22m\u{1b}[1m\u{1b}[32m1 passed\u{1b}[39m\u{1b}[22m\u{1b}[90m (2)\u{1b}[39m\n");
    assert_eq!(
        test_progress(&files).map(|t| t.done),
        Some(12),
        "the files summary is not the tests one"
    );
    let summary = format!("{files}\u{1b}[2m      Tests \u{1b}[22m \u{1b}[1m\u{1b}[31m2 failed\u{1b}[39m\u{1b}[22m\u{1b}[2m | \u{1b}[22m\u{1b}[1m\u{1b}[32m14 passed\u{1b}[39m\u{1b}[22m\u{1b}[90m (17)\u{1b}[39m\n");
    assert_eq!(
        test_progress(&summary).map(|t| (t.done, t.total)),
        Some((17, 17))
    );
}

#[test]
fn vitest_lines_count_only_against_a_listed_total_not_a_pytest_count() {
    use orq_orchestrator::{test_progress, TestProgress};
    // A compound `bash -c` gate: pytest's own count, then a vitest run nobody listed.
    let log = format!("collected 10 items\na.py::t1 PASSED [ 10%]\n{VITEST_FILES}      Tests  2 failed | 14 passed | 1 skipped (17)\n");
    assert_eq!(
        test_progress(&log),
        Some(TestProgress {
            done: 1,
            total: 10,
            current: Some("a.py::t1".to_string())
        })
    );
}

// cargo-nextest 0.9.152's lines, written from its documented output format rather than captured from a
// live run: its first real run in a gate is to be checked against them.
const NEXTEST_RUN: &str = "\
    Starting 9 tests across 3 binaries (1 test skipped)
        PASS [   0.002s] orq-core redact::tests::a_token_is_redacted
        PASS [   0.004s] (  2/9) orq-core::store opens_a_store
        FAIL [   0.015s] (  3/9) orq-orchestrator::gate_stage a_red_step_fails_the_gate
       FLAKY 2/3 [   0.004s] (  4/9) orq-cli::pipeline two_runs_in_one_second
     TIMEOUT [ 180.002s] (  5/9) orq-cli::mvp2_acceptance a_hung_agent
     SIGSEGV [   0.011s] orq-core::ffi reads_past_the_end
     SIGABRT [   0.012s] (  7/9) orq-core::ffi aborts
        LEAK [   0.104s] (  8/9) orq-features::generation leaves_a_handle_open
        SKIP [         ] orq-cli::slow an_ignored_test
        SLOW [>  60.000s] orq-cli::mvp2_acceptance a_slow_one
  TRY 1 FAIL [   0.003s] orq-cli::pipeline a_retried_one
";

#[test]
fn nextest_result_lines_after_its_starting_line_count_with_or_without_the_counter_but_skips_do_not()
{
    use orq_orchestrator::{test_progress, TestProgress};
    assert_eq!(
        test_progress(NEXTEST_RUN),
        Some(TestProgress {
            done: 8,
            total: 9,
            current: Some("orq-features::generation leaves_a_handle_open".to_string())
        })
    );
    let first = NEXTEST_RUN.lines().take(2).collect::<Vec<_>>().join("\n");
    assert_eq!(
        test_progress(&first).map(|t| (t.done, t.total, t.current)),
        Some((
            1,
            9,
            Some("orq-core redact::tests::a_token_is_redacted".to_string())
        ))
    );
    assert_eq!(
        test_progress("    Starting 1 test across 1 binary\n").map(|t| (t.done, t.total)),
        Some((0, 1))
    );
}

#[test]
fn nextests_summary_completes_the_count_and_coloured_lines_count_the_same() {
    use orq_orchestrator::{test_progress, TestProgress};
    let summary = format!("{NEXTEST_RUN}------------\n     Summary [ 180.321s] 9 tests run: 6 passed (1 flaky), 3 failed, 1 skipped\n");
    assert_eq!(
        test_progress(&summary).map(|t| (t.done, t.total)),
        Some((9, 9))
    );
    let coloured = "\u{1b}[1;32m    Starting\u{1b}[0m \u{1b}[1m2\u{1b}[0m tests across \u{1b}[1m1\u{1b}[0m binary\n\u{1b}[1;32m        PASS\u{1b}[0m [   0.002s] (\u{1b}[1m1\u{1b}[0m/\u{1b}[1m2\u{1b}[0m) \u{1b}[35morq-core\u{1b}[0m \u{1b}[36mredact::\u{1b}[0m\u{1b}[1;34ma_token\u{1b}[0m\n";
    assert_eq!(
        test_progress(coloured),
        Some(TestProgress {
            done: 1,
            total: 2,
            current: Some("orq-core redact::a_token".to_string())
        })
    );
}
