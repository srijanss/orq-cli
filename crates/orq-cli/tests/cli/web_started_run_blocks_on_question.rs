//! A session that asks a question has nobody to answer it: the run ends blocked with the question,
//! and the person answers it on the web with Resume and an answer.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use orq_test_support::{write_ledger, FakeAgent, FakeProvider, GitFixture, LedgerEntry};

use super::unattended_queue_run::{ask, feature_agent, run, text, world};

#[test]
fn an_unattended_run_whose_session_asks_a_question_ends_blocked_with_it() {
    let agent = feature_agent();
    let w = world("asks", &agent, &ask("Which cache should I use?"), "OK");

    let output = run(&w, &["--unattended"]);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(stdout.contains("state: blocked"), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("asked a question in an unattended run: Which cache should I use?"),
        "{stderr}"
    );
}

/// The web starts a run as `orq run` without `--unattended`: it is unattended all the same, and a
/// question its session asks ends it blocked, as a queue run's does.
#[test]
fn a_run_started_without_the_unattended_flag_whose_session_asks_a_question_ends_blocked_with_it() {
    let agent = feature_agent();
    let w = world("web-asks", &agent, &ask("Which cache should I use?"), "OK");

    let output = run(&w, &[]);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(stdout.contains("state: blocked"), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("asked a question in an unattended run: Which cache should I use?"),
        "{stderr}"
    );
}

/// A repository with a pushed `main` and a pending COM-01, whose sessions are told apart by their
/// task: the implement session runs `on_implement` then commits feature.txt; a gate-fix session runs
/// `on_gate_fix`; a rebase-fix session `on_rebase_fix`; a CI-fix session `on_ci_fix`. Each snippet
/// runs in the worktree. The session that sends a push notification does nothing. The gate is a
/// shell command, each run of it counted in `home/gates`.
struct Sessions {
    repo: GitFixture,
    remote: PathBuf,
    home: PathBuf,
    ssh: PathBuf,
    agent: FakeAgent,
}

#[derive(Default)]
struct Snippets<'a> {
    on_implement: &'a str,
    on_gate_fix: &'a str,
    on_rebase_fix: &'a str,
    on_ci_fix: &'a str,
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
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn executable(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

fn sessions(tag: &str, gate: &str, snippets: Snippets) -> Sessions {
    let agent = feature_agent();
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
    write_ledger(repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    let home = orq_test_support::process_temp_dir()
        .join(format!("orq-session-question-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("config/orq")).unwrap();
    std::fs::create_dir_all(home.join("bin")).unwrap();
    let ssh = home.join("ssh");
    executable(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    );
    let gate = format!("echo run >> '{}'; {gate}", home.join("gates").display());
    std::fs::create_dir_all(repo.root().join(".orq")).unwrap();
    std::fs::write(
        repo.root().join(".orq/run.toml"),
        format!(
            "explain_failures = false\ngate = [\"sh\", \"-c\", {}]\n",
            serde_json::to_string(&gate).unwrap()
        ),
    )
    .unwrap();
    let w = Sessions {
        repo,
        remote,
        home,
        ssh,
        agent,
    };
    w.harness(snippets);
    w
}

impl Sessions {
    /// Writes the `claude` that runs `snippets`, replacing the one before.
    fn harness(&self, snippets: Snippets) {
        executable(
            &self.home.join("bin/claude"),
            &format!(
                "#!/bin/sh\ncase \"$*\" in\n*'--tools PushNotification'*) exit 0;;\n*'local gate failed'*)\n{on_gate_fix}\nexit 0;;\n*\"The rebase of this run's branch onto\"*)\n{on_rebase_fix}\nexit 0;;\n*'CI failed'*)\n{on_ci_fix}\nexit 0;;\nesac\n{on_implement}\nexec '{agent}' \"$@\"\n",
                on_gate_fix = snippets.on_gate_fix,
                on_rebase_fix = snippets.on_rebase_fix,
                on_ci_fix = snippets.on_ci_fix,
                on_implement = snippets.on_implement,
                agent = self.agent.path().display(),
            ),
        );
    }
}

/// `orq <args>`, with the forge's `gh` from `forge` when there is one.
fn orq(w: &Sessions, forge: Option<&FakeProvider>, args: &[&str]) -> Output {
    orq_command(w, forge).args(args).output().unwrap()
}

fn orq_command(w: &Sessions, forge: Option<&FakeProvider>) -> Command {
    let mut dirs = vec![w.home.join("bin")];
    dirs.extend(forge.map(FakeProvider::bin_dir));
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let mut command = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"));
    command
        .env("XDG_CONFIG_HOME", w.home.join("config"))
        .env("XDG_DATA_HOME", w.home.join("data"))
        .env("XDG_STATE_HOME", w.home.join("state"))
        .env("XDG_CACHE_HOME", w.home.join("cache"))
        .env("ORQ_FORGE", "gh")
        .env("GIT_SSH_COMMAND", &w.ssh)
        .env("PATH", std::env::join_paths(dirs).unwrap())
        .env_remove("TDD_FEATURES_PATH");
    command
}

/// `orq run` of COM-01, merged into the local main when it gets that far.
fn merge_locally(w: &Sessions) -> Output {
    let repo = w.repo.root().to_str().unwrap().to_string();
    orq(
        w,
        None,
        &[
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
            "--delivery",
            "merge-local",
        ],
    )
}

fn gate_runs(w: &Sessions) -> usize {
    std::fs::read_to_string(w.home.join("gates"))
        .unwrap_or_default()
        .lines()
        .count()
}

/// Commits `file` in the worktree, as a fix session does.
fn commit_fix(file: &str) -> String {
    format!(
        "printf 'fixed\\n' > {file} && git add {file} && git -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -q -m 'fix: {file}'"
    )
}

#[test]
fn a_gate_fix_session_that_asks_a_question_ends_the_run_blocked_with_it_before_the_gate_runs_again()
{
    let question = ask("Should the fix skip the slow test?");
    let fix = format!("{}\n{question}", commit_fix("fixed.txt"));
    let w = sessions(
        "gate-fix",
        "test -f fixed.txt",
        Snippets {
            on_gate_fix: &fix,
            ..Snippets::default()
        },
    );

    let out = merge_locally(&w);

    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(stdout.contains("state: blocked"), "{stdout}\n{stderr}");
    assert!(
        stderr
            .contains("asked a question in an unattended run: Should the fix skip the slow test?"),
        "{stdout}\n{stderr}"
    );
    assert_eq!(gate_runs(&w), 1, "the gate does not run again on the fix");
    assert_nothing_merged(&w);
}

#[test]
fn an_investigate_session_that_asks_a_question_ends_the_run_blocked_with_it_not_completed() {
    let session = format!(
        "to=$(printf '%s' \"$*\" | grep -o '/[^ `]*/report\\.md' | head -n 1)\nprintf '# Why\\n\\nBecause.\\n' > \"$to\"\n{}\nexit 0",
        ask("Which log should I read?")
    );
    let w = sessions(
        "investigate",
        "true",
        Snippets {
            on_implement: &session,
            ..Snippets::default()
        },
    );
    std::fs::write(
        w.repo.root().join(".tdd-features.json"),
        serde_json::json!([{"featureName": "COM-01", "status": "pending", "dependsOn": [],
            "kind": "investigate", "description": "Why does the thing happen?",
            "testFile": "tests/feature_test.rs", "targetFiles": []}])
        .to_string(),
    )
    .unwrap();

    let out = merge_locally(&w);

    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(stdout.contains("state: blocked"), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("asked a question in an unattended run: Which log should I read?"),
        "{stdout}\n{stderr}"
    );
}

#[test]
fn a_rebase_fix_session_that_asks_a_question_ends_the_run_blocked_with_it_before_the_gate() {
    let resolve = format!(
        "printf 'merged\\n' > feature.txt && git add feature.txt && GIT_EDITOR=true git rebase --continue\n{}",
        ask("Should I keep their feature.txt?")
    );
    let w = sessions("rebase-fix", "true", Snippets::default());
    let moved = w.home.join("moved");
    let root = w.repo.root().display().to_string();
    // Once, while the run works, another change gives feature.txt other contents on the local main.
    let local_main_takes_feature = format!(
        "[ -f '{moved}' ] || {{ touch '{moved}'; printf 'theirs\\n' > '{root}/feature.txt' && git -C '{root}' add feature.txt && git -C '{root}' -c user.name=Someone -c user.email=someone@example.invalid -c commit.gpgsign=false commit -q -m 'other: feature.txt'; }}",
        moved = moved.display(),
    );
    w.harness(Snippets {
        on_implement: &local_main_takes_feature,
        on_rebase_fix: &resolve,
        ..Snippets::default()
    });

    let out = merge_locally(&w);

    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(stdout.contains("state: blocked"), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("asked a question in an unattended run: Should I keep their feature.txt?"),
        "{stdout}\n{stderr}"
    );
    assert_eq!(
        gate_runs(&w),
        0,
        "the gate does not run on the resolved rebase"
    );
    assert_nothing_merged(&w);
}

#[test]
fn a_ci_fix_session_that_asks_a_question_ends_the_run_blocked_with_it_and_its_fix_is_not_pushed() {
    let fix = format!(
        "{}\n{}",
        commit_fix("ci-fixed.txt"),
        ask("Should I skip the flaky check?")
    );
    let w = sessions(
        "ci-fix",
        "true",
        Snippets {
            on_ci_fix: &fix,
            ..Snippets::default()
        },
    );
    let url = "https://github.example/o/r/pull/7";
    let check = |conclusion: &str| {
        format!("{{\"total_count\":1,\"check_runs\":[{{\"name\":\"test\",\"status\":\"completed\",\"conclusion\":\"{conclusion}\"}}]}}\n")
    };
    // CI is red for the run's branch, and green for anything pushed after it.
    let forge = FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .reply(&["pr", "create"], &format!("{url}\n"))
        .reply(
            &["pr", "view"],
            &format!("{{\"number\":7,\"url\":\"{url}\"}}\n"),
        )
        .reply_once(&["api"], &check("failure"))
        .reply_once(&["api"], &check("success"))
        .reply(
            &["api"],
            "{\"state\":\"success\",\"total_count\":0,\"statuses\":[]}\n",
        )
        .build();
    let repo = w.repo.root().to_str().unwrap().to_string();

    let out = orq(
        &w,
        Some(&forge),
        &[
            "run",
            "--repo",
            &repo,
            "--feature",
            "COM-01",
            "--remote",
            "origin",
            "--target",
            "main",
        ],
    );

    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(stdout.contains("state: blocked"), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("asked a question in an unattended run: Should I skip the flaky check?"),
        "{stdout}\n{stderr}"
    );
    let pushed = git(&w.remote, &["log", "--all", "--format=%s"]);
    assert!(
        pushed.contains("feat: add the feature") && !pushed.contains("fix: ci-fixed.txt"),
        "the fix is not pushed:\n{pushed}"
    );
}

/// An `orq serve` child, killed and reaped when dropped.
struct Served(std::process::Child);

impl Drop for Served {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_run_the_queue_starts_with_pull_target_before_runs_on_fetches_its_target_once() {
    let w = sessions("queue-pull", "true", Snippets::default());
    // A `git` that logs where it runs and its arguments, ahead of the real one.
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("git"))
        .find(|git| git.is_file())
        .expect("git on PATH");
    let log = w.home.join("git.log");
    executable(
        &w.home.join("bin/git"),
        &format!(
            "#!/bin/sh\nprintf '%s %s\\n' \"$PWD\" \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
            log.display(),
            real.display()
        ),
    );
    let forge = FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .build();
    let repo = w.repo.root().to_str().unwrap();
    let queued = orq(
        &w,
        Some(&forge),
        &["queue", "add", "COM-01", "--repo", repo],
    );
    assert!(queued.status.success(), "{}", text(&queued.stderr));

    let mut serve = orq_command(&w, Some(&forge));
    serve
        .args(["serve", "--listen", "127.0.0.1:0"])
        .current_dir(repo)
        .env("ORQ_REMOTE_PROJECTS_ROOT", w.repo.root().parent().unwrap())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let served = Served(serve.spawn().unwrap());
    // The queue starts COM-01 on its first round.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    loop {
        let listed = orq(&w, None, &["runs", "--repo", repo, "--json"]);
        let listed: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap_or_default();
        let ended = listed["runs"].as_array().is_some_and(|runs| {
            runs.iter()
                .any(|r| !matches!(r["phase"].as_str(), Some("running") | None))
        });
        if ended {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the queued run did not end in time: {listed}"
        );
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    drop(served);

    let ran = std::fs::read_to_string(&log).unwrap_or_default();
    let pulls: Vec<&str> = ran
        .lines()
        .filter(|line| line.contains(" fetch ") && line.contains("+refs/heads/main:"))
        .filter(|line| !line.contains(".claude/worktrees"))
        .collect();
    assert_eq!(pulls.len(), 1, "{pulls:#?}");
}

/// The local main has none of the run's commits.
fn assert_nothing_merged(w: &Sessions) {
    let log = git(w.repo.root(), &["log", "--format=%s", "refs/heads/main"]);
    assert!(
        !log.lines()
            .any(|s| s == "feat: add the feature" || s.starts_with("fix: ")),
        "main has the run's work:\n{log}"
    );
}
