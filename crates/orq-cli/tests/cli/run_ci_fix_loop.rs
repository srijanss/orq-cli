//! A run whose pushed branch fails CI starts a headless fix session, pushes what it commits and
//! asks CI again; a fix that is not committed, breaks the gate or is refused by the remote fails the
//! run and keeps its worktree.

use orq_test_support::{git, write_executable, write_ledger, FakeAgent, FakeProvider, LedgerEntry};

use crate::support::{agent_script, committing_agent, github, path_with, printed, World};

/// A repository with a pushed `main` and a pending COM-01, and a `claude` that runs `agent`.
fn world(tag: &str, agent: &FakeAgent) -> World {
    let w = World::new("orq-run-ci-fix", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    agent_script(&w.base.join("bin/claude"), "", agent);
    w
}

/// Runs `orq run` of COM-01 with `extra`; its exit code and everything it printed.
fn run(w: &World, provider: &FakeProvider, extra: &[&str]) -> (i32, String) {
    let path = path_with(&[w.base.join("bin"), provider.bin_dir()]);
    let output = w.run_feature(&path, "COM-01").args(extra).output().unwrap();
    (output.status.code().unwrap_or(-1), printed(&output))
}

/// `claude` runs `work` in its fix session for a red CI and ends; every other session is `agent`.
fn ci_fix_session_does(w: &World, work: &str) {
    let claude = w.base.join("bin/claude");
    let inner = w.base.join("bin/claude-inner");
    std::fs::rename(&claude, &inner).unwrap();
    write_executable(
        &claude,
        &format!(
            "#!/bin/sh\ncase \"$*\" in *'CI failed'*)\necho run >> '{sessions}'\n{work}\nexit 0;;\nesac\nexec '{inner}' \"$@\"\n",
            sessions = w.base.join("fix-sessions").display(),
            inner = inner.display(),
        ),
    );
}

/// CI answers red once, and green from then on.
fn ci_red_then_green() -> FakeProvider {
    github()
        .reply_once(&["api"], "{\"total_count\":1,\"check_runs\":[{\"name\":\"test\",\"status\":\"completed\",\"conclusion\":\"failure\"}]}\n")
        .reply_once(&["api"], "{\"total_count\":1,\"check_runs\":[{\"name\":\"test\",\"status\":\"completed\",\"conclusion\":\"success\"}]}\n")
        .reply(&["api"], "{\"state\":\"success\",\"total_count\":0,\"statuses\":[]}\n")
        .build()
}

fn ci_polls(provider: &FakeProvider) -> usize {
    provider
        .calls()
        .iter()
        .filter(|call| call.args.first().is_some_and(|arg| arg == "api"))
        .count()
}

/// What a fix session does to commit a fix of its own.
const COMMIT_A_FIX: &str = "f=ci-fixed-$$; touch $f; git add $f; git -c user.name=t -c user.email=t@example.invalid commit -qm 'fix: ci'";

fn ci_always_red() -> FakeProvider {
    github()
        .reply(&["api"], "{\"total_count\":1,\"check_runs\":[{\"name\":\"test\",\"status\":\"completed\",\"conclusion\":\"failure\"}]}\n")
        .build()
}

fn fix_sessions(w: &World) -> usize {
    std::fs::read_to_string(w.base.join("fix-sessions"))
        .unwrap_or_default()
        .lines()
        .count()
}

fn worktree_kept(w: &World) -> bool {
    std::fs::read_dir(w.repo.root().join(".claude/worktrees"))
        .is_ok_and(|mut entries| entries.next().is_some())
}

#[test]
fn a_red_ci_starts_a_fix_session_then_pushes_the_fix_and_waits_again() {
    let agent = committing_agent();
    let w = world("ci-fix", &agent);
    ci_fix_session_does(&w, COMMIT_A_FIX);
    let provider = ci_red_then_green();

    let (code, printed) = run(&w, &provider, &[]);

    assert_eq!(code, 0, "{printed}");
    assert!(printed.contains("state: review_ready"), "{printed}");
    assert_eq!(fix_sessions(&w), 1, "{printed}");
    // The second wait is about another commit: the fix was pushed before CI was asked again.
    let asked: Vec<String> = provider
        .calls()
        .iter()
        .filter(|call| call.args.first().is_some_and(|arg| arg == "api"))
        .filter_map(|call| {
            call.args
                .iter()
                .find(|arg| arg.contains("/commits/"))
                .cloned()
        })
        .collect();
    assert_eq!(asked.len(), 3, "{asked:?}");
    assert_ne!(asked[0], asked[1], "CI was asked about the fix: {asked:?}");
}

#[test]
fn a_ci_fix_left_uncommitted_is_not_pushed_and_fails_the_run() {
    let agent = committing_agent();
    let w = world("ci-fix-dirty", &agent);
    ci_fix_session_does(&w, "touch ci-fixed");
    let provider = ci_red_then_green();

    let (code, printed) = run(&w, &provider, &[]);

    assert_ne!(code, 0, "{printed}");
    assert!(printed.contains("uncommitted changes"), "{printed}");
    assert!(!printed.contains("review_ready"), "{printed}");
    assert_eq!(
        ci_polls(&provider),
        1,
        "CI is not asked about a fix that was not pushed"
    );
    assert!(
        worktree_kept(&w),
        "the uncommitted fix is still there: {printed}"
    );
}

#[test]
fn a_ci_still_red_after_every_fix_attempt_fails_the_run_and_keeps_the_worktree() {
    let agent = committing_agent();
    let w = world("ci-fix-exhausted", &agent);
    ci_fix_session_does(&w, COMMIT_A_FIX);
    let provider = ci_always_red();

    let (code, printed) = run(&w, &provider, &[]);

    assert_ne!(code, 0, "{printed}");
    assert_eq!(fix_sessions(&w), 2, "{printed}");
    assert_eq!(
        ci_polls(&provider),
        3,
        "the commit and each of the two fixes: {printed}"
    );
    assert!(printed.contains("CI did not pass: Failed"), "{printed}");
    assert!(!printed.contains("review_ready"), "{printed}");
    assert!(worktree_kept(&w), "{printed}");
}

#[test]
fn a_ci_fix_that_turns_the_gate_red_is_not_pushed_and_fails_the_run() {
    let agent = committing_agent();
    let w = world("ci-fix-gate", &agent);
    w.run_settings("gate = [\"sh\", \"-c\", \"test ! -e broken\"]\n");
    ci_fix_session_does(&w, "touch broken");
    let provider = ci_red_then_green();

    let (code, printed) = run(&w, &provider, &[]);

    assert_ne!(code, 0, "{printed}");
    assert_eq!(fix_sessions(&w), 1, "{printed}");
    assert!(
        printed.contains("after CI fix attempt 1; nothing was pushed"),
        "{printed}"
    );
    assert_eq!(ci_polls(&provider), 1, "{printed}");
    assert!(!printed.contains("review_ready"), "{printed}");
    assert!(worktree_kept(&w), "{printed}");
}

#[test]
fn a_ci_fix_the_remote_refuses_fails_the_run_and_keeps_the_worktree() {
    let agent = committing_agent();
    let w = world("ci-fix-push", &agent);
    let hook = w.remote.join("hooks/pre-receive");
    let refuse = format!(
        "mkdir -p '{hooks}'; printf '#!/bin/sh\\nexit 1\\n' > '{hook}'; chmod +x '{hook}'",
        hooks = w.remote.join("hooks").display(),
        hook = hook.display()
    );
    ci_fix_session_does(&w, &format!("{COMMIT_A_FIX}\n{refuse}"));
    let provider = ci_red_then_green();

    let (code, printed) = run(&w, &provider, &[]);

    assert_ne!(code, 0, "{printed}");
    assert_eq!(fix_sessions(&w), 1, "{printed}");
    assert!(
        printed.contains("pushing CI fix attempt 1 failed"),
        "{printed}"
    );
    assert_eq!(ci_polls(&provider), 1, "{printed}");
    assert!(!printed.contains("review_ready"), "{printed}");
    assert!(worktree_kept(&w), "{printed}");
}

#[test]
fn a_run_with_ci_checks_off_starts_no_ci_fix_session_and_asks_ci_nothing() {
    let agent = committing_agent();
    let w = world("ci-off", &agent);
    ci_fix_session_does(&w, COMMIT_A_FIX);
    let provider = ci_always_red();

    let (code, printed) = run(&w, &provider, &["--no-ci-check"]);

    assert_eq!(code, 0, "{printed}");
    assert_eq!(fix_sessions(&w), 0, "{printed}");
    assert_eq!(ci_polls(&provider), 0, "{printed}");
}

#[test]
fn a_published_branch_with_a_red_ci_fails_without_a_fix_session_or_another_push() {
    let agent = FakeAgent::builder().build();
    let w = world("ci-publish", &agent);
    git(w.repo.root(), &["checkout", "--quiet", "-b", "topic"]);
    std::fs::write(w.repo.root().join("topic.txt"), "work\n").unwrap();
    git(w.repo.root(), &["add", "topic.txt"]);
    git(
        w.repo.root(),
        &[
            "-c",
            "user.name=Topic",
            "-c",
            "user.email=topic@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "feat: the topic",
        ],
    );
    ci_fix_session_does(&w, COMMIT_A_FIX);
    let provider = ci_always_red();

    let (code, printed) = run(&w, &provider, &["--publish"]);

    assert_ne!(code, 0, "{printed}");
    assert!(printed.contains("CI did not pass: Failed"), "{printed}");
    assert_eq!(fix_sessions(&w), 0, "{printed}");
    assert_eq!(ci_polls(&provider), 1, "{printed}");
    let local = git(w.repo.root(), &["rev-parse", "topic"]);
    assert_eq!(
        git(&w.remote, &["rev-parse", "refs/heads/topic"]),
        local,
        "{printed}"
    );
}

#[test]
fn a_run_whose_session_reports_a_problem_fails_and_says_what_the_problem_was() {
    let agent = FakeAgent::builder().build();
    let w = world("reports", &agent);
    write_executable(
        &w.base.join("bin/claude"),
        "#!/bin/sh\nmarker=$(printf '%s' \"$*\" | sed -n 's/.*create the empty file \\([^ ]*\\) and then stop.*/\\1/p')\n[ -n \"$marker\" ] && echo 'the review could not run' > \"$marker\"\nexit 0\n",
    );
    let provider = github().build();

    let (code, printed) = run(&w, &provider, &["--no-ci-check"]);

    let events = w.store().events(&w.only_run()).unwrap();
    let ended = events
        .iter()
        .find(|event| event.kind == "run.completed")
        .expect("the ending is recorded");
    assert_eq!(ended.payload["ending"], "failed", "{:?}", ended.payload);
    let reason = ended.payload["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("the review could not run"), "{reason:?}");
    assert_ne!(code, 0, "{printed}");
}
