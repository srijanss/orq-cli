//! A run whose pushed branch fails CI starts a headless fix session, pushes what it commits and
//! asks CI again; a fix that is not committed, breaks the gate or is refused by the remote fails the
//! run and keeps its worktree.

use std::path::{Path, PathBuf};
use std::process::Command;

use orq_test_support::{write_ledger, FakeAgent, FakeProvider, GitFixture, LedgerEntry};

const PR_URL: &str = "https://github.example/o/r/pull/7";

struct World {
    repo: GitFixture,
    remote: PathBuf,
    state: PathBuf,
    config: PathBuf,
    ssh: PathBuf,
    bin: PathBuf,
    seen: PathBuf,
}

fn git(dir: &Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// A repository with a pushed `main` and a pending COM-01, and a `claude` that runs `agent`.
fn world(tag: &str, agent: &FakeAgent) -> World {
    let root = orq_test_support::process_temp_dir()
        .join(format!("orq-run-ci-fix-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("config/orq")).unwrap();
    std::fs::create_dir_all(root.join("state")).unwrap();
    std::fs::create_dir_all(root.join("bin")).unwrap();
    let repo = GitFixture::new();
    let remote = repo.add_bare_remote();
    git(repo.root(), &["branch", "-M", "main"]);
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
    let ssh = root.join("ssh");
    std::fs::write(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    write_ledger(repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    let claude = root.join("bin/claude");
    std::fs::write(
        &claude,
        format!(
            "#!/bin/sh\nexec '{agent}' \"$@\"\n",
            agent = agent.path().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&claude, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    World {
        repo,
        remote,
        state: root.join("state"),
        config: root.join("config"),
        ssh,
        bin: root.join("bin"),
        seen: root.join("seen"),
    }
}

fn github() -> FakeProvider {
    FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .reply(&["pr", "create"], &format!("{PR_URL}\n"))
        .reply(
            &["pr", "view"],
            &format!("{{\"number\":7,\"url\":\"{PR_URL}\"}}\n"),
        )
        .build()
}

fn command(w: &World, provider: &FakeProvider, program: &str) -> Command {
    let mut dirs = vec![w.bin.clone(), provider.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let mut command = orq_test_support::sandboxed_command(program);
    command
        .env("XDG_CONFIG_HOME", &w.config)
        .env("XDG_STATE_HOME", &w.state)
        .env("ORQ_FORGE", "gh")
        .env("GIT_SSH_COMMAND", &w.ssh)
        .env("PATH", std::env::join_paths(dirs).unwrap());
    command
}

fn run_args(w: &World) -> Vec<String> {
    let repo = w.repo.root().display().to_string();
    [
        "run",
        "--repo",
        &repo,
        "--feature",
        "COM-01",
        "--remote",
        "origin",
        "--target",
        "main",
        "--no-ci-check",
    ]
    .iter()
    .map(|arg| arg.to_string())
    .collect()
}

/// Runs `orq <args>`; its exit code and everything it printed.
fn run(w: &World, provider: &FakeProvider, args: &[String]) -> (i32, String) {
    let output = command(w, provider, env!("CARGO_BIN_EXE_orq"))
        .args(args)
        .output()
        .unwrap();
    let mut printed = String::from_utf8_lossy(&output.stdout).into_owned();
    printed.push_str(&String::from_utf8_lossy(&output.stderr));
    (output.status.code().unwrap_or(-1), printed)
}

/// `claude` runs `work` in its fix session for a red CI and ends; every other session is `agent`.
fn ci_fix_session_does(w: &World, work: &str) {
    std::fs::rename(w.bin.join("claude"), w.bin.join("claude-inner")).unwrap();
    std::fs::write(
        w.bin.join("claude"),
        format!(
            "#!/bin/sh\ncase \"$*\" in *'CI failed'*)\necho run >> '{sessions}'\n{work}\nexit 0;;\nesac\nexec '{inner}' \"$@\"\n",
            sessions = w.seen.with_file_name("fix-sessions").display(),
            inner = w.bin.join("claude-inner").display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(
        w.bin.join("claude"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
}

/// CI answers red once, and green from then on.
fn ci_red_then_green() -> FakeProvider {
    FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .reply(&["pr", "create"], &format!("{PR_URL}\n"))
        .reply(&["pr", "view"], &format!("{{\"number\":7,\"url\":\"{PR_URL}\"}}\n"))
        .reply_once(&["api"], "{\"total_count\":1,\"check_runs\":[{\"name\":\"test\",\"status\":\"completed\",\"conclusion\":\"failure\"}]}\n")
        .reply_once(&["api"], "{\"total_count\":1,\"check_runs\":[{\"name\":\"test\",\"status\":\"completed\",\"conclusion\":\"success\"}]}\n")
        .reply(&["api"], "{\"state\":\"success\",\"total_count\":0,\"statuses\":[]}\n")
        .build()
}

fn with_ci_check(w: &World) -> Vec<String> {
    run_args(w)
        .into_iter()
        .filter(|arg| arg != "--no-ci-check")
        .collect()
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
    FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .reply(&["pr", "create"], &format!("{PR_URL}\n"))
        .reply(&["pr", "view"], &format!("{{\"number\":7,\"url\":\"{PR_URL}\"}}\n"))
        .reply(&["api"], "{\"total_count\":1,\"check_runs\":[{\"name\":\"test\",\"status\":\"completed\",\"conclusion\":\"failure\"}]}\n")
        .build()
}

fn fix_sessions(w: &World) -> usize {
    std::fs::read_to_string(w.seen.with_file_name("fix-sessions"))
        .unwrap_or_default()
        .lines()
        .count()
}

fn worktree_kept(w: &World) -> bool {
    std::fs::read_dir(w.repo.root().join(".claude/worktrees"))
        .is_ok_and(|mut entries| entries.next().is_some())
}

fn feature_agent() -> FakeAgent {
    FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build()
}

#[test]
fn a_red_ci_starts_a_fix_session_then_pushes_the_fix_and_waits_again() {
    let agent = feature_agent();
    let w = world("ci-fix", &agent);
    ci_fix_session_does(&w, COMMIT_A_FIX);
    let provider = ci_red_then_green();

    let (code, printed) = run(&w, &provider, &with_ci_check(&w));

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
    let agent = feature_agent();
    let w = world("ci-fix-dirty", &agent);
    ci_fix_session_does(&w, "touch ci-fixed");
    let provider = ci_red_then_green();

    let (code, printed) = run(&w, &provider, &with_ci_check(&w));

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
    let agent = feature_agent();
    let w = world("ci-fix-exhausted", &agent);
    ci_fix_session_does(&w, COMMIT_A_FIX);
    let provider = ci_always_red();

    let (code, printed) = run(&w, &provider, &with_ci_check(&w));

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
    let agent = feature_agent();
    let w = world("ci-fix-gate", &agent);
    std::fs::create_dir_all(w.repo.root().join(".orq")).unwrap();
    std::fs::write(
        w.repo.root().join(".orq/run.toml"),
        "gate = [\"sh\", \"-c\", \"test ! -e broken\"]\n",
    )
    .unwrap();
    ci_fix_session_does(&w, "touch broken");
    let provider = ci_red_then_green();

    let (code, printed) = run(&w, &provider, &with_ci_check(&w));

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
    let agent = feature_agent();
    let w = world("ci-fix-push", &agent);
    let hook = w.remote.join("hooks/pre-receive");
    let refuse = format!(
        "mkdir -p '{hooks}'; printf '#!/bin/sh\\nexit 1\\n' > '{hook}'; chmod +x '{hook}'",
        hooks = w.remote.join("hooks").display(),
        hook = hook.display()
    );
    ci_fix_session_does(&w, &format!("{COMMIT_A_FIX}\n{refuse}"));
    let provider = ci_red_then_green();

    let (code, printed) = run(&w, &provider, &with_ci_check(&w));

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
    let agent = feature_agent();
    let w = world("ci-off", &agent);
    ci_fix_session_does(&w, COMMIT_A_FIX);
    let provider = ci_always_red();

    let (code, printed) = run(&w, &provider, &run_args(&w));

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
    let mut args = with_ci_check(&w);
    args.push("--publish".to_string());

    let (code, printed) = run(&w, &provider, &args);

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
    std::fs::write(
        w.bin.join("claude"),
        "#!/bin/sh\nmarker=$(printf '%s' \"$*\" | sed -n 's/.*create the empty file \\([^ ]*\\) and then stop.*/\\1/p')\n[ -n \"$marker\" ] && echo 'the review could not run' > \"$marker\"\nexit 0\n",
    )
    .unwrap();
    let provider = github();

    let (code, printed) = run(&w, &provider, &run_args(&w));

    let store = orq_orchestrator::RunStore::new(&w.state.join("orq"));
    let run_id = store.run_ids().unwrap().pop().expect("the run is recorded");
    let events = store.events(&run_id).unwrap();
    let ended = events
        .iter()
        .find(|event| event.kind == "run.completed")
        .expect("the ending is recorded");
    assert_eq!(ended.payload["ending"], "failed", "{:?}", ended.payload);
    let reason = ended.payload["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("the review could not run"), "{reason:?}");
    assert_ne!(code, 0, "{printed}");
}
