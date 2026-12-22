//! The TDD phase guard of an implement session: `orq hook tdd-edit-guard`, a PreToolUse hook on the
//! session's file edits, refuses an edit the worktree's `.tdd-state.json` phase does not allow.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use orq_orchestrator::{RunRecord, RunStore};
use orq_test_support::GitFixture;

const TEST_FILE: &str = "crates/app/tests/feature.rs";
const TARGET_FILE: &str = "crates/app/src/lib.rs";
const UNRELATED_FILE: &str = "README.md";

struct World {
    repo: GitFixture,
    state: PathBuf,
    store: RunStore,
    log: PathBuf,
}

impl World {
    fn worktree(&self) -> &Path {
        self.repo.root()
    }

    /// Writes `.tdd-state.json` with one level in `phase`, owning TEST_FILE and TARGET_FILE.
    fn phase(&self, phase: &str) {
        self.state_text(
            &serde_json::json!({
                "featureName": "f",
                "stack": [{
                    "testFile": TEST_FILE,
                    "targetFiles": [TARGET_FILE],
                    "phase": phase,
                    "cycleCount": 0,
                }],
            })
            .to_string(),
        );
    }

    /// Writes `.tdd-state.json` with one level in `phase`, owning `test` and `targets`.
    fn level(&self, phase: &str, test: &str, targets: &[&str]) {
        self.state_text(
            &serde_json::json!({
                "featureName": "f",
                "stack": [{
                    "testFile": test,
                    "targetFiles": targets,
                    "phase": phase,
                    "cycleCount": 0,
                }],
            })
            .to_string(),
        );
    }

    fn state_text(&self, text: &str) {
        std::fs::write(self.worktree().join(".tdd-state.json"), text).unwrap();
    }

    fn events(&self, kind: &str) -> Vec<orq_orchestrator::Event> {
        self.store
            .events("run-1")
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == kind)
            .collect()
    }
}

fn world(tag: &str) -> World {
    let root = orq_test_support::process_temp_dir()
        .join(format!("orq-tdd-edit-guard-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let repo = GitFixture::new();
    let state = root.join("state");
    let store = RunStore::new(&state.join("orq"));
    store
        .create(&RunRecord {
            delivery: Default::default(),
            run_id: "run-1".into(),
            project_id: "p".into(),
            feature_id: "COM-01".into(),
            remote: "origin".into(),
            provider: "github".into(),
            target_branch: "main".into(),
            base_sha: "abc".into(),
            branch: "orq/run-1".into(),
            worktree: repo.root().to_path_buf(),
            repository: String::new(),
            profiles: BTreeMap::new(),
        })
        .unwrap();
    World {
        repo,
        state,
        store,
        log: root.join("implement.log"),
    }
}

/// The hook input Claude sends before `tool` edits `path` (relative to the worktree unless absolute).
fn edit_input(w: &World, tool: &str, path: &str) -> String {
    let file = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        w.worktree().join(path)
    };
    let key = if tool == "NotebookEdit" {
        "notebook_path"
    } else {
        "file_path"
    };
    serde_json::json!({
        "hook_event_name": "PreToolUse",
        "tool_name": tool,
        "cwd": w.worktree(),
        "tool_input": {key: file, "old_string": "a", "new_string": "b"},
    })
    .to_string()
}

/// Calls the guard as an implement session's hook does: with `ORQ_TDD_EDIT_GUARD=1` set.
fn guard(w: &World, input: &str) -> Output {
    guard_with(w, input, true)
}

fn guard_with(w: &World, input: &str, guarded: bool) -> Output {
    let mut command: Command = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"));
    command
        .args(["hook", "tdd-edit-guard", "run-1", "--log"])
        .arg(&w.log)
        .env("XDG_STATE_HOME", &w.state)
        .env_remove("ORQ_TDD_EDIT_GUARD")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if guarded {
        command.env("ORQ_TDD_EDIT_GUARD", "1");
    }
    let mut child = command.spawn().unwrap();
    // A guard that stops reading early closes the pipe; what it decided is still in its output.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    child.wait_with_output().unwrap()
}

/// The deny reason of a refusal, `None` when the guard let the edit through.
fn refusal(out: &Output) -> Option<String> {
    assert_eq!(
        out.status.code(),
        Some(0),
        "the guard never stops the session: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    if stdout.trim().is_empty() {
        return None;
    }
    let decision: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let specific = &decision["hookSpecificOutput"];
    assert_eq!(specific["hookEventName"], "PreToolUse", "{stdout}");
    match specific["permissionDecision"].as_str() {
        Some("deny") => Some(
            specific["permissionDecisionReason"]
                .as_str()
                .unwrap()
                .to_string(),
        ),
        _ => None,
    }
}

#[test]
fn red_refuses_an_edit_to_a_target_file_naming_the_phase_and_the_file() {
    let w = world("red-target");
    w.phase("red");
    let reason = refusal(&guard(&w, &edit_input(&w, "Edit", TARGET_FILE)))
        .expect("an edit to a target file in RED is refused");
    assert!(reason.contains("RED"), "{reason}");
    assert!(reason.contains(TARGET_FILE), "{reason}");
    assert!(reason.contains(TEST_FILE), "{reason}");
}

#[test]
fn a_write_of_more_than_a_mebibyte_is_still_checked() {
    let w = world("oversized");
    w.phase("red");
    let input = serde_json::json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "Write",
        "cwd": w.worktree(),
        "tool_input": {
            "content": "x".repeat(2 * 1024 * 1024),
            "file_path": w.worktree().join(TARGET_FILE),
        },
    })
    .to_string();
    let reason = refusal(&guard(&w, &input)).expect("a large write to a target in RED is refused");
    assert!(reason.contains(TARGET_FILE), "{reason}");
}

#[test]
fn red_allows_an_edit_to_the_test_file() {
    let w = world("red-test");
    w.phase("red");
    assert_eq!(
        refusal(&guard(&w, &edit_input(&w, "Write", TEST_FILE))),
        None
    );
}

#[test]
fn red_allows_any_edit_when_the_test_target_is_not_a_file() {
    let w = world("red-selector");
    for test in [
        "-p orq-cli --test cli tdd_edit_guard",
        "-p orq-cli --bin orq a_final_line_longer_than_the_buffer",
        "orq_cli::project_cmd::tests::a_final_line_longer_than_the_buffer",
        "",
    ] {
        w.level("red", test, &[TARGET_FILE]);
        for path in [TEST_FILE, TARGET_FILE, UNRELATED_FILE] {
            assert_eq!(
                refusal(&guard(&w, &edit_input(&w, "Edit", path))),
                None,
                "RED with test target {test:?} refuses {path}"
            );
        }
    }
}

#[test]
fn red_with_no_test_target_allows_any_edit() {
    let w = world("red-no-test");
    w.state_text(
        &serde_json::json!({
            "featureName": "f",
            "stack": [{"targetFiles": [TARGET_FILE], "phase": "red", "cycleCount": 0}],
        })
        .to_string(),
    );
    assert_eq!(
        refusal(&guard(&w, &edit_input(&w, "Edit", TARGET_FILE))),
        None
    );
}

#[test]
fn a_test_file_not_yet_created_is_still_the_only_file_red_allows() {
    let w = world("red-new-test");
    let new_test = "crates/app/tests/new_feature.rs";
    w.level("red", new_test, &[TARGET_FILE]);
    assert_eq!(
        refusal(&guard(&w, &edit_input(&w, "Write", new_test))),
        None
    );
    let reason = refusal(&guard(&w, &edit_input(&w, "Edit", TARGET_FILE)))
        .expect("a target is refused in RED when the test target is a file");
    assert!(reason.contains(new_test), "{reason}");
    assert!(reason.contains(BOTH_WAYS_FORWARD), "{reason}");
}

#[test]
fn a_selector_test_target_leaves_implement_and_verify_checked() {
    let w = world("selector-other-phases");
    let selector = "-p orq-cli --test cli tdd_edit_guard";
    w.level("implement", selector, &[TARGET_FILE]);
    assert_eq!(
        refusal(&guard(&w, &edit_input(&w, "Edit", TARGET_FILE))),
        None
    );
    let reason = refusal(&guard(&w, &edit_input(&w, "Edit", UNRELATED_FILE)))
        .expect("a non-target is refused in IMPLEMENT whatever the test target");
    assert!(reason.contains("IMPLEMENT"), "{reason}");
    w.level("verify_red", selector, &[TARGET_FILE]);
    assert!(refusal(&guard(&w, &edit_input(&w, "Edit", TEST_FILE))).is_some());
}

#[test]
fn verify_phases_refuse_every_edit() {
    let w = world("verify");
    for (phase, shown) in [
        ("verify_red", "VERIFY_RED"),
        ("verify_green", "VERIFY_GREEN"),
    ] {
        w.phase(phase);
        for path in [TEST_FILE, TARGET_FILE] {
            let reason = refusal(&guard(&w, &edit_input(&w, "Edit", path)))
                .unwrap_or_else(|| panic!("{phase} lets {path} be edited"));
            assert!(reason.contains(shown), "{reason}");
            assert!(reason.contains(path), "{reason}");
        }
    }
}

#[test]
fn implement_allows_the_levels_files_and_refuses_an_unrelated_tracked_file() {
    let w = world("implement");
    w.phase("implement");
    assert_eq!(
        refusal(&guard(&w, &edit_input(&w, "Edit", TARGET_FILE))),
        None
    );
    assert_eq!(
        refusal(&guard(&w, &edit_input(&w, "Edit", TEST_FILE))),
        None
    );
    let reason = refusal(&guard(&w, &edit_input(&w, "MultiEdit", UNRELATED_FILE)))
        .expect("an unrelated tracked file is refused in IMPLEMENT");
    assert!(reason.contains("IMPLEMENT"), "{reason}");
    assert!(reason.contains(UNRELATED_FILE), "{reason}");
    assert!(reason.contains(BOTH_WAYS_FORWARD), "{reason}");
}

/// The advice the prompt's refusal rule gives too: drill_down for new behaviour, REFACTOR for the
/// rest.
const BOTH_WAYS_FORWARD: &str = "New code, or new behaviour in an existing file: drill_down into it, with its own failing test first. A cleanup, a docs or config edit, or updating an existing test for the intended change: make it with Edit in the REFACTOR phase, and name the file and why in your report.";

#[test]
fn ignored_tdd_and_outside_files_are_allowed_whatever_the_phase() {
    let w = world("outside");
    std::fs::write(w.worktree().join(".gitignore"), "target/\n").unwrap();
    w.phase("verify_red");
    let outside = w.worktree().parent().unwrap().join("elsewhere.rs");
    for path in [
        "target/debug/build.rs".to_string(),
        ".tdd-features.json".to_string(),
        outside.to_string_lossy().to_string(),
        format!("{}/../elsewhere.rs", w.worktree().display()),
    ] {
        assert_eq!(
            refusal(&guard(&w, &edit_input(&w, "Write", &path))),
            None,
            "{path}"
        );
    }
}

#[test]
fn a_path_through_a_link_is_checked_as_the_file_it_reaches() {
    let w = world("links");
    let source = w.worktree().join("crates/app/src");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(w.worktree().join(TARGET_FILE), "").unwrap();
    // An ignored folder that links to tracked source does not make that source ignored.
    std::fs::write(w.worktree().join(".gitignore"), "ignored/\n").unwrap();
    std::fs::create_dir_all(w.worktree().join("ignored")).unwrap();
    std::os::unix::fs::symlink(&source, w.worktree().join("ignored/src")).unwrap();
    // A link outside the worktree that reaches into it does not put the file outside.
    let outside = orq_test_support::process_temp_dir()
        .join(format!("orq-tdd-edit-guard-alias-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&outside);
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(w.worktree(), outside.join("alias")).unwrap();
    w.phase("red");
    for path in [
        w.worktree().join("ignored/src/lib.rs"),
        outside.join("alias").join(TARGET_FILE),
        outside.join("alias/crates/app/src/new.rs"),
    ] {
        let path = path.to_string_lossy().to_string();
        let reason = refusal(&guard(&w, &edit_input(&w, "Write", &path)))
            .unwrap_or_else(|| panic!("{path} reaches the worktree's source and is checked"));
        assert!(reason.contains("crates/app/src/"), "{path}: {reason}");
    }
}

#[test]
fn a_levels_files_declared_through_a_link_are_its_files() {
    let w = world("declared-links");
    std::fs::create_dir_all(w.worktree().join("crates/app/src")).unwrap();
    std::fs::create_dir_all(w.worktree().join("crates/app/tests")).unwrap();
    std::fs::write(w.worktree().join(TEST_FILE), "").unwrap();
    std::fs::write(w.worktree().join(TARGET_FILE), "").unwrap();
    // `linked` is a folder in the worktree that links to the crate the level works in.
    std::os::unix::fs::symlink(w.worktree().join("crates/app"), w.worktree().join("linked"))
        .unwrap();
    // An existing test file, declared and edited through the link.
    w.level("red", "linked/tests/feature.rs", &[]);
    assert_eq!(
        refusal(&guard(
            &w,
            &edit_input(&w, "Edit", "linked/tests/feature.rs")
        )),
        None,
        "RED refuses its own test declared through a link"
    );
    // A new test file under the linked folder, edited by its real path.
    w.level("red", "linked/tests/new.rs", &[]);
    assert_eq!(
        refusal(&guard(
            &w,
            &edit_input(&w, "Write", "crates/app/tests/new.rs")
        )),
        None,
        "RED refuses its own new test declared through a link"
    );
    // Existing and new targets declared through the link.
    w.level(
        "implement",
        TEST_FILE,
        &["linked/src/lib.rs", "linked/src/new.rs"],
    );
    for path in [
        "linked/src/lib.rs",
        TARGET_FILE,
        "linked/src/new.rs",
        "crates/app/src/new.rs",
    ] {
        assert_eq!(
            refusal(&guard(&w, &edit_input(&w, "Write", path))),
            None,
            "IMPLEMENT refuses its own target {path} declared through a link"
        );
    }
    let reason = refusal(&guard(&w, &edit_input(&w, "Edit", "linked/src/other.rs")))
        .expect("a file that is not a target is still refused through the link");
    assert!(reason.contains("crates/app/src/other.rs"), "{reason}");
}

#[test]
fn a_target_declared_as_a_link_to_a_file_is_the_file() {
    let w = world("declared-file-link");
    std::fs::create_dir_all(w.worktree().join("crates/app/src")).unwrap();
    std::fs::write(w.worktree().join(TARGET_FILE), "").unwrap();
    std::os::unix::fs::symlink(w.worktree().join(TARGET_FILE), w.worktree().join("lib.rs"))
        .unwrap();
    w.level("implement", TEST_FILE, &["lib.rs"]);
    for path in ["lib.rs", TARGET_FILE] {
        assert_eq!(
            refusal(&guard(&w, &edit_input(&w, "Edit", path))),
            None,
            "IMPLEMENT refuses its own target {path}, declared as a link"
        );
    }
}

#[test]
fn no_active_feature_or_an_unreadable_state_allows_every_edit() {
    let w = world("no-state");
    let edit = edit_input(&w, "Edit", UNRELATED_FILE);
    assert_eq!(refusal(&guard(&w, &edit)), None, "no state file");
    w.state_text("{not json");
    assert_eq!(refusal(&guard(&w, &edit)), None, "corrupt state");
    w.state_text(r#"{"featureName": null, "stack": []}"#);
    assert_eq!(refusal(&guard(&w, &edit)), None, "empty stack");
}

#[test]
fn a_refusal_is_recorded_on_the_run_and_an_allowed_edit_is_not() {
    let w = world("event");
    w.phase("red");
    refusal(&guard(&w, &edit_input(&w, "Edit", TEST_FILE)));
    assert!(w.events("run.edit_refused").is_empty());
    refusal(&guard(&w, &edit_input(&w, "Edit", TARGET_FILE)));
    let refused = w.events("run.edit_refused");
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].payload["path"], TARGET_FILE);
    assert_eq!(refused[0].payload["phase"], "red");
}

#[test]
fn the_run_summary_counts_the_refused_edits() {
    let w = world("count");
    let count = || orq_orchestrator::edits_refused_summary(&w.store.events("run-1").unwrap());
    assert_eq!(count(), None);
    w.phase("red");
    refusal(&guard(&w, &edit_input(&w, "Edit", TARGET_FILE)));
    assert_eq!(
        count().as_deref(),
        Some("1 edit refused by the TDD phase guard")
    );
    w.phase("verify_green");
    refusal(&guard(&w, &edit_input(&w, "Write", TEST_FILE)));
    assert_eq!(
        count().as_deref(),
        Some("2 edits refused by the TDD phase guard")
    );
}

#[test]
fn without_the_guard_variable_every_edit_is_allowed() {
    let w = world("unguarded");
    w.phase("verify_green");
    let out = guard_with(&w, &edit_input(&w, "Edit", TARGET_FILE), false);
    assert_eq!(refusal(&out), None);
    assert!(w.events("run.edit_refused").is_empty());
}

#[test]
fn an_unreadable_state_is_said_once_in_the_implement_log() {
    let w = world("log-once");
    std::fs::write(&w.log, "session output\n").unwrap();
    w.state_text("{not json");
    let edit = edit_input(&w, "Edit", UNRELATED_FILE);
    assert_eq!(refusal(&guard(&w, &edit)), None);
    std::fs::remove_file(w.worktree().join(".tdd-state.json")).unwrap();
    assert_eq!(refusal(&guard(&w, &edit)), None);
    let log = std::fs::read_to_string(&w.log).unwrap();
    assert!(log.starts_with("session output\n"), "{log}");
    let said: Vec<&str> = log
        .lines()
        .filter(|line| line.contains(".tdd-state.json"))
        .collect();
    assert_eq!(said.len(), 1, "{log}");
    assert!(said[0].contains("not checked"), "{log}");
}

#[test]
fn a_log_that_could_not_be_written_is_told_once_it_can_be() {
    let w = world("log-retry");
    // A link is never written through: the first say fails, and the edit still goes ahead.
    let elsewhere = w.log.with_file_name("elsewhere.log");
    std::os::unix::fs::symlink(&elsewhere, &w.log).unwrap();
    w.state_text("{not json");
    let edit = edit_input(&w, "Edit", UNRELATED_FILE);
    let out = guard(&w, &edit);
    assert_eq!(refusal(&out), None);
    assert!(!elsewhere.exists());
    std::fs::remove_file(&w.log).unwrap();
    std::fs::write(&w.log, "session output\n").unwrap();
    for _ in 0..2 {
        assert_eq!(refusal(&guard(&w, &edit)), None);
    }
    let log = std::fs::read_to_string(&w.log).unwrap();
    let said = log
        .lines()
        .filter(|line| line.contains(".tdd-state.json"))
        .count();
    assert_eq!(said, 1, "{log}");
}

#[test]
fn saying_it_once_does_not_read_the_runs_events() {
    let w = world("log-no-scan");
    // A run whose events cannot be read back is still told once.
    let events = w.state.join("orq/runs/run-1/events.jsonl");
    std::fs::write(&events, "not an event\n").unwrap();
    w.state_text("{not json");
    let edit = edit_input(&w, "Edit", UNRELATED_FILE);
    for _ in 0..2 {
        assert_eq!(refusal(&guard(&w, &edit)), None);
    }
    let log = std::fs::read_to_string(&w.log).unwrap_or_default();
    let said = log
        .lines()
        .filter(|line| line.contains(".tdd-state.json"))
        .count();
    assert_eq!(said, 1, "{log}");
}

#[test]
fn an_empty_stack_says_nothing_in_the_implement_log() {
    let w = world("log-quiet");
    w.state_text(r#"{"stack": []}"#);
    assert_eq!(
        refusal(&guard(&w, &edit_input(&w, "Edit", UNRELATED_FILE))),
        None
    );
    assert!(!w.log.exists());
}

const GUARD_COMMAND: &str = "'/bin/orq' hook tdd-edit-guard 'run-1' --log '/logs/implement.log'";

fn settings(worktree: &Path) -> serde_json::Value {
    let path = worktree.join(".claude/settings.local.json");
    std::fs::read_to_string(path)
        .map(|text| serde_json::from_str(&text).unwrap())
        .unwrap_or(serde_json::json!({}))
}

/// The commands of the PreToolUse hooks whose matcher is `matcher`.
fn pre_tool_commands(settings: &serde_json::Value, matcher: &str) -> Vec<String> {
    settings["hooks"]["PreToolUse"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| entry["matcher"] == matcher)
        .flat_map(|entry| entry["hooks"].as_array().cloned().unwrap_or_default())
        .filter_map(|hook| hook["command"].as_str().map(str::to_string))
        .collect()
}

#[test]
fn a_worktree_with_the_tdd_server_gets_the_guard_hook_beside_its_own_hooks() {
    let repo = GitFixture::new();
    let worktree = repo.root();
    std::fs::write(
        worktree.join(".mcp.json"),
        r#"{"mcpServers": {"outside-in-tdd": {"command": "outside-in-tdd"}}}"#,
    )
    .unwrap();
    std::fs::create_dir_all(worktree.join(".claude")).unwrap();
    std::fs::write(
        worktree.join(".claude/settings.local.json"),
        r#"{"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "mine"}]}]}}"#,
    )
    .unwrap();
    for _ in 0..2 {
        let notes = orq_orchestrator::write_tdd_edit_guard_hook(worktree, GUARD_COMMAND);
        assert!(notes.is_empty(), "{notes:?}");
    }
    let written = settings(worktree);
    assert_eq!(
        pre_tool_commands(&written, "Edit|Write|MultiEdit|NotebookEdit"),
        vec![GUARD_COMMAND.to_string()],
        "{written}"
    );
    assert_eq!(
        pre_tool_commands(&written, "Bash"),
        vec!["mine".to_string()]
    );
}

#[test]
fn a_worktree_without_the_tdd_server_gets_no_guard_hook() {
    let repo = GitFixture::new();
    let worktree = repo.root();
    std::fs::write(
        worktree.join(".mcp.json"),
        r#"{"mcpServers": {"other": {"command": "other"}}}"#,
    )
    .unwrap();
    orq_orchestrator::write_tdd_edit_guard_hook(worktree, GUARD_COMMAND);
    let written = settings(worktree);
    assert!(
        pre_tool_commands(&written, "Edit|Write|MultiEdit|NotebookEdit").is_empty(),
        "{written}"
    );
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A run of a project that declares the outside-in-tdd server, whose implement session notes its
/// guard variable, puts the TDD state in RED and fires the guard hook from its settings on an edit
/// of README.md, as Claude would, then finishes. Returns the run's output and the test's root.
fn guarded_run(tag: &str) -> (Output, PathBuf, GitFixture) {
    use orq_test_support::{write_ledger, FakeAgent, FakeProvider, LedgerEntry};
    let root = orq_test_support::process_temp_dir().join(format!(
        "orq-tdd-edit-guard-run-{}-{tag}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["config/orq", "state", "bin"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    let repo = GitFixture::new();
    let remote = repo.add_bare_remote();
    git(repo.root(), &["branch", "-M", "main"]);
    std::fs::create_dir_all(repo.root().join(".orq")).unwrap();
    std::fs::write(
        repo.root().join(".orq/run.toml"),
        "explain_failures = false\n",
    )
    .unwrap();
    std::fs::write(
        repo.root().join(".mcp.json"),
        r#"{"mcpServers": {"outside-in-tdd": {"command": "outside-in-tdd"}}}"#,
    )
    .unwrap();
    git(repo.root(), &["add", ".mcp.json", ".orq/run.toml"]);
    git(
        repo.root(),
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "project",
        ],
    );
    git(repo.root(), &["push", "--quiet", "origin", "main"]);
    git(
        repo.root(),
        &[
            "remote",
            "set-url",
            "origin",
            &format!("forge.example:{}", remote.display()),
        ],
    );
    std::fs::write(
        repo.root().join(".git/info/exclude"),
        ".tdd-state.json\n.tdd-review-rounds.json\n.tdd-review-findings.json\n",
    )
    .unwrap();
    let ssh = root.join("ssh");
    orq_test_support::write_executable(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    );
    write_ledger(repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let claude = format!(
        concat!(
            "#!/bin/sh\n",
            "sed -i 's/\"pending\"/\"in_progress\"/' '{features}'\n",
            "'{agent}' \"$@\" || exit $?\n",
            "for a; do last=$a; done\n",
            "marker=$(printf '%s' \"$last\" | grep -o '/[^ `]*implement\\.done' | head -n 1)\n",
            "printf '%s' \"$ORQ_TDD_EDIT_GUARD\" > '{root}/guard-env'\n",
            "printf '%s' '{{\"stack\":[{{\"testFile\":\"t.rs\",\"targetFiles\":[\"lib.rs\"],\"phase\":\"red\"}}]}}' > .tdd-state.json\n",
            "hook=$(jq -r '.hooks.PreToolUse[]?.hooks[]?.command' .claude/settings.local.json | grep ' hook tdd-edit-guard ' | head -n 1)\n",
            "test -n \"$hook\" || {{ echo 'no tdd-edit-guard hook' >&2; exit 3; }}\n",
            "printf '{{\"hook_event_name\":\"PreToolUse\",\"tool_name\":\"Edit\",\"cwd\":\"%s\",\"tool_input\":{{\"file_path\":\"%s/README.md\"}}}}' \"$PWD\" \"$PWD\" | sh -c \"$hook\" > '{root}/decision'\n",
            "rm .tdd-state.json\n",
            "printf 'OK' > \"$marker\"\n",
        ),
        features = repo.root().join(".tdd-features.json").display(),
        agent = agent.path().display(),
        root = root.display(),
    );
    orq_test_support::write_executable(&root.join("bin/claude"), &claude);
    let provider = FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .build();
    let mut dirs = vec![root.join("bin"), provider.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let output = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["run", "--repo"])
        .arg(repo.root())
        .args([
            "--feature",
            "COM-01",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
            "--unattended",
        ])
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("ORQ_FORGE", "gh")
        .env("GIT_SSH_COMMAND", &ssh)
        .env("PATH", std::env::join_paths(dirs).unwrap())
        .env_remove("ORQ_TDD_EDIT_GUARD")
        .env_remove("TDD_FEATURES_PATH")
        .output()
        .unwrap();
    (output, root, repo)
}

#[test]
fn a_run_guards_its_implement_session_and_counts_the_refused_edits() {
    let (output, root, _repo) = guarded_run("count");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let seen = |name: &str| std::fs::read_to_string(root.join(name)).unwrap_or_default();
    assert_eq!(seen("guard-env"), "1", "{stdout}\n{stderr}");
    assert!(
        seen("decision").contains("\"deny\""),
        "{}\n{stdout}\n{stderr}",
        seen("decision")
    );
    assert!(
        stderr.contains("1 edit refused by the TDD phase guard"),
        "{stdout}\n{stderr}"
    );
}

#[test]
fn refactor_allows_any_edit() {
    let w = world("refactor");
    w.phase("refactor");
    assert_eq!(
        refusal(&guard(&w, &edit_input(&w, "Edit", UNRELATED_FILE))),
        None
    );
}
