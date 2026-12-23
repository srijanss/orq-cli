//! Each `[after_merge]` command has a time limit (`timeout_secs`, default 1800) and its output goes,
//! redacted, to `after-merge.log` in the run's log directory, which the `after_merge.commands` event names.

use super::after_merge_commands::{merged_run, round, setup, wait_for, write_run_toml, Setup};

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use orq_core::project_settings::AfterMergeCommands;

fn sh(script: &str) -> String {
    format!(
        "[\"sh\", \"-c\", {}]",
        serde_json::to_string(script).unwrap()
    )
}

fn log_path(s: &Setup, run: &str) -> PathBuf {
    s.roots
        .state
        .join("runs")
        .join(run)
        .join("logs")
        .join("after-merge.log")
}

#[test]
fn a_command_over_its_limit_is_killed_with_its_child_and_the_next_does_not_run() {
    let s = setup("safety-timeout", None);
    let marks = s.marks.display();
    let hang = sh(&format!("sleep 60 & echo $! > {marks}/child; wait"));
    let next = sh(&format!("echo ran >> {marks}/next"));
    write_run_toml(
        &s,
        &format!("[after_merge]\ntimeout_secs = 1\ncommands = [{hang}, {next}]\n"),
    );
    let (run, _head) = merged_run(&s);
    round(&s);
    let done = wait_for(&s, &run, "after_merge.commands").expect("the go ended");
    assert_eq!(done.payload["ok"], false);
    let commands = done.payload["commands"].as_array().unwrap();
    assert_eq!(commands[0]["error"], "timed out after 1 s");
    assert_eq!(commands[1]["skipped"], true);
    assert!(!s.marks.join("next").exists());
    let child = std::fs::read_to_string(s.marks.join("child")).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let alive = Command::new("kill")
            .args(["-0", child.trim()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success();
        if !alive {
            break;
        }
        assert!(Instant::now() < until, "the child is still running");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn the_log_holds_both_commands_output_in_order_with_their_lines_and_redacted() {
    let s = setup("safety-log", None);
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let one = sh(&format!("echo first-out; echo {token} >&2"));
    let two = sh("echo second-out");
    write_run_toml(&s, &format!("[after_merge]\ncommands = [{one}, {two}]\n"));
    let (run, _head) = merged_run(&s);
    round(&s);
    let done = wait_for(&s, &run, "after_merge.commands").expect("the go ended");
    let path = log_path(&s, &run);
    assert_eq!(done.payload["log"], path.display().to_string());
    let log = std::fs::read_to_string(&path).unwrap();
    assert!(!log.contains(token), "{log}");
    let at = |needle: &str| {
        log.find(needle)
            .unwrap_or_else(|| panic!("{needle} not in {log}"))
    };
    assert!(at("echo first-out") < at("first-out\n"));
    assert!(at("first-out\n") < at("echo second-out"));
    assert!(at("echo second-out") < at("second-out\n"));
}

#[test]
fn output_is_not_kept_on_disk_unredacted_while_a_command_runs() {
    let s = setup("safety-no-scratch", None);
    let dir = s.roots.state.join("runs/run-1-COM-01/logs");
    let marks = s.marks.display();
    let look = sh(&format!(
        "echo printing; ls -A {} > {marks}/listing 2>/dev/null; true",
        dir.display()
    ));
    write_run_toml(&s, &format!("[after_merge]\ncommands = [{look}]\n"));
    let (run, _head) = merged_run(&s);
    assert_eq!(run, "run-1-COM-01");
    round(&s);
    wait_for(&s, &run, "after_merge.commands").expect("the go ended");
    let listing = std::fs::read_to_string(s.marks.join("listing")).unwrap();
    assert_eq!(listing.trim(), "", "files beside the log: {listing}");
    assert!(std::fs::read_to_string(dir.join("after-merge.log"))
        .unwrap()
        .contains("printing"));
}

#[test]
fn a_private_key_cut_in_the_middle_by_the_size_limit_does_not_reach_the_log() {
    let s = setup("safety-cut-key", None);
    let key = sh(
        "echo '-----BEGIN PRIVATE KEY-----'; yes KEYBODYLINEKEYBODYLINE | head -c 1048576; \
         echo '-----END PRIVATE KEY-----'; yes filler | head -c 1572864",
    );
    write_run_toml(&s, &format!("[after_merge]\ncommands = [{key}]\n"));
    let (run, _head) = merged_run(&s);
    round(&s);
    wait_for(&s, &run, "after_merge.commands").expect("the go ended");
    let log = std::fs::read_to_string(log_path(&s, &run)).unwrap();
    assert!(log.len() <= 2 * 1024 * 1024, "{}", log.len());
    assert!(log.contains("filler"));
    assert!(!log.contains("KEYBODYLINE"), "key body in the log");
}

#[test]
fn an_unterminated_private_key_cut_by_the_size_limit_does_not_reach_the_log() {
    let s = setup("safety-unterminated-key", None);
    let key =
        sh("echo '-----BEGIN PRIVATE KEY-----'; yes KEYBODYLINEKEYBODYLINE | head -c 3145728");
    write_run_toml(&s, &format!("[after_merge]\ncommands = [{key}]\n"));
    let (run, _head) = merged_run(&s);
    round(&s);
    wait_for(&s, &run, "after_merge.commands").expect("the go ended");
    let log = std::fs::read_to_string(log_path(&s, &run)).unwrap();
    assert!(!log.contains("KEYBODYLINE"), "key body in the log");
}

#[test]
fn a_private_key_begin_far_into_a_long_line_still_hides_the_body_cut_by_the_size_limit() {
    let s = setup("safety-long-line-key", None);
    let key = sh(
        "head -c 9000 /dev/zero | tr '\\0' x; echo '-----BEGIN PRIVATE KEY-----'; \
         yes KEYBODYLINEKEYBODYLINE | head -c 3145728",
    );
    write_run_toml(&s, &format!("[after_merge]\ncommands = [{key}]\n"));
    let (run, _head) = merged_run(&s);
    round(&s);
    wait_for(&s, &run, "after_merge.commands").expect("the go ended");
    let log = std::fs::read_to_string(log_path(&s, &run)).unwrap();
    assert!(!log.contains("KEYBODYLINE"), "key body in the log");
}

#[test]
fn a_background_process_holding_the_output_pipe_does_not_hold_up_the_go() {
    let s = setup("safety-held-pipe", None);
    let marks = s.marks.display();
    let held = sh(&format!(
        "echo before; (sleep 20; echo late) & echo $! > {marks}/helper"
    ));
    write_run_toml(&s, &format!("[after_merge]\ncommands = [{held}]\n"));
    let (run, _head) = merged_run(&s);
    let started = Instant::now();
    round(&s);
    let done = wait_for(&s, &run, "after_merge.commands").expect("the go ended");
    assert_eq!(done.payload["ok"], true, "{}", done.payload);
    assert!(started.elapsed() < Duration::from_secs(10));
    let log = std::fs::read_to_string(log_path(&s, &run)).unwrap();
    assert!(log.contains("before"));
    if let Ok(helper) = std::fs::read_to_string(s.marks.join("helper")) {
        let _ = Command::new("kill").arg(helper.trim()).status();
    }
}

#[test]
fn a_private_key_still_printing_at_the_time_limit_does_not_reach_the_log() {
    let s = setup("safety-timeout-key", None);
    let key = sh(
        "echo '-----BEGIN PRIVATE KEY-----'; yes KEYBODYLINEKEYBODYLINE | head -c 3145728; sleep 60",
    );
    write_run_toml(
        &s,
        &format!("[after_merge]\ntimeout_secs = 2\ncommands = [{key}]\n"),
    );
    let (run, _head) = merged_run(&s);
    round(&s);
    let done = wait_for(&s, &run, "after_merge.commands").expect("the go ended");
    assert_eq!(done.payload["commands"][0]["error"], "timed out after 2 s");
    let log = std::fs::read_to_string(log_path(&s, &run)).unwrap();
    assert!(!log.contains("KEYBODYLINE"), "key body in the log");
}

#[test]
fn a_huge_timeout_secs_does_not_panic_the_go() {
    let s = setup("safety-huge-limit", None);
    let ok = sh("echo fine");
    write_run_toml(
        &s,
        &format!("[after_merge]\ntimeout_secs = 9223372036854775807\ncommands = [{ok}]\n"),
    );
    let (run, _head) = merged_run(&s);
    round(&s);
    let done = wait_for(&s, &run, "after_merge.commands").expect("the go ended");
    assert_eq!(done.payload["ok"], true, "{}", done.payload);
}

#[test]
fn without_timeout_secs_the_default_applies_and_a_bad_value_is_refused() {
    let parsed = AfterMergeCommands::parse("[after_merge]\n")
        .unwrap()
        .unwrap();
    assert_eq!(parsed.timeout_secs, 1800);
    let parsed = AfterMergeCommands::parse("[after_merge]\ntimeout_secs = 5\n")
        .unwrap()
        .unwrap();
    assert_eq!(parsed.timeout_secs, 5);
    for bad in ["0", "-3", "\"soon\""] {
        let error = AfterMergeCommands::parse(&format!("[after_merge]\ntimeout_secs = {bad}\n"))
            .unwrap_err();
        assert!(error.contains("timeout_secs"), "{error}");
    }
}
