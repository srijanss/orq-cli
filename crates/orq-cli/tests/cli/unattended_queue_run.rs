//! A run the queue starts is unattended: nobody watches it, so its session runs headless and is told
//! never to ask, and the run never waits for an answer. What it cannot decide either stays open with
//! the run's review or ends the run blocked with the reason.

use std::process::{Command, Output};

use orq_test_support::{write_executable, write_ledger, FakeAgent, FakeProvider, LedgerEntry};

use crate::support::{committing_agent, path_with, printed, text, World};

/// A repository with a pushed `main` and a pending COM-01, and a `claude` that records its arguments,
/// runs `agent`, then runs `then` in the worktree (a shell snippet) and writes `marker_text` into its
/// finish marker.
pub(super) fn world(tag: &str, agent: &FakeAgent, then: &str, marker_text: &str) -> World {
    let w = World::new("orq-unattended", tag);
    let repo = w.repo.root();
    w.run_settings("explain_failures = false\n");
    // The review ledgers a session leaves are ignored, as a project ignores them.
    std::fs::create_dir_all(repo.join(".git/info")).unwrap();
    std::fs::write(
        repo.join(".git/info/exclude"),
        ".tdd-review-rounds.json\n.tdd-review-findings.json\n",
    )
    .unwrap();
    write_ledger(repo, &[LedgerEntry::new("COM-01", "pending")]);
    std::fs::create_dir_all(w.base.join("bin")).unwrap();
    write_executable(
        &w.base.join("bin/claude"),
        &format!(
            concat!(
                "#!/bin/sh\n",
                "printf '%s\\n' \"$@\" >> '{argv}'\n",
                "for a; do last=$a; done\n",
                "printf '%s\\n--\\n' \"$last\" >> '{prompts}'\n",
                "sed -i 's/\"pending\"/\"in_progress\"/' '{features}'\n",
                "'{agent}' \"$@\" || exit $?\n",
                "for a; do last=$a; done\n",
                "marker=$(printf '%s' \"$last\" | grep -o '/[^ `]*implement\\.done' | head -n 1)\n",
                "{then}\n",
                "printf '{marker_text}' > \"$marker\"\n",
            ),
            argv = w.base.join("argv.log").display(),
            features = repo.join(".tdd-features.json").display(),
            prompts = w.base.join("prompts.log").display(),
            agent = agent.path().display(),
            then = then,
            marker_text = marker_text,
        ),
    );
    w
}

pub(super) fn run(w: &World, extra: &[&str]) -> Output {
    let mut args = vec![
        "run",
        "--repo",
        w.repo.root().to_str().unwrap(),
        "--feature",
        "COM-01",
        "--remote",
        "origin",
        "--target",
        "main",
        "--no-ci-check",
    ];
    args.extend_from_slice(extra);
    orq(w, &args)
}

fn orq(w: &World, args: &[&str]) -> Output {
    orq_command(w, &no_reviews()).args(args).output().unwrap()
}

/// A `gh` with no pull request.
fn no_reviews() -> FakeProvider {
    FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .build()
}

/// `orq` in the world's sandbox, with its fake agent and the provider first on the path.
fn orq_command(w: &World, provider: &FakeProvider) -> Command {
    let mut command = w.orq(&path_with(&[w.base.join("bin"), provider.bin_dir()]));
    command.env_remove("TDD_FEATURES_PATH");
    command
}

fn first_prompt(w: &World, output: &Output) -> String {
    let prompts = std::fs::read_to_string(w.base.join("prompts.log"))
        .unwrap_or_else(|_| panic!("no session ran\n{}", printed(output)));
    prompts.split("\n--\n").next().unwrap().to_string()
}

fn argv_lines(w: &World) -> Vec<String> {
    std::fs::read_to_string(w.base.join("argv.log"))
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn an_unattended_run_s_session_runs_headless_and_is_told_nobody_is_watching() {
    let agent = committing_agent();
    let w = world("wording", &agent, "", "OK");

    let output = run(&w, &["--unattended"]);

    let prompt = first_prompt(&w, &output);
    let argv = argv_lines(&w);
    assert_eq!(argv.first().map(String::as_str), Some("-p"), "{argv:?}");
    assert!(
        !argv.iter().any(|a| a == "--remote-control"),
        "nobody reaches an unattended session from the app: {argv:?}"
    );
    assert!(
        prompt.contains("Nobody is watching this session"),
        "{prompt}"
    );
    assert!(
        !prompt.contains("A person is watching this session"),
        "{prompt}"
    );
    assert!(!prompt.contains("AskUserQuestion"), "{prompt}");
}

/// A shell snippet that leaves a review ledger whose one review escalated at round 3 with `findings`
/// open, each `(id, severity, category)`, as a session does whose review loop hit its round cap.
fn escalated_review(findings: &[(&str, &str, &str)]) -> String {
    let rounds: Vec<String> = findings
        .iter()
        .enumerate()
        .map(|(n, (id, severity, category))| {
            format!(
                "{{\"id\":\"{id}\",\"severity\":\"{severity}\",\"category\":\"{category}\",\"status\":\"open\",\"file\":\"src/lib.rs\",\"line\":{line},\"claim\":\"the {id} claim\",\"suggestion\":\"fix {id}\"}}",
                line = n + 1
            )
        })
        .collect();
    let live: Vec<String> = findings
        .iter()
        .map(|(id, severity, _)| {
            format!("{{\"id\":\"{id}\",\"severity\":\"{severity}\",\"status\":\"open\"}}")
        })
        .collect();
    format!(
        concat!(
            "base=$(git rev-parse HEAD~1); head=$(git rev-parse HEAD)\n",
            "printf '{{\"review:%s\":[{{\"start\":\"%s\",\"head\":\"%s\",\"reviewer\":\"pi\",\"model\":\"m\",\"round\":3,",
            "\"recordedAt\":\"2026-11-07T12:00:00+00:00\",\"findings\":[{rounds}]}}]}}' \"$base\" \"$base\" \"$head\" > .tdd-review-rounds.json\n",
            "printf '{{\"review:%s\":[{live}]}}' \"$base\" > .tdd-review-findings.json",
        ),
        rounds = rounds.join(","),
        live = live.join(","),
    )
}

#[test]
fn an_unattended_run_whose_review_escalated_with_a_high_or_security_finding_ends_blocked_naming_it()
{
    for (tag, serious) in [
        ("high", ("leak-to-log", "high", "bugs")),
        ("security", ("token-in-url", "medium", "security")),
    ] {
        let agent = committing_agent();
        let w = world(
            tag,
            &agent,
            &escalated_review(&[serious, ("minor-thing", "medium", "bugs")]),
            "PROBLEM\\nthe review escalated after 3 rounds\\n",
        );

        let output = run(&w, &["--unattended"]);

        let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
        assert!(
            stdout.contains("state: blocked"),
            "{tag}: {stdout}\n{stderr}"
        );
        assert!(stderr.contains(serious.0), "{tag}: {stderr}");
    }
}

/// Work that is done but leaves a task for a person is delivered: a merge-local run still merges, and
/// its report names each task.
#[test]
fn an_unattended_run_whose_session_left_tasks_for_a_person_merges_and_its_report_lists_them() {
    let agent = committing_agent();
    let w = world("for-you", &agent, "", "OK\\nreviewed, round 2 ended done\\nFor you:\\n- check the payment page on staging\\n- tell support\\n");

    let output = run(&w, &["--unattended", "--delivery", "merge-local"]);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(stdout.contains("state: merged"), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("For you: check the payment page on staging; tell support"),
        "{stdout}\n{stderr}"
    );
}

#[test]
fn an_unattended_run_whose_session_needs_a_decision_ends_blocked_with_it() {
    let agent = committing_agent();
    let w = world(
        "decision",
        &agent,
        "",
        "PROBLEM\\nneeds a decision: whether the cache may be shared between projects\\n",
    );

    let output = run(&w, &["--unattended"]);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(stdout.contains("state: blocked"), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("needs a decision: whether the cache may be shared between projects"),
        "{stderr}"
    );
}

/// A shell snippet that fires the worktree's needs-input hook as Claude does when the session is about
/// to ask `question`.
pub(super) fn ask(question: &str) -> String {
    format!(
        concat!(
            "hook=$(jq -r '.hooks.PreToolUse[]?.hooks[]?.command' .claude/settings.local.json | grep ' run needs-input ' | head -n 1)\n",
            "test -n \"$hook\" || {{ echo 'no needs-input hook' >&2; exit 3; }}\n",
            "printf '%s' '{{\"hook_event_name\":\"PreToolUse\",\"tool_name\":\"AskUserQuestion\",\"tool_input\":{{\"questions\":[{{\"question\":\"{question}\"}}]}}}}' | sh -c \"$hook\"",
        ),
        question = question
    )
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
fn a_run_the_queue_starts_runs_unattended() {
    let agent = committing_agent();
    let w = world("queued", &agent, "", "OK");
    let provider = no_reviews();
    let repo = w.repo.root().to_str().unwrap();
    let queued = orq_command(&w, &provider)
        .args(["queue", "add", "COM-01", "--repo", repo])
        .output()
        .unwrap();
    assert!(queued.status.success(), "{}", text(&queued.stderr));

    let mut serve = orq_command(&w, &provider);
    serve
        .args(["serve", "--listen", "127.0.0.1:0"])
        .current_dir(repo)
        .env("ORQ_REMOTE_PROJECTS_ROOT", w.repo.root().parent().unwrap())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let _served = Served(serve.spawn().unwrap());

    // The queue starts COM-01 on its first round; the run ends once its fake session has.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    loop {
        let listed = orq(&w, &["runs", "--repo", repo, "--json"]);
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

    assert_eq!(
        argv_lines(&w).first().map(String::as_str),
        Some("-p"),
        "{:?}",
        argv_lines(&w)
    );
}

/// A decision the session says it cannot make is a person's, even when its review escalated too with
/// findings that would only be left open: the run ends blocked on the decision.
#[test]
fn an_unattended_run_that_needs_a_decision_ends_blocked_on_it_even_when_its_review_escalated() {
    let agent = committing_agent();
    let w = world(
        "decision-and-escalation",
        &agent,
        &escalated_review(&[("minor-thing", "medium", "bugs")]),
        "PROBLEM\\nneeds a decision: whether to drop the v1 API\\n",
    );

    let output = run(&w, &["--unattended", "--delivery", "merge-local"]);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(stdout.contains("state: blocked"), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("needs a decision: whether to drop the v1 API"),
        "{stderr}"
    );
}

/// What an unattended run does with an escalated review does not hang on how its session reported: one
/// that wrote OK after its review escalated is still blocked by a security finding, and one with only a
/// medium finding open still carries on.
#[test]
fn an_unattended_run_whose_session_reported_ok_after_its_review_escalated_is_judged_by_the_review()
{
    let agent = committing_agent();
    let w = world(
        "ok-security",
        &agent,
        &escalated_review(&[("token-in-url", "medium", "security")]),
        "OK",
    );
    let output = run(&w, &["--unattended", "--delivery", "merge-local"]);
    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(stdout.contains("state: blocked"), "{stdout}\n{stderr}");
    assert!(stderr.contains("token-in-url"), "{stderr}");

    let agent = committing_agent();
    let w = world(
        "ok-drafts",
        &agent,
        &escalated_review(&[("off-by-one", "medium", "bugs")]),
        "OK",
    );
    let output = run(&w, &["--unattended", "--delivery", "merge-local"]);
    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(stdout.contains("state: merged"), "{stdout}\n{stderr}");
}

/// A session that crashed, leaving no finish report, has failed whatever review it left: an escalated
/// one does not carry the run on.
#[test]
fn an_unattended_run_whose_session_crashed_after_its_review_escalated_fails() {
    let agent = committing_agent();
    let crash = format!(
        "{}
exit 7",
        escalated_review(&[("minor-thing", "medium", "bugs")])
    );
    let w = world("crashed", &agent, &crash, "");

    let output = run(&w, &["--unattended", "--delivery", "merge-local"]);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(stdout.contains("state: failed"), "{stdout}\n{stderr}");
    assert!(!stdout.contains("state: merged"), "{stdout}");
}
