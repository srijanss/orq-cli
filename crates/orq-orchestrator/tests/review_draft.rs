use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use orq_orchestrator::{draft_review_description, DraftSession, DraftSource, RunRecord, RunStore};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct World {
    store: RunStore,
    worktree: PathBuf,
}

/// A worktree whose branch has the commits `subjects` on top of a base commit.
fn world(tag: &str, subjects: &[&str]) -> World {
    let root = orq_test_support::process_temp_dir()
        .join(format!("orq-draft-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let worktree = root.join("worktree");
    fs::create_dir_all(&worktree).unwrap();
    git(&worktree, &["init", "-q", "-b", "main"]);
    fs::write(worktree.join("a.txt"), "a\n").unwrap();
    git(&worktree, &["add", "."]);
    git(&worktree, &["commit", "-q", "-m", "base"]);
    let base = git(&worktree, &["rev-parse", "HEAD"]);
    git(&worktree, &["checkout", "-q", "-b", "fix--COM-02"]);
    for (index, subject) in subjects.iter().enumerate() {
        fs::write(worktree.join(format!("f{index}.txt")), "x\n").unwrap();
        git(&worktree, &["add", "."]);
        git(&worktree, &["commit", "-q", "-m", subject]);
    }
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
            base_sha: base,
            branch: "fix--COM-02".to_string(),
            worktree: worktree.clone(),
            repository: String::new(),
            profiles: BTreeMap::new(),
        })
        .unwrap();
    World { store, worktree }
}

fn session(w: &World, script: &str) -> DraftSession {
    DraftSession {
        program: "sh".to_string(),
        args: vec!["-c".to_string(), script.to_string()],
        env: Vec::new(),
        cwd: w.worktree.clone(),
    }
}

const WAIT: Duration = Duration::from_secs(10);

#[test]
fn the_agents_first_line_is_the_title_and_the_rest_the_description() {
    let w = world("agent", &["add the thing", "fix the thing"]);
    let seen = RefCell::new(String::new());

    let draft = draft_review_description(&w.store, "run-1", WAIT, |prompt| {
        *seen.borrow_mut() = prompt.to_string();
        session(&w, "printf 'Add the thing\\n\\nIt adds the thing.\\n'")
    })
    .unwrap();

    assert_eq!(draft.title, "Add the thing");
    assert_eq!(draft.body, "It adds the thing.");
    assert_eq!(draft.source, DraftSource::Agent);
    let prompt = seen.borrow();
    assert!(
        prompt.contains("add the thing") && prompt.contains("fix the thing"),
        "{prompt}"
    );
}

#[test]
fn tasks_a_session_left_for_a_person_are_listed_under_for_you_in_the_description() {
    let w = world("for-you", &["add the thing"]);
    let event = orq_orchestrator::Event {
        schema_version: 1,
        event_id: "e-1".to_string(),
        run_id: "run-1".to_string(),
        project_id: "repo-1".to_string(),
        feature_id: "COM-02".to_string(),
        kind: "session.tasks_for_you".to_string(),
        stage: Some("implement_and_review".to_string()),
        attempt: 1,
        occurred_at: "2026-12-01T10:00:00Z".to_string(),
        payload: serde_json::json!({ "tasks": ["check the payment page on staging"] }),
    };
    w.store.append_event(&event).unwrap();

    for script in [
        "printf 'Add the thing\\n\\nIt adds the thing.\\n'",
        "exit 3",
    ] {
        let draft =
            draft_review_description(&w.store, "run-1", WAIT, |_| session(&w, script)).unwrap();

        assert!(
            draft
                .body
                .ends_with("## For you\n\n- check the payment page on staging"),
            "{script}: {}",
            draft.body
        );
    }
}

#[test]
fn the_follow_ups_a_run_drafted_from_its_escalated_review_are_listed_in_the_description() {
    let w = world("followups", &["add the thing"]);
    let event = |n: u32, kind: &str, payload: serde_json::Value| orq_orchestrator::Event {
        schema_version: 1,
        event_id: format!("e-{n}"),
        run_id: "run-1".to_string(),
        project_id: "repo-1".to_string(),
        feature_id: "COM-02".to_string(),
        kind: kind.to_string(),
        stage: None,
        attempt: 1,
        occurred_at: "2026-12-01T10:00:00Z".to_string(),
        payload,
    };
    let drafted = |n, names: &[&str]| {
        event(
            n,
            "run.followups_drafted",
            serde_json::json!({ "features": names }),
        )
    };
    w.store
        .append_event(&drafted(
            1,
            &[
                "review-followup-COM-02-a-0123456789ab",
                "review-followup-COM-02-b-0123456789ac",
            ],
        ))
        .unwrap();
    // Named twice, it is listed once.
    w.store
        .append_event(&drafted(2, &["review-followup-COM-02-a-0123456789ab"]))
        .unwrap();
    w.store
        .append_event(&event(
            3,
            "session.tasks_for_you",
            serde_json::json!({ "tasks": ["tell support"] }),
        ))
        .unwrap();

    for script in [
        "printf 'Add the thing\\n\\nIt adds the thing.\\n'",
        "exit 3",
    ] {
        let draft =
            draft_review_description(&w.store, "run-1", WAIT, |_| session(&w, script)).unwrap();

        assert!(
            draft.body.ends_with(concat!(
                "## Follow-ups drafted\n\n",
                "- review-followup-COM-02-a-0123456789ab\n",
                "- review-followup-COM-02-b-0123456789ac\n\n",
                "## For you\n\n- tell support"
            )),
            "{script}: {}",
            draft.body
        );
    }
}

#[test]
fn a_failing_agent_falls_back_to_the_first_commit_subject_and_the_commit_list() {
    let w = world("fail", &["add the thing", "fix the thing"]);

    let draft = draft_review_description(&w.store, "run-1", WAIT, |_| {
        session(&w, "echo oops; exit 3")
    })
    .unwrap();

    assert_eq!(draft.title, "add the thing");
    assert!(
        draft.body.contains("- add the thing") && draft.body.contains("- fix the thing"),
        "{}",
        draft.body
    );
    assert!(matches!(draft.source, DraftSource::Fallback { .. }));
}

#[test]
fn empty_output_or_a_program_that_cannot_start_also_fall_back() {
    let w = world("empty", &["add the thing"]);

    let empty =
        draft_review_description(&w.store, "run-1", WAIT, |_| session(&w, "printf '  \\n'"))
            .unwrap();
    let mut missing = session(&w, "");
    missing.program = "/nonexistent/orq-drafter".to_string();
    let broken = draft_review_description(&w.store, "run-1", WAIT, |_| missing).unwrap();

    for draft in [empty, broken] {
        assert_eq!(draft.title, "add the thing");
        assert!(matches!(draft.source, DraftSource::Fallback { .. }));
    }
}

#[test]
fn a_run_without_commits_falls_back_to_the_feature_id() {
    let w = world("none", &[]);

    let draft =
        draft_review_description(&w.store, "run-1", WAIT, |_| session(&w, "exit 1")).unwrap();

    assert_eq!(draft.title, "COM-02");
}

#[test]
fn agent_output_is_cleaned_and_size_limited() {
    let w = world("limits", &["add the thing"]);
    let script = "printf '\\033[31mRed title\\033[0m'; head -c 300 /dev/zero | tr '\\0' 'T'; printf '\\n\\n'; head -c 40000 /dev/zero | tr '\\0' 'b'";

    let draft = draft_review_description(&w.store, "run-1", WAIT, |_| session(&w, script)).unwrap();

    assert!(!draft.title.contains('\u{1b}') && !draft.body.contains('\u{1b}'));
    assert!(draft.title.chars().count() <= 120, "{}", draft.title.len());
    assert!(draft.body.chars().count() <= 8000, "{}", draft.body.len());
    assert_eq!(
        draft.title.chars().count(),
        120,
        "an over-long title is cut, not dropped"
    );
    assert_eq!(draft.source, DraftSource::Agent);
}

#[test]
fn an_agent_that_never_finishes_is_stopped_and_the_fallback_used() {
    let w = world("hang", &["add the thing"]);
    let started = Instant::now();

    let draft = draft_review_description(&w.store, "run-1", Duration::from_millis(300), |_| {
        session(&w, "sleep 30")
    })
    .unwrap();

    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(draft.title, "add the thing");
    assert!(matches!(draft.source, DraftSource::Fallback { .. }));
}

#[test]
fn the_stage_records_how_the_draft_was_made() {
    let w = world("events", &["add the thing"]);

    draft_review_description(&w.store, "run-1", WAIT, |_| session(&w, "exit 1")).unwrap();

    let events = w.store.events("run-1").unwrap();
    let kinds: Vec<_> = events
        .iter()
        .map(|e| (e.stage.clone().unwrap_or_default(), e.kind.clone()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("review_draft".to_string(), "stage.started".to_string()),
            ("review_draft".to_string(), "stage.completed".to_string())
        ]
    );
    assert_eq!(events[1].payload["source"], "fallback");
}

#[test]
fn an_unknown_run_is_an_error_and_no_session_is_built() {
    let w = world("unknown", &["add the thing"]);
    let built = RefCell::new(false);

    let result = draft_review_description(&w.store, "ghost", WAIT, |_| {
        *built.borrow_mut() = true;
        session(&w, "exit 0")
    });

    assert!(result.is_err());
    assert!(!*built.borrow());
}

/// Running, not merely still in the process table: a killed orphan stays a zombie until its adopter reaps it.
fn alive(pid: &str) -> bool {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&out.stdout);
    let state = state.trim();
    !state.is_empty() && !state.starts_with('Z')
}

#[test]
fn a_process_the_session_leaves_running_in_the_background_is_stopped() {
    let w = world("orphan", &["add the thing"]);
    let pid_file = w.worktree.parent().unwrap().join("bg.pid");
    let script = format!(
        "sleep 30 & echo $! > {}; printf 'Title\\n\\nBody'",
        pid_file.display()
    );

    let draft =
        draft_review_description(&w.store, "run-1", WAIT, |_| session(&w, &script)).unwrap();

    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_string();
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(&pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !alive(&pid),
        "the background process {pid} outlived the drafting session"
    );
    assert_eq!(
        draft.source,
        DraftSource::Agent,
        "the output written before it exited is still used"
    );
}

#[test]
fn a_failing_session_does_not_leave_its_background_process_either() {
    let w = world("orphan-fail", &["add the thing"]);
    let pid_file = w.worktree.parent().unwrap().join("bg.pid");
    let script = format!("sleep 30 & echo $! > {}; exit 2", pid_file.display());

    draft_review_description(&w.store, "run-1", WAIT, |_| session(&w, &script)).unwrap();

    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_string();
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(&pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !alive(&pid),
        "the background process {pid} outlived the drafting session"
    );
}

#[test]
fn only_the_oldest_commits_and_a_bounded_slice_of_each_subject_reach_the_prompt() {
    let long = format!("long {}", "x".repeat(2000));
    let mut subjects: Vec<String> = vec![long];
    subjects.extend((2..=60).map(|n| format!("commit number {n}")));
    let refs: Vec<&str> = subjects.iter().map(String::as_str).collect();
    let w = world("many", &refs);
    let seen = RefCell::new(String::new());

    let draft = draft_review_description(&w.store, "run-1", WAIT, |prompt| {
        *seen.borrow_mut() = prompt.to_string();
        session(&w, "exit 1")
    })
    .unwrap();

    let prompt = seen.borrow();
    assert!(
        prompt.contains("commit number 2") && prompt.contains("commit number 50"),
        "the oldest are kept"
    );
    assert!(
        !prompt.contains("commit number 51") && !prompt.contains("commit number 60"),
        "the newest are dropped"
    );
    assert!(!prompt.contains(&"x".repeat(500)), "a subject is cut");
    assert!(
        draft.title.starts_with("long x"),
        "the fallback title is the first commit, not the last: {}",
        draft.title
    );
}

#[test]
fn a_session_writing_megabytes_is_drained_and_its_multibyte_text_cut_cleanly() {
    let w = world("drain", &["add the thing"]);
    // Well past the retained bytes, with 3-byte characters straddling the boundary.
    let script = "printf 'Title\\n\\n'; yes 'ééé…' | head -c 4000000";
    let started = Instant::now();

    let draft = draft_review_description(&w.store, "run-1", WAIT, |_| session(&w, script)).unwrap();

    assert!(
        started.elapsed() < Duration::from_secs(8),
        "a full pipe must not stall the session: {:?}",
        started.elapsed()
    );
    assert_eq!(draft.source, DraftSource::Agent);
    assert_eq!(draft.title, "Title");
    let size = draft.body.chars().count();
    assert!(
        (7990..=8000).contains(&size),
        "bounded, with only trailing whitespace trimmed: {size}"
    );
    assert!(!draft.body.contains('\u{fffd}'), "no character is split");
}

#[cfg(unix)]
#[test]
fn a_provider_merge_call_is_refused_before_anything_is_launched() {
    use std::os::unix::fs::PermissionsExt;

    let w = world("no-merge", &["add the thing"]);
    let bin = w.worktree.parent().unwrap().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let marker = bin.join("launched");
    let gh = bin.join("gh");
    fs::write(&gh, format!("#!/bin/sh\ntouch {}\n", marker.display())).unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
    let mut merge = session(&w, "");
    merge.program = gh.display().to_string();
    merge.args = vec!["pr".to_string(), "merge".to_string(), "7".to_string()];

    let draft = draft_review_description(&w.store, "run-1", WAIT, |_| merge).unwrap();

    assert!(!marker.exists(), "the merge command must never be started");
    match draft.source {
        DraftSource::Fallback { reason } => assert!(reason.contains("refused"), "{reason}"),
        other => panic!("expected a refusal fallback, got {other:?}"),
    }
}

#[test]
fn an_issue_id_is_checked_and_linked_once_at_the_end_of_the_description() {
    use orq_orchestrator::{issue_number, link_issue};

    assert_eq!(issue_number("42").as_deref(), Ok("42"));
    assert_eq!(issue_number("#42").as_deref(), Ok("42"));
    for bad in [
        "",
        "#",
        "4 2",
        "-1",
        "abc",
        "42\n",
        "#42 close",
        "1234567890123",
        "4\u{0662}",
        "0",
        "#0",
        "000",
    ] {
        assert!(issue_number(bad).is_err(), "{bad:?}");
    }

    let draft = orq_orchestrator::ReviewDraft {
        title: "t".into(),
        body: "what changed".into(),
        source: DraftSource::Agent,
    };
    let linked = link_issue(draft.clone(), "42");
    assert_eq!(linked.body, "what changed\n\nCloses #42");
    assert_eq!(
        (linked.title.as_str(), &linked.source),
        ("t", &DraftSource::Agent)
    );
    // Linking twice, or after the agent already wrote the line, adds nothing.
    assert_eq!(link_issue(linked.clone(), "42").body, linked.body);
    let empty = orq_orchestrator::ReviewDraft {
        body: String::new(),
        ..draft
    };
    assert_eq!(link_issue(empty, "7").body, "Closes #7");
}
