use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use orq_orchestrator::{
    run_ci_fix_loop, CiFixConfig, CiFixOutcome, CiFixSteps, CiOutcome, FixSessionSpec, Gate,
    PushOutcome, RunRecord, RunStore, StoreError,
};

const SHA1: &str = "1111111111111111111111111111111111111111";
const SHA2: &str = "2222222222222222222222222222222222222222";
const SHA3: &str = "3333333333333333333333333333333333333333";

struct World {
    store: RunStore,
    root: PathBuf,
    worktree: PathBuf,
}

fn world(tag: &str) -> World {
    let root = orq_test_support::process_temp_dir()
        .join(format!("orq-ci-fix-{}-{tag}", std::process::id()));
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
    World {
        store,
        root,
        worktree,
    }
}

/// The scripted world the loop talks to: what CI says each time it is asked, what a push
/// answers, and what the fix session does.
struct Script {
    worktree: PathBuf,
    root: PathBuf,
    waits: VecDeque<CiOutcome>,
    pushes: VecDeque<PushOutcome>,
    /// Shell run by every fix session; `$LOG` is the failure log it was given.
    fix: String,
    waited: Vec<String>,
    sessions: Vec<u32>,
    pushed: u32,
    /// Make `wait` / `push` fail with a store error instead of answering.
    fail_wait: bool,
    fail_push: bool,
    /// Make `fix_session` fail, as when the session's permissions cannot be prepared.
    fail_session: Option<String>,
    /// For each fix session, as it ended: whether it had left `fixed` and whether the gate had run.
    ended: Vec<(bool, bool)>,
    /// The heads whose failed CI was retried, and why a retry cannot start (`None`: it starts).
    retried: Vec<String>,
    retry_refused: Option<String>,
    /// What each fix session's needs-input hook puts on the run, as the session ends.
    asks: Option<orq_orchestrator::NeedsInput>,
}

impl Script {
    fn new(w: &World, waits: Vec<CiOutcome>, pushes: Vec<PushOutcome>, fix: &str) -> Script {
        Script {
            worktree: w.worktree.clone(),
            root: w.root.clone(),
            waits: waits.into(),
            pushes: pushes.into(),
            fix: fix.to_string(),
            waited: Vec::new(),
            sessions: Vec::new(),
            pushed: 0,
            fail_wait: false,
            fail_push: false,
            fail_session: None,
            ended: Vec::new(),
            retried: Vec::new(),
            retry_refused: None,
            asks: None,
        }
    }
}

impl CiFixSteps for Script {
    fn wait(&mut self, head_sha: &str) -> Result<CiOutcome, StoreError> {
        self.waited.push(head_sha.to_string());
        if self.fail_wait {
            return Err(StoreError::NotFound("ci".to_string()));
        }
        Ok(self
            .waits
            .pop_front()
            .expect("CI was asked more often than scripted"))
    }
    fn push(&mut self) -> Result<PushOutcome, StoreError> {
        self.pushed += 1;
        if self.fail_push {
            return Err(StoreError::NotFound("push".to_string()));
        }
        Ok(self.pushes.pop_front().expect("a push was not scripted"))
    }
    fn failure_log(&mut self, failing: &[String]) -> String {
        format!("boom: {}\n", failing.join(", "))
    }
    fn retry(&mut self, head_sha: &str) -> Result<(), String> {
        self.retried.push(head_sha.to_string());
        self.retry_refused.clone().map_or(Ok(()), Err)
    }
    fn fix_session_ended(&mut self) {
        self.ended.push((
            self.worktree.join("fixed").exists(),
            self.worktree.join("gated").exists(),
        ));
        if let Some(need) = &self.asks {
            let store = RunStore::new(&self.root.join("state"));
            orq_orchestrator::record_needs_input(&store, "run-1", need).unwrap();
        }
    }
    fn fix_session(
        &mut self,
        attempt: u32,
        failure_log: &Path,
    ) -> Result<FixSessionSpec, StoreError> {
        self.sessions.push(attempt);
        if let Some(why) = &self.fail_session {
            return Err(StoreError::Corrupt(why.clone()));
        }
        Ok(FixSessionSpec {
            program: "sh".to_string(),
            args: vec!["-c".to_string(), self.fix.clone()],
            env: vec![(
                "LOG".to_string(),
                failure_log.to_string_lossy().into_owned(),
            )],
            cwd: self.worktree.clone(),
            session_id: Some("session-1".to_string()),
            log: self.root.join("fix.log"),
            terminal: false,
            exit_marker: None,
        })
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

fn config<'a>(w: &'a World, gate: &'a Gate, max_attempts: u32) -> CiFixConfig<'a> {
    CiFixConfig {
        gate,
        gate_enabled: true,
        gate_log: Box::leak(w.root.join("gate.log").into_boxed_path()),
        log_dir: Box::leak(w.worktree.join(".orq").into_boxed_path()),
        max_attempts,
        env: &[],
    }
}

fn red(names: &[&str]) -> CiOutcome {
    CiOutcome::Failed {
        failing: names.iter().map(|n| n.to_string()).collect(),
    }
}

fn pushed(sha: &str) -> PushOutcome {
    PushOutcome::Pushed {
        head_sha: sha.to_string(),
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
fn a_ci_that_is_green_the_first_time_starts_no_fix_session() {
    let w = world("green");
    let gate = gate_needing_fixed();
    let mut script = Script::new(&w, vec![CiOutcome::Passed], vec![], "exit 0");

    let outcome =
        run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script).unwrap();

    assert_eq!(outcome, CiFixOutcome::Passed { fix_attempts: 0 });
    assert_eq!(script.waited, [SHA1]);
    assert!(script.sessions.is_empty());
    assert_eq!(script.pushed, 0);
    assert!(
        !w.worktree.join(".orq").exists(),
        "no failure log without a failure"
    );
}

/// A fix session whose permissions cannot be prepared is not started: the loop stops with the
/// error, nothing is fixed, gated or pushed, and CI is not asked again.
#[test]
fn a_fix_session_that_cannot_be_prepared_is_not_started_and_the_loop_fails_saying_why() {
    let w = world("unprepared");
    let gate = gate_needing_fixed();
    let mut script = Script::new(&w, vec![red(&["build"])], vec![], "touch fixed");
    script.fail_session = Some("the settings still allow Bash(node a.mjs)".to_string());

    let outcome = run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script);

    let error = format!("{:?}", outcome.unwrap_err());
    assert!(error.contains("Bash(node a.mjs)"), "{error}");
    assert!(!w.worktree.join("fixed").exists(), "no session ran");
    assert_eq!(script.waited, [SHA1]);
    assert_eq!(script.pushed, 0);
    assert!(
        kinds(&w).is_empty(),
        "no stage was started: {:?}",
        kinds(&w)
    );
}

#[test]
fn failing_checks_are_written_into_the_worktree_fixed_gated_pushed_and_waited_on_again() {
    let w = world("repair");
    let gate = gate_needing_fixed();
    // The session only repairs the worktree if it was given the failure log.
    let mut script = Script::new(
        &w,
        vec![red(&["build", "lint"]), CiOutcome::Passed],
        vec![pushed(SHA2)],
        "grep -q 'boom: build, lint' \"$LOG\" && touch fixed",
    );

    let outcome =
        run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script).unwrap();

    assert_eq!(outcome, CiFixOutcome::Passed { fix_attempts: 1 });
    assert_eq!(
        script.waited,
        [SHA1, SHA2],
        "the second wait is for the commit that was pushed"
    );
    assert_eq!(script.sessions, [1]);
    assert_eq!(
        fs::read_to_string(w.worktree.join(".orq/ci-failure-1.log")).unwrap(),
        "boom: build, lint\n"
    );
    assert_eq!(
        kinds(&w),
        [
            pair("ci_fix", "stage.started"),
            pair("ci_fix", "stage.completed"),
            pair("verify", "stage.started"),
            pair("verify", "stage.completed"),
        ]
    );
}

#[test]
fn each_fix_attempt_gets_its_own_failure_log() {
    let w = world("two-logs");
    let gate = Gate::Skipped {
        reason: "none".to_string(),
    };
    let mut script = Script::new(
        &w,
        vec![red(&["first"]), red(&["second"]), CiOutcome::Passed],
        vec![pushed(SHA2), pushed(SHA3)],
        "exit 0",
    );

    let outcome =
        run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script).unwrap();

    assert_eq!(outcome, CiFixOutcome::Passed { fix_attempts: 2 });
    assert_eq!(script.waited, [SHA1, SHA2, SHA3]);
    assert_eq!(
        fs::read_to_string(w.worktree.join(".orq/ci-failure-1.log")).unwrap(),
        "boom: first\n"
    );
    assert_eq!(
        fs::read_to_string(w.worktree.join(".orq/ci-failure-2.log")).unwrap(),
        "boom: second\n"
    );
}

#[test]
fn a_ci_still_red_after_the_allowed_attempts_fails_the_run_and_keeps_the_worktree() {
    let w = world("still-red");
    let gate = Gate::Skipped {
        reason: "none".to_string(),
    };
    let mut script = Script::new(
        &w,
        vec![red(&["a"]), red(&["b"]), red(&["c"])],
        vec![pushed(SHA2), pushed(SHA3)],
        "exit 0",
    );

    let outcome =
        run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script).unwrap();

    assert_eq!(
        outcome,
        CiFixOutcome::Failed {
            fix_attempts: 2,
            failing: vec!["c".to_string()]
        }
    );
    assert_eq!(script.sessions, [1, 2]);
    assert!(w.worktree.exists(), "the worktree is kept for inspection");
    let last = w.store.events("run-1").unwrap().pop().unwrap();
    assert_eq!(last.kind, "run.failed");
    assert_eq!(
        last.stage.as_deref(),
        Some("ci_fix"),
        "a CI failure is not a verify failure"
    );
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
    let gate = Gate::Skipped {
        reason: "none".to_string(),
    };
    let mut script = Script::new(&w, vec![red(&["a"])], vec![], "exit 0");

    let outcome =
        run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 0), &mut script).unwrap();

    assert_eq!(
        outcome,
        CiFixOutcome::Failed {
            fix_attempts: 0,
            failing: vec!["a".to_string()]
        }
    );
    assert!(script.sessions.is_empty());
    assert_eq!(
        w.store.events("run-1").unwrap().pop().unwrap().kind,
        "run.failed"
    );
}

#[test]
fn a_ci_that_timed_out_errored_or_was_skipped_is_never_fixed() {
    for (tag, ci, expected) in [
        (
            "timeout",
            CiOutcome::TimedOut,
            CiFixOutcome::TimedOut { fix_attempts: 0 },
        ),
        (
            "error",
            CiOutcome::Errored {
                reason: "provider down".to_string(),
            },
            CiFixOutcome::Errored {
                fix_attempts: 0,
                reason: "provider down".to_string(),
            },
        ),
        ("skipped", CiOutcome::Skipped, CiFixOutcome::Skipped),
    ] {
        let w = world(tag);
        let gate = gate_needing_fixed();
        let mut script = Script::new(&w, vec![ci], vec![], "touch fixed");

        let outcome =
            run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script).unwrap();

        assert_eq!(outcome, expected, "{tag}");
        assert!(script.sessions.is_empty(), "{tag}");
        assert_eq!(script.pushed, 0, "{tag}");
    }
}

#[test]
fn a_fix_that_leaves_the_gate_red_is_not_pushed_and_fails_the_run() {
    let w = world("gate-red");
    let gate = gate_needing_fixed();
    let mut script = Script::new(&w, vec![red(&["build"])], vec![], "exit 0");

    let outcome =
        run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script).unwrap();

    assert_eq!(
        outcome,
        CiFixOutcome::GateFailed {
            fix_attempts: 1,
            step: 0,
            exit_code: Some(1)
        }
    );
    assert_eq!(script.pushed, 0, "nothing red is published");
    assert_eq!(script.waited, [SHA1]);
    let last = w.store.events("run-1").unwrap().pop().unwrap();
    assert_eq!(last.kind, "run.failed");
    assert_eq!(
        last.stage.as_deref(),
        Some("ci_fix"),
        "a CI failure is not a verify failure"
    );
    assert!(
        last.payload["reason"].as_str().unwrap().contains("gate"),
        "{}",
        last.payload
    );
}

#[test]
fn a_push_that_fails_after_a_fix_fails_the_run_without_waiting_again() {
    let w = world("push-fails");
    let gate = Gate::Skipped {
        reason: "none".to_string(),
    };
    let mut script = Script::new(
        &w,
        vec![red(&["build"])],
        vec![PushOutcome::Failed {
            reason: "rejected".to_string(),
        }],
        "exit 0",
    );

    let outcome =
        run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script).unwrap();

    assert_eq!(
        outcome,
        CiFixOutcome::PushFailed {
            fix_attempts: 1,
            reason: "rejected".to_string()
        }
    );
    assert_eq!(script.waited, [SHA1]);
    let last = w.store.events("run-1").unwrap().pop().unwrap();
    assert_eq!(last.kind, "run.failed");
    assert_eq!(
        last.stage.as_deref(),
        Some("ci_fix"),
        "a CI failure is not a verify failure"
    );
    assert!(
        last.payload["reason"]
            .as_str()
            .unwrap()
            .contains("rejected"),
        "{}",
        last.payload
    );
}

#[test]
fn an_unknown_run_is_an_error_and_nothing_is_asked() {
    let w = world("unknown");
    let gate = Gate::Skipped {
        reason: "none".to_string(),
    };
    let mut script = Script::new(&w, vec![CiOutcome::Passed], vec![], "exit 0");

    let result = run_ci_fix_loop(&w.store, "ghost", SHA1, &config(&w, &gate, 2), &mut script);

    assert!(result.is_err());
    assert!(script.waited.is_empty());
}

#[cfg(unix)]
#[test]
fn a_failure_log_is_never_written_through_a_planted_symlink() {
    let w = world("symlink");
    let gate = Gate::Skipped {
        reason: "none".to_string(),
    };
    let victim = w.root.join("victim.txt");
    fs::write(&victim, "precious\n").unwrap();
    fs::create_dir_all(w.worktree.join(".orq")).unwrap();
    std::os::unix::fs::symlink(&victim, w.worktree.join(".orq/ci-failure-1.log")).unwrap();
    let mut script = Script::new(
        &w,
        vec![red(&["build"]), CiOutcome::Passed],
        vec![pushed(SHA2)],
        "exit 0",
    );

    let result =
        run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script).unwrap();

    assert_eq!(result, CiFixOutcome::Passed { fix_attempts: 1 });
    assert_eq!(
        fs::read_to_string(&victim).unwrap(),
        "precious\n",
        "nothing was written through the link"
    );
}

#[cfg(unix)]
#[test]
fn a_failure_log_is_readable_by_its_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let w = world("mode");
    let gate = Gate::Skipped {
        reason: "none".to_string(),
    };
    let mut script = Script::new(
        &w,
        vec![red(&["build"]), CiOutcome::Passed],
        vec![pushed(SHA2)],
        "exit 0",
    );

    run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script).unwrap();

    let mode = fs::metadata(w.worktree.join(".orq/ci-failure-1.log"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
}

#[test]
fn an_error_while_waiting_on_ci_propagates_before_anything_else_happens() {
    let w = world("wait-error");
    let gate = Gate::Skipped {
        reason: "none".to_string(),
    };
    let mut script = Script::new(&w, vec![], vec![], "exit 0");
    script.fail_wait = true;

    let result = run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script);

    assert!(result.is_err(), "{result:?}");
    assert!(script.sessions.is_empty());
    assert_eq!(script.pushed, 0);
    assert!(kinds(&w).is_empty(), "{:?}", kinds(&w));
}

#[test]
fn an_error_while_pushing_a_fix_propagates_without_waiting_again() {
    let w = world("push-error");
    let gate = Gate::Skipped {
        reason: "none".to_string(),
    };
    let mut script = Script::new(&w, vec![red(&["build"])], vec![], "exit 0");
    script.fail_push = true;

    let result = run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script);

    assert!(result.is_err(), "{result:?}");
    assert_eq!(script.waited, [SHA1]);
    assert_eq!(script.sessions, [1], "the fix ran, the push is what failed");
}

#[test]
fn a_log_directory_that_is_not_a_directory_stops_the_loop_before_any_session() {
    let w = world("log-dir-file");
    let gate = Gate::Skipped {
        reason: "none".to_string(),
    };
    fs::write(w.worktree.join(".orq"), "in the way").unwrap();
    let mut script = Script::new(&w, vec![red(&["build"])], vec![], "exit 0");

    let result = run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script);

    assert!(result.is_err(), "{result:?}");
    assert!(script.sessions.is_empty());
    assert_eq!(script.pushed, 0);
}

#[test]
fn a_fix_session_whose_log_cannot_be_opened_is_not_pushed() {
    let w = world("session-log");
    let gate = Gate::Skipped {
        reason: "none".to_string(),
    };
    let mut script = Script::new(&w, vec![red(&["build"])], vec![pushed(SHA2)], "exit 0");
    script.root = w.root.join("missing-dir");

    let result = run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script);

    assert!(result.is_err(), "{result:?}");
    assert_eq!(script.pushed, 0);
    assert_eq!(
        script.waited,
        [SHA1],
        "CI is not asked about a fix that never ran"
    );
}

#[cfg(unix)]
#[test]
fn a_failure_log_is_never_written_through_a_symlinked_ancestor_directory() {
    let w = world("ancestor");
    let gate = Gate::Skipped {
        reason: "none".to_string(),
    };
    let outside = w.root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, w.worktree.join(".orq")).unwrap();
    let mut script = Script::new(&w, vec![red(&["build"])], vec![], "exit 0");
    let mut cfg = config(&w, &gate, 2);
    cfg.log_dir = Box::leak(w.worktree.join(".orq/logs").into_boxed_path());

    let result = run_ci_fix_loop(&w.store, "run-1", SHA1, &cfg, &mut script);

    assert!(result.is_err(), "{result:?}");
    assert_eq!(
        fs::read_dir(&outside).unwrap().count(),
        0,
        "nothing was written outside the worktree"
    );
    assert!(script.sessions.is_empty());
}

#[cfg(unix)]
#[test]
fn a_symlink_deeper_in_the_log_directory_path_is_rejected_too() {
    let w = world("deep-ancestor");
    let gate = Gate::Skipped {
        reason: "none".to_string(),
    };
    let outside = w.root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(w.worktree.join(".orq")).unwrap();
    std::os::unix::fs::symlink(&outside, w.worktree.join(".orq/nested")).unwrap();
    let mut script = Script::new(&w, vec![red(&["build"])], vec![], "exit 0");
    let mut cfg = config(&w, &gate, 2);
    cfg.log_dir = Box::leak(w.worktree.join(".orq/nested/logs").into_boxed_path());

    let result = run_ci_fix_loop(&w.store, "run-1", SHA1, &cfg, &mut script);

    assert!(result.is_err(), "{result:?}");
    assert_eq!(
        fs::read_dir(&outside).unwrap().count(),
        0,
        "nothing was written outside the worktree"
    );
    assert!(script.sessions.is_empty());
}

#[cfg(unix)]
#[test]
fn a_log_directory_spelled_with_parent_components_cannot_hide_a_symlink() {
    let w = world("parent-components");
    let gate = Gate::Skipped {
        reason: "none".to_string(),
    };
    let outside = w.root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(w.worktree.join("sub")).unwrap();
    std::os::unix::fs::symlink(&outside, w.worktree.join(".orq")).unwrap();
    let mut script = Script::new(&w, vec![red(&["build"])], vec![], "exit 0");
    let mut cfg = config(&w, &gate, 2);
    cfg.log_dir = Box::leak(w.worktree.join("sub/../.orq/logs").into_boxed_path());

    let result = run_ci_fix_loop(&w.store, "run-1", SHA1, &cfg, &mut script);

    assert!(result.is_err(), "{result:?}");
    assert_eq!(
        fs::read_dir(&outside).unwrap().count(),
        0,
        "nothing was written outside the worktree"
    );
    assert!(script.sessions.is_empty());
}

#[test]
fn a_failure_log_left_by_an_earlier_invocation_is_kept_and_the_loop_still_proceeds() {
    let w = world("retry");
    let gate = Gate::Skipped {
        reason: "none".to_string(),
    };
    fs::create_dir_all(w.worktree.join(".orq")).unwrap();
    fs::write(
        w.worktree.join(".orq/ci-failure-1.log"),
        "from an earlier invocation\n",
    )
    .unwrap();
    let mut script = Script::new(
        &w,
        vec![red(&["build"]), CiOutcome::Passed],
        vec![pushed(SHA2)],
        "cat \"$LOG\" > \"$LOG.seen\"",
    );

    let result =
        run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script).unwrap();

    assert_eq!(result, CiFixOutcome::Passed { fix_attempts: 1 });
    assert_eq!(
        fs::read_to_string(w.worktree.join(".orq/ci-failure-1.log")).unwrap(),
        "from an earlier invocation\n",
        "the earlier log is not overwritten"
    );
    let seen: Vec<_> = fs::read_dir(w.worktree.join(".orq"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "seen"))
        .collect();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        fs::read_to_string(&seen[0]).unwrap(),
        "boom: build\n",
        "the session was given the fresh log"
    );
}

#[test]
fn the_gate_that_follows_a_ci_fix_runs_with_the_run_environment() {
    let w = world("gate-env");
    let gate = Gate::Steps {
        steps: vec![sh("test \"$TDD_DB\" = test_shop && test -f fixed")],
        notes: Vec::new(),
    };
    let env = vec![("TDD_DB".to_string(), "test_shop".to_string())];
    let mut script = Script::new(
        &w,
        vec![red(&["build"]), CiOutcome::Passed],
        vec![pushed(SHA2)],
        "touch fixed",
    );

    let outcome = run_ci_fix_loop(
        &w.store,
        "run-1",
        SHA1,
        &CiFixConfig {
            env: &env,
            ..config(&w, &gate, 1)
        },
        &mut script,
    )
    .unwrap();

    assert_eq!(outcome, CiFixOutcome::Passed { fix_attempts: 1 });
}

/// A fix session that reports `deploy check is flaky` in the run's report file.
fn reporting_unrelated(w: &World) -> String {
    let report = w.worktree.join(".orq").join("unrelated-failure.txt");
    format!("printf 'deploy check is flaky\\n' > '{}'", report.display())
}

fn payloads(w: &World, kind: &str) -> Vec<(String, u32, serde_json::Value)> {
    w.store
        .events("run-1")
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == kind)
        .map(|e| (e.stage.unwrap_or_default(), e.attempt, e.payload))
        .collect()
}

#[test]
fn a_fix_session_that_reports_an_unrelated_failure_gets_ci_retried_once_and_a_failed_retry_stops_the_loop(
) {
    let w = world("unrelated");
    let gate = gate_needing_fixed();
    let mut script = Script::new(
        &w,
        vec![red(&["lint"]), red(&["lint"])],
        vec![],
        &reporting_unrelated(&w),
    );

    let outcome =
        run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script).unwrap();

    assert_eq!(
        outcome,
        CiFixOutcome::Unrelated {
            fix_attempts: 1,
            summary: "deploy check is flaky".to_string(),
            rerun: "the re-run failed too".to_string(),
        }
    );
    assert_eq!(script.retried, vec![SHA1], "retried once, with no change");
    assert_eq!(script.waited, vec![SHA1, SHA1]);
    assert_eq!(script.pushed, 0);
    assert_eq!(script.sessions, vec![1], "the retry starts no fix session");
    assert_eq!(
        payloads(&w, "ci.rerun_failed"),
        vec![(
            "ci".to_string(),
            1,
            serde_json::json!({"summary": "deploy check is flaky", "failing": ["lint"], "rerun": "the re-run failed too", "started": true})
        )]
    );
    assert!(
        !kinds(&w).iter().any(|(_, kind)| kind == "run.failed"),
        "{:?}",
        kinds(&w)
    );
}

#[test]
fn a_ci_retry_that_passes_after_an_unrelated_report_is_a_pass_noted_as_a_flake() {
    let w = world("unrelated-flaky");
    let gate = gate_needing_fixed();
    let mut script = Script::new(
        &w,
        vec![red(&["lint"]), CiOutcome::Passed],
        vec![],
        &reporting_unrelated(&w),
    );

    let outcome =
        run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script).unwrap();

    assert_eq!(outcome, CiFixOutcome::Passed { fix_attempts: 1 });
    assert_eq!(script.retried, vec![SHA1]);
    assert_eq!(script.pushed, 0);
    assert_eq!(
        payloads(&w, "ci.flaky"),
        vec![(
            "ci".to_string(),
            1,
            serde_json::json!({"summary": "deploy check is flaky", "failing": ["lint"]})
        )]
    );
}

#[test]
fn a_ci_retry_that_cannot_start_stops_the_loop_saying_why() {
    let w = world("unrelated-no-retry");
    let gate = gate_needing_fixed();
    let mut script = Script::new(&w, vec![red(&["lint"])], vec![], &reporting_unrelated(&w));
    script.retry_refused = Some("no failed workflow run to re-run".to_string());

    let outcome =
        run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script).unwrap();

    let rerun = "the re-run could not be started: no failed workflow run to re-run".to_string();
    assert_eq!(
        outcome,
        CiFixOutcome::Unrelated {
            fix_attempts: 1,
            summary: "deploy check is flaky".to_string(),
            rerun: rerun.clone()
        }
    );
    assert_eq!(script.waited, vec![SHA1], "nothing to wait on");
    let payload = payloads(&w, "ci.rerun_failed")[0].2.clone();
    assert_eq!(payload["rerun"], rerun.as_str());
    assert_eq!(
        payload["started"], false,
        "the Timeline tells a refused retry from a failed one: {payload}"
    );
    assert_eq!(
        payload["reason"], "no failed workflow run to re-run",
        "{payload}"
    );
}

#[test]
fn a_report_left_by_an_earlier_session_does_not_stop_a_ci_fix_that_works() {
    let w = world("unrelated-stale");
    let gate = gate_needing_fixed();
    fs::create_dir_all(w.worktree.join(".orq")).unwrap();
    fs::write(
        w.worktree.join(".orq").join("unrelated-failure.txt"),
        "old news\n",
    )
    .unwrap();
    let mut script = Script::new(
        &w,
        vec![red(&["lint"]), CiOutcome::Passed],
        vec![pushed(SHA2)],
        "touch fixed",
    );

    let outcome =
        run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script).unwrap();

    assert_eq!(outcome, CiFixOutcome::Passed { fix_attempts: 1 });
}

/// What follows a CI fix session runs as soon as the session ends, before the gate, so what it sees
/// is the session's doing and nothing the gate did.
#[test]
fn the_fix_session_ended_step_runs_once_the_session_ends_before_the_gate() {
    let w = world("session-ended");
    let gate = Gate::Steps {
        steps: vec![sh("touch gated && test -f fixed")],
        notes: Vec::new(),
    };
    let mut script = Script::new(
        &w,
        vec![red(&["build"]), CiOutcome::Passed],
        vec![pushed(SHA2)],
        "touch fixed",
    );

    let outcome =
        run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 1), &mut script).unwrap();

    assert_eq!(outcome, CiFixOutcome::Passed { fix_attempts: 1 });
    assert_eq!(script.ended, vec![(true, false)]);
}

/// Nobody answers a CI fix session: one that asked a question stops the loop with it, before its fix
/// is gated or pushed.
#[test]
fn a_fix_session_that_asks_a_question_stops_the_loop_with_it_before_the_gate_and_the_push() {
    let w = world("asks");
    let gate = gate_needing_fixed();
    let mut script = Script::new(
        &w,
        vec![red(&["build"]), CiOutcome::Passed],
        vec![pushed(SHA2)],
        "touch fixed",
    );
    script.asks = Some(
        orq_orchestrator::parse_needs_input(
            r#"{"hook_event_name":"PreToolUse","tool_name":"AskUserQuestion","tool_input":{"questions":[{"question":"Should I skip the flaky check?"}]}}"#,
        )
        .unwrap(),
    );

    let outcome =
        run_ci_fix_loop(&w.store, "run-1", SHA1, &config(&w, &gate, 2), &mut script).unwrap();

    assert_eq!(
        outcome,
        CiFixOutcome::NeedsInput {
            fix_attempts: 1,
            reason: "asked a question in an unattended run: Should I skip the flaky check?"
                .to_string(),
        }
    );
    assert_eq!(script.pushed, 0, "the fix is not pushed");
    assert!(
        !kinds(&w).contains(&pair("verify", "stage.started")),
        "the gate does not run on the fix: {:?}",
        kinds(&w)
    );
}
