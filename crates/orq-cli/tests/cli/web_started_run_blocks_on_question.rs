//! A session that asks a question has nobody to answer it: the run ends blocked with the question,
//! and the person answers it on the web with Resume and an answer.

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
