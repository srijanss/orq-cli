use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use orq_orchestrator::{
    rerun_gate, rerun_gate_scoped, run_gate_with_fixes, run_gate_with_fixes_env,
    run_gate_with_fixes_scoped, run_gate_with_fixes_then, FixSessionSpec, Gate, GateFixOutcome,
    GateScope, RunRecord, RunStore,
};

struct World {
    store: RunStore,
    root: PathBuf,
    worktree: PathBuf,
    gate_log: PathBuf,
}

fn world(tag: &str) -> World {
    let root = orq_test_support::process_temp_dir()
        .join(format!("orq-gate-fix-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let worktree = root.join("worktree");
    fs::create_dir_all(&worktree).unwrap();
    let store = RunStore::new(&root.join("state"));
    store
        .create(&RunRecord {
            delivery: Default::default(),
            run_id: "run-1".to_string(),
            project_id: "repo-1".to_string(),
            feature_id: "COM-02".to_string(),
            remote: "origin".to_string(),
            provider: "github".to_string(),
            target_branch: "main".to_string(),
            base_sha: "0".repeat(40),
            branch: "fix--COM-02".to_string(),
            worktree: worktree.clone(),
            repository: String::new(),
            profiles: BTreeMap::new(),
        })
        .unwrap();
    let gate_log = root.join("gate.log");
    World {
        store,
        root,
        worktree,
        gate_log,
    }
}

fn sh(script: &str) -> Vec<String> {
    vec!["sh".to_string(), "-c".to_string(), script.to_string()]
}

/// A gate that passes once `fixed` exists in the worktree.
fn gate_needing_fixed() -> Gate {
    Gate::Steps {
        steps: vec![sh("test -f fixed")],
        notes: Vec::new(),
    }
}

fn spec(w: &World, script: &str) -> FixSessionSpec {
    FixSessionSpec {
        program: "sh".to_string(),
        args: vec!["-c".to_string(), script.to_string()],
        env: Vec::new(),
        cwd: w.worktree.clone(),
        session_id: Some("session-1".to_string()),
        log: w.root.join("fix.log"),
        terminal: false,
        exit_marker: None,
    }
}

fn kinds(w: &World) -> Vec<(String, String)> {
    w.store
        .events("run-1")
        .unwrap()
        .into_iter()
        .map(|e| (e.stage.unwrap_or_default(), e.kind))
        .collect()
}

fn pair(stage: &str, kind: &str) -> (String, String) {
    (stage.to_string(), kind.to_string())
}

#[test]
fn a_passing_gate_starts_no_fix_session() {
    let w = world("pass");
    fs::write(w.worktree.join("fixed"), "").unwrap();
    let calls = RefCell::new(0);

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        2,
        |_, _| {
            *calls.borrow_mut() += 1;
            spec(&w, "exit 0")
        },
    )
    .unwrap();

    assert_eq!(outcome, GateFixOutcome::Passed { fix_attempts: 0 });
    assert_eq!(*calls.borrow(), 0);
    assert_eq!(
        kinds(&w),
        [
            pair("verify", "stage.started"),
            pair("verify", "stage.completed")
        ]
    );
}

#[test]
fn a_fix_session_that_repairs_the_failure_lets_the_gate_pass_on_the_rerun() {
    let w = world("repair");

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        2,
        |_, _| spec(&w, "touch fixed"),
    )
    .unwrap();

    assert_eq!(outcome, GateFixOutcome::Passed { fix_attempts: 1 });
    assert_eq!(
        kinds(&w),
        [
            pair("verify", "stage.started"),
            pair("verify", "stage.failed"),
            pair("gate_fix", "stage.started"),
            pair("gate_fix", "stage.completed"),
            pair("verify", "stage.started"),
            pair("verify", "stage.completed"),
        ]
    );
}

#[test]
fn reruns_and_fix_sessions_carry_their_attempt_number() {
    let w = world("numbered");

    run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        2,
        |attempt, _| {
            spec(
                &w,
                if attempt == 2 {
                    "touch fixed"
                } else {
                    "exit 0"
                },
            )
        },
    )
    .unwrap();

    let seen: Vec<(String, String, u32)> = w
        .store
        .events("run-1")
        .unwrap()
        .into_iter()
        .map(|e| (e.stage.unwrap(), e.kind, e.attempt))
        .collect();
    let started: Vec<_> = seen
        .iter()
        .filter(|(_, kind, _)| kind == "stage.started")
        .collect();
    assert_eq!(
        started,
        [
            &("verify".to_string(), "stage.started".to_string(), 1),
            &("gate_fix".to_string(), "stage.started".to_string(), 1),
            &("verify".to_string(), "stage.started".to_string(), 2),
            &("gate_fix".to_string(), "stage.started".to_string(), 2),
            &("verify".to_string(), "stage.started".to_string(), 3),
        ]
    );
    assert!(seen.iter().all(|(_, _, attempt)| *attempt >= 1));
}

#[test]
fn a_fixer_that_repairs_the_worktree_but_exits_nonzero_still_passes_on_the_rerun() {
    let w = world("nonzero");

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        2,
        |_, _| spec(&w, "touch fixed; exit 1"),
    )
    .unwrap();

    assert_eq!(outcome, GateFixOutcome::Passed { fix_attempts: 1 });
    let fix_failed = w
        .store
        .events("run-1")
        .unwrap()
        .into_iter()
        .find(|e| e.stage.as_deref() == Some("gate_fix") && e.kind == "stage.failed")
        .unwrap();
    assert_eq!(
        fix_failed.payload["exit_code"], 1,
        "the harness status is recorded but does not decide"
    );
    assert_eq!(
        kinds(&w),
        [
            pair("verify", "stage.started"),
            pair("verify", "stage.failed"),
            pair("gate_fix", "stage.started"),
            pair("gate_fix", "stage.failed"),
            pair("verify", "stage.started"),
            pair("verify", "stage.completed"),
        ]
    );
}

#[test]
fn a_gate_still_red_after_the_allowed_attempts_fails_the_run_and_keeps_the_worktree() {
    let w = world("red");
    let attempts = RefCell::new(Vec::new());

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        2,
        |attempt, _| {
            attempts.borrow_mut().push(attempt);
            spec(&w, "exit 0")
        },
    )
    .unwrap();

    assert_eq!(
        outcome,
        GateFixOutcome::Failed {
            fix_attempts: 2,
            step: 0,
            exit_code: Some(1)
        }
    );
    assert_eq!(*attempts.borrow(), [1, 2]);
    assert!(w.worktree.exists(), "the worktree is kept for inspection");
    let last = w.store.events("run-1").unwrap().pop().unwrap();
    assert_eq!(last.kind, "run.failed");
    assert!(
        last.payload["reason"]
            .as_str()
            .unwrap()
            .contains("2 fix attempt"),
        "{}",
        last.payload
    );
}

#[test]
fn zero_allowed_attempts_fails_straight_away_without_a_session() {
    let w = world("zero");
    let calls = RefCell::new(0);

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        0,
        |_, _| {
            *calls.borrow_mut() += 1;
            spec(&w, "touch fixed")
        },
    )
    .unwrap();

    assert_eq!(
        outcome,
        GateFixOutcome::Failed {
            fix_attempts: 0,
            step: 0,
            exit_code: Some(1)
        }
    );
    assert_eq!(*calls.borrow(), 0);
    assert_eq!(
        w.store.events("run-1").unwrap().pop().unwrap().kind,
        "run.failed"
    );
}

#[test]
fn a_skipped_or_disabled_gate_is_never_fixed() {
    let w = world("skipped");
    let calls = RefCell::new(0);
    let mut fixer = |_: u32, _: &Path| {
        *calls.borrow_mut() += 1;
        spec(&w, "exit 0")
    };

    let skipped = Gate::Skipped {
        reason: "no local gate detected".to_string(),
    };
    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &skipped,
        true,
        &w.gate_log,
        2,
        &mut fixer,
    )
    .unwrap();
    assert_eq!(
        outcome,
        GateFixOutcome::Skipped {
            reason: "no local gate detected".to_string()
        }
    );

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        false,
        &w.gate_log,
        2,
        &mut fixer,
    )
    .unwrap();
    assert!(matches!(outcome, GateFixOutcome::Skipped { .. }));
    assert_eq!(*calls.borrow(), 0);
}

#[test]
fn a_fix_session_that_cannot_start_still_uses_up_an_attempt() {
    let w = world("nostart");
    let mut broken = spec(&w, "");
    broken.program = "/nonexistent/orq-fixer".to_string();

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        1,
        |_, _| broken.clone(),
    )
    .unwrap();

    assert_eq!(
        outcome,
        GateFixOutcome::Failed {
            fix_attempts: 1,
            step: 0,
            exit_code: Some(1)
        }
    );
    assert!(kinds(&w).contains(&pair("gate_fix", "stage.failed")));
}

#[test]
fn the_fixer_is_told_where_the_gate_output_is() {
    let w = world("log");
    let seen = RefCell::new(String::new());

    run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        1,
        |_, log| {
            *seen.borrow_mut() = fs::read_to_string(log).unwrap();
            spec(&w, "touch fixed")
        },
    )
    .unwrap();

    assert!(
        seen.borrow().contains("test -f fixed"),
        "the gate log is already written: {}",
        seen.borrow()
    );
}

#[test]
fn an_unknown_run_is_an_error_and_no_fix_session_is_asked_for() {
    let w = world("unknown");
    let calls = RefCell::new(0);

    let result = run_gate_with_fixes(
        &w.store,
        "ghost",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        2,
        |_, _| {
            *calls.borrow_mut() += 1;
            spec(&w, "exit 0")
        },
    );

    assert!(result.is_err());
    assert_eq!(*calls.borrow(), 0);
}

#[test]
fn every_gate_run_in_the_fix_loop_gets_the_run_environment() {
    let w = world("env");
    // The gate notes the variable on every run, so the first (failing) run is checked as well as the rerun.
    let gate = Gate::Steps {
        steps: vec![sh("echo \"[$TDD_DB]\" >> seen_db && test -f fixed")],
        notes: Vec::new(),
    };
    let env = vec![("TDD_DB".to_string(), "test_shop".to_string())];

    let outcome = run_gate_with_fixes_env(
        &w.store,
        "run-1",
        &gate,
        true,
        &w.gate_log,
        2,
        &env,
        |_, _| Ok(spec(&w, "touch fixed")),
    )
    .unwrap();

    assert_eq!(outcome, GateFixOutcome::Passed { fix_attempts: 1 });
    let seen = std::fs::read_to_string(w.worktree.join("seen_db")).unwrap();
    assert_eq!(
        seen, "[test_shop]\n[test_shop]\n",
        "both gate runs got the variable"
    );
}

/// A fix session that cannot be set up safely, such as one whose settings still allow a rule it
/// must lose, is not started: the loop stops with why.
#[test]
fn a_fix_session_that_cannot_be_prepared_is_not_started_and_the_loop_fails_saying_why() {
    let w = world("unprepared");

    let result = run_gate_with_fixes_env(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        2,
        &[],
        |_, _| {
            Err(orq_orchestrator::StoreError::Corrupt(
                "the settings still allow Bash(node a.mjs)".to_string(),
            ))
        },
    );

    let why = format!("{:?}", result.expect_err("no session may start"));
    assert!(why.contains("Bash(node a.mjs)"), "{why}");
    assert!(!w.worktree.join("fixed").exists(), "a session ran");
}

#[test]
fn a_fix_session_that_leaves_its_marker_is_closed_and_the_gate_runs_again() {
    let w = world("marker");
    let marker = w.root.join("gate-fix.done");
    let script = format!("touch fixed; touch '{}'; sleep 30", marker.display());
    let started = std::time::Instant::now();

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        2,
        |_, _| FixSessionSpec {
            exit_marker: Some(marker.clone()),
            ..spec(&w, &script)
        },
    )
    .unwrap();

    assert_eq!(outcome, GateFixOutcome::Passed { fix_attempts: 1 });
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "the session was left open: {:?}",
        started.elapsed()
    );
}

#[test]
fn a_marker_left_by_the_first_fix_session_does_not_close_the_second() {
    let w = world("marker-retry");
    let marker = w.root.join("gate-fix.done");
    let gave_up = format!("touch '{}'; sleep 30", marker.display());

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        2,
        |attempt, _| FixSessionSpec {
            exit_marker: Some(marker.clone()),
            ..spec(
                &w,
                if attempt == 1 {
                    &gave_up
                } else {
                    "sleep 2; touch fixed"
                },
            )
        },
    )
    .unwrap();

    assert_eq!(outcome, GateFixOutcome::Passed { fix_attempts: 2 });
}

#[test]
fn a_marker_from_before_the_loop_does_not_close_the_first_fix_session() {
    let w = world("marker-stale");
    let marker = w.root.join("gate-fix.done");
    fs::write(&marker, "").unwrap();

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        1,
        |_, _| FixSessionSpec {
            exit_marker: Some(marker.clone()),
            ..spec(&w, "sleep 2; touch fixed")
        },
    )
    .unwrap();

    assert_eq!(outcome, GateFixOutcome::Passed { fix_attempts: 1 });
}

#[test]
fn a_fix_session_that_reports_an_unrelated_failure_stops_the_loop_without_fixing_or_failing_the_run(
) {
    let w = world("unrelated");
    let calls = RefCell::new(0);
    let report = w.root.join("unrelated-failure.txt");

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        3,
        |_, _| {
            *calls.borrow_mut() += 1;
            spec(
                &w,
                &format!(
                    "printf 'billing clock test is flaky\\n' > {}",
                    report.display()
                ),
            )
        },
    )
    .unwrap();

    assert_eq!(
        outcome,
        GateFixOutcome::Unrelated {
            fix_attempts: 1,
            step: 0,
            summary: "billing clock test is flaky".to_string()
        }
    );
    assert_eq!(*calls.borrow(), 1);
    assert!(
        !kinds(&w).contains(&pair("gate", "run.failed")),
        "{:?}",
        kinds(&w)
    );
}

#[test]
fn a_report_left_by_an_earlier_session_does_not_stop_a_loop_whose_fix_works() {
    let w = world("stale-report");
    fs::write(
        w.root.join("unrelated-failure.txt"),
        "billing clock test is flaky\n",
    )
    .unwrap();

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        3,
        |_, _| spec(&w, "touch fixed"),
    )
    .unwrap();

    assert_eq!(outcome, GateFixOutcome::Passed { fix_attempts: 1 });
}

#[test]
fn an_empty_or_blank_report_is_no_report_and_the_gate_reruns() {
    let w = world("report-blank");
    let report = w.root.join("unrelated-failure.txt");

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        1,
        |_, _| {
            spec(
                &w,
                &format!("printf ' \\n\\n' > '{}'; touch fixed", report.display()),
            )
        },
    )
    .unwrap();

    assert_eq!(outcome, GateFixOutcome::Passed { fix_attempts: 1 });
}

#[test]
fn a_report_that_is_not_text_is_still_reported_without_failing() {
    let w = world("report-binary");
    let report = w.root.join("unrelated-failure.txt");

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        1,
        |_, _| {
            spec(
                &w,
                &format!("printf 'flaky \\377 clock\\n' > '{}'", report.display()),
            )
        },
    )
    .unwrap();

    match outcome {
        GateFixOutcome::Unrelated { summary, .. } => {
            assert!(summary.starts_with("flaky"), "{summary}")
        }
        other => panic!("expected Unrelated, got {other:?}"),
    }
}

#[test]
fn a_report_that_cannot_be_read_is_no_report() {
    let w = world("report-directory");
    let report = w.root.join("unrelated-failure.txt");

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        1,
        |_, _| spec(&w, &format!("mkdir '{}'; touch fixed", report.display())),
    )
    .unwrap();

    assert_eq!(outcome, GateFixOutcome::Passed { fix_attempts: 1 });
}

#[test]
fn a_directory_left_as_the_report_does_not_stop_the_next_fix_attempt() {
    let w = world("report-directory-twice");
    let report = w.root.join("unrelated-failure.txt");

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        2,
        |attempt, _| {
            if attempt == 1 {
                spec(
                    &w,
                    &format!(
                        "mkdir -p '{}/inner'; touch '{}/inner/f'",
                        report.display(),
                        report.display()
                    ),
                )
            } else {
                spec(&w, "touch fixed")
            }
        },
    )
    .unwrap();

    assert_eq!(outcome, GateFixOutcome::Passed { fix_attempts: 2 });
}

#[test]
fn a_directory_already_in_the_reports_place_does_not_stop_the_first_fix_attempt() {
    let w = world("report-directory-before");
    fs::create_dir_all(w.root.join("unrelated-failure.txt")).unwrap();

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        1,
        |_, _| spec(&w, "touch fixed"),
    )
    .unwrap();

    assert_eq!(outcome, GateFixOutcome::Passed { fix_attempts: 1 });
}

#[cfg(unix)]
#[test]
fn an_earlier_report_that_cannot_be_cleared_is_an_error_and_no_fix_session_starts() {
    use std::os::unix::fs::PermissionsExt;
    let w = world("report-uncleared");
    let report = w.root.join("unrelated-failure.txt");
    let locked = |dir: &std::path::Path| {
        fs::create_dir_all(dir.join("inner")).unwrap();
        fs::write(dir.join("inner/f"), "x").unwrap();
        fs::set_permissions(dir.join("inner"), fs::Permissions::from_mode(0o555)).unwrap();
    };
    let unlock = |dir: &std::path::Path| {
        let _ = fs::set_permissions(dir.join("inner"), fs::Permissions::from_mode(0o755));
    };

    // Whether this account is held back by directory permissions at all (root is not).
    let probe = w.root.join("probe");
    locked(&probe);
    let enforced = fs::remove_dir_all(&probe).is_err();
    unlock(&probe);
    if !enforced {
        eprintln!("skipped: directory permissions are not enforced for this user");
        return;
    }

    locked(&report);
    let calls = RefCell::new(0);
    let result = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        1,
        |_, _| {
            *calls.borrow_mut() += 1;
            spec(&w, "touch fixed")
        },
    );
    unlock(&report);

    assert!(result.is_err(), "{result:?}");
    assert_eq!(*calls.borrow(), 0);
}

#[cfg(unix)]
#[test]
fn a_named_pipe_left_as_the_report_is_not_waited_on() {
    let w = world("report-fifo");
    let report = w.root.join("unrelated-failure.txt");

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        1,
        |_, _| spec(&w, &format!("mkfifo '{}'", report.display())),
    )
    .unwrap();

    assert!(
        matches!(outcome, GateFixOutcome::Failed { .. }),
        "{outcome:?}"
    );
}

#[test]
fn a_huge_report_is_cut_to_one_short_line() {
    let w = world("report-huge");
    let report = w.root.join("unrelated-failure.txt");
    let mut text = "x".repeat(100_000);
    text.push('\n');
    text.push_str(&"second line\n".repeat(100_000));
    fs::write(w.root.join("big.txt"), text).unwrap();

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        1,
        |_, _| {
            spec(
                &w,
                &format!(
                    "cp '{}' '{}'",
                    w.root.join("big.txt").display(),
                    report.display()
                ),
            )
        },
    )
    .unwrap();

    match outcome {
        GateFixOutcome::Unrelated { summary, .. } => {
            assert!(summary.chars().count() <= 500, "{} chars", summary.len());
            assert!(
                !summary.contains('\n') && !summary.contains("second line"),
                "{summary}"
            );
        }
        other => panic!("expected Unrelated, got {other:?}"),
    }
}

#[test]
fn a_report_that_is_a_link_to_another_file_is_not_read() {
    let w = world("report-link");
    let secret = w.root.join("secret.txt");
    fs::write(&secret, "hunter2-private-contents\n").unwrap();
    let report = w.root.join("unrelated-failure.txt");

    let outcome = run_gate_with_fixes(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        1,
        |_, _| {
            spec(
                &w,
                &format!("ln -s '{}' '{}'", secret.display(), report.display()),
            )
        },
    )
    .unwrap();

    assert!(
        !matches!(outcome, GateFixOutcome::Unrelated { .. }),
        "a linked report was read: {outcome:?}"
    );
}

/// What follows a fix session runs as soon as the session ends, before the gate runs again, so what
/// it sees is the session's doing and nothing the gate or a later step did.
#[test]
fn the_after_session_step_runs_once_each_session_ends_before_the_gate_reruns() {
    let w = world("after-session");
    let seq = w.root.join("seq");
    let gate = Gate::Steps {
        steps: vec![sh(&format!(
            "echo gate >> '{}' && test -f fixed2",
            seq.display()
        ))],
        notes: Vec::new(),
    };
    let fixes = format!(
        "echo session >> '{}'; if test -f fixed; then touch fixed2; else touch fixed; fi",
        seq.display()
    );

    let outcome = run_gate_with_fixes_then(
        &w.store,
        "run-1",
        &gate,
        true,
        &w.gate_log,
        3,
        &[],
        |_, _| Ok(spec(&w, &fixes)),
        || {
            let mut seen = fs::read_to_string(&seq).unwrap_or_default();
            seen.push_str("after\n");
            fs::write(&seq, seen).unwrap();
        },
    )
    .unwrap();

    assert_eq!(outcome, GateFixOutcome::Passed { fix_attempts: 2 });
    assert_eq!(
        fs::read_to_string(&seq).unwrap(),
        "gate\nsession\nafter\ngate\nsession\nafter\ngate\n"
    );
}

/// Nobody is there to answer a fix session's question: the loop stops with it, before the gate runs
/// again on whatever the session left.
#[test]
fn a_fix_session_that_asks_a_question_stops_the_loop_with_it_before_the_gate_reruns() {
    let w = world("asks");
    let question = orq_orchestrator::parse_needs_input(
        r#"{"hook_event_name":"PreToolUse","tool_name":"AskUserQuestion","tool_input":{"questions":[{"question":"Which cache should I use?"}]}}"#,
    )
    .unwrap();

    let outcome = run_gate_with_fixes_then(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        2,
        &[],
        |_, _| Ok(spec(&w, "touch fixed")),
        || {
            orq_orchestrator::record_needs_input(&w.store, "run-1", &question).unwrap();
        },
    )
    .unwrap();

    assert_eq!(
        outcome,
        GateFixOutcome::NeedsInput {
            fix_attempts: 1,
            reason: "asked a question in an unattended run: Which cache should I use?".to_string(),
        }
    );
    let verify_starts = kinds(&w)
        .into_iter()
        .filter(|kind| *kind == pair("verify", "stage.started"))
        .count();
    assert_eq!(verify_starts, 1, "the gate does not run again");
}

/// After a fix session reports the failure unrelated, the gate runs once more with no change, as
/// the next attempt: a pass is recorded as a flake, a second failure as a failed re-run.
#[test]
fn a_re_run_after_an_unrelated_report_records_a_flake_when_it_passes_and_a_failed_re_run_when_not()
{
    for (tag, gate, passed, kind) in [
        ("rerun-green", "true", true, "gate.flaky"),
        ("rerun-red", "false", false, "gate.rerun_failed"),
    ] {
        let w = world(tag);
        let gate = Gate::Steps {
            steps: vec![sh("true"), sh(gate)],
            notes: Vec::new(),
        };

        let outcome = rerun_gate(
            &w.store,
            "run-1",
            &gate,
            true,
            &w.gate_log,
            &[],
            1,
            1,
            "billing clock test is flaky",
        )
        .unwrap();

        assert_eq!(outcome, passed, "{tag}");
        let events = w.store.events("run-1").unwrap();
        let noted: Vec<_> = events.iter().filter(|e| e.kind == kind).collect();
        assert_eq!(noted.len(), 1, "{tag}: {:?}", kinds(&w));
        assert_eq!(noted[0].stage.as_deref(), Some("verify"), "{tag}");
        assert_eq!(
            noted[0].attempt, 2,
            "{tag}: the re-run is the attempt after the fix session's"
        );
        assert_eq!(
            noted[0].payload["summary"], "billing clock test is flaky",
            "{tag}"
        );
        assert_eq!(
            noted[0].payload["step"], 1,
            "{tag}: the step that failed first"
        );
        assert!(
            !events.iter().any(|e| e.kind == "run.failed"),
            "{tag}: the re-run alone does not fail the run"
        );
        assert!(
            events
                .iter()
                .any(|e| e.kind == "stage.started" && e.attempt == 2),
            "{tag}: the gate ran again"
        );
    }
}

/// Every run of a scoped gate says on its start what it covers: a design group member's gate names the member
/// and the apps it tested, the run's final gate says it is the full gate; a re-run says it too.
#[test]
fn each_start_of_a_scoped_gate_says_its_scope_and_so_does_its_re_run() {
    let w = world("scoped");
    let member = GateScope::Member {
        member: "std".to_string(),
        apps: Some(vec!["shop".to_string()]),
    };

    let outcome = run_gate_with_fixes_scoped(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        2,
        &[],
        &member,
        |_, _| Ok(spec(&w, "touch fixed")),
        || {},
    )
    .unwrap();
    assert_eq!(outcome, GateFixOutcome::Passed { fix_attempts: 1 });
    let rerun = rerun_gate_scoped(
        &w.store,
        "run-1",
        &gate_needing_fixed(),
        true,
        &w.gate_log,
        &[],
        1,
        0,
        "flaky",
        &GateScope::Full,
    )
    .unwrap();
    assert!(rerun);

    let starts: Vec<serde_json::Value> = w
        .store
        .events("run-1")
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "stage.started" && e.stage.as_deref() == Some("verify"))
        .map(|e| e.payload)
        .collect();
    assert_eq!(starts.len(), 3, "{:?}", kinds(&w));
    for start in &starts[..2] {
        assert_eq!(start["scope"], "member");
        assert_eq!(start["member"], "std");
        assert_eq!(start["apps"], serde_json::json!(["shop"]));
    }
    assert_eq!(starts[2]["scope"], "full");
    assert!(starts[2].get("member").is_none() && starts[2].get("apps").is_none());
}
