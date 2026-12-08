//! `failing_job_logs`: orq fetches the log of each failing job of a commit's CI itself, with the
//! provider's CLI, for the fix session that cannot run it.

use std::collections::BTreeMap;
use std::fs;
use std::time::{Duration, Instant};

use orq_orchestrator::{failing_job_logs, RunRecord, RunStore};
use orq_test_support::{FakeProvider, FakeProviderBuilder};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const JOB_URL: &str = "https://gitlab.example/g/p/-/jobs/912";
/// How long a provider call may take, where the test is not about that.
const WAIT: Duration = Duration::from_secs(30);

struct World {
    store: RunStore,
}

/// A run of `provider` whose worktree has `remote_url` as its origin.
fn world(tag: &str, provider: &str, remote_url: &str) -> World {
    let root = orq_test_support::process_temp_dir()
        .join(format!("orq-ci-job-logs-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let worktree = root.join("worktree");
    fs::create_dir_all(&worktree).unwrap();
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["remote", "add", "origin", remote_url],
    ] {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&worktree)
            .args(&args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
    }
    let store = RunStore::new(&root.join("state"));
    store
        .create(&RunRecord {
            delivery: Default::default(),
            run_id: "run-1".to_string(),
            project_id: "repo-1".to_string(),
            feature_id: "COM-02".to_string(),
            remote: "origin".to_string(),
            provider: provider.to_string(),
            target_branch: "main".to_string(),
            base_sha: "0".repeat(40),
            branch: "fix--COM-02".to_string(),
            worktree,
            repository: String::new(),
            profiles: BTreeMap::new(),
        })
        .unwrap();
    World { store }
}

fn gitlab_api(endpoint: &str) -> Vec<String> {
    ["api", "--hostname", "gitlab.example", endpoint]
        .map(String::from)
        .to_vec()
}

fn words(call: &[String]) -> Vec<&str> {
    call.iter().map(String::as_str).collect()
}

/// A GitLab whose commit `SHA` has the failed pipeline 4 with the one failed job 912, `rspec`.
fn gitlab_with_a_failed_job() -> FakeProviderBuilder {
    FakeProvider::builder()
        .reply(
            &words(&gitlab_api(&format!(
                "projects/g%2Fp/pipelines?sha={SHA}&per_page=30"
            ))),
            &format!("[{{\"id\":4,\"sha\":\"{SHA}\",\"status\":\"failed\"}}]\n"),
        )
        .reply(
            &words(&gitlab_api(
                "projects/g%2Fp/pipelines/4/jobs?scope[]=failed&per_page=100",
            )),
            &format!(
                "[{{\"id\":912,\"name\":\"rspec\",\"status\":\"failed\",\"web_url\":\"{JOB_URL}\"}}]\n"
            ),
        )
}

fn trace_call() -> Vec<String> {
    gitlab_api("projects/g%2Fp/jobs/912/trace")
}

#[test]
fn a_failed_gitlab_job_has_its_trace_under_its_name_id_and_url() {
    let w = world("gitlab", "gitlab", "https://gitlab.example/g/p.git");
    let provider = gitlab_with_a_failed_job()
        .reply(
            &words(&trace_call()),
            "$ rspec\nFailure: expected 1, got 2\nERROR: Job failed: exit code 1\n",
        )
        .build();

    let logs = failing_job_logs(&w.store, "run-1", &provider.glab(), SHA, WAIT);

    assert!(logs.complete, "{}", logs.text);
    assert!(
        logs.text.contains("Failure: expected 1, got 2"),
        "{}",
        logs.text
    );
    let heading = logs.text.lines().next().unwrap_or_default();
    assert!(heading.contains("rspec"), "{heading}");
    assert!(heading.contains("912"), "{heading}");
    assert!(heading.contains(JOB_URL), "{heading}");
}

#[test]
fn a_job_whose_trace_cannot_be_fetched_says_so_with_the_clis_error_and_the_next_job_is_still_read()
{
    let w = world("fetch-fails", "gitlab", "https://gitlab.example/g/p.git");
    let provider = FakeProvider::builder()
        .reply(
            &words(&gitlab_api(&format!(
                "projects/g%2Fp/pipelines?sha={SHA}&per_page=30"
            ))),
            &format!("[{{\"id\":4,\"sha\":\"{SHA}\",\"status\":\"failed\"}}]\n"),
        )
        .reply(
            &words(&gitlab_api(
                "projects/g%2Fp/pipelines/4/jobs?scope[]=failed&per_page=100",
            )),
            "[{\"id\":912,\"name\":\"rspec\",\"status\":\"failed\"},{\"id\":913,\"name\":\"lint\",\"status\":\"failed\"}]\n",
        )
        .fail(&words(&trace_call()), 1, "glab: 404 Job Not Found\n")
        .reply(
            &words(&gitlab_api("projects/g%2Fp/jobs/913/trace")),
            "lint: unused import\n",
        )
        .build();

    let logs = failing_job_logs(&w.store, "run-1", &provider.glab(), SHA, WAIT);

    assert!(!logs.complete, "a log is missing: {}", logs.text);
    let (rspec, lint) = logs
        .text
        .split_once("== Failing job: lint")
        .unwrap_or_else(|| panic!("both jobs have a section: {}", logs.text));
    assert!(rspec.contains("== Failing job: rspec (id 912)"), "{rspec}");
    assert!(rspec.contains("could not be fetched"), "{rspec}");
    assert!(rspec.contains("404 Job Not Found"), "{rspec}");
    assert!(lint.contains("lint: unused import"), "{lint}");
}

#[test]
fn a_trace_that_takes_longer_than_the_time_a_call_may_take_is_given_up_and_the_section_says_so() {
    let w = world("slow", "gitlab", "https://gitlab.example/g/p.git");
    let provider = gitlab_with_a_failed_job()
        .reply_slowly(&words(&trace_call()), "too late\n", 60_000)
        .build();

    let started = Instant::now();
    let logs = failing_job_logs(
        &w.store,
        "run-1",
        &provider.glab(),
        SHA,
        Duration::from_secs(2),
    );

    assert!(
        started.elapsed() < Duration::from_secs(30),
        "the call is not waited out"
    );
    assert!(!logs.complete, "{}", logs.text);
    assert!(logs.text.contains("== Failing job: rspec"), "{}", logs.text);
    assert!(
        logs.text.contains("could not be fetched: glab timed out"),
        "{}",
        logs.text
    );
    assert!(!logs.text.contains("too late"), "{}", logs.text);
}

/// A GitLab whose commit `SHA` has the failed pipeline 4 with the failed jobs `jobs` (json).
fn gitlab_with_failed_jobs(jobs: &str) -> FakeProviderBuilder {
    FakeProvider::builder()
        .reply(
            &words(&gitlab_api(&format!(
                "projects/g%2Fp/pipelines?sha={SHA}&per_page=30"
            ))),
            &format!("[{{\"id\":4,\"sha\":\"{SHA}\",\"status\":\"failed\"}}]\n"),
        )
        .reply(
            &words(&gitlab_api(
                "projects/g%2Fp/pipelines/4/jobs?scope[]=failed&per_page=100",
            )),
            jobs,
        )
}

#[test]
fn a_failed_pipeline_with_no_failed_job_to_read_says_so_and_is_not_complete() {
    let w = world("no-jobs", "gitlab", "https://gitlab.example/g/p.git");
    let provider = gitlab_with_failed_jobs("[]\n").build();

    let logs = failing_job_logs(&w.store, "run-1", &provider.glab(), SHA, WAIT);

    assert!(!logs.complete, "{}", logs.text);
    assert!(logs.text.contains("no failing job"), "{}", logs.text);
}

#[test]
fn a_gitlab_job_that_is_allowed_to_fail_did_not_fail_the_pipeline_and_is_not_fetched() {
    let w = world("allowed", "gitlab", "https://gitlab.example/g/p.git");
    let provider = gitlab_with_failed_jobs(
        "[{\"id\":911,\"name\":\"flaky-lint\",\"status\":\"failed\",\"allow_failure\":true},\
         {\"id\":912,\"name\":\"rspec\",\"status\":\"failed\",\"allow_failure\":false}]\n",
    )
    .reply(&words(&trace_call()), "Failure: expected 1, got 2\n")
    .build();

    let logs = failing_job_logs(&w.store, "run-1", &provider.glab(), SHA, WAIT);

    assert!(logs.complete, "{}", logs.text);
    assert!(logs.text.contains("== Failing job: rspec"), "{}", logs.text);
    assert!(!logs.text.contains("flaky-lint"), "{}", logs.text);
    let asked: Vec<String> = provider
        .calls()
        .iter()
        .map(|call| call.args.join(" "))
        .collect();
    assert!(
        !asked.iter().any(|call| call.contains("jobs/911")),
        "{asked:?}"
    );
}

#[test]
fn only_the_first_ten_failing_jobs_are_fetched_and_the_rest_are_named_as_not_fetched() {
    let w = world("many", "gitlab", "https://gitlab.example/g/p.git");
    let jobs: Vec<String> = (901..=912)
        .map(|id| format!("{{\"id\":{id},\"name\":\"job-{id}\",\"status\":\"failed\"}}"))
        .collect();
    let mut provider = gitlab_with_failed_jobs(&format!("[{}]\n", jobs.join(",")));
    for id in 901..=910 {
        provider = provider.reply(
            &words(&gitlab_api(&format!("projects/g%2Fp/jobs/{id}/trace"))),
            &format!("trace of {id}\n"),
        );
    }
    let provider = provider.build();

    let logs = failing_job_logs(&w.store, "run-1", &provider.glab(), SHA, WAIT);

    assert!(!logs.complete, "two logs are missing: {}", logs.text);
    assert!(logs.text.contains("trace of 910"), "{}", logs.text);
    for id in [911, 912] {
        let section = logs
            .text
            .split_once(&format!("== Failing job: job-{id} (id {id}) ==\n"))
            .unwrap_or_else(|| panic!("job {id} is named: {}", logs.text))
            .1;
        assert!(
            section.starts_with("This job's log was not fetched"),
            "{section}"
        );
    }
    let traces = provider
        .calls()
        .iter()
        .filter(|call| call.args.iter().any(|arg| arg.ends_with("/trace")))
        .count();
    assert_eq!(traces, 10);
}

/// The logs of the GitLab job 912 whose trace is `trace`.
fn logs_of_the_trace(tag: &str, trace: &str) -> String {
    let w = world(tag, "gitlab", "https://gitlab.example/g/p.git");
    let provider = gitlab_with_a_failed_job()
        .reply(&words(&trace_call()), trace)
        .build();
    let logs = failing_job_logs(&w.store, "run-1", &provider.glab(), SHA, WAIT);
    assert!(logs.complete, "{}", &logs.text[..logs.text.len().min(600)]);
    logs.text
}

#[test]
fn a_trace_is_kept_as_plain_text_without_terminal_codes_or_secrets() {
    let text = logs_of_the_trace(
        "plain",
        "section_start:1700000000:step_script\r\x1b[0K\x1b[32;1m$ deploy\x1b[0;m\r\n\
         \x1b[31;1mERROR: login failed\x1b[0;m\twith glpat-abcdefghijklmnopqrstuv\x07\n",
    );

    assert!(text.contains("$ deploy\n"), "{text:?}");
    assert!(text.contains("ERROR: login failed\twith "), "{text:?}");
    assert!(
        !text.contains(|c: char| c.is_control() && c != '\n' && c != '\t'),
        "{text:?}"
    );
    assert!(!text.contains("[31;1m"), "{text:?}");
    assert!(!text.contains("glpat-"), "{text:?}");
}

const KEPT: usize = 64 * 1024;

#[test]
fn a_trace_past_64_kib_keeps_the_last_whole_lines_that_fit_and_says_how_many_bytes_were_left_out() {
    // 3000 lines of 100 bytes each: the last 64 KiB starts inside line 2344.
    let trace: String = (0..3000)
        .map(|n| format!("line {n:06} {}\n", "x".repeat(87)))
        .collect();
    assert_eq!(trace.len(), 300_000);

    let text = logs_of_the_trace("long", &trace);

    let lines_kept = KEPT / 100;
    let first = 3000 - lines_kept;
    assert!(
        text.contains(&format!("\nline {first:06} ")),
        "line {first}"
    );
    assert!(!text.contains(&format!("line {:06} ", first - 1)));
    assert!(!text.contains("\nxxx"), "no part of a line is kept");
    assert!(text
        .trim_end()
        .ends_with(&format!("line 002999 {}", "x".repeat(87))));
    let said = text
        .lines()
        .find(|line| line.contains("left out"))
        .expect("the section says the log was cut");
    let left_out = trace.len() - lines_kept * 100;
    assert!(said.contains(&format!("{left_out} bytes")), "{said}");
}

#[test]
fn a_trace_whose_last_line_alone_is_past_64_kib_keeps_the_end_of_that_line() {
    let trace = format!("first line\n{}THE-END\n", "y".repeat(100_000));

    let text = logs_of_the_trace("one-line", &trace);

    assert!(text.trim_end().ends_with("yyyyTHE-END"), "the end is kept");
    assert!(!text.contains("first line"));
    let said = text
        .lines()
        .find(|line| line.contains("left out"))
        .expect("the section says the log was cut");
    assert!(
        said.contains(&format!("{} bytes", trace.len() - KEPT)),
        "{said}"
    );
}

/// A private key block whose body is `lines` lines of 65 bytes, each holding `KEYBODY`.
fn private_key(lines: usize) -> String {
    let body: String = (0..lines).map(|n| format!("KEYBODY{n:057}\n")).collect();
    format!("-----BEGIN RSA PRIVATE KEY-----\n{body}-----END RSA PRIVATE KEY-----\n")
}

/// A trace past 64 KiB whose kept end starts 1036 bytes before the end of `key`, inside its body.
fn trace_cut_inside(key: &str) -> String {
    let before: String = (0..1000)
        .map(|n| format!("before {n:06} {}\n", "x".repeat(85)))
        .collect();
    let after: String = (0..645)
        .map(|n| format!("after {n:06} {}\n", "x".repeat(86)))
        .collect();
    assert_eq!(after.len(), KEPT - 1036);
    format!("{before}{key}{after}")
}

#[test]
fn a_private_key_the_cut_falls_inside_is_not_in_the_kept_end_of_the_trace() {
    // The block's BEGIN line is left out with the start of the log: only the key's last lines
    // and its END line are in the last 64 KiB.
    let text = logs_of_the_trace("cut-key", &trace_cut_inside(&private_key(40)));

    assert!(!text.contains("KEYBODY"), "the key's body is kept");
    assert!(
        text.contains("\nafter 000000 "),
        "what follows the key stays"
    );
    assert!(text
        .trim_end()
        .ends_with(&format!("after 000644 {}", "x".repeat(86))));
    assert!(
        text.contains("left out"),
        "the section says the log was cut"
    );
}

#[test]
fn a_private_key_that_starts_far_before_the_cut_is_not_in_the_kept_end_either() {
    // 39 KiB of key: its BEGIN line is further before the kept end than orq reads.
    let text = logs_of_the_trace("cut-long-key", &trace_cut_inside(&private_key(600)));

    assert!(!text.contains("KEYBODY"), "the key's body is kept");
    assert!(!text.contains("PRIVATE KEY"), "the key's END line is kept");
    assert!(
        text.contains("\nafter 000000 "),
        "what follows the key stays"
    );
    assert!(
        text.contains("left out"),
        "the section says the log was cut"
    );
}

/// 100 KiB of log lines before a private key.
fn lines_before_a_key() -> String {
    (0..1024)
        .map(|n| format!("before {n:06} {}\n", "x".repeat(85)))
        .collect()
}

#[test]
fn a_private_key_left_open_before_all_that_is_read_of_a_trace_is_not_in_its_kept_end() {
    // The block has no END line, and its BEGIN line is 130 KiB before the end of the trace:
    // nothing orq keeps of the trace names a private key.
    let body: String = (0..2048).map(|n| format!("KEYBODY{n:057}\n")).collect();
    let trace = format!(
        "{}-----BEGIN RSA PRIVATE KEY-----\n{body}",
        lines_before_a_key()
    );

    let text = logs_of_the_trace("open-key", &trace);

    assert!(!text.contains("KEYBODY"), "the key's body is kept");
    assert!(
        text.contains("left out"),
        "the section says the log was cut"
    );
    assert!(
        text.contains("[REDACTED]"),
        "the section says a secret was removed"
    );
}

/// How much of the end of a trace orq reads: the 64 KiB it keeps, and 16 KiB before them.
const READ: usize = KEPT + 16 * 1024;

#[test]
fn a_private_key_whose_begin_line_is_only_read_in_part_is_not_in_the_kept_end() {
    let w = world("split-begin", "gitlab", "https://gitlab.example/g/p.git");
    let begin = "-----BEGIN RSA PRIVATE KEY-----\n";
    let body: String = (0..2048).map(|n| format!("KEYBODY{n:057}\n")).collect();
    // What orq reads of the trace starts `split` bytes into the BEGIN line.
    for split in 0..=begin.len() {
        let trace = format!(
            "{}{begin}{}",
            lines_before_a_key(),
            &body[..READ + split - begin.len()]
        );
        let provider = gitlab_with_a_failed_job()
            .reply(&words(&trace_call()), &trace)
            .build();

        let logs = failing_job_logs(&w.store, "run-1", &provider.glab(), SHA, WAIT);

        assert!(
            !logs.text.contains("KEYBODY"),
            "the key's body is kept, read from {split} bytes into its BEGIN line"
        );
        assert!(
            logs.text.contains("[REDACTED]"),
            "no secret is said to be removed, read from {split} bytes into the BEGIN line"
        );
    }
}

/// The log in the section of a job whose log was cut: what follows the line that says so.
fn kept_end(text: &str) -> &str {
    let (_, said) = text
        .split_once("left out")
        .expect("the section says the log was cut");
    said.split_once('\n').map_or("", |(_, log)| log).trim_end()
}

#[test]
fn a_private_key_block_before_what_is_read_of_a_trace_ends_where_the_redactor_ends_it() {
    let w = world("key-ends", "gitlab", "https://gitlab.example/g/p.git");
    // 130 KiB after the block: more than orq reads of the trace.
    let after: String = (0..1300)
        .map(|n| format!("after {n:06} {}\n", "x".repeat(86)))
        .collect();
    let begin = "-----BEGIN RSA PRIVATE KEY-----";
    let end = "-----END RSA PRIVATE KEY-----";
    // What is before the lines after it, and whether it leaves a private key block open.
    let cases = [
        (private_key(40), false),
        // A BEGIN line inside a block starts none; its last dashes are an END line's first.
        (
            format!("{begin}\nKEYBODY\n{begin}END RSA PRIVATE KEY-----\n"),
            false,
        ),
        // An END line outside a block ends none; its last dashes are a BEGIN line's first.
        (format!("{end}BEGIN RSA PRIVATE KEY-----\n"), true),
        // A BEGIN line's last dashes are its own: no END line starts with them.
        (format!("{begin}END RSA PRIVATE KEY-----\n"), true),
    ];
    for (case, (key, open)) in cases.iter().enumerate() {
        let trace = format!("{}{key}{after}", lines_before_a_key());
        let provider = gitlab_with_a_failed_job()
            .reply(&words(&trace_call()), &trace)
            .build();

        let logs = failing_job_logs(&w.store, "run-1", &provider.glab(), SHA, WAIT);

        let kept = kept_end(&logs.text);
        let shown = &kept[..kept.len().min(200)];
        // The whole trace, as the redactor reads it, says what its end is.
        let whole = orq_core::redact::redact(trace.trim_end());
        assert!(whole.ends_with(kept), "case {case}: {shown}");
        if *open {
            assert_eq!(kept, "[REDACTED]", "case {case}");
        } else {
            assert!(kept.starts_with("after 000645 "), "case {case}: {shown}");
        }
    }
}

#[test]
fn the_end_line_of_a_private_key_that_no_begin_line_is_before_hides_nothing_of_a_cut_trace() {
    // No block starts anywhere in the trace: the END line in its kept end is text like any other.
    let lines = |name: &str| -> String {
        (0..300)
            .map(|n| format!("{name} {n:06} {}\n", "x".repeat(86)))
            .collect()
    };
    let trace = format!(
        "{}{}-----END RSA PRIVATE KEY-----\n{}",
        lines_before_a_key(),
        lines("shown"),
        lines("after")
    );

    let text = logs_of_the_trace("stray-end", &trace);

    let kept = kept_end(&text);
    assert!(kept.contains("\nshown 000000 "), "the lines before it stay");
    assert!(kept.contains("\n-----END RSA PRIVATE KEY-----\nafter 000000 "));
    assert!(!kept.contains("[REDACTED]"), "nothing is a secret");
    assert!(trace.trim_end().ends_with(kept), "the end is as it was");
}

#[test]
fn a_begin_line_with_terminal_codes_in_it_before_what_is_read_is_one_as_the_redactor_reads_it() {
    let w = world("styled-begin", "gitlab", "https://gitlab.example/g/p.git");
    let body: String = (0..2048).map(|n| format!("KEYBODY{n:057}\n")).collect();
    // The redactor reads a log without its terminal codes and control characters. With each
    // line: whether orq reads the trace from each byte of it too, not only from after it, and
    // whether it starts a block.
    let cases = [
        (
            "-----BEGIN \u{1b}[1mRSA\u{85} PRIVATE KEY\u{1b}[0m-----\n",
            true,
            true,
        ),
        ("-----BEGIN RSA PRIV\rATE\u{1b} KEY-----\n", false, true),
        // A no-break space is no control character: this is no BEGIN line.
        ("-----BEGIN RSA\u{a0} PRIVATE KEY-----\n", false, false),
    ];
    for (begin, from_each_byte, open) in cases {
        let first = if from_each_byte { 0 } else { begin.len() };
        for split in first..=begin.len() {
            let trace = format!(
                "{}{begin}{}",
                lines_before_a_key(),
                &body[..READ + split - begin.len()]
            );
            let provider = gitlab_with_a_failed_job()
                .reply(&words(&trace_call()), &trace)
                .build();

            let logs = failing_job_logs(&w.store, "run-1", &provider.glab(), SHA, WAIT);

            let kept = kept_end(&logs.text);
            let shown = &kept[..kept.len().min(200)];
            if open {
                assert_eq!(kept, "[REDACTED]", "{begin:?} from {split}: {shown}");
            } else {
                assert!(kept.starts_with("KEYBODY"), "{begin:?}: {shown}");
                assert!(!kept.contains("[REDACTED]"), "{begin:?}: {shown}");
            }
        }
    }
}

#[test]
fn a_terminal_code_the_cut_of_one_long_line_falls_inside_is_read_as_one_code() {
    let w = world("cut-code", "gitlab", "https://gitlab.example/g/p.git");
    // One line past 64 KiB is cut where the last 64 KiB starts: at each byte of `marked`, the
    // text before the line's long end, in turn. Gives what is kept of each cut.
    let kept_ends = |marked: &str, long_end: &str| -> Vec<String> {
        (0..=marked.len())
            .map(|into| {
                let trace = format!(
                    "first line\n{} {marked}{}\n",
                    "y".repeat(50_000),
                    &long_end[..KEPT - into]
                );
                let provider = gitlab_with_a_failed_job()
                    .reply(&words(&trace_call()), &trace)
                    .build();
                let logs = failing_job_logs(&w.store, "run-1", &provider.glab(), SHA, WAIT);
                kept_end(&logs.text).to_string()
            })
            .collect()
    };

    // A BEGIN line is one with a code in it, so the key after it is not kept.
    let key = "KEYBODY ".repeat(KEPT / 8);
    for kept in kept_ends("-----BEGIN RSA \u{1b}[1mPRIVATE KEY-----", &key) {
        assert!(
            !kept.contains("KEYBODY"),
            "the key is kept: {}",
            &kept[..kept.len().min(200)]
        );
    }

    // A code that is cut hides nothing, and nothing of it is kept.
    for kept in kept_ends("plain \u{1b}[31mred text ", &"z".repeat(KEPT)) {
        assert!(
            "plain red text ".ends_with(kept.trim_end_matches('z')) && kept.ends_with("zzzz"),
            "not the line's end without its code: {}",
            &kept[..kept.len().min(200)]
        );
    }
}

#[test]
fn a_token_the_cut_of_one_long_line_falls_inside_is_not_kept_in_part() {
    // One line past 64 KiB is cut where the last 64 KiB starts: 16 characters into the token.
    let token = "glpat-ABCDEFGHIJKLMNOPQRSTUVWXYZabcd";
    let trace = format!(
        "first line\n{} {token} {}\n",
        "y".repeat(50_000),
        "z".repeat(KEPT - 22)
    );

    let text = logs_of_the_trace("cut-token", &trace);

    assert!(
        !text.contains(&token[16..]),
        "the token's end is kept: {}",
        &text[..text.len().min(300)]
    );
    assert!(text.trim_end().ends_with("zzzz"), "the line's end is kept");
    assert!(
        text.contains("left out"),
        "the section says the log was cut"
    );
}

/// A GitHub whose commit `SHA` has the workflow runs 76 (passed) and 77 (failed).
fn github_with_a_failed_run() -> FakeProviderBuilder {
    FakeProvider::builder().reply(
        &[
            "run",
            "list",
            "-R",
            "github.example/o/r",
            "--commit",
            SHA,
            "--json",
            "databaseId,conclusion",
            "--limit",
            "100",
        ],
        "[{\"databaseId\":76,\"conclusion\":\"success\"},{\"databaseId\":77,\"conclusion\":\"failure\"}]\n",
    )
}

#[test]
fn a_failed_github_job_has_the_log_of_its_failed_steps_and_a_passed_job_has_no_section() {
    let w = world("github", "github", "https://github.example/o/r.git");
    let provider = github_with_a_failed_run()
        .reply(
            &["run", "view", "77", "--json", "jobs", "-R", "github.example/o/r"],
            "{\"jobs\":[\
             {\"databaseId\":5011,\"name\":\"lint\",\"conclusion\":\"success\",\"url\":\"https://github.example/o/r/actions/runs/77/job/5011\"},\
             {\"databaseId\":5012,\"name\":\"test\",\"conclusion\":\"failure\",\"url\":\"https://github.example/o/r/actions/runs/77/job/5012\"}]}\n",
        )
        .reply(
            &[
                "run",
                "view",
                "77",
                "--log-failed",
                "--job",
                "5012",
                "-R",
                "github.example/o/r",
            ],
            "test\tRun tests\tFailure: expected 1, got 2\n",
        )
        .build();

    let logs = failing_job_logs(&w.store, "run-1", &provider.gh(), SHA, WAIT);

    assert!(logs.complete, "{}", logs.text);
    assert!(
        logs.text.contains("Failure: expected 1, got 2"),
        "{}",
        logs.text
    );
    let heading = logs.text.lines().next().unwrap_or_default();
    assert!(heading.contains("test"), "{heading}");
    assert!(
        heading.contains("https://github.example/o/r/actions/runs/77/job/5012"),
        "{heading}"
    );
    assert!(!logs.text.contains("5011"), "{}", logs.text);
}

/// A GitHub whose commit `SHA` has the one workflow run 77, ended `conclusion`, with `jobs` (json).
fn github_with_the_run(conclusion: &str, jobs: &str) -> FakeProviderBuilder {
    FakeProvider::builder()
        .reply(
            &["run", "list", "-R", "github.example/o/r", "--commit", SHA],
            &format!("[{{\"databaseId\":77,\"conclusion\":\"{conclusion}\"}}]\n"),
        )
        .reply(
            &[
                "run",
                "view",
                "77",
                "--json",
                "jobs",
                "-R",
                "github.example/o/r",
            ],
            &format!("{{\"jobs\":[{jobs}]}}\n"),
        )
}

/// What the provider was asked, a line per call.
fn asked(provider: &FakeProvider) -> Vec<String> {
    provider
        .calls()
        .iter()
        .map(|call| call.args.join(" "))
        .collect()
}

#[test]
fn a_github_job_cancelled_beside_a_failed_one_is_named_as_not_fetched_and_the_logs_are_not_complete(
) {
    let w = world("github-mixed", "github", "https://github.example/o/r.git");
    let provider = github_with_the_run(
        "failure",
        "{\"databaseId\":5012,\"name\":\"test (1)\",\"conclusion\":\"failure\"},\
         {\"databaseId\":5013,\"name\":\"test (2)\",\"conclusion\":\"cancelled\"}",
    )
    .reply(
        &["run", "view", "77", "--log-failed", "--job", "5012"],
        "test (1)\tRun tests\tFailure: expected 1, got 2\n",
    )
    .build();

    let logs = failing_job_logs(&w.store, "run-1", &provider.gh(), SHA, WAIT);

    assert!(!logs.complete, "a cancelled job's log is not in it");
    assert!(
        logs.text.contains("Failure: expected 1, got 2"),
        "{}",
        logs.text
    );
    let cancelled = logs
        .text
        .split_once("== Failing job: test (2) (id 5013) ==\n")
        .unwrap_or_else(|| panic!("the cancelled job is named: {}", logs.text))
        .1;
    assert!(
        cancelled.starts_with("This job's log was not fetched: the job was cancelled"),
        "{cancelled}"
    );
    let asked = asked(&provider);
    assert!(!asked.iter().any(|call| call.contains("5013")), "{asked:?}");
}

#[test]
fn a_github_run_whose_jobs_were_only_cancelled_has_the_end_of_each_cancelled_jobs_whole_log() {
    let w = world(
        "github-cancelled",
        "github",
        "https://github.example/o/r.git",
    );
    // A cancelled job has no failed step, so `--log-failed` prints nothing of it.
    let provider = github_with_the_run(
        "cancelled",
        "{\"databaseId\":5012,\"name\":\"test\",\"conclusion\":\"cancelled\"}",
    )
    .reply(
        &["run", "view", "77", "--log", "--job", "5012"],
        "test\tRun tests\twaiting for the database...\n",
    )
    .build();

    let logs = failing_job_logs(&w.store, "run-1", &provider.gh(), SHA, WAIT);

    assert!(logs.complete, "{}", logs.text);
    assert!(
        logs.text.starts_with("== Failing job: test (id 5012) ==\n"),
        "{}",
        logs.text
    );
    assert!(
        logs.text.contains("waiting for the database..."),
        "{}",
        logs.text
    );
}

/// A GitHub whose commit `SHA` has the failed workflow runs `runs`, each with as many failed
/// jobs as `jobs_of` says; the job `n` of the run `r` has the id `r * 100 + n`.
fn github_with_failed_runs(
    runs: std::ops::RangeInclusive<u64>,
    jobs_of: impl Fn(u64) -> u64,
) -> FakeProvider {
    let listed: Vec<String> = runs
        .clone()
        .map(|run| format!("{{\"databaseId\":{run},\"conclusion\":\"failure\"}}"))
        .collect();
    let mut provider = FakeProvider::builder().reply(
        &["run", "list", "-R", "github.example/o/r", "--commit", SHA],
        &format!("[{}]\n", listed.join(",")),
    );
    for run in runs {
        let ids: Vec<u64> = (1..=jobs_of(run)).map(|n| run * 100 + n).collect();
        let jobs: Vec<String> = ids
            .iter()
            .map(|id| {
                format!("{{\"databaseId\":{id},\"name\":\"job-{id}\",\"conclusion\":\"failure\"}}")
            })
            .collect();
        provider = provider.reply(
            &["run", "view", &run.to_string(), "--json", "jobs"],
            &format!("{{\"jobs\":[{}]}}\n", jobs.join(",")),
        );
        for id in ids {
            provider = provider.reply(
                &[
                    "run",
                    "view",
                    &run.to_string(),
                    "--log-failed",
                    "--job",
                    &id.to_string(),
                ],
                &format!("log of {id}\n"),
            );
        }
    }
    provider.build()
}

/// The workflow runs whose jobs the provider was asked for.
fn runs_looked_at(provider: &FakeProvider) -> Vec<String> {
    provider
        .calls()
        .iter()
        .filter(|call| call.args.iter().any(|arg| arg == "jobs"))
        .map(|call| call.args[2].clone())
        .collect()
}

#[test]
fn only_the_first_ten_failed_github_runs_are_looked_at_and_the_log_says_how_many_were_not() {
    let w = world("github-runs", "github", "https://github.example/o/r.git");
    let provider = github_with_failed_runs(101..=112, |_| 1);

    let logs = failing_job_logs(&w.store, "run-1", &provider.gh(), SHA, WAIT);

    let looked_at = runs_looked_at(&provider);
    assert_eq!(looked_at.len(), 10, "{looked_at:?}");
    assert!(logs.text.contains("log of 11001"), "{}", logs.text);
    assert!(!logs.complete, "two runs were not looked at");
    assert!(
        logs.text
            .contains("2 more failed workflow runs of the commit were not looked at"),
        "{}",
        logs.text
    );
}

#[test]
fn failed_github_runs_with_no_failing_job_are_looked_at_no_further_than_the_tenth_either() {
    let w = world("github-no-jobs", "github", "https://github.example/o/r.git");
    // No run has a failed job, so it is not the jobs found that end the looking.
    let provider = github_with_failed_runs(101..=112, |_| 0);

    let logs = failing_job_logs(&w.store, "run-1", &provider.gh(), SHA, WAIT);

    assert_eq!(
        runs_looked_at(&provider),
        ["101", "102", "103", "104", "105", "106", "107", "108", "109", "110"]
    );
    assert!(!logs.complete, "two runs were not looked at");
    assert!(
        logs.text
            .contains("2 more failed workflow runs of the commit were not looked at"),
        "{}",
        logs.text
    );
}

#[test]
fn once_ten_failing_jobs_are_found_no_further_failed_github_run_is_looked_at() {
    let w = world("github-enough", "github", "https://github.example/o/r.git");
    // The first run alone has as many failed jobs as orq fetches logs of.
    let provider = github_with_failed_runs(101..=103, |run| if run == 101 { 10 } else { 1 });

    let logs = failing_job_logs(&w.store, "run-1", &provider.gh(), SHA, WAIT);

    assert_eq!(runs_looked_at(&provider), ["101"]);
    assert!(logs.text.contains("log of 10110"), "{}", logs.text);
    assert!(!logs.complete, "two runs were not looked at");
    assert!(
        logs.text
            .contains("2 more failed workflow runs of the commit were not looked at"),
        "{}",
        logs.text
    );
}
