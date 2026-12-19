use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use orq_orchestrator::{cleanup_worktree, CiOutcome, CleanupOutcome, RunRecord, RunStore};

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
    repo: PathBuf,
    worktree: PathBuf,
}

/// A repository on `main` with a linked worktree on `fix--COM-02` holding one commit of its own.
fn world(tag: &str) -> World {
    let root = orq_test_support::process_temp_dir()
        .join(format!("orq-cleanup-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    let base = git(&repo, &["rev-parse", "HEAD"]);
    let worktree = root.join("worktree");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "fix--COM-02",
            worktree.to_str().unwrap(),
        ],
    );
    fs::write(worktree.join("mine.txt"), "mine\n").unwrap();
    git(&worktree, &["add", "."]);
    git(&worktree, &["commit", "-q", "-m", "mine"]);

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
    World {
        store,
        repo,
        worktree,
    }
}

fn kinds(w: &World) -> Vec<String> {
    w.store
        .events("run-1")
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect()
}

#[test]
fn a_review_ready_run_with_ci_disabled_has_its_worktree_removed_and_its_branch_kept() {
    let w = world("disabled");

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Skipped).unwrap();

    assert_eq!(outcome, CleanupOutcome::Removed);
    assert!(!w.worktree.exists(), "the worktree directory is gone");
    let listed = git(&w.repo, &["worktree", "list", "--porcelain"]);
    assert!(
        !listed.contains(w.worktree.to_str().unwrap()),
        "no longer registered: {listed}"
    );
    git(
        &w.repo,
        &["rev-parse", "--verify", "refs/heads/fix--COM-02"],
    );
    assert_eq!(kinds(&w), ["worktree.removed"]);
}

#[test]
fn a_run_whose_ci_passed_has_its_worktree_removed() {
    let w = world("ci-green");

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    assert_eq!(outcome, CleanupOutcome::Removed);
    assert!(!w.worktree.exists());
}

#[test]
fn a_run_whose_ci_did_not_pass_keeps_its_worktree() {
    for (tag, ci) in [
        (
            "ci-red",
            CiOutcome::Failed {
                failing: vec!["build".to_string()],
            },
        ),
        ("ci-timeout", CiOutcome::TimedOut),
        (
            "ci-error",
            CiOutcome::Errored {
                reason: "provider down".to_string(),
            },
        ),
    ] {
        let w = world(tag);

        let outcome = cleanup_worktree(&w.store, "run-1", true, &ci).unwrap();

        assert!(
            matches!(outcome, CleanupOutcome::Kept { .. }),
            "{tag}: {outcome:?}"
        );
        assert!(
            w.worktree.join("mine.txt").exists(),
            "{tag}: the worktree is untouched"
        );
        assert_eq!(kinds(&w), ["worktree.kept"], "{tag}");
    }
}

#[test]
fn a_run_that_did_not_reach_review_ready_keeps_its_worktree() {
    let w = world("not-ready");

    let outcome = cleanup_worktree(&w.store, "run-1", false, &CiOutcome::Skipped).unwrap();

    assert!(
        matches!(outcome, CleanupOutcome::Kept { .. }),
        "{outcome:?}"
    );
    assert!(w.worktree.join("mine.txt").exists());
}

#[test]
fn a_worktree_holding_an_ignored_file_is_kept_with_it_intact() {
    let w = world("ignored");
    fs::write(w.worktree.join(".gitignore"), "local.env\n").unwrap();
    git(&w.worktree, &["add", ".gitignore"]);
    git(&w.worktree, &["commit", "-q", "-m", "ignore local config"]);
    fs::write(w.worktree.join("local.env"), "SECRET=1\n").unwrap();

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    assert!(
        matches!(outcome, CleanupOutcome::Kept { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        fs::read_to_string(w.worktree.join("local.env")).unwrap(),
        "SECRET=1\n"
    );
    assert_eq!(kinds(&w), ["worktree.kept"]);
}

#[test]
fn a_worktree_holding_only_an_ignored_build_cache_has_it_removed_with_the_worktree() {
    let w = world("build-cache");
    fs::write(w.worktree.join(".gitignore"), "target/\n").unwrap();
    git(&w.worktree, &["add", ".gitignore"]);
    git(&w.worktree, &["commit", "-q", "-m", "ignore build output"]);
    // What cargo leaves behind: a directory marked as a cache by the CACHEDIR.TAG convention.
    let target = w.worktree.join("target/debug");
    fs::create_dir_all(&target).unwrap();
    fs::write(
        w.worktree.join("target/CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n",
    )
    .unwrap();
    fs::write(target.join("orq"), "binary").unwrap();

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Skipped).unwrap();

    assert_eq!(outcome, CleanupOutcome::Removed);
    assert!(!w.worktree.exists(), "the worktree directory is gone");
    assert_eq!(kinds(&w), ["worktree.removed"]);
}

const CACHE_SIGNATURE: &str =
    "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n";

/// A worktree that ignores `target/`, holds a tagged cache there, and has a git repository of its own
/// at `target/tmp/holder` (what a test leaves behind). Git lists such a repository as one folder entry.
fn world_with_nested_repo(tag: &str, cache_tag: Option<&str>) -> World {
    let w = world(tag);
    fs::write(w.worktree.join(".gitignore"), "target/\n").unwrap();
    git(&w.worktree, &["add", ".gitignore"]);
    git(&w.worktree, &["commit", "-q", "-m", "ignore build output"]);
    let holder = w.worktree.join("target/tmp/holder");
    fs::create_dir_all(&holder).unwrap();
    git(&holder, &["init", "-q"]);
    if let Some(text) = cache_tag {
        fs::write(w.worktree.join("target/CACHEDIR.TAG"), text).unwrap();
    }
    w
}

#[test]
fn a_nested_repository_inside_a_build_cache_is_removed_with_the_worktree() {
    let w = world_with_nested_repo("nested-in-cache", Some(CACHE_SIGNATURE));

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Skipped).unwrap();

    assert_eq!(outcome, CleanupOutcome::Removed);
    assert!(!w.worktree.exists(), "the worktree directory is gone");
    assert_eq!(kinds(&w), ["worktree.removed"]);
}

#[test]
fn a_nested_repository_without_a_proven_cache_around_it_keeps_the_worktree_and_is_named() {
    use std::os::unix::fs::symlink;
    // Each case: how `target/CACHEDIR.TAG` is made (None: no tag at all).
    type Tag = Option<fn(&Path)>;
    let cases: [(&str, Tag); 4] = [
        ("no-tag", None),
        (
            "wrong-signature",
            Some(|p| fs::write(p, "Signature: not-the-cache-signature\n").unwrap()),
        ),
        ("empty-tag", Some(|p| fs::write(p, "").unwrap())),
        (
            "symlinked-tag",
            Some(|p| {
                let real = p.with_file_name("real-tag");
                fs::write(&real, CACHE_SIGNATURE).unwrap();
                symlink(&real, p).unwrap();
            }),
        ),
    ];
    for (tag, make_tag) in cases {
        let w = world_with_nested_repo(&format!("nested-not-cache-{tag}"), None);
        if let Some(make_tag) = make_tag {
            make_tag(&w.worktree.join("target/CACHEDIR.TAG"));
        }

        let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

        let CleanupOutcome::Kept { reason } = outcome else {
            panic!("{tag}: the worktree was removed")
        };
        // Git may list the odd tag file before the folder, so the reason names the first of them.
        assert!(
            reason.contains("target/"),
            "{tag}: the reason names what it kept: {reason}"
        );
        assert!(
            w.worktree.join("target/tmp/holder/.git").exists(),
            "{tag}: the repository is intact"
        );
        assert_eq!(kinds(&w), ["worktree.kept"], "{tag}");
    }
}

#[test]
fn a_nested_repository_beside_a_tagged_cache_not_inside_it_keeps_the_worktree() {
    let w = world("nested-beside-cache");
    fs::write(w.worktree.join(".gitignore"), "target/\nscratch/\n").unwrap();
    git(&w.worktree, &["add", ".gitignore"]);
    git(&w.worktree, &["commit", "-q", "-m", "ignore"]);
    fs::create_dir_all(w.worktree.join("target")).unwrap();
    fs::write(w.worktree.join("target/CACHEDIR.TAG"), CACHE_SIGNATURE).unwrap();
    let holder = w.worktree.join("scratch/holder");
    fs::create_dir_all(&holder).unwrap();
    git(&holder, &["init", "-q"]);

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    let CleanupOutcome::Kept { reason } = outcome else {
        panic!("the worktree was removed")
    };
    assert!(reason.contains("scratch/holder"), "{reason}");
    assert!(holder.join(".git").exists(), "the repository is intact");
}

#[test]
fn a_build_cache_of_many_files_in_nested_directories_is_removed_with_the_worktree() {
    let w = world("build-cache-large");
    fs::write(w.worktree.join(".gitignore"), "target/\n").unwrap();
    git(&w.worktree, &["add", ".gitignore"]);
    git(&w.worktree, &["commit", "-q", "-m", "ignore build output"]);
    fs::create_dir_all(w.worktree.join("target")).unwrap();
    fs::write(
        w.worktree.join("target/CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    )
    .unwrap();
    for dir in 0..10 {
        let nested = w.worktree.join(format!("target/debug/deps/{dir}/inner"));
        fs::create_dir_all(&nested).unwrap();
        for file in 0..30 {
            fs::write(nested.join(format!("artifact-{file}")), "built").unwrap();
        }
    }

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Skipped).unwrap();

    assert_eq!(outcome, CleanupOutcome::Removed);
    assert!(!w.worktree.exists(), "the worktree directory is gone");
}

#[test]
fn a_build_cache_in_a_directory_with_a_non_ascii_name_is_removed_with_the_worktree() {
    let w = world("build-cache-non-ascii");
    fs::write(w.worktree.join(".gitignore"), "bygg-ö/\n").unwrap();
    git(&w.worktree, &["add", ".gitignore"]);
    git(&w.worktree, &["commit", "-q", "-m", "ignore build output"]);
    // Git reports such a name quoted, with octal escapes, unless asked for it plainly.
    let cache = w.worktree.join("bygg-ö/debug");
    fs::create_dir_all(&cache).unwrap();
    fs::write(
        w.worktree.join("bygg-ö/CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    )
    .unwrap();
    fs::write(cache.join("orq"), "binary").unwrap();

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Skipped).unwrap();

    assert_eq!(outcome, CleanupOutcome::Removed);
    assert!(!w.worktree.exists(), "the worktree directory is gone");
}

#[test]
fn a_non_utf8_directory_name_never_borrows_the_cache_tag_of_a_look_alike_directory() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let w = world("non-utf8-collision");
    fs::write(w.worktree.join(".gitignore"), "cache-*/\n").unwrap();
    git(&w.worktree, &["add", ".gitignore"]);
    git(&w.worktree, &["commit", "-q", "-m", "ignore build output"]);
    // A tagged cache named with the replacement character, and an untagged directory whose
    // invalid byte a lossy reading would turn into that same name.
    let tagged = w.worktree.join("cache-\u{FFFD}");
    fs::create_dir_all(&tagged).unwrap();
    fs::write(
        tagged.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    )
    .unwrap();
    let raw = w.worktree.join(OsStr::from_bytes(b"cache-\xff"));
    fs::create_dir_all(&raw).unwrap();
    fs::write(raw.join("work.txt"), "not rebuildable").unwrap();

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Skipped).unwrap();

    assert!(
        matches!(outcome, CleanupOutcome::Kept { .. }),
        "{outcome:?}"
    );
    assert!(raw.join("work.txt").exists(), "the file is intact");
}

#[test]
fn a_worktree_is_kept_with_everything_intact_unless_its_ignored_files_are_all_in_a_proven_build_cache(
) {
    use std::os::unix::fs::symlink;
    const SIGNATURE: &str = "Signature: 8a477f597d28d172789f06886806bc55\n";
    // Each case: how `target/CACHEDIR.TAG` is made (None: no tag), and a file outside the cache.
    type Tag = Option<fn(&Path)>;
    let cases: [(&str, Tag, bool); 7] = [
        // A pipe nobody writes to would block a reader forever.
        (
            "fifo-tag",
            Some(|p| assert!(Command::new("mkfifo").arg(p).status().unwrap().success())),
            false,
        ),
        (
            "wrong-signature",
            Some(|p| fs::write(p, "Signature: not-the-cache-signature\n").unwrap()),
            false,
        ),
        (
            "truncated-signature",
            Some(|p| fs::write(p, &SIGNATURE[..20]).unwrap()),
            false,
        ),
        ("empty-tag", Some(|p| fs::write(p, "").unwrap()), false),
        (
            "symlinked-tag",
            Some(|p| {
                let real = p.with_file_name("real-tag");
                fs::write(&real, SIGNATURE).unwrap();
                symlink(&real, p).unwrap();
            }),
            false,
        ),
        ("no-tag", None, false),
        (
            "valid-tag-beside-an-unrelated-ignored-file",
            Some(|p| fs::write(p, SIGNATURE).unwrap()),
            true,
        ),
    ];
    for (tag, make_tag, unrelated) in cases {
        let w = world(&format!("not-a-cache-{tag}"));
        fs::write(w.worktree.join(".gitignore"), "target/\nlocal.env\n").unwrap();
        git(&w.worktree, &["add", ".gitignore"]);
        git(&w.worktree, &["commit", "-q", "-m", "ignore"]);
        fs::create_dir_all(w.worktree.join("target")).unwrap();
        fs::write(w.worktree.join("target/artifact"), "built").unwrap();
        if let Some(make_tag) = make_tag {
            make_tag(&w.worktree.join("target/CACHEDIR.TAG"));
        }
        if unrelated {
            fs::write(w.worktree.join("local.env"), "SECRET=1\n").unwrap();
        }

        let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

        assert!(
            matches!(outcome, CleanupOutcome::Kept { .. }),
            "{tag}: {outcome:?}"
        );
        assert_eq!(
            fs::read_to_string(w.worktree.join("target/artifact")).unwrap(),
            "built",
            "{tag}"
        );
        if unrelated {
            assert_eq!(
                fs::read_to_string(w.worktree.join("local.env")).unwrap(),
                "SECRET=1\n",
                "{tag}"
            );
        }
        assert_eq!(kinds(&w), ["worktree.kept"], "{tag}");
    }
}

#[test]
fn a_locked_worktree_is_kept_registered_with_its_branch() {
    let w = world("locked");
    git(
        &w.repo,
        &[
            "worktree",
            "lock",
            "--reason",
            "in use",
            w.worktree.to_str().unwrap(),
        ],
    );

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    let CleanupOutcome::Kept { reason } = outcome else {
        panic!("expected Kept, got {outcome:?}")
    };
    assert!(reason.contains("would not remove"), "{reason}");
    assert!(w.worktree.join("mine.txt").exists());
    let listed = git(&w.repo, &["worktree", "list", "--porcelain"]);
    assert!(
        listed.contains(w.worktree.to_str().unwrap()),
        "still registered: {listed}"
    );
    git(
        &w.repo,
        &["rev-parse", "--verify", "refs/heads/fix--COM-02"],
    );
    assert_eq!(kinds(&w), ["worktree.kept"]);
}

#[test]
fn a_worktree_directory_that_is_already_gone_is_kept_with_a_recorded_reason() {
    let w = world("missing");
    fs::remove_dir_all(&w.worktree).unwrap();

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed);

    assert!(
        matches!(outcome, Ok(CleanupOutcome::Kept { .. })),
        "{outcome:?}"
    );
    assert_eq!(kinds(&w), ["worktree.kept"]);
    git(
        &w.repo,
        &["rev-parse", "--verify", "refs/heads/fix--COM-02"],
    );
}

#[test]
fn a_worktree_with_uncommitted_changes_is_kept_with_them_intact() {
    for (tag, edit) in [("modified", "mine.txt"), ("untracked", "scratch.txt")] {
        let w = world(tag);
        fs::write(w.worktree.join(edit), "unsaved work\n").unwrap();

        let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

        assert!(
            matches!(outcome, CleanupOutcome::Kept { .. }),
            "{tag}: {outcome:?}"
        );
        assert_eq!(
            fs::read_to_string(w.worktree.join(edit)).unwrap(),
            "unsaved work\n",
            "{tag}"
        );
        assert_eq!(kinds(&w), ["worktree.kept"], "{tag}");
    }
}

fn summary(w: &World) -> orq_orchestrator::RunSummary {
    orq_orchestrator::summarize_run(&w.store.events("run-1").unwrap())
}

fn record_failure(w: &World, kind: &str, reason: &str) {
    w.store
        .append_event(&orq_orchestrator::Event {
            schema_version: 1,
            event_id: format!("e-{kind}"),
            run_id: "run-1".to_string(),
            project_id: "repo-1".to_string(),
            feature_id: "COM-02".to_string(),
            kind: kind.to_string(),
            stage: Some("verify".to_string()),
            attempt: 1,
            occurred_at: "2026-11-02T10:00:00Z".to_string(),
            payload: serde_json::json!({ "reason": reason }),
        })
        .unwrap();
}

#[test]
fn cleanup_events_of_a_failed_run_leave_its_summary_failed_with_the_reason() {
    let w = world("summary-failed");
    record_failure(&w, "run.failed", "gate fix budget spent");

    cleanup_worktree(&w.store, "run-1", false, &CiOutcome::Skipped).unwrap();

    let summary = summary(&w);
    assert_eq!(summary.phase, orq_orchestrator::RunPhase::Failed);
    assert_eq!(summary.reason.as_deref(), Some("gate fix budget spent"));
}

#[test]
fn cleanup_events_of_a_run_with_red_ci_do_not_complete_it() {
    let w = world("summary-ci-red");

    cleanup_worktree(
        &w.store,
        "run-1",
        true,
        &CiOutcome::Failed {
            failing: vec!["build".to_string()],
        },
    )
    .unwrap();

    assert_ne!(summary(&w).phase, orq_orchestrator::RunPhase::Completed);
}

#[test]
fn cleanup_events_of_a_successful_run_complete_it_whether_removed_or_kept_dirty() {
    let removed = world("summary-removed");
    cleanup_worktree(&removed.store, "run-1", true, &CiOutcome::Passed).unwrap();
    assert_eq!(
        summary(&removed).phase,
        orq_orchestrator::RunPhase::Completed
    );

    let dirty = world("summary-dirty");
    fs::write(dirty.worktree.join("scratch.txt"), "unsaved\n").unwrap();
    cleanup_worktree(&dirty.store, "run-1", true, &CiOutcome::Passed).unwrap();
    assert_eq!(summary(&dirty).phase, orq_orchestrator::RunPhase::Completed);
}

/// Commits a `.gitignore` in the worktree so the files a test then writes are ignored, not untracked.
fn ignore(w: &World, patterns: &str) {
    fs::write(w.worktree.join(".gitignore"), patterns).unwrap();
    git(&w.worktree, &["add", ".gitignore"]);
    git(&w.worktree, &["commit", "-q", "-m", "ignore local files"]);
}

fn write(w: &World, path: &str, text: &str) {
    let path = w.worktree.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// The TDD config is not here: it is exempt only as the copy orq carried in and recorded.
const TDD_STATE_FILES: [&str; 7] = [
    ".tdd-state.json",
    ".tdd-state.json.lock",
    ".tdd-review-findings.json",
    ".tdd-review-findings.json.lock",
    ".tdd-review-rounds.json",
    ".tdd-session.log",
    ".project-mcp/index.db",
];

#[test]
fn a_worktree_holding_only_the_tdd_tooling_state_files_has_them_removed_with_the_worktree() {
    let w = world("tdd-state");
    ignore(&w, ".tdd-*\n.project-mcp/\n");
    for file in TDD_STATE_FILES {
        write(&w, file, "{}\n");
    }

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    assert_eq!(outcome, CleanupOutcome::Removed);
    assert!(!w.worktree.exists(), "the worktree directory is gone");
    assert_eq!(kinds(&w), ["worktree.removed"]);
}

#[test]
fn an_ignored_file_of_the_agent_keeps_the_worktree_and_the_reason_names_it_not_the_tooling_files() {
    let w = world("named-reason");
    ignore(&w, ".tdd-*\nlocal.cfg\n");
    write(&w, ".tdd-state.json", "{}\n");
    write(&w, "local.cfg", "SECRET=1\n");

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    let CleanupOutcome::Kept { reason } = outcome else {
        panic!("{outcome:?}")
    };
    assert!(reason.contains("local.cfg"), "{reason}");
    assert!(!reason.contains(".tdd-state.json"), "{reason}");
    assert_eq!(
        fs::read_to_string(w.worktree.join("local.cfg")).unwrap(),
        "SECRET=1\n"
    );
    assert_eq!(kinds(&w), ["worktree.kept"]);
}

#[test]
fn the_tooling_folders_a_session_installs_are_removed_with_the_worktree() {
    let w = world("tool-dirs");
    ignore(&w, ".agents/\n.codex/\n.pi/\n.claude/\n");
    for file in [
        ".agents/skills/tdd-start/SKILL.md",
        ".codex/config.toml",
        ".pi/APPEND_SYSTEM.md",
        ".claude/agents/reviewer.md",
        ".claude/commands/tdd.md",
        ".claude/settings.json",
    ] {
        write(&w, file, "x\n");
    }

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    assert_eq!(outcome, CleanupOutcome::Removed);
    assert!(!w.worktree.exists());
}

#[test]
fn a_run_worktree_nested_under_the_claude_folder_is_never_swept_away_with_its_parent() {
    let w = world("nested-worktrees");
    ignore(&w, ".claude/\n");
    write(&w, ".claude/worktrees/other/work.txt", "someone's work\n");

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    assert!(
        matches!(outcome, CleanupOutcome::Kept { .. }),
        "{outcome:?}"
    );
    assert!(w.worktree.join(".claude/worktrees/other/work.txt").exists());
}

#[test]
fn files_orq_itself_writes_stay_work_unless_recorded_unchanged_even_though_the_tooling_names_them()
{
    for file in [
        ".mcp.json",
        ".mcpctl.toml",
        ".mcpctl.lock",
        ".claude/settings.local.json",
    ] {
        let w = world("orq-named");
        ignore(&w, ".mcp.json\n.mcpctl*\n.claude/\n");
        write(&w, file, "mine\n");

        let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

        assert!(
            matches!(outcome, CleanupOutcome::Kept { .. }),
            "{file}: {outcome:?}"
        );
    }
}

#[test]
fn the_kept_reason_shows_control_characters_in_a_file_name_escaped_not_raw() {
    let w = world("hostile-name");
    ignore(&w, "*.cfg\n");
    write(&w, "a\nforged: line\x1b[31m.cfg", "mine\n");

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    let CleanupOutcome::Kept { reason } = outcome else {
        panic!("{outcome:?}");
    };
    assert!(
        !reason.contains('\n') && !reason.contains('\x1b'),
        "{reason:?}"
    );
    assert!(reason.contains("forged: line"), "{reason:?}");
}

/// Writes and commits each of `files` (relative to the worktree) with a placeholder body.
fn commit_files(w: &World, files: &[&str]) {
    for file in files {
        write(w, file, "{}\n");
    }
    git(&w.worktree, &["add", "--", "."]);
    git(&w.worktree, &["commit", "-q", "-m", "manifests"]);
}

/// Installed dependency files a package manager wrote under `folder`, nested ones included.
fn install(w: &World, folder: &str) {
    for file in [
        ".bin/esbuild",
        "esbuild/package.json",
        "a/node_modules/b/index.js",
    ] {
        write(w, &format!("{folder}/{file}"), "installed\n");
    }
}

#[test]
fn installed_node_modules_with_a_committed_manifest_and_lockfile_are_removed_with_the_worktree() {
    let w = world("node-modules");
    ignore(&w, "node_modules/\n");
    commit_files(&w, &["web/package.json", "web/package-lock.json"]);
    install(&w, "web/node_modules");

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    assert_eq!(outcome, CleanupOutcome::Removed);
    assert!(!w.worktree.exists());
}

#[test]
fn installed_node_modules_whose_lockfile_is_not_committed_keep_the_worktree_and_the_reason_says_so()
{
    let w = world("lock-uncommitted");
    // The project ignores its lockfile, so it is on disk but never committed.
    ignore(&w, "node_modules/\npackage-lock.json\n");
    commit_files(&w, &["web/package.json"]);
    write(&w, "web/package-lock.json", "{}\n");
    install(&w, "web/node_modules");

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    let CleanupOutcome::Kept { reason } = outcome else {
        panic!("{outcome:?}")
    };
    assert!(
        reason.starts_with("the worktree has uncommitted changes: "),
        "{reason}"
    );
    assert!(
        reason.contains(
            "(web/node_modules is removed with the worktree only when web/package.json and a lockfile such as \
             web/package-lock.json are committed; web/package-lock.json is not committed)"
        ),
        "{reason}"
    );
    assert!(w.worktree.join("web/node_modules/.bin/esbuild").exists());
}

#[test]
fn a_file_in_an_ignored_build_folder_keeps_the_worktree_and_the_reason_points_at_the_cache_tag() {
    let w = world("dist");
    ignore(&w, "dist/\n");
    write(&w, "web-src/dist/app.js", "built\n");

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    let CleanupOutcome::Kept { reason } = outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(
        reason,
        "the worktree has uncommitted changes: web-src/dist/app.js \
         (an ignored folder holding a CACHEDIR.TAG, or a .gitignore of just `*`, is removed with the worktree)"
    );
}

/// The `.gitignore` Hypothesis writes in its `.hypothesis/` folder: comment lines, then `*`.
const HYPOTHESIS_GITIGNORE: &str =
    "# This directory is managed by Hypothesis and should not be checked into version control.\n\
# It holds the example database and other files Hypothesis rebuilds as needed.\n\
\n\
*\n";

#[test]
fn a_hypothesis_folder_that_ignores_itself_is_removed_with_the_worktree_and_its_branch() {
    let w = world("hypothesis");
    write(&w, ".hypothesis/.gitignore", HYPOTHESIS_GITIGNORE);
    write(&w, ".hypothesis/constants/x", "cached\n");

    let outcome = merge_and_remove(&w);

    assert_eq!(outcome, CleanupOutcome::Removed);
    assert!(!w.worktree.exists(), "the worktree directory is gone");
    let branches = git(&w.repo, &["branch", "--list", "fix--COM-02"]);
    assert!(branches.is_empty(), "the merged branch is gone: {branches}");
}

#[test]
fn a_pytest_cache_with_both_a_self_ignore_and_a_cache_tag_is_removed_with_the_worktree() {
    let w = world("pytest-cache");
    write(
        &w,
        ".pytest_cache/.gitignore",
        "# Created by pytest automatically.\n*\n",
    );
    write(&w, ".pytest_cache/CACHEDIR.TAG", CACHE_SIGNATURE);
    write(&w, ".pytest_cache/v/cache/nodeids", "[]\n");

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    assert_eq!(outcome, CleanupOutcome::Removed);
    assert!(!w.worktree.exists(), "the worktree directory is gone");
}

/// A worktree whose `.cache/` folder is ignored from the top and holds `.cache/notes.txt`, with
/// `.cache/.gitignore` made by `make_gitignore`: whatever that file is, the notes are ignored.
fn world_with_ignored_notes(tag: &str, make_gitignore: impl FnOnce(&Path)) -> World {
    let w = world(tag);
    ignore(&w, ".cache/\n");
    write(&w, ".cache/notes.txt", "my notes\n");
    make_gitignore(&w.worktree.join(".cache/.gitignore"));
    w
}

#[test]
fn a_folder_whose_gitignore_is_not_just_a_plain_star_keeps_the_worktree() {
    use std::os::unix::fs::symlink;
    type Make = fn(&Path);
    let cases: [(&str, Make); 3] = [
        ("negation", |p| fs::write(p, "*\n!notes.txt\n").unwrap()),
        ("link", |p| {
            let real = p.with_file_name("real-gitignore");
            fs::write(&real, "*\n").unwrap();
            symlink(&real, p).unwrap();
        }),
        ("too-large", |p| {
            let comments = "# padding\n".repeat(410);
            fs::write(p, format!("{comments}*\n")).unwrap();
        }),
    ];
    for (tag, make) in cases {
        let w = world_with_ignored_notes(&format!("not-self-ignore-{tag}"), make);

        let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

        assert!(
            matches!(outcome, CleanupOutcome::Kept { .. }),
            "{tag}: {outcome:?}"
        );
        assert_eq!(
            fs::read_to_string(w.worktree.join(".cache/notes.txt")).unwrap(),
            "my notes\n",
            "{tag}"
        );
    }
}

#[test]
fn a_star_followed_by_whitespace_git_keeps_in_the_pattern_is_not_a_self_ignore() {
    // Git drops only unescaped trailing ASCII spaces; anything else after the star is part of the
    // pattern, which then matches only names ending in it, not the notes.
    for (tag, text) in [
        ("nbsp", "*\u{a0}\n"),
        ("tab", "*\t\n"),
        // Git drops one carriage return at a line's end, not a second.
        ("two-carriage-returns", "*\r\r\n"),
        ("escaped-space", "*\\ \n"),
    ] {
        let w =
            world_with_ignored_notes(&format!("star-and-{tag}"), |p| fs::write(p, text).unwrap());

        let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

        assert!(
            matches!(outcome, CleanupOutcome::Kept { .. }),
            "{tag}: {outcome:?}"
        );
        assert!(w.worktree.join(".cache/notes.txt").exists(), "{tag}");
    }
}

#[test]
fn a_star_followed_by_plain_spaces_is_still_a_self_ignore() {
    let w = world_with_ignored_notes("star-and-spaces", |p| fs::write(p, "*   \n").unwrap());

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    assert_eq!(outcome, CleanupOutcome::Removed);
}

#[test]
fn a_self_ignore_with_crlf_line_endings_still_counts() {
    // Git drops the carriage return of a CRLF line ending, then the trailing spaces before it.
    for (tag, text) in [
        ("crlf", "# made on Windows\r\n\r\n*\r\n"),
        ("crlf-spaces", "# made on Windows\r\n*  \r\n"),
        ("crlf-no-final-newline", "# made on Windows\r\n*\r"),
    ] {
        let w = world_with_ignored_notes(&format!("self-ignore-{tag}"), |p| {
            fs::write(p, text).unwrap()
        });

        let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

        assert_eq!(outcome, CleanupOutcome::Removed, "{tag}");
    }
}

#[test]
fn a_self_ignore_of_exactly_four_kib_still_counts() {
    let w = world_with_ignored_notes("self-ignore-at-limit", |p| {
        let comments = "# padding\n".repeat(409);
        let text = format!("{comments}{}*\n", "#".repeat(4096 - 4090 - 3) + "\n");
        assert_eq!(text.len(), 4096);
        fs::write(p, text).unwrap();
    });

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    assert_eq!(outcome, CleanupOutcome::Removed);
}

#[test]
fn a_file_beside_a_self_ignoring_folder_not_in_it_keeps_the_worktree() {
    let w = world("beside-self-ignore");
    ignore(&w, "*.cfg\n");
    write(&w, ".hypothesis/.gitignore", HYPOTHESIS_GITIGNORE);
    write(&w, ".hypothesis/constants/x", "cached\n");
    write(&w, "local.cfg", "SECRET=1\n");

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    let CleanupOutcome::Kept { reason } = outcome else {
        panic!("{outcome:?}")
    };
    assert!(reason.contains("local.cfg"), "{reason}");
    assert!(w.worktree.join("local.cfg").exists());
}

#[test]
fn a_self_ignore_at_the_top_of_the_worktree_does_not_make_it_a_cache() {
    let w = world("top-self-ignore");
    write(&w, ".gitignore", "*\n");
    git(&w.worktree, &["add", "-f", ".gitignore"]);
    git(&w.worktree, &["commit", "-q", "-m", "ignore everything"]);
    write(&w, "local.cfg", "SECRET=1\n");

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    assert!(
        matches!(outcome, CleanupOutcome::Kept { .. }),
        "{outcome:?}"
    );
    assert!(w.worktree.join("local.cfg").exists());
}

/// Lands the run's branch on `main`, then removes the merged run as orq does after a merge.
fn merge_and_remove(w: &World) -> CleanupOutcome {
    git(&w.repo, &["merge", "-q", "--ff-only", "fix--COM-02"]);
    orq_orchestrator::remove_merged_run(&w.store, "run-1").unwrap()
}

#[test]
fn an_ignored_file_outside_any_ignored_folder_and_an_untracked_file_keep_todays_reason() {
    for (tag, file) in [
        ("lone-ignored", "local.cfg"),
        ("plain-untracked", "src/new.rs"),
    ] {
        let w = world(tag);
        ignore(&w, "*.cfg\n");
        write(&w, file, "mine\n");

        let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

        let CleanupOutcome::Kept { reason } = outcome else {
            panic!("{tag}: {outcome:?}")
        };
        assert_eq!(
            reason,
            format!("the worktree has uncommitted changes: {file}"),
            "{tag}"
        );
    }
}

#[test]
fn installed_node_modules_with_no_committed_manifest_keep_the_worktree_and_the_reason_names_the_manifest(
) {
    let w = world("no-manifest");
    ignore(&w, "node_modules/\n");
    commit_files(&w, &["web/package-lock.json"]);
    install(&w, "web/node_modules");

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    let CleanupOutcome::Kept { reason } = outcome else {
        panic!("{outcome:?}")
    };
    assert!(reason.contains("web/node_modules/"), "{reason}");
    assert!(
        reason.ends_with("; web/package.json is not committed)"),
        "{reason}"
    );
}

#[test]
fn installed_node_modules_with_no_lockfile_at_all_keep_the_worktree_and_the_reason_says_none_is_committed(
) {
    let w = world("no-lockfile");
    ignore(&w, "node_modules/\n");
    commit_files(&w, &["package.json"]);
    install(&w, "node_modules");

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    let CleanupOutcome::Kept { reason } = outcome else {
        panic!("{outcome:?}")
    };
    assert!(
        reason.ends_with(
            "(node_modules is removed with the worktree only when package.json and a lockfile such as \
             package-lock.json are committed; no lockfile is committed)"
        ),
        "{reason}"
    );
}

#[test]
fn a_python_venv_with_a_committed_pyproject_and_lockfile_is_removed_with_the_worktree() {
    let w = world("venv");
    ignore(&w, ".venv/\n");
    commit_files(&w, &["pyproject.toml", "uv.lock"]);
    write(
        &w,
        ".venv/lib/python3.12/site-packages/pkg/__init__.py",
        "installed\n",
    );
    write(&w, ".venv/bin/python", "installed\n");

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    assert_eq!(outcome, CleanupOutcome::Removed);
    assert!(!w.worktree.exists());
}

#[test]
fn a_venv_folder_without_the_dot_keeps_the_worktree_even_with_a_committed_lockfile() {
    let w = world("venv-no-dot");
    ignore(&w, "venv/\n");
    commit_files(&w, &["pyproject.toml", "uv.lock"]);
    write(&w, "venv/lib/notes.py", "mine\n");

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    let CleanupOutcome::Kept { reason } = outcome else {
        panic!("{outcome:?}")
    };
    assert!(reason.contains("venv/lib/notes.py"), "{reason}");
}

#[test]
fn a_nested_repository_inside_passing_node_modules_keeps_the_worktree_and_is_named() {
    let w = world("node-modules-nested-repo");
    ignore(&w, "node_modules/\n");
    commit_files(&w, &["web/package.json", "web/package-lock.json"]);
    install(&w, "web/node_modules");
    let holder = w.worktree.join("web/node_modules/linked");
    fs::create_dir_all(&holder).unwrap();
    git(&holder, &["init", "-q"]);

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    let CleanupOutcome::Kept { reason } = outcome else {
        panic!("{outcome:?}")
    };
    assert!(reason.contains("web/node_modules/linked/"), "{reason}");
    assert!(holder.join(".git").exists());
}

#[test]
fn passing_node_modules_beside_another_ignored_file_keep_the_worktree_naming_that_file() {
    let w = world("node-modules-and-local");
    ignore(&w, "node_modules/\nlocal.cfg\n");
    commit_files(&w, &["web/package.json", "web/package-lock.json"]);
    install(&w, "web/node_modules");
    write(&w, "local.cfg", "SECRET=1\n");

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    let CleanupOutcome::Kept { reason } = outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(reason, "the worktree has uncommitted changes: local.cfg");
}

#[test]
fn a_lockfile_committed_as_a_symlink_into_node_modules_keeps_the_worktree_and_its_packages() {
    let w = world("lockfile-symlink");
    ignore(&w, "node_modules/\n");
    install(&w, "web/node_modules");
    write(&w, "web/node_modules/.package-lock.json", "{}\n");
    write(&w, "web/package.json", "{}\n");
    std::os::unix::fs::symlink(
        "node_modules/.package-lock.json",
        w.worktree.join("web/package-lock.json"),
    )
    .unwrap();
    git(
        &w.worktree,
        &["add", "--", "web/package.json", "web/package-lock.json"],
    );
    git(&w.worktree, &["commit", "-q", "-m", "manifests"]);

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    let CleanupOutcome::Kept { reason } = outcome else {
        panic!("{outcome:?}")
    };
    assert!(reason.contains("web/node_modules/"), "{reason}");
    assert!(w.worktree.join("web/node_modules/.bin/esbuild").exists());
}

#[test]
fn a_venv_whose_committed_lockfile_belongs_to_another_manifest_keeps_the_worktree_and_says_which() {
    let w = world("venv-mismatched-lock");
    ignore(&w, ".venv/\n");
    commit_files(&w, &["Pipfile", "uv.lock"]);
    write(&w, ".venv/bin/python", "installed\n");

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    let CleanupOutcome::Kept { reason } = outcome else {
        panic!("{outcome:?}")
    };
    assert!(
        reason.ends_with("; uv.lock goes with pyproject.toml, which is not committed)"),
        "{reason}"
    );
    assert!(w.worktree.join(".venv/bin/python").exists());
}

/// Carries `SPEC.md` from the main checkout the way a run does, then records what orq wrote.
fn carry_spec(w: &World) {
    fs::write(w.repo.join("SPEC.md"), "spec\n").unwrap();
    let files = ["SPEC.md".to_string()];
    orq_orchestrator::carry_local_files(&w.repo, &w.worktree, Some(&files));
    assert!(orq_orchestrator::record_orq_written(&w.worktree).is_empty());
}

#[test]
fn a_worktree_holding_only_the_unchanged_copy_of_a_local_file_is_removed() {
    let w = world("local-copy-unchanged");
    carry_spec(&w);

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    assert_eq!(outcome, CleanupOutcome::Removed);
    assert!(!w.worktree.exists(), "the worktree directory is gone");
}

#[test]
fn an_edited_copy_of_a_local_file_keeps_the_worktree_and_names_it() {
    let w = world("local-copy-edited");
    carry_spec(&w);
    fs::write(w.worktree.join("SPEC.md"), "spec, edited\n").unwrap();

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    let CleanupOutcome::Kept { reason } = outcome else {
        panic!("{outcome:?}")
    };
    assert!(reason.contains("SPEC.md"), "{reason}");
}

#[test]
fn a_local_file_the_worktree_already_had_is_not_claimed_as_orqs() {
    let w = world("local-copy-preexisting");
    fs::write(w.worktree.join("SPEC.md"), "mine\n").unwrap();
    fs::write(w.repo.join("SPEC.md"), "spec\n").unwrap();
    let files = ["SPEC.md".to_string()];
    orq_orchestrator::carry_local_files(&w.repo, &w.worktree, Some(&files));
    assert!(orq_orchestrator::record_orq_written(&w.worktree).is_empty());

    let outcome = cleanup_worktree(&w.store, "run-1", true, &CiOutcome::Passed).unwrap();

    assert!(matches!(outcome, CleanupOutcome::Kept { .. }), "{outcome:?}");
}
