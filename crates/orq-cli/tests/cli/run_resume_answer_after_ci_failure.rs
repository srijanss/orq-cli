//! A run whose session finished cleanly but whose CI stayed red can be given an answer on resume:
//! the answer goes to a CI fix session, at the top of the failure log it reads.

use std::process::Output;

use orq_test_support::{git, write_executable, write_ledger, LedgerEntry};

use crate::support::{
    agent_script, committing_agent, gitlab, printed, stderr, text, ProviderWorld, World,
};

const CAUSE: &str =
    "django.db.utils.ProgrammingError: relation \"wagtailcore_page\" does not exist";
const ANSWER: &str = "run the wagtail migrations before the tests";
const REFUSAL: &str = "this run's session already finished cleanly; an answer cannot reach it";

/// A project with one pending feature, a remote, the gate `gate`, and a GitLab whose pipeline of
/// every commit asked about failed: pipeline 4, whose one failed job `rspec` printed [`CAUSE`].
///
/// The fake sessions leave what they saw in the world's `seen`: `sessions` names each session in
/// order, and each CI fix session leaves its arguments and failure log under its number.
fn world(tag: &str, gate: &str) -> ProviderWorld {
    let w = World::new("orq-answer-after-ci", tag);
    for dir in ["seen", "bin"] {
        std::fs::create_dir_all(w.base.join(dir)).unwrap();
    }
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    w.run_settings(&format!("gate = [\"{gate}\"]\n"));

    let project = w
        .remote
        .display()
        .to_string()
        .trim_start_matches('/')
        .trim_end_matches(".git")
        .replace('/', "%2F");
    let failed_jobs = format!("projects/{project}/pipelines/4/jobs?scope[]=failed&per_page=100");
    let trace = format!("projects/{project}/jobs/912/trace");
    let provider = gitlab()
        .reply(
            &["api", "--hostname", "forge.example", &failed_jobs],
            "[{\"id\":912,\"name\":\"rspec\",\"status\":\"failed\"}]\n",
        )
        .reply(
            &["api", "--hostname", "forge.example", &trace],
            &format!("$ pytest\n{CAUSE}\nERROR: Job failed: exit code 1\n"),
        )
        .build();
    // A `glab` ahead of the fake on PATH: the pipeline of whatever commit is asked about failed,
    // until `seen/ci-status` names another status for it.
    write_executable(
        &w.base.join("bin/glab"),
        &format!(
            "#!/bin/sh\nall=\"$*\"\ncase \"$all\" in\n  *'pipelines?sha='*)\n    sha=${{all##*pipelines?sha=}}\n    sha=${{sha%%&*}}\n    status=failed\n    if [ -f '{status}' ]; then status=$(cat '{status}'); fi\n    printf '[{{\"id\":4,\"sha\":\"%s\",\"status\":\"%s\"}}]\\n' \"$sha\" \"$status\" ;;\n  *) exec '{fake}' \"$@\" ;;\nesac\n",
            fake = provider.glab().display(),
            status = w.base.join("seen/ci-status").display(),
        ),
    );

    // A `claude` that runs the implement session (and whatever else is not a fix session, such as
    // drafting the review) as a fake agent, leaves a gate fix session without a fix, and as a CI
    // fix session (told by `ORQ_UNRELATED_FAILURE_FILE`) keeps what it was given and the failure
    // log it could read, then commits a fix that CI will not accept.
    let agent = committing_agent();
    let first = format!(
        "case \"$*\" in *'orq run of this worktree has failed'*) exit 0;; esac\n\
         case \"$*\" in *'The local gate failed'*) echo gate-fix >> '{seen}'/sessions; exit 0;; esac\n\
         case \"$*\" in *'/implement-and-review '*) echo implement >> '{seen}'/sessions;; esac\n\
         if [ -n \"$ORQ_UNRELATED_FAILURE_FILE\" ]; then\n\
         echo ci-fix >> '{seen}'/sessions\n\
         n=$(ls '{seen}' | grep -c '^argv-')\n\
         n=$((n + 1))\n\
         printf '%s\\n' \"$@\" > '{seen}'/argv-$n\n\
         cat .claude/orq-run/ci-failure-*.log > '{seen}'/ci-log-$n 2>/dev/null\n\
         echo $n > fix-$n.txt\n\
         export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1\n\
         git add fix-$n.txt\n\
         git -c user.name=t -c user.email=t@t -c core.hooksPath=/dev/null -c commit.gpgsign=false commit -q -m \"fix: attempt $n\"\n\
         exit\n\
         fi",
        seen = w.base.join("seen").display(),
    );
    agent_script(&w.base.join("bin/claude"), &first, &agent);
    // The fake agent's script outlives this function: its folder is the process's, not the builder's.
    std::mem::forget(agent);
    w.with_provider(provider)
}

fn orq(w: &ProviderWorld, args: &[&str]) -> Output {
    World::orq(w, &w.path)
        .args(args)
        .env("ORQ_FORGE", "glab")
        // The fake forge answers at once: do not sit out the real pause between CI polls.
        .env("ORQ_TEST_CI_POLL_INTERVAL_MS", "100")
        .output()
        .unwrap()
}

/// Start the feature's run, which ends failed, and give back its id.
fn failed_run(w: &ProviderWorld) -> String {
    let root = w.repo.root().to_str().unwrap();
    let first = orq(
        w,
        &[
            "run",
            "--repo",
            root,
            "--feature",
            "COM-01",
            "--remote",
            "origin",
            "--target",
            "main",
        ],
    );
    assert!(
        text(&first.stdout).contains("state: failed"),
        "{}",
        printed(&first)
    );
    w.only_run()
}

fn resume(w: &ProviderWorld, run_id: &str, extra: &[&str]) -> Output {
    let mut args = vec![
        "run",
        "resume",
        run_id,
        "--yes",
        "--repo",
        w.repo.root().to_str().unwrap(),
    ];
    args.extend_from_slice(extra);
    orq(w, &args)
}

/// The reason each event of `run` that has one gives, in order.
fn reasons(w: &World, run: &str) -> Vec<String> {
    let events = w.store().events(run).unwrap();
    events
        .iter()
        .filter_map(|e| e.payload["reason"].as_str().map(str::to_string))
        .collect()
}

/// The sessions that ran, in order: `implement`, `gate-fix` or `ci-fix`.
fn sessions(w: &World) -> Vec<String> {
    std::fs::read_to_string(w.base.join("seen/sessions"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// What CI fix session `n` (counted over every run of the world) left under `name`.
fn seen(w: &World, name: &str, output: &Output) -> String {
    std::fs::read_to_string(w.base.join("seen").join(name))
        .unwrap_or_else(|_| panic!("no CI fix session left {name}\n{}", printed(output)))
}

/// Whether `wanted` appear in `events` in that order, with anything between them.
fn in_order(events: &[String], wanted: &[&str]) -> bool {
    let mut rest = events.iter();
    wanted.iter().all(|event| rest.any(|e| e == event))
}

#[test]
fn a_run_that_ended_with_ci_still_failing_resumed_with_an_answer_starts_a_ci_fix_session_whose_failure_log_starts_with_the_answer(
) {
    let w = world("answered", "true");
    let run_id = failed_run(&w);
    let ended = reasons(&w, &run_id);
    assert!(
        ended.contains(&"CI is still failing after 2 fix attempt(s)".to_string()),
        "the run ended with CI still failing: {ended:?}"
    );
    assert_eq!(sessions(&w), ["implement", "ci-fix", "ci-fix"]);

    let resumed = resume(&w, &run_id, &["--answer", ANSWER]);

    let stderr = stderr(&resumed);
    assert!(
        !stderr.contains(REFUSAL),
        "the answer is accepted: {stderr}"
    );
    assert_eq!(
        sessions(&w)[3..].first().map(String::as_str),
        Some("ci-fix"),
        "the resumed run starts a CI fix session and no implement session: {:?}\n{stderr}",
        sessions(&w)
    );
    let log = seen(&w, "ci-log-3", &resumed);
    let answered = format!("The person who resumed this run answered:\n{ANSWER}\n");
    assert!(
        log.starts_with(&answered),
        "the log starts with the answer: {log}"
    );
    let checks = log
        .find("Failing checks:\n- pipeline 4")
        .unwrap_or_else(|| panic!("the failing checks are listed: {log}"));
    assert!(checks >= answered.len(), "after the answer: {log}");
    assert!(log.contains(CAUSE), "with the failing job's log: {log}");

    let next = w.resumed_run(&run_id);
    let events = w.stage_events(&next);
    assert!(
        in_order(
            &events,
            &[
                "ci_fix:stage.completed",
                "verify:stage.completed",
                "push:stage.completed",
                "ci:stage.started",
            ]
        ),
        "after the fix session: gate, push and the wait on CI: {events:?}"
    );
    let pushed = git(&w.remote, &["log", "--format=%s", "fix--COM-01"]);
    assert!(
        pushed.contains("fix: attempt 3"),
        "the fix was pushed: {pushed}"
    );
}

#[test]
fn an_answer_for_a_ci_failed_run_resumed_without_the_ci_wait_is_refused_since_no_fix_session_would_start(
) {
    let w = world("unwaited", "true");
    let run_id = failed_run(&w);
    let before = sessions(&w);

    let resumed = resume(&w, &run_id, &["--answer", ANSWER, "--no-ci-check"]);

    let stderr = stderr(&resumed);
    assert!(!resumed.status.success(), "the resume is refused: {stderr}");
    assert!(
        stderr.contains("--no-ci-check starts no CI fix session; an answer cannot reach one"),
        "it says why the answer cannot be taken: {stderr}"
    );
    assert_eq!(w.only_run(), run_id, "no run was started");
    assert_eq!(sessions(&w), before, "no session was started");
}

#[test]
fn the_answered_resume_has_a_fresh_set_of_fix_attempts_and_each_fix_session_gets_the_answer() {
    let w = world("attempts", "true");
    let run_id = failed_run(&w);

    let resumed = resume(&w, &run_id, &["--answer", ANSWER]);

    assert_eq!(
        sessions(&w)[3..],
        ["ci-fix", "ci-fix"],
        "two more fix sessions, as many as a new run gets: {}",
        stderr(&resumed)
    );
    let answered = format!("The person who resumed this run answered:\n{ANSWER}\n");
    for name in ["ci-log-3", "ci-log-4"] {
        let log = seen(&w, name, &resumed);
        assert!(
            log.starts_with(&answered),
            "{name} starts with the answer: {log}"
        );
        assert_eq!(log.matches(ANSWER).count(), 1, "{name} has it once: {log}");
    }
    let next = w.resumed_run(&run_id);
    let ended = reasons(&w, &next);
    assert!(
        ended.contains(&"CI is still failing after 2 fix attempt(s)".to_string()),
        "the resumed run counts its own attempts: {ended:?}"
    );
    assert!(
        !ended
            .iter()
            .any(|reason| reason.contains("reached no session")),
        "an answer the fix sessions got is not said to be lost: {ended:?}"
    );
}

const UNDELIVERED: &str =
    "the answer this run was resumed with reached no session: no CI fix session started";

/// The reason the run's ending recorded, if it has ended with one.
fn ending_reason(w: &World, run: &str) -> String {
    let events = w.store().events(run).unwrap();
    events
        .iter()
        .filter(|e| e.kind == "run.completed")
        .filter_map(|e| e.payload["reason"].as_str().map(str::to_string))
        .next_back()
        .unwrap_or_default()
}

#[test]
fn an_answered_resume_whose_ci_passes_says_at_its_ending_that_the_answer_reached_no_session() {
    let w = world("passes", "true");
    let run_id = failed_run(&w);
    let before = sessions(&w);
    std::fs::write(w.base.join("seen/ci-status"), "success").unwrap();

    let resumed = resume(&w, &run_id, &["--answer", ANSWER]);

    let stderr = stderr(&resumed);
    assert!(
        text(&resumed.stdout).contains("state: review_ready"),
        "CI passed, so the review is ready: {}\n{stderr}",
        text(&resumed.stdout)
    );
    assert_eq!(sessions(&w), before, "no session was started: {stderr}");
    assert!(stderr.contains(UNDELIVERED), "the run says so: {stderr}");
    let next = w.resumed_run(&run_id);
    let reason = ending_reason(&w, &next);
    assert!(
        reason.contains(UNDELIVERED),
        "and its ending records it: {reason}"
    );
}

#[test]
fn an_answered_resume_whose_ci_cannot_be_read_says_that_the_answer_reached_no_session() {
    let w = world("unreadable", "true");
    let run_id = failed_run(&w);
    let before = sessions(&w);
    std::fs::write(w.base.join("seen/ci-status"), "no-such-state").unwrap();

    let resumed = resume(&w, &run_id, &["--answer", ANSWER]);

    let stderr = stderr(&resumed);
    assert!(
        text(&resumed.stdout).contains("state: failed"),
        "CI could not be read, so the run failed: {}\n{stderr}",
        text(&resumed.stdout)
    );
    let next = w.resumed_run(&run_id);
    let stages = w.stage_events(&next);
    assert!(
        stages.contains(&"ci:stage.failed".to_string()),
        "the run got as far as its wait on CI: {stages:?}"
    );
    assert_eq!(sessions(&w), before, "no session was started: {stderr}");
    assert!(stderr.contains(UNDELIVERED), "the run says so: {stderr}");
    let reason = ending_reason(&w, &next);
    assert!(
        reason.contains(UNDELIVERED),
        "and its ending records it: {reason}"
    );
}

#[test]
fn an_answered_resume_that_stops_at_the_gate_before_ci_says_that_the_answer_reached_no_session() {
    let w = world("gate-later", "true");
    let run_id = failed_run(&w);
    w.run_settings("gate = [\"false\"]\n");

    let resumed = resume(&w, &run_id, &["--answer", ANSWER]);

    let stderr = stderr(&resumed);
    assert!(
        text(&resumed.stdout).contains("state: failed"),
        "the gate failed: {}\n{stderr}",
        text(&resumed.stdout)
    );
    let next = w.resumed_run(&run_id);
    let stages = w.stage_events(&next);
    assert!(
        !stages.iter().any(|event| event.starts_with("ci:")),
        "the run stopped before its wait on CI: {stages:?}"
    );
    let after = sessions(&w);
    assert_eq!(
        after.iter().filter(|s| *s == "ci-fix").count(),
        2,
        "no CI fix session was started: {after:?}"
    );
    assert!(stderr.contains(UNDELIVERED), "the run says so: {stderr}");
    let reason = ending_reason(&w, &next);
    assert!(
        reason.contains(UNDELIVERED),
        "and its ending records it: {reason}"
    );
}

#[test]
fn the_same_run_resumed_without_an_answer_goes_on_as_before_with_no_answer_in_a_failure_log() {
    let w = world("unanswered", "true");
    let run_id = failed_run(&w);

    let resumed = resume(&w, &run_id, &[]);

    let after = sessions(&w);
    assert_eq!(
        after.iter().filter(|s| *s == "implement").count(),
        1,
        "the finished session is not started again: {after:?}\n{}",
        stderr(&resumed)
    );
    let next = w.resumed_run(&run_id);
    let events = w.stage_events(&next);
    assert!(
        in_order(
            &events,
            &[
                "verify:stage.completed",
                "push:stage.completed",
                "ci:stage.started",
            ]
        ),
        "the gate, the push and the wait on CI run again: {events:?}"
    );
    // CI is still red here, so the resumed run's own fix loop runs, as it did before.
    let log = seen(&w, "ci-log-3", &resumed);
    assert!(
        log.starts_with("CI failed on the pushed branch."),
        "the failure log starts as it always did: {log}"
    );
    assert!(!log.contains("answered"), "and names no answer: {log}");
}

#[test]
fn a_run_that_failed_at_the_gate_after_a_clean_session_still_refuses_an_answer() {
    let w = world("gate", "false");
    let run_id = failed_run(&w);
    let stages = w.stage_events(&run_id);
    assert!(
        stages.contains(&"verify:stage.failed".to_string())
            && !stages.iter().any(|event| event.starts_with("ci:")),
        "the run failed at the gate, before any wait on CI: {stages:?}"
    );
    let before = sessions(&w);
    assert_eq!(before.first().map(String::as_str), Some("implement"));

    let resumed = resume(&w, &run_id, &["--answer", ANSWER]);

    let stderr = stderr(&resumed);
    assert!(!resumed.status.success(), "the resume is refused: {stderr}");
    assert!(
        stderr.contains(REFUSAL),
        "with the message it had: {stderr}"
    );
    assert_eq!(w.only_run(), run_id, "no run was started");
    assert_eq!(sessions(&w), before, "no session was started");
}
