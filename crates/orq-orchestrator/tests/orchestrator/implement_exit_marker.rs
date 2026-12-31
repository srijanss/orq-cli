//! A session that writes its exit marker is closed by orq, so push and review follow without anyone
//! closing the session by hand.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use orq_orchestrator::{run_implement_stage, ImplementSession, RunStore};

use crate::support::{commit_file, git, implement_run, remote_and_clone, run_record, scratch};

fn setup(tag: &str) -> (RunStore, PathBuf) {
    let run = implement_run("orq-exit-marker", tag);
    (run.store, run.root)
}

/// Whether the process whose id `pid_file` holds soon stops running. Its descendants sleep far longer
/// than this waits, so one that stops was killed.
pub(crate) fn killed_soon(pid_file: &std::path::Path) -> bool {
    let pid = fs::read_to_string(pid_file).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let ps = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", pid.trim()])
            .output()
            .expect("ps runs");
        let problem = String::from_utf8_lossy(&ps.stderr);
        assert!(
            problem.trim().is_empty(),
            "could not look up process {pid}: {problem}"
        );
        // No row: no such process. A row's state starts with Z for a zombie.
        let state = String::from_utf8_lossy(&ps.stdout);
        if state.trim().is_empty() || state.trim_start().starts_with('Z') {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn args(script: &str) -> Vec<String> {
    vec!["-c".to_string(), script.to_string()]
}

#[test]
fn a_killed_descendant_nothing_has_reaped_yet_counts_as_gone() {
    let dir = orq_test_support::TempDir::new("zombie-descendant");
    let pid = dir.path().join("pid");
    // Left unreaped, it stays a zombie that signal 0 still finds, as a killed orphan does under an
    // init that is slow to reap.
    let mut child = std::process::Command::new("true")
        .spawn()
        .expect("true runs");
    fs::write(&pid, child.id().to_string()).unwrap();

    assert!(killed_soon(&pid), "a zombie is not running");

    child.wait().unwrap();
}

#[test]
fn a_session_that_wrote_its_marker_but_keeps_running_is_closed_and_counts_as_finished() {
    let (store, root) = setup("closed");
    let marker = root.join("worktree/done.marker");
    let args = args(&format!("touch {}; sleep 30", marker.display()));
    let session = ImplementSession {
        program: "sh",
        args: &args,
        env: &[],
        cwd: &root.join("worktree"),
        session_id: None,
        log: &root.join("implement.log"),
        terminal: false,
        exit_marker: Some(&marker),
    };

    let started = Instant::now();
    let outcome = run_implement_stage(&store, "run-1", &session).unwrap();

    assert!(
        started.elapsed() < Duration::from_secs(10),
        "took {:?}",
        started.elapsed()
    );
    assert!(outcome.success, "{outcome:?}");
    let kinds: Vec<String> = store
        .events("run-1")
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert_eq!(kinds, ["stage.started", "stage.completed"]);
}

#[test]
fn without_a_marker_file_the_session_ends_on_its_own_exit_status() {
    let (store, root) = setup("failing");
    let marker = root.join("worktree/done.marker");
    let args = args("exit 3");
    let session = ImplementSession {
        program: "sh",
        args: &args,
        env: &[],
        cwd: &root.join("worktree"),
        session_id: None,
        log: &root.join("implement.log"),
        terminal: false,
        exit_marker: Some(&marker),
    };

    let outcome = run_implement_stage(&store, "run-1", &session).unwrap();

    assert!(!outcome.success);
    assert_eq!(outcome.exit_code, Some(3));
}

#[test]
fn a_marker_left_from_an_earlier_session_does_not_close_a_new_one_at_once() {
    let (store, root) = setup("stale");
    let marker = root.join("worktree/done.marker");
    fs::write(&marker, "old").unwrap();
    let args = args("sleep 1; exit 3");
    let session = ImplementSession {
        program: "sh",
        args: &args,
        env: &[],
        cwd: &root.join("worktree"),
        session_id: None,
        log: &root.join("implement.log"),
        terminal: false,
        exit_marker: Some(&marker),
    };

    let outcome = run_implement_stage(&store, "run-1", &session).unwrap();

    assert_eq!(
        outcome.exit_code,
        Some(3),
        "the stale marker ended the session early"
    );
}

fn session<'a>(
    root: &'a std::path::Path,
    args: &'a [String],
    marker: &'a std::path::Path,
) -> ImplementSession<'a> {
    ImplementSession {
        program: "sh",
        args,
        env: &[],
        cwd: Box::leak(Box::new(root.join("worktree"))),
        session_id: None,
        log: Box::leak(Box::new(root.join("implement.log"))),
        terminal: false,
        exit_marker: Some(marker),
    }
}

#[test]
fn a_stale_marker_that_cannot_be_removed_fails_the_stage_instead_of_closing_the_new_session() {
    let (store, root) = setup("unremovable");
    let marker = root.join("worktree/done.marker");
    fs::create_dir(&marker).unwrap();
    let args = args("sleep 30");

    let started = Instant::now();
    let outcome = run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();

    assert!(!outcome.success, "{outcome:?}");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_descendant_of_a_closed_session_does_not_outlive_the_stage() {
    let (store, root) = setup("descendant");
    let marker = root.join("worktree/done.marker");
    let late = root.join("worktree/late.txt");
    let pid = root.join("worktree/descendant.pid");
    let args = args(&format!(
        "(sleep 30; touch {}) & echo $! > {}; touch {}; sleep 30",
        late.display(),
        pid.display(),
        marker.display()
    ));

    let outcome = run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();
    assert!(outcome.success, "{outcome:?}");

    assert!(
        killed_soon(&pid) && !late.exists(),
        "a descendant kept running after the session was closed"
    );
}

#[test]
fn a_descendant_of_a_session_that_wrote_its_marker_and_exited_does_not_outlive_the_stage() {
    let (store, root) = setup("exited");
    let marker = root.join("worktree/done.marker");
    let late = root.join("worktree/late-exit.txt");
    let pid = root.join("worktree/descendant.pid");
    let args = args(&format!(
        "(sleep 30; touch {}) & echo $! > {}; touch {}",
        late.display(),
        pid.display(),
        marker.display()
    ));

    let outcome = run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();
    assert!(outcome.success, "{outcome:?}");

    assert!(
        killed_soon(&pid) && !late.exists(),
        "a descendant kept running after the session exited"
    );
}

fn terminal_session<'a>(
    root: &'a std::path::Path,
    args: &'a [String],
    marker: &'a std::path::Path,
) -> ImplementSession<'a> {
    ImplementSession {
        terminal: true,
        ..session(root, args, marker)
    }
}

#[test]
fn terminal_session_descendants_do_not_outlive_a_closed_or_exited_session() {
    for (tag, tail) in [("term-closed", "sleep 30"), ("term-exited", "true")] {
        let (store, root) = setup(tag);
        let marker = root.join("worktree/done.marker");
        let late = root.join("worktree/late.txt");
        let pid = root.join("worktree/descendant.pid");
        let args = args(&format!(
            "(sleep 30; touch {}) & echo $! > {}; touch {}; {tail}",
            late.display(),
            pid.display(),
            marker.display()
        ));

        let outcome =
            run_implement_stage(&store, "run-1", &terminal_session(&root, &args, &marker)).unwrap();
        assert!(outcome.success, "{tag}: {outcome:?}");

        assert!(
            killed_soon(&pid) && !late.exists(),
            "{tag}: a descendant kept running"
        );
    }
}

fn stage_failure_reason(store: &RunStore) -> String {
    let events = store.events("run-1").unwrap();
    let failed = events
        .iter()
        .find(|e| e.kind == "stage.failed")
        .expect("the stage failed");
    failed.payload["reason"].as_str().unwrap().to_string()
}

#[test]
fn a_session_that_writes_a_problem_into_its_marker_fails_the_stage_with_that_problem() {
    let (store, root) = setup("reported");
    let marker = root.join("worktree/done.marker");
    let args = args(&format!(
        "echo 'the review could not run' > {}; sleep 30",
        marker.display()
    ));

    let outcome = run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();

    assert!(!outcome.success, "{outcome:?}");
    assert!(stage_failure_reason(&store).contains("the review could not run"));
}

#[test]
fn a_session_that_writes_a_problem_and_exits_by_itself_fails_the_stage_too() {
    let (store, root) = setup("reported-exit");
    let marker = root.join("worktree/done.marker");
    let args = args(&format!(
        "echo 'the review could not run' > {}; exit 0",
        marker.display()
    ));

    let outcome = run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();

    assert!(!outcome.success, "{outcome:?}");
    assert!(stage_failure_reason(&store).contains("the review could not run"));
}

#[test]
fn a_marker_that_is_not_a_plain_file_fails_the_stage_and_is_not_followed() {
    for (tag, make) in [("dir", "mkdir"), ("link", "ln -s /etc/hostname")] {
        let (store, root) = setup(&format!("not-plain-{tag}"));
        let marker = root.join("worktree/done.marker");
        let args = args(&format!("{make} {}; sleep 30", marker.display()));

        let outcome =
            run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();

        assert!(!outcome.success, "{tag}: {outcome:?}");
        let reason = stage_failure_reason(&store);
        assert!(reason.contains("not a plain file"), "{tag}: {reason}");
    }
}

#[test]
fn what_a_session_reports_is_cleaned_before_it_is_recorded() {
    let (store, root) = setup("cleaned");
    let marker = root.join("worktree/done.marker");
    let script = format!(
        "printf 'first\\033[2Jline\\ntoken=ghp_abcdefghijklmnopqrstuvwxyz0123456789 ' > {m}; head -c 100000 /dev/zero | tr '\\0' x >> {m}; sleep 30",
        m = marker.display()
    );
    let args = args(&script);

    let outcome = run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();

    assert!(!outcome.success, "{outcome:?}");
    let reason = stage_failure_reason(&store);
    assert!(reason.contains("first"), "{reason}");
    assert!(!reason.chars().any(char::is_control), "{reason:?}");
    assert!(
        !reason.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
        "{reason}"
    );
    assert!(
        reason.chars().count() < 2500,
        "{} chars",
        reason.chars().count()
    );
}

#[test]
fn a_report_of_a_few_paragraphs_is_recorded_whole() {
    let (store, root) = setup("long-report");
    let marker = root.join("worktree/done.marker");
    let script = format!(
        "{{ printf 'HEADMARK '; for n in $(seq 1 250); do printf 'word%s ' $n; done; printf 'TAILMARK'; }} > {m}; sleep 30",
        m = marker.display()
    );
    let args = args(&script);

    let outcome = run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();

    assert!(!outcome.success, "{outcome:?}");
    let reason = stage_failure_reason(&store);
    assert!(
        reason.contains("HEADMARK") && reason.contains("TAILMARK"),
        "{reason}"
    );
}

#[test]
fn blanks_alone_count_as_finished_but_a_report_after_them_still_fails_the_stage() {
    for (tag, blanks, says) in [
        ("short", 600, "the review could not run"),
        ("past-the-read-limit", 100_000, "marker"),
    ] {
        let (store, root) = setup(&format!("blanks-{tag}"));
        let marker = root.join("worktree/done.marker");
        let script = format!(
            "head -c {blanks} /dev/zero | tr '\\0' ' ' > {m}; echo 'the review could not run' >> {m}; sleep 30",
            m = marker.display()
        );
        let args = args(&script);

        let outcome =
            run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();

        assert!(!outcome.success, "{tag}: {outcome:?}");
        let reason = stage_failure_reason(&store);
        assert!(reason.contains(says), "{tag}: {reason}");
    }

    let (store, root) = setup("blanks-only");
    let marker = root.join("worktree/done.marker");
    let args = args(&format!("echo > {}; sleep 30", marker.display()));
    let outcome = run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();
    assert!(outcome.success, "{outcome:?}");
}

#[test]
fn a_session_that_failed_by_its_exit_status_keeps_that_failure_whatever_its_marker_says() {
    let (store, root) = setup("reported-and-exit-3");
    let marker = root.join("worktree/done.marker");
    let args = args(&format!(
        "echo 'the review could not run' > {}; exit 3",
        marker.display()
    ));

    let outcome = run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();

    assert!(!outcome.success, "{outcome:?}");
    assert_eq!(outcome.exit_code, Some(3));
    assert_eq!(outcome.reported, None);
    assert!(
        stage_failure_reason(&store).contains('3'),
        "{}",
        stage_failure_reason(&store)
    );
}

#[test]
fn a_session_killed_by_a_signal_keeps_that_failure_whatever_its_marker_says() {
    let (store, root) = setup("reported-and-killed");
    let marker = root.join("worktree/done.marker");
    let args = args(&format!(
        "echo 'the review could not run' > {}; kill -9 $$",
        marker.display()
    ));

    let outcome = run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();

    assert!(!outcome.success, "{outcome:?}");
    assert_eq!(outcome.exit_code, None);
    assert_eq!(outcome.reported, None);
    assert!(
        !stage_failure_reason(&store).contains("reported a problem"),
        "{}",
        stage_failure_reason(&store)
    );
}

#[test]
fn a_marker_that_cannot_be_read_fails_an_otherwise_successful_session() {
    let (store, root) = setup("unreadable");
    // The folder turning into a file is an error for any user; a permission would not stop root.
    let folder = root.join("worktree/markers");
    fs::create_dir_all(&folder).unwrap();
    let marker = folder.join("done.marker");
    let args = args(&format!(
        "rmdir {f}; touch {f}; exit 0",
        f = folder.display()
    ));

    let outcome = run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();

    assert!(!outcome.success, "{outcome:?}");
    let reason = stage_failure_reason(&store);
    assert!(reason.contains("could not be read"), "{reason}");
}

fn notes_events(store: &RunStore) -> Vec<String> {
    store
        .events("run-1")
        .unwrap()
        .iter()
        .filter(|e| e.kind == "session.notes")
        .map(|e| e.payload["notes"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_marker_saying_ok_with_notes_passes_the_stage_and_records_the_notes() {
    let (store, root) = setup("ok-notes");
    let marker = root.join("worktree/done.marker");
    let script = format!(
        "printf 'OK\\nthe review found one low finding, left open\\ntoken=ghp_abcdefghijklmnopqrstuvwxyz0123456789\\n' > {}; sleep 30",
        marker.display()
    );
    let args = args(&script);

    let outcome = run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();

    assert!(outcome.success, "{outcome:?}");
    assert_eq!(outcome.reported, None);
    let notes = notes_events(&store);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("one low finding"), "{notes:?}");
    assert!(
        !notes[0].contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
        "{notes:?}"
    );
    assert!(!notes[0].chars().any(char::is_control), "{notes:?}");
}

#[test]
fn only_the_first_line_decides_and_anything_but_ok_or_empty_is_a_problem() {
    // (marker text as printf format, passes, text the failure reason must hold)
    let cases: [(&str, bool, &str); 8] = [
        ("", true, ""),
        ("OK\\n", true, ""),
        ("OK", true, ""),
        ("  OK  \\n\\nnothing else to report\\n", true, ""),
        (
            "PROBLEM\\nthe review never ended done\\n",
            false,
            "the review never ended done",
        ),
        ("PROBLEM: tests are failing\\n", false, "tests are failing"),
        (
            "all done, one low left open\\n",
            false,
            "all done, one low left open",
        ),
        (
            "a note first\\nPROBLEM the build is red\\n",
            false,
            "the build is red",
        ),
    ];
    for (n, (text, passes, says)) in cases.into_iter().enumerate() {
        let (store, root) = setup(&format!("first-line-{n}"));
        let marker = root.join("worktree/done.marker");
        let args = args(&format!("printf '{text}' > {}; sleep 30", marker.display()));

        let outcome =
            run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();

        assert_eq!(outcome.success, passes, "{text:?}: {outcome:?}");
        if !passes {
            let reason = stage_failure_reason(&store);
            assert!(reason.contains(says), "{text:?}: {reason}");
        }
    }
}

#[test]
fn a_problem_or_a_failed_stage_records_no_notes_and_a_bare_problem_says_it_had_no_reason() {
    let (store, root) = setup("bare-problem");
    let marker = root.join("worktree/done.marker");
    let bare_args = args(&format!(
        "printf 'PROBLEM\\n' > {}; sleep 30",
        marker.display()
    ));
    let outcome =
        run_implement_stage(&store, "run-1", &session(&root, &bare_args, &marker)).unwrap();
    assert!(!outcome.success, "{outcome:?}");
    assert!(stage_failure_reason(&store).contains("without saying what"));
    assert!(notes_events(&store).is_empty());

    let (store, root) = setup("ok-alone");
    let marker = root.join("worktree/done.marker");
    let ok_args = args(&format!("printf 'OK\\n' > {}; sleep 30", marker.display()));
    let outcome = run_implement_stage(&store, "run-1", &session(&root, &ok_args, &marker)).unwrap();
    assert!(outcome.success, "{outcome:?}");
    assert!(notes_events(&store).is_empty());
}

#[test]
fn ok_followed_by_a_colon_or_a_space_and_text_finishes_with_that_text_as_notes() {
    // (marker text as printf format, passes, the notes recorded or the failure reason)
    let cases: [(&str, bool, Option<&str>); 6] = [
        (
            "OK: committed abc. Review done.\\n",
            true,
            Some("committed abc. Review done."),
        ),
        ("OK committed abc\\n", true, Some("committed abc")),
        ("OK:\\n", true, None),
        (
            "OK\\nfirst note\\nsecond note\\n",
            true,
            Some("first note second note"),
        ),
        ("OKAY\\n", false, Some("OKAY")),
        ("OKish done\\n", false, Some("OKish done")),
    ];
    for (n, (text, passes, says)) in cases.into_iter().enumerate() {
        let (store, root) = setup(&format!("ok-text-{n}"));
        let marker = root.join("worktree/done.marker");
        let args = args(&format!("printf '{text}' > {}; sleep 30", marker.display()));

        let outcome =
            run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();

        assert_eq!(outcome.success, passes, "{text:?}: {outcome:?}");
        let notes = notes_events(&store);
        if passes {
            let expected: Vec<String> = says.map(str::to_string).into_iter().collect();
            assert_eq!(notes, expected, "{text:?}");
        } else {
            assert_eq!(
                stage_failure_reason(&store),
                format!("the session reported a problem: {}", says.unwrap()),
                "{text:?}"
            );
            assert!(notes.is_empty(), "{text:?}: {notes:?}");
        }
    }
}

#[test]
fn a_first_line_cut_by_the_read_limit_right_after_ok_is_not_taken_as_ok() {
    let (store, root) = setup("cut-after-ok");
    let marker = root.join("worktree/done.marker");
    let script = format!(
        "head -c 4094 /dev/zero | tr '\\0' ' ' > {m}; printf 'OK tests are failing' >> {m}; sleep 30",
        m = marker.display()
    );
    let args = args(&script);

    let outcome = run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();

    assert!(!outcome.success, "{outcome:?}");
    assert!(stage_failure_reason(&store).contains("more than orq reads"));
    assert!(notes_events(&store).is_empty());
}

#[test]
fn an_ok_colon_first_line_cut_by_the_read_limit_is_reported_as_cut() {
    let (store, root) = setup("cut-after-ok-colon");
    let marker = root.join("worktree/done.marker");
    let script = format!(
        "head -c 4080 /dev/zero | tr '\\0' ' ' > {m}; printf 'OK: committed abc, but the tests are failing' >> {m}; sleep 30",
        m = marker.display()
    );
    let args = args(&script);

    let outcome = run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();

    assert!(!outcome.success, "{outcome:?}");
    assert!(
        stage_failure_reason(&store).contains("its first line is cut"),
        "{}",
        stage_failure_reason(&store)
    );
    assert!(notes_events(&store).is_empty());
}

#[test]
fn ok_with_a_for_you_section_finishes_and_records_each_task_for_a_person() {
    let (store, root) = setup("for-you");
    let marker = root.join("worktree/done.marker");
    let script = format!(
        "printf 'OK\\nreviewed, round 2 ended done\\nFor you:\\n- check the payment page on staging\\n' > {}; sleep 30",
        marker.display()
    );
    let args = args(&script);

    let outcome = run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();

    assert!(outcome.success, "{outcome:?}");
    assert_eq!(outcome.reported, None);
    assert_eq!(
        orq_orchestrator::tasks_for_you(&store, "run-1").unwrap(),
        ["check the payment page on staging"]
    );
    assert_eq!(notes_events(&store), ["reviewed, round 2 ended done"]);
}

/// A session that wrote OK with tasks but then failed by its exit status or a signal has not finished its
/// work: it fails, and leaves no task for a person.
#[test]
fn a_session_that_wrote_tasks_for_you_but_then_failed_records_none() {
    for (tag, end) in [("for-you-exit", "exit 3"), ("for-you-killed", "kill -9 $$")] {
        let (store, root) = setup(tag);
        let marker = root.join("worktree/done.marker");
        let script = format!(
            "printf 'OK\\nFor you:\\n- check the payment page on staging\\n' > {}; {end}",
            marker.display()
        );
        let args = args(&script);

        let outcome =
            run_implement_stage(&store, "run-1", &session(&root, &args, &marker)).unwrap();

        assert!(!outcome.success, "{tag}: {outcome:?}");
        assert!(
            orq_orchestrator::tasks_for_you(&store, "run-1")
                .unwrap()
                .is_empty(),
            "{tag}"
        );
    }
}

/// Many sessions repeating the same tasks still list each task once, in the order first recorded.
#[test]
fn tasks_repeated_across_many_sessions_are_listed_once_in_first_recorded_order() {
    let (store, root) = setup("for-you-repeated");
    // Written in one go: `append_event` syncs each event to disk, and the listing is what is under test.
    let lines: String = (0..2000)
        .map(|n| {
            let list = [
                format!("task {}", n % 50),
                "check the payment page on staging".to_string(),
            ];
            let event = event(
                "run-1",
                n,
                "session.tasks_for_you",
                "implement_and_review",
                serde_json::json!({ "tasks": list }),
            );
            serde_json::to_string(&event).unwrap() + "\n"
        })
        .collect();
    fs::write(root.join("state/runs/run-1/events.jsonl"), lines).unwrap();
    assert_eq!(store.events("run-1").unwrap().len(), 2000);

    let tasks = orq_orchestrator::tasks_for_you(&store, "run-1").unwrap();

    assert_eq!(tasks.len(), 51);
    assert_eq!(
        tasks[..3],
        ["task 0", "check the payment page on staging", "task 1"]
    );
    assert_eq!(tasks[50], "task 49");
}

/// Runs whose records say each resumed the other are each read once: the list still ends.
#[test]
fn runs_that_say_they_resumed_each_other_list_their_tasks_once() {
    let (store, _root) = setup("for-you-resume-loop");
    let mut record = store.load("run-1").unwrap();
    record.run_id = "run-0".to_string();
    store.create(&record).unwrap();
    add_event(
        &store,
        "run-0",
        0,
        "stage.completed",
        "implement_and_review",
        serde_json::json!({ "resumed_from": "run-1" }),
    );
    add_event(
        &store,
        "run-0",
        1,
        "session.tasks_for_you",
        "implement_and_review",
        serde_json::json!({ "tasks": ["tell support"] }),
    );
    add_event(
        &store,
        "run-1",
        0,
        "stage.completed",
        "implement_and_review",
        serde_json::json!({ "resumed_from": "run-0" }),
    );

    assert_eq!(
        orq_orchestrator::tasks_for_you(&store, "run-1").unwrap(),
        ["tell support"]
    );
}

#[test]
fn a_session_past_the_limit_is_ended_with_its_children_and_keeps_its_work() {
    let (store, root) = setup("limit");
    let marker = root.join("worktree/done.marker");
    let pid = root.join("worktree/pid");
    let work = root.join("worktree/work");
    let args = args(&format!(
        "echo half > {}; sleep 30 & echo $! > {}; wait",
        work.display(),
        pid.display()
    ));

    let error = orq_orchestrator::run_implement_stage_within(
        &store,
        "run-1",
        &session(&root, &args, &marker),
        Duration::from_secs(1),
    )
    .unwrap_err();

    let orq_orchestrator::StoreError::SessionLimit(reason) = error else {
        panic!("{error:?}");
    };
    assert!(
        reason.contains("4-hour limit") && reason.contains("resumed"),
        "{reason}"
    );
    let last = store.events("run-1").unwrap().pop().unwrap();
    assert_eq!(last.kind, "stage.failed");
    assert_eq!(last.payload["reason"], reason);
    assert!(killed_soon(&pid), "its child process still runs");
    assert_eq!(fs::read_to_string(&work).unwrap(), "half\n");
}

/// Tools start commands in groups of their own, and a daemon also loses its parent.
#[cfg(target_os = "linux")]
#[test]
fn a_session_past_the_limit_is_ended_with_processes_that_left_its_group() {
    let (store, root) = setup("limit-detached");
    let marker = root.join("worktree/done.marker");
    let child = root.join("worktree/child");
    let daemon = root.join("worktree/daemon");
    let args = args(&format!(
        "setsid sleep 30 & echo $! > {}; (setsid sleep 30 & echo $! > {}); wait",
        child.display(),
        daemon.display()
    ));

    orq_orchestrator::run_implement_stage_within(
        &store,
        "run-1",
        &session(&root, &args, &marker),
        Duration::from_secs(1),
    )
    .unwrap_err();

    assert!(killed_soon(&child), "its child in another group still runs");
    assert!(killed_soon(&daemon), "its daemon still runs");
}

/// A sleeping machine shows as one long gap between two looks at the session.
#[test]
fn time_the_machine_slept_does_not_count_towards_the_limit() {
    let start = Instant::now();
    let mut working = orq_orchestrator::WorkingTime::since(start);
    let after = |millis| start + Duration::from_millis(millis);
    assert_eq!(working.at(after(50)), Duration::from_millis(50));

    let woken = 10 * 60 * 60 * 1000;
    assert!(working.at(after(woken)) < Duration::from_secs(2));
    assert!(working.at(after(woken + 50)) < Duration::from_secs(2));
}

/// A conflict-fix session ended at its limit leaves a failed run with its rebase still in progress.
#[test]
fn a_run_failed_in_the_middle_of_a_rebase_resumes_with_fix_conflicts() {
    let root = scratch("orq-exit-marker", "resume-mid-rebase");
    let (_remote, repo) = remote_and_clone(&root, "repo");
    commit_file(&repo, "a.txt", "a\n", "base");
    git(&repo, &["push", "-q", "origin", "HEAD:main"]);
    let worktree = repo.join(".claude/worktrees/fix--COM-02");
    let path = worktree.to_str().unwrap();
    git(&repo, &["worktree", "add", "-q", "-b", "fix--COM-02", path]);
    commit_file(&worktree, "a.txt", "mine\n", "edit a");
    commit_file(&repo, "a.txt", "theirs\n", "target a");
    git(&repo, &["push", "-q", "origin", "HEAD:main"]);
    let store = RunStore::new(&root.join("state"));
    store.create(&run_record("COM-02", &worktree)).unwrap();
    let rebased = orq_orchestrator::rebase_onto_target(&store, "run-1", true).unwrap();
    assert!(matches!(
        rebased,
        orq_orchestrator::RebaseOutcome::Conflict { .. }
    ));
    add_event(
        &store,
        "run-1",
        0,
        "run.failed",
        "rebase_fix",
        serde_json::json!({ "reason": "the session reached the 4-hour limit" }),
    );

    let checked = orq_orchestrator::check_group_resume_fixing(&store, &repo, "run-1", true);

    assert_eq!(checked, Ok(()));
}

fn add_event(
    store: &RunStore,
    run_id: &str,
    n: usize,
    kind: &str,
    stage: &str,
    payload: serde_json::Value,
) {
    store
        .append_event(&event(run_id, n, kind, stage, payload))
        .unwrap();
}

fn event(
    run_id: &str,
    n: usize,
    kind: &str,
    stage: &str,
    payload: serde_json::Value,
) -> orq_orchestrator::Event {
    orq_orchestrator::Event {
        schema_version: 1,
        event_id: format!("{run_id}-{n}"),
        run_id: run_id.to_string(),
        project_id: "repo-1".to_string(),
        feature_id: "COM-02".to_string(),
        kind: kind.to_string(),
        stage: Some(stage.to_string()),
        attempt: 1,
        occurred_at: "2026-12-01T10:00:00Z".to_string(),
        payload,
    }
}

/// A run resumed past its implement stage takes over the session the run it resumed finished, and with it
/// the tasks that session left for a person, each once.
#[test]
fn a_run_that_inherited_its_implement_stage_has_the_tasks_of_the_runs_it_resumed() {
    let (store, _root) = setup("for-you-resumed");
    for run_id in ["run-0", "run-2"] {
        let mut record = store.load("run-1").unwrap();
        record.run_id = run_id.to_string();
        store.create(&record).unwrap();
    }
    let tasks = |list: &[&str]| serde_json::json!({ "tasks": list });
    add_event(
        &store,
        "run-0",
        0,
        "session.tasks_for_you",
        "implement_and_review",
        tasks(&["check the payment page on staging"]),
    );
    add_event(
        &store,
        "run-1",
        0,
        "stage.completed",
        "implement_and_review",
        serde_json::json!({ "resumed_from": "run-0" }),
    );
    add_event(
        &store,
        "run-1",
        1,
        "session.tasks_for_you",
        "gate_fix",
        tasks(&["check the payment page on staging", "tell support"]),
    );
    add_event(
        &store,
        "run-2",
        0,
        "stage.completed",
        "implement_and_review",
        serde_json::json!({ "resumed_from": "run-1" }),
    );

    assert_eq!(
        orq_orchestrator::tasks_for_you(&store, "run-2").unwrap(),
        ["check the payment page on staging", "tell support"]
    );
}
