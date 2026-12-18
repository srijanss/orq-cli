use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use orq_test_support::{write_ledger, FakeAgent, FakeProvider, GitFixture, LedgerEntry};

const EXIT_FAILED: i32 = 31;
const PR_URL: &str = "https://github.example/o/r/pull/7";

struct World {
    repo: GitFixture,
    remote: PathBuf,
    state: PathBuf,
    config: PathBuf,
    ssh: PathBuf,
    tag: String,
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

fn world(tag: &str) -> World {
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
    let base = orq_test_support::process_temp_dir()
        .join(format!("orq-resume-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("config/orq")).unwrap();
    std::fs::create_dir_all(base.join("state")).unwrap();
    let ssh = base.join("ssh");
    std::fs::write(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    write_ledger(repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    World {
        repo,
        remote,
        state: base.join("state"),
        config: base.join("config"),
        ssh,
        tag: tag.to_string(),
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

fn path_with(agent: &FakeAgent, provider: &FakeProvider, tag: &str) -> std::ffi::OsString {
    let bin = orq_test_support::process_temp_dir()
        .join(format!("orq-resume-bin-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&bin);
    std::fs::create_dir_all(&bin).unwrap();
    let claude = bin.join("claude");
    // A session asked to repair a red gate changes nothing: these tests are about the implement session.
    std::fs::write(
        &claude,
        format!(
            "#!/bin/sh\ncase \"$*\" in *'local gate failed'*) exit 0;; esac\nexec '{}' \"$@\"\n",
            agent.path().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&claude, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut dirs = vec![bin, provider.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    std::env::join_paths(dirs).unwrap()
}

fn run_with(w: &World, agent: &FakeAgent, extra: &[&str]) -> Output {
    orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["run", "--repo"])
        .arg(w.repo.root())
        .args([
            "--feature",
            "COM-01",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
        ])
        .args(extra)
        .env("XDG_CONFIG_HOME", &w.config)
        .env("XDG_STATE_HOME", &w.state)
        .env("ORQ_FORGE", "gh")
        .env("GIT_SSH_COMMAND", &w.ssh)
        .env("PATH", path_with(agent, &github(), &w.tag))
        .env_remove("HERDR_ACTIVE_PANE_CWD")
        .output()
        .unwrap()
}

fn set_gate(w: &World, command: &str) {
    std::fs::create_dir_all(w.repo.root().join(".orq")).unwrap();
    std::fs::write(
        w.repo.root().join(".orq/run.toml"),
        format!("gate = [\"{command}\"]\nexplain_failures = false\n"),
    )
    .unwrap();
}

#[test]
fn a_run_that_stopped_after_the_agent_finished_is_continued_in_its_worktree_without_asking_the_agent_again(
) {
    let w = world("gate");
    set_gate(&w, "false");
    let first_agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let first = run_with(&w, &first_agent, &[]);
    assert_eq!(
        first.status.code(),
        Some(EXIT_FAILED),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let worktrees_before = git(w.repo.root(), &["worktree", "list"]);
    assert_eq!(
        worktrees_before.lines().count(),
        2,
        "the stopped run keeps its worktree"
    );

    // The gate is fixed; an agent asked a second time would leave a mark on the branch.
    set_gate(&w, "true");
    let second_agent = FakeAgent::builder()
        .write_file("again.txt", "second\n")
        .commit("feat: second session")
        .build();
    let second = run_with(&w, &second_agent, &["--resume"]);

    let stdout = String::from_utf8_lossy(&second.stdout).into_owned();
    assert_eq!(
        second.status.code(),
        Some(0),
        "{}\n{stdout}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(stdout.contains("state: review_ready"), "{stdout}");
    assert!(stdout.contains(&format!("review: {PR_URL}")), "{stdout}");
    let pushed = git(&w.remote, &["ls-tree", "-r", "--name-only", "fix--COM-01"]);
    assert!(pushed.contains("feature.txt"), "{pushed}");
    assert!(
        !pushed.contains("again.txt"),
        "the implement stage was not run again: {pushed}"
    );
    assert_eq!(
        git(w.repo.root(), &["branch", "--list", "fix--COM-*"])
            .lines()
            .count(),
        1,
        "no second branch was made"
    );
}

#[test]
fn a_run_blocked_on_the_agent_result_asks_the_agent_again_in_the_same_worktree() {
    let w = world("blocked");
    let lazy = FakeAgent::builder()
        .write_file("notes.txt", "wip\n")
        .build();
    let first = run_with(&w, &lazy, &[]);
    assert_eq!(
        first.status.code(),
        Some(30),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );

    let diligent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let second = run_with(&w, &diligent, &["--resume"]);

    let stdout = String::from_utf8_lossy(&second.stdout).into_owned();
    assert_eq!(
        second.status.code(),
        Some(0),
        "{}\n{stdout}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(stdout.contains("state: review_ready"), "{stdout}");
    assert_eq!(
        git(w.repo.root(), &["branch", "--list", "fix--COM-*"])
            .lines()
            .count(),
        1,
        "no second branch was made"
    );
    let pushed = git(&w.remote, &["ls-tree", "-r", "--name-only", "fix--COM-01"]);
    assert!(
        pushed.contains("feature.txt"),
        "the agent ran again: {pushed}"
    );
}

#[test]
fn resuming_is_refused_with_a_reason_when_there_is_nothing_to_pick_up() {
    let w = world("nothing");
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();

    let none = run_with(&w, &agent, &["--resume"]);
    assert_ne!(none.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&none.stderr).contains("no earlier run"),
        "{}",
        String::from_utf8_lossy(&none.stderr)
    );

    let first = run_with(&w, &agent, &[]);
    assert_eq!(
        first.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let done = run_with(&w, &agent, &["--resume"]);
    assert_ne!(done.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&done.stderr).contains("nothing to resume"),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );

    let both = run_with(&w, &agent, &["--resume", "--publish"]);
    assert_ne!(both.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&both.stderr).contains("cannot be combined"),
        "{}",
        String::from_utf8_lossy(&both.stderr)
    );
}

#[test]
fn a_run_resumed_twice_still_remembers_that_the_agent_finished() {
    let w = world("twice");
    set_gate(&w, "false");
    let first_agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    assert_eq!(
        run_with(&w, &first_agent, &[]).status.code(),
        Some(EXIT_FAILED)
    );
    let second_agent = FakeAgent::builder()
        .write_file("again.txt", "second\n")
        .commit("feat: second session")
        .build();
    assert_eq!(
        run_with(&w, &second_agent, &["--resume"]).status.code(),
        Some(EXIT_FAILED),
        "the gate still fails"
    );

    set_gate(&w, "true");
    let third = run_with(&w, &second_agent, &["--resume"]);

    assert_eq!(
        third.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&third.stderr)
    );
    let pushed = git(&w.remote, &["ls-tree", "-r", "--name-only", "fix--COM-01"]);
    assert!(
        !pushed.contains("again.txt"),
        "no agent session was started on either resume: {pushed}"
    );
}

#[test]
fn resuming_does_not_need_a_free_branch_name() {
    let w = world("names");
    set_gate(&w, "false");
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    assert_eq!(run_with(&w, &agent, &[]).status.code(), Some(EXIT_FAILED));
    // Every name a new run could take is used up; the stopped run's own branch is the one reused.
    for n in 2..=100 {
        git(
            w.repo.root(),
            &["branch", &format!("fix--COM-01-{n}"), "main"],
        );
    }

    set_gate(&w, "true");
    let second = run_with(&w, &agent, &["--resume"]);

    assert_eq!(
        second.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
}

#[test]
fn a_resume_that_fails_in_setup_still_remembers_that_the_agent_finished() {
    let w = world("setup-fails");
    set_gate(&w, "false");
    let first_agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    assert_eq!(
        run_with(&w, &first_agent, &[]).status.code(),
        Some(EXIT_FAILED)
    );

    // The resumed run stops in setup, before it reaches any stage.
    std::fs::write(
        w.repo.root().join(".orq/run.toml"),
        "gate = [\"true\"]\nsetup = [[\"false\"]]\nexplain_failures = false\n",
    )
    .unwrap();
    let second_agent = FakeAgent::builder()
        .write_file("again.txt", "second\n")
        .commit("feat: second session")
        .build();
    assert_eq!(
        run_with(&w, &second_agent, &["--resume"]).status.code(),
        Some(EXIT_FAILED),
        "setup fails"
    );

    set_gate(&w, "true");
    let third = run_with(&w, &second_agent, &["--resume"]);

    assert_eq!(
        third.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&third.stderr)
    );
    let pushed = git(&w.remote, &["ls-tree", "-r", "--name-only", "fix--COM-01"]);
    assert!(
        !pushed.contains("again.txt"),
        "the agent was not asked again after a failed resume: {pushed}"
    );
}

/// Rewrites the only run's events as if its process had been killed while a pause was pending:
/// everything the pipeline recorded after the agent session is dropped, and a pause is requested.
fn kill_with_pause_pending(w: &World) -> String {
    let runs = w.state.join("orq/runs");
    let run_id = std::fs::read_dir(&runs)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .to_string_lossy()
        .into_owned();
    let path = runs.join(&run_id).join("events.jsonl");
    let mut kept: Vec<serde_json::Value> = Vec::new();
    for line in std::fs::read_to_string(&path).unwrap().lines() {
        let event: serde_json::Value = serde_json::from_str(line).unwrap();
        let kind = event["type"].as_str().unwrap_or_default();
        let after_agent = event["stage"]
            .as_str()
            .is_some_and(|s| s != "implement_and_review");
        if kind == "run.failed" || kind == "run.completed" || kind == "run.blocked" || after_agent {
            continue;
        }
        kept.push(event);
    }
    let mut pause = kept.last().unwrap().clone();
    pause["type"] = "run.pause_requested".into();
    pause["stage"] = serde_json::Value::Null;
    pause["event_id"] = format!("{run_id}-pause").into();
    pause["payload"] = serde_json::json!({});
    kept.push(pause);
    let text: String = kept.iter().map(|e| format!("{e}\n")).collect();
    std::fs::write(&path, text).unwrap();
    run_id
}

#[test]
fn a_run_killed_while_a_pause_was_pending_is_resumed_by_the_resume_command() {
    let w = world("dead-pause");
    set_gate(&w, "false");
    let first_agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    assert_eq!(
        run_with(&w, &first_agent, &[]).status.code(),
        Some(EXIT_FAILED)
    );
    let run_id = kill_with_pause_pending(&w);
    set_gate(&w, "true");
    let second_agent = FakeAgent::builder()
        .write_file("again.txt", "second\n")
        .commit("feat: second session")
        .build();

    let output = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["run", "resume", &run_id, "--yes", "--no-ci-check", "--repo"])
        .arg(w.repo.root())
        .env("XDG_CONFIG_HOME", &w.config)
        .env("XDG_STATE_HOME", &w.state)
        .env("ORQ_FORGE", "gh")
        .env("GIT_SSH_COMMAND", &w.ssh)
        .env("PATH", path_with(&second_agent, &github(), &w.tag))
        .env_remove("HERDR_ACTIVE_PANE_CWD")
        .output()
        .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}\n{stdout}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("state: review_ready"), "{stdout}");
    let pushed = git(&w.remote, &["ls-tree", "-r", "--name-only", "fix--COM-01"]);
    assert!(
        !pushed.contains("again.txt"),
        "the finished agent session was not started again: {pushed}"
    );
}

#[test]
fn a_failed_run_is_resumed_by_the_resume_command() {
    let w = world("failed-resume");
    set_gate(&w, "false");
    let first_agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    assert_eq!(
        run_with(&w, &first_agent, &[]).status.code(),
        Some(EXIT_FAILED)
    );
    let runs = w.state.join("orq/runs");
    let run_id = std::fs::read_dir(&runs)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .to_string_lossy()
        .into_owned();
    set_gate(&w, "true");
    let second_agent = FakeAgent::builder()
        .write_file("again.txt", "second\n")
        .commit("feat: second session")
        .build();

    let output = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["run", "resume", &run_id, "--yes", "--no-ci-check", "--repo"])
        .arg(w.repo.root())
        .env("XDG_CONFIG_HOME", &w.config)
        .env("XDG_STATE_HOME", &w.state)
        .env("ORQ_FORGE", "gh")
        .env("GIT_SSH_COMMAND", &w.ssh)
        .env("PATH", path_with(&second_agent, &github(), &w.tag))
        .env_remove("HERDR_ACTIVE_PANE_CWD")
        .output()
        .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}\n{stdout}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("state: review_ready"), "{stdout}");
    let pushed = git(&w.remote, &["ls-tree", "-r", "--name-only", "fix--COM-01"]);
    assert!(
        pushed.contains("feature.txt"),
        "the stopped run's work was continued: {pushed}"
    );
    assert!(
        !pushed.contains("again.txt"),
        "the agent was not started again: {pushed}"
    );
}

#[test]
fn a_failed_run_resumed_detached_passes_the_pre_start_checks_and_continues_its_work() {
    let w = world("detached-resume");
    set_gate(&w, "false");
    let first_agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    assert_eq!(
        run_with(&w, &first_agent, &[]).status.code(),
        Some(EXIT_FAILED)
    );
    let run_id = only_run_id(&w);
    set_gate(&w, "true");
    let second_agent = FakeAgent::builder()
        .write_file("again.txt", "second\n")
        .commit("feat: second session")
        .build();

    let output = resume_with(&w, &second_agent, &run_id, &["--detach"]);

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}\n{stdout}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("state: launched"), "{stdout}");
    // The detached runner finishes on its own and pushes the stopped run's work.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let pushed = loop {
        let listed = Command::new("git")
            .arg("-C")
            .arg(&w.remote)
            .args(["ls-tree", "-r", "--name-only", "fix--COM-01"])
            .output()
            .unwrap();
        if listed.status.success() {
            break String::from_utf8_lossy(&listed.stdout).into_owned();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the detached resume never pushed the run branch"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    };
    assert!(
        pushed.contains("feature.txt"),
        "the stopped run's work was continued: {pushed}"
    );
    assert!(
        !pushed.contains("again.txt"),
        "the agent was not started again: {pushed}"
    );
}

#[test]
fn a_foreground_resume_checks_the_run_once_before_it_starts() {
    let w = world("resume-checked-once");
    set_gate(&w, "false");
    let first_agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    assert_eq!(
        run_with(&w, &first_agent, &[]).status.code(),
        Some(EXIT_FAILED)
    );
    let run_id = only_run_id(&w);
    // The gate now comes from the script's settings file, which the run announces when it reads its settings.
    std::fs::write(
        w.repo.root().join(".orq/run.toml"),
        "explain_failures = false\n",
    )
    .unwrap();
    std::fs::write(w.repo.root().join(".orchestrate.env"), "GATE_CMD=true\n").unwrap();
    let second_agent = FakeAgent::builder()
        .write_file("again.txt", "second\n")
        .commit("feat: second session")
        .build();

    let output = resume_with(&w, &second_agent, &run_id, &[]);

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert_eq!(
        stderr.matches("using GATE_CMD from").count(),
        1,
        "the run's settings are read once: {stderr}"
    );
}

fn only_run_id(w: &World) -> String {
    let runs = w.state.join("orq/runs");
    std::fs::read_dir(&runs)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .to_string_lossy()
        .into_owned()
}

fn resume_with(w: &World, agent: &FakeAgent, run_id: &str, extra: &[&str]) -> Output {
    orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["run", "resume", run_id, "--yes", "--no-ci-check", "--repo"])
        .arg(w.repo.root())
        .args(extra)
        .env("XDG_CONFIG_HOME", &w.config)
        .env("XDG_STATE_HOME", &w.state)
        .env("ORQ_FORGE", "gh")
        .env("GIT_SSH_COMMAND", &w.ssh)
        .env("PATH", path_with(agent, &github(), &w.tag))
        .env_remove("HERDR_ACTIVE_PANE_CWD")
        .output()
        .unwrap()
}

#[test]
fn resuming_a_run_whose_feature_may_not_start_is_refused_as_a_resume_with_the_ineligible_exit_code()
{
    let w = world("ineligible-resume");
    set_gate(&w, "false");
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    assert_eq!(run_with(&w, &agent, &[]).status.code(), Some(EXIT_FAILED));
    let run_id = only_run_id(&w);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "abandoned")]);

    let output = resume_with(&w, &agent, &run_id, &[]);

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(20), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "orq: cannot resume {run_id}: feature COM-01 may not start a run: "
        )),
        "{stderr}"
    );
}

/// Takes `feature`'s lock for `holder`, as a live run of the same project would hold it.
fn hold_feature(w: &World, run_id: &str, feature: &str, holder: &str) {
    let record: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(w.state.join("orq/runs").join(run_id).join("run.json")).unwrap(),
    )
    .unwrap();
    let locks = w
        .state
        .join("orq/locks")
        .join(record["project_id"].as_str().unwrap());
    std::fs::create_dir_all(&locks).unwrap();
    std::fs::write(locks.join(format!("{feature}.lock")), holder).unwrap();
}

#[test]
fn resuming_a_run_whose_feature_has_an_active_run_is_refused_as_a_resume_with_the_busy_exit_code() {
    let w = world("busy-resume");
    set_gate(&w, "false");
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    assert_eq!(run_with(&w, &agent, &[]).status.code(), Some(EXIT_FAILED));
    let run_id = only_run_id(&w);
    hold_feature(&w, &run_id, "COM-01", "run-active");

    let output = resume_with(&w, &agent, &run_id, &["--detach"]);

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(22), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "orq: cannot resume {run_id}: feature COM-01 already has an active run: run-active"
        )),
        "{stderr}"
    );
    // Refused before a run started, so the stopped run is not handed over to anything.
    let events = run_events(&w, &run_id);
    assert!(
        events.iter().all(|e| e["type"] != "run.resumed"),
        "{events:?}"
    );
    assert_eq!(
        events.last().unwrap()["payload"]["ending"],
        "failed",
        "{events:?}"
    );
}

#[test]
fn a_detached_resume_the_run_would_refuse_is_refused_as_a_resume_before_anything_is_launched() {
    let w = world("check-resume");
    set_gate(&w, "false");
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    assert_eq!(run_with(&w, &agent, &[]).status.code(), Some(EXIT_FAILED));
    let run_id = only_run_id(&w);
    git(w.repo.root(), &["remote", "remove", "origin"]);

    let output = resume_with(&w, &agent, &run_id, &["--detach"]);

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains(&format!("orq: cannot resume {run_id}: ")),
        "{stderr}"
    );
    assert!(!stdout.contains("state: launched"), "{stdout}");
}

#[test]
fn a_foreground_resume_the_run_would_refuse_is_refused_as_a_resume() {
    let w = world("check-foreground-resume");
    set_gate(&w, "false");
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    assert_eq!(run_with(&w, &agent, &[]).status.code(), Some(EXIT_FAILED));
    let run_id = only_run_id(&w);
    git(w.repo.root(), &["remote", "remove", "origin"]);

    let output = resume_with(&w, &agent, &run_id, &[]);

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains(&format!("orq: cannot resume {run_id}: ")),
        "{stderr}"
    );
}

#[test]
fn resuming_a_run_whose_models_cannot_be_selected_is_refused_as_a_resume_with_the_model_selection_exit_code(
) {
    let w = world("models-resume");
    set_gate(&w, "false");
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    assert_eq!(run_with(&w, &agent, &[]).status.code(), Some(EXIT_FAILED));
    let run_id = only_run_id(&w);
    std::fs::write(
        w.config.join("orq/config.toml"),
        "[models.odd]\nharness = \"nope\"\nmodel = \"m1\"\n\n[roles]\nimplementer = \"odd\"\n",
    )
    .unwrap();

    let output = resume_with(&w, &agent, &run_id, &["--detach"]);

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(21), "{stderr}");
    assert!(
        stderr.contains(&format!("orq: cannot resume {run_id}: ")),
        "{stderr}"
    );
    assert!(stderr.contains("nope"), "{stderr}");
}

fn run_events(w: &World, run_id: &str) -> Vec<serde_json::Value> {
    std::fs::read_to_string(w.state.join("orq/runs").join(run_id).join("events.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn resuming_a_blocked_run_leaves_it_resumed_and_pointing_at_the_run_that_continues_it() {
    let w = world("blocked-superseded");
    let lazy = FakeAgent::builder()
        .write_file("notes.txt", "wip\n")
        .build();
    assert_eq!(run_with(&w, &lazy, &[]).status.code(), Some(30));
    let old = only_run_id(&w);

    let diligent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let output = resume_with(&w, &diligent, &old, &[]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}\n{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );

    let new = std::fs::read_dir(w.state.join("orq/runs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .find(|id| *id != old)
        .expect("the resume started a new run");
    let events = run_events(&w, &old);
    let resumed: Vec<&serde_json::Value> = events
        .iter()
        .filter(|e| e["type"] == "run.resumed")
        .collect();
    assert_eq!(resumed.len(), 1, "{events:?}");
    assert_eq!(resumed[0]["payload"]["resumed_as"], new.as_str());
    let last = events.last().unwrap();
    assert_eq!(last["type"], "run.completed", "{events:?}");
    assert_eq!(last["payload"]["ending"], "resumed");
    assert_eq!(last["payload"]["reason"], format!("continued as {new}"));
}
