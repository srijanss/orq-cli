//! When CI fails, orq fetches the log of each failing job itself and puts it in the
//! `ci-failure-N.log` the fix session reads: a session cannot run `glab` or `gh`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use orq_test_support::{
    write_ledger, FakeAgent, FakeProvider, FakeProviderBuilder, GitFixture, LedgerEntry,
};

const MR_URL: &str = "https://gitlab.example/o/r/-/merge_requests/3";
const PR_URL: &str = "https://github.example/o/r/pull/7";
const RUN_BRANCH: &str = "fix--COM-01";
const GITHUB_JOB_URL: &str = "https://github.example/o/r/actions/runs/77/job/5012";
const JOB_URL: &str = "https://gitlab.example/o/r/-/jobs/912";
const CAUSE: &str =
    "django.db.utils.IntegrityError: (1062, \"Duplicate entry 'x' for key 'code'\")";

struct World {
    repo: GitFixture,
    remote: PathBuf,
    state: PathBuf,
    config: PathBuf,
    ssh: PathBuf,
    bin: PathBuf,
    /// Where the fake fix session leaves what it saw, one numbered file per attempt.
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

fn make_executable(path: &Path) {
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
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
        .join(format!("orq-ci-job-logs-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    for dir in ["config/orq", "state", "seen", "bin"] {
        std::fs::create_dir_all(base.join(dir)).unwrap();
    }
    let ssh = base.join("ssh");
    std::fs::write(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    )
    .unwrap();
    make_executable(&ssh);
    write_ledger(repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    std::fs::create_dir_all(repo.root().join(".orq")).unwrap();
    std::fs::write(repo.root().join(".orq/run.toml"), "gate = [\"true\"]\n").unwrap();
    World {
        repo,
        remote,
        state: base.join("state"),
        config: base.join("config"),
        ssh,
        bin: base.join("bin"),
        seen: base.join("seen"),
    }
}

/// The project of the run's remote as GitLab's API names it in a path.
fn project(w: &World) -> String {
    let path = w.remote.display().to_string();
    path.trim_start_matches('/')
        .trim_end_matches(".git")
        .replace('/', "%2F")
}

/// A GitLab whose merge request calls answer; the pipeline's jobs and traces are the test's to add.
fn gitlab() -> FakeProviderBuilder {
    FakeProvider::builder()
        .reply(&["mr", "list"], "[]\n")
        .reply(&["mr", "create"], &format!("{MR_URL}\n"))
        .reply(
            &["mr", "view"],
            &format!("{{\"iid\":3,\"web_url\":\"{MR_URL}\"}}\n"),
        )
}

/// A GitHub whose pull request calls answer and whose checks on the pushed commit are red, with
/// the one failed workflow run 77; that run's jobs and logs are the test's to add.
fn github() -> FakeProviderBuilder {
    FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .reply(&["pr", "create"], &format!("{PR_URL}\n"))
        .reply(
            &["pr", "view"],
            &format!("{{\"number\":7,\"url\":\"{PR_URL}\"}}\n"),
        )
        .reply(
            &["api"],
            "{\"total_count\":1,\"check_runs\":[{\"name\":\"test\",\"status\":\"completed\",\"conclusion\":\"failure\"}]}\n",
        )
        .reply(
            &["run", "list"],
            "[{\"databaseId\":76,\"conclusion\":\"success\"},{\"databaseId\":77,\"conclusion\":\"failure\"}]\n",
        )
}

/// The `glab api` call that lists the failed jobs of pipeline 4.
fn failed_jobs_call(w: &World) -> [String; 4] {
    [
        "api".to_string(),
        "--hostname".to_string(),
        "forge.example".to_string(),
        format!(
            "projects/{}/pipelines/4/jobs?scope[]=failed&per_page=100",
            project(w)
        ),
    ]
}

/// The `glab api` call that prints the trace of job 912.
fn trace_call(w: &World) -> [String; 4] {
    [
        "api".to_string(),
        "--hostname".to_string(),
        "forge.example".to_string(),
        format!("projects/{}/jobs/912/trace", project(w)),
    ]
}

fn words(call: &[String]) -> Vec<&str> {
    call.iter().map(String::as_str).collect()
}

/// A `glab` ahead of the fake on PATH that answers the pipeline listing with a failed pipeline 4
/// for whatever commit the run pushed (the test cannot know that sha beforehand); every other
/// call goes to the fake provider.
fn glab_with_a_failed_pipeline(w: &World, provider: &FakeProvider) {
    let quote = |p: &Path| p.display().to_string().replace('\'', "'\\''");
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in\n  *'pipelines?sha='*)\n    sha=$(git -C '{remote}' rev-parse {RUN_BRANCH})\n    printf '[{{\"id\":4,\"sha\":\"%s\",\"status\":\"failed\"}}]\\n' \"$sha\" ;;\n  *) exec '{fake}' \"$@\" ;;\nesac\n",
        remote = quote(&w.remote),
        fake = quote(&provider.glab()),
    );
    let glab = w.bin.join("glab");
    std::fs::write(&glab, script).unwrap();
    make_executable(&glab);
}

/// A `claude` that runs the implement session as `agent` and, as a fix session (told by
/// `ORQ_UNRELATED_FAILURE_FILE`), records what it was given and the CI failure log it could read,
/// then reports the failure as unrelated so the run ends there.
fn fake_claude(w: &World, agent: &FakeAgent) {
    let seen = w.seen.display();
    let script = format!(
        "#!/bin/sh\n\
         case \"$*\" in *'orq run of this worktree has failed'*) exit 0;; esac\n\
         if [ -z \"$ORQ_UNRELATED_FAILURE_FILE\" ]; then exec '{agent}' \"$@\"; fi\n\
         n=$(ls '{seen}' | grep -c '^argv-')\n\
         n=$((n + 1))\n\
         printf '%s\\n' \"$@\" > '{seen}'/argv-$n\n\
         cat .claude/orq-run/ci-failure-*.log > '{seen}'/ci-log-$n 2>/dev/null\n\
         echo 'not this run' > \"$ORQ_UNRELATED_FAILURE_FILE\"\n",
        agent = agent.path().display(),
    );
    let claude = w.bin.join("claude");
    std::fs::write(&claude, script).unwrap();
    make_executable(&claude);
}

fn run(w: &World, provider: &FakeProvider, forge: &str) -> Output {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    fake_claude(w, &agent);
    let mut dirs = vec![w.bin.clone(), provider.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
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
        ])
        .env("XDG_CONFIG_HOME", &w.config)
        .env("XDG_STATE_HOME", &w.state)
        .env("ORQ_FORGE", forge)
        // The fake forge answers at once: do not sit out the real pause between CI polls.
        .env("ORQ_TEST_CI_POLL_INTERVAL_MS", "100")
        .env("GIT_SSH_COMMAND", &w.ssh)
        .env("PATH", std::env::join_paths(dirs).unwrap())
        .env_remove("HERDR_ACTIVE_PANE_CWD")
        .output()
        .unwrap()
}

/// What the fix session of attempt 1 left under `name`.
fn seen(w: &World, name: &str, output: &Output) -> String {
    std::fs::read_to_string(w.seen.join(name)).unwrap_or_else(|_| {
        panic!(
            "the fix session left no {name}\n{}\n{}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

#[test]
fn a_failed_gitlab_pipeline_puts_the_failing_jobs_trace_in_the_fix_sessions_failure_log() {
    let w = world("gitlab");
    let jobs = format!(
        "[{{\"id\":912,\"name\":\"rspec\",\"status\":\"failed\",\"web_url\":\"{JOB_URL}\"}}]\n"
    );
    let trace = format!("$ pytest\ncollected 3 items\n{CAUSE}\nERROR: Job failed: exit code 1\n");
    let provider = gitlab()
        .reply(&words(&failed_jobs_call(&w)), &jobs)
        .reply(&words(&trace_call(&w)), &trace)
        .build();
    glab_with_a_failed_pipeline(&w, &provider);

    let output = run(&w, &provider, "glab");

    let log = seen(&w, "ci-log-1", &output);
    assert!(log.contains(CAUSE), "the job's trace is in the log: {log}");
    assert!(log.contains("rspec"), "the job is named: {log}");
    assert!(log.contains(JOB_URL), "the job's url is given: {log}");
}

#[test]
fn a_log_holding_every_failing_jobs_trace_does_not_send_the_session_to_the_provider_cli() {
    let w = world("no-hint");
    let provider = gitlab()
        .reply(
            &words(&failed_jobs_call(&w)),
            "[{\"id\":912,\"name\":\"rspec\",\"status\":\"failed\"}]\n",
        )
        .reply(&words(&trace_call(&w)), "ERROR: Job failed: exit code 1\n")
        .build();
    glab_with_a_failed_pipeline(&w, &provider);

    let output = run(&w, &provider, "glab");

    let log = seen(&w, "ci-log-1", &output);
    assert!(log.contains("ERROR: Job failed"), "{log}");
    assert!(
        !log.contains("glab ci trace"),
        "a session cannot run glab, and has the log already: {log}"
    );
    let task = seen(&w, "argv-1", &output);
    assert!(
        !task.contains("with glab"),
        "the session is not told to fetch logs itself: {task}"
    );
}

#[test]
fn a_trace_longer_than_64_kib_keeps_its_last_lines_and_says_how_much_was_left_out() {
    const KEPT: usize = 64 * 1024;
    let w = world("long-trace");
    // 4096 lines of 64 bytes each, then the line that says why the job failed.
    let mut trace: String = (0..4096)
        .map(|n| format!("line {n:06} {}\n", "x".repeat(51)))
        .collect();
    assert_eq!(trace.len(), 4 * KEPT);
    let last = format!("{CAUSE}\n");
    trace.push_str(&last);
    let lines_kept = (KEPT - last.len()) / 64;
    let left_out = trace.len() - last.len() - lines_kept * 64;
    let provider = gitlab()
        .reply(
            &words(&failed_jobs_call(&w)),
            "[{\"id\":912,\"name\":\"rspec\",\"status\":\"failed\"}]\n",
        )
        .reply(&words(&trace_call(&w)), &trace)
        .build();
    glab_with_a_failed_pipeline(&w, &provider);

    let output = run(&w, &provider, "glab");

    let log = seen(&w, "ci-log-1", &output);
    assert!(log.contains(CAUSE), "the end of the trace is kept");
    let first_kept = format!("\nline {:06} ", 4096 - lines_kept);
    let last_dropped = format!("line {:06} ", 4096 - lines_kept - 1);
    assert!(
        log.contains(&first_kept),
        "the kept part starts at the start of the first line that fits"
    );
    assert!(
        !log.contains(&last_dropped),
        "nothing before the last 64 KiB is kept"
    );
    let said = log
        .lines()
        .find(|line| line.contains("left out"))
        .unwrap_or_else(|| panic!("the log says the trace was cut: {}", &log[..600]));
    assert!(said.contains(&format!("{left_out} bytes")), "{said}");
}

#[test]
fn a_trace_that_cannot_be_fetched_is_named_with_the_error_and_the_hint_and_the_fix_session_runs() {
    let w = world("fetch-fails");
    let provider = gitlab()
        .reply(
            &words(&failed_jobs_call(&w)),
            "[{\"id\":912,\"name\":\"rspec\",\"status\":\"failed\"}]\n",
        )
        .fail(&words(&trace_call(&w)), 1, "glab: 404 Job Not Found\n")
        .build();
    glab_with_a_failed_pipeline(&w, &provider);

    let output = run(&w, &provider, "glab");

    let log = seen(&w, "ci-log-1", &output);
    assert!(log.contains("== Failing job: rspec (id 912)"), "{log}");
    assert!(
        log.contains("404 Job Not Found"),
        "the error is shown: {log}"
    );
    assert!(
        log.contains("`glab ci trace <job>` prints a job's log"),
        "the hint stays: {log}"
    );
    assert!(
        w.seen.join("argv-1").exists(),
        "the fix session still ran: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_ci_that_passes_fetches_no_job_log() {
    let w = world("green");
    let provider = FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .reply(&["pr", "create"], &format!("{PR_URL}\n"))
        .reply(
            &["pr", "view"],
            &format!("{{\"number\":7,\"url\":\"{PR_URL}\"}}\n"),
        )
        .reply(
            &["api"],
            "{\"total_count\":1,\"check_runs\":[{\"name\":\"test\",\"status\":\"completed\",\"conclusion\":\"success\"}]}\n",
        )
        .build();

    let output = run(&w, &provider, "gh");

    let calls = provider.calls();
    assert!(
        calls
            .iter()
            .any(|call| call.args.first().map(String::as_str) == Some("api")),
        "CI was waited for: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let extra: Vec<_> = calls
        .iter()
        .filter(|call| call.args.first().map(String::as_str) == Some("run"))
        .collect();
    assert!(
        extra.is_empty(),
        "no workflow run is asked about: {extra:?}"
    );
    assert!(!w.seen.join("argv-1").exists(), "no fix session runs");
}

#[test]
fn a_failed_github_run_puts_the_failing_jobs_log_in_the_fix_sessions_failure_log() {
    let w = world("github");
    let jobs = format!(
        "{{\"jobs\":[{{\"databaseId\":5011,\"name\":\"lint\",\"conclusion\":\"success\",\"url\":\"https://github.example/o/r/actions/runs/77/job/5011\"}},\
         {{\"databaseId\":5012,\"name\":\"test\",\"conclusion\":\"failure\",\"url\":\"{GITHUB_JOB_URL}\"}}]}}\n"
    );
    let failed_log = format!("test\tRun tests\t$ pytest\ntest\tRun tests\t{CAUSE}\n");
    let provider = github()
        .reply(&["run", "view", "77", "--json", "jobs"], &jobs)
        .reply(
            &["run", "view", "77", "--log-failed", "--job", "5012"],
            &failed_log,
        )
        .build();

    let output = run(&w, &provider, "gh");

    let log = seen(&w, "ci-log-1", &output);
    assert!(log.contains(CAUSE), "the job's log is in the log: {log}");
    assert!(
        log.contains(GITHUB_JOB_URL),
        "the failing job's url is given: {log}"
    );
    assert!(
        !log.contains("5011"),
        "a job that passed has no section: {log}"
    );
}

#[test]
fn the_second_fix_attempts_failure_log_holds_the_job_logs_of_the_commit_the_first_fix_pushed() {
    const SECOND_CAUSE: &str = "E501 line too long (120 > 100 characters)";
    let w = world("second-attempt");
    let api = |endpoint: String| {
        ["api", "--hostname", "forge.example"]
            .map(String::from)
            .into_iter()
            .chain([endpoint])
            .collect::<Vec<_>>()
    };
    let project = project(&w);
    // The pipeline 4 is the first commit's and the pipeline 5 the fix's: each has its own job.
    let provider = gitlab()
        .reply(
            &words(&failed_jobs_call(&w)),
            "[{\"id\":912,\"name\":\"rspec\",\"status\":\"failed\"}]\n",
        )
        .reply(&words(&trace_call(&w)), &format!("{CAUSE}\n"))
        .reply(
            &words(&api(format!(
                "projects/{project}/pipelines/5/jobs?scope[]=failed&per_page=100"
            ))),
            "[{\"id\":913,\"name\":\"lint\",\"status\":\"failed\"}]\n",
        )
        .reply(
            &words(&api(format!("projects/{project}/jobs/913/trace"))),
            &format!("{SECOND_CAUSE}\n"),
        )
        .build();
    // A `glab` that answers the pipeline listing for the commit it is asked about: the failed
    // pipeline 4 for the first commit asked about, the failed pipeline 5 for any later one.
    let quote = |p: &Path| p.display().to_string().replace('\'', "'\\''");
    std::fs::write(
        w.bin.join("glab"),
        format!(
            "#!/bin/sh\nall=\"$*\"\ncase \"$all\" in\n  *'pipelines?sha='*)\n    sha=${{all##*pipelines?sha=}}\n    sha=${{sha%%&*}}\n    [ -f '{seen}'/first-sha ] || printf '%s' \"$sha\" > '{seen}'/first-sha\n    if [ \"$sha\" = \"$(cat '{seen}'/first-sha)\" ]; then id=4; else id=5; fi\n    printf '[{{\"id\":%s,\"sha\":\"%s\",\"status\":\"failed\"}}]\\n' \"$id\" \"$sha\" ;;\n  *) exec '{fake}' \"$@\" ;;\nesac\n",
            seen = quote(&w.seen),
            fake = quote(&provider.glab()),
        ),
    )
    .unwrap();
    make_executable(&w.bin.join("glab"));
    // The first fix session commits a fix, which orq pushes; the second reports the failure as
    // unrelated, which ends the run. Each keeps the failure log of its own attempt.
    let implement = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let fix = FakeAgent::builder()
        .write_file("fix.txt", "fixed\n")
        .commit("fix: what CI found")
        .build();
    std::fs::write(
        w.bin.join("claude"),
        format!(
            "#!/bin/sh\n\
             case \"$*\" in *'orq run of this worktree has failed'*) exit 0;; esac\n\
             if [ -z \"$ORQ_UNRELATED_FAILURE_FILE\" ]; then exec '{implement}' \"$@\"; fi\n\
             n=$(ls '{seen}' | grep -c '^argv-')\n\
             n=$((n + 1))\n\
             printf '%s\\n' \"$@\" > '{seen}'/argv-$n\n\
             cat .claude/orq-run/ci-failure-$n.log > '{seen}'/ci-log-$n 2>/dev/null\n\
             if [ $n = 1 ]; then exec '{fix}' \"$@\"; fi\n\
             echo 'not this run' > \"$ORQ_UNRELATED_FAILURE_FILE\"\n",
            implement = quote(implement.path()),
            fix = quote(fix.path()),
            seen = quote(&w.seen),
        ),
    )
    .unwrap();
    make_executable(&w.bin.join("claude"));
    let mut dirs = vec![w.bin.clone(), provider.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));

    let output = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["run", "--repo"])
        .arg(w.repo.root())
        .args([
            "--feature",
            "COM-01",
            "--remote",
            "origin",
            "--target",
            "main",
        ])
        .env("XDG_CONFIG_HOME", &w.config)
        .env("XDG_STATE_HOME", &w.state)
        .env("ORQ_FORGE", "glab")
        .env("ORQ_TEST_CI_POLL_INTERVAL_MS", "100")
        .env("GIT_SSH_COMMAND", &w.ssh)
        .env("PATH", std::env::join_paths(dirs).unwrap())
        .env_remove("HERDR_ACTIVE_PANE_CWD")
        .output()
        .unwrap();

    let first = seen(&w, "ci-log-1", &output);
    assert!(first.contains(CAUSE), "{first}");
    let pushed = git(&w.remote, &["log", "--format=%s", RUN_BRANCH]);
    assert!(
        pushed.contains("fix: what CI found"),
        "the first fix was pushed: {pushed}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let second = seen(&w, "ci-log-2", &output);
    assert!(
        second.contains("== Failing job: lint (id 913)") && second.contains(SECOND_CAUSE),
        "the second log holds the job log of the fix's pipeline: {second}"
    );
    assert!(
        !second.contains(CAUSE) && !second.contains("rspec"),
        "nothing of the first commit's pipeline is in the second log: {second}"
    );
}
