//! Stopping a run ends what the run started. Gate steps and sessions run in process groups of their
//! own, so ending only the process that owns the run used to leave them running.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use orq_test_support::{write_executable, write_ledger, LedgerEntry};

use crate::support::{agent_script, committing_agent, path_with, stderr, World};

fn world(tag: &str) -> World {
    let w = World::new("orq-run-stop", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    std::fs::create_dir_all(w.base.join("bin")).unwrap();
    w
}

fn pidfile(w: &World) -> PathBuf {
    w.base.join("child.pid")
}

/// Shell that starts a long child, writes down its process id and waits for it.
fn starts_a_child(w: &World) -> String {
    format!("sleep 300 & echo $! > '{}'; wait", pidfile(w).display())
}

fn orq(w: &World) -> Command {
    let mut command = w.orq(&path_with(&[w.base.join("bin")]));
    command.env_remove("TDD_FEATURES_PATH");
    command
}

fn start_run(w: &World) -> Child {
    w.run_feature(&path_with(&[w.base.join("bin")]), "COM-01")
        .arg("--no-ci-check")
        .env_remove("TDD_FEATURES_PATH")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

/// The process the gate step or the session wrote down, once it has.
fn started_child(w: &World, run: &mut Child) -> i32 {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(pid) = std::fs::read_to_string(pidfile(w))
            .ok()
            .and_then(|text| text.trim().parse().ok())
        {
            return pid;
        }
        if let Some(status) = run.try_wait().unwrap() {
            panic!("the run ended ({status}) before it started the child");
        }
        assert!(Instant::now() < deadline, "the run never started the child");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Executing: there is such a process and it is not a zombie nothing has reaped yet.
fn alive(pid: i32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Err(_) => false,
        Ok(stat) => {
            let state = stat
                .rfind(')')
                .and_then(|at| stat[at + 1..].split_whitespace().next().map(str::to_string));
            !matches!(state.as_deref(), Some("Z" | "X" | "x"))
        }
    }
}

fn gone_soon(pid: i32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(pid) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// Stops the only run of the world and says whether the child went with it.
fn stop_and_check(w: &World, mut run: Child) {
    let child = started_child(w, &mut run);
    assert!(alive(child), "the child is running before the stop");
    let run_id = w.only_run();

    let stopped = orq(w).args(["run", "stop", &run_id]).output().unwrap();

    let gone = gone_soon(child);
    // Never leave it behind for the rest of the test run. Safety: plain system call.
    if !gone {
        unsafe { libc::kill(child, libc::SIGKILL) };
    }
    let _ = run.kill();
    let _ = run.wait();
    assert!(stopped.status.success(), "{}", stderr(&stopped));
    assert!(gone, "process {child} outlived the stop");
    let events = w.store().events(&run_id).unwrap();
    let failed = events
        .iter()
        .find(|event| event.kind == "run.failed")
        .expect("the stop is recorded");
    assert_eq!(failed.payload["reason"], "stopped by the user");
}

#[test]
fn stopping_a_run_ends_what_its_gate_step_started() {
    let w = world("gate");
    w.run_settings(&format!(
        "gate = [\"sh\", \"-c\", \"{}\"]\n",
        starts_a_child(&w)
    ));
    let agent = committing_agent();
    agent_script(&w.base.join("bin/claude"), "", &agent);

    stop_and_check(&w, start_run(&w));
}

#[test]
fn stopping_a_run_ends_what_its_session_started() {
    let w = world("session");
    write_executable(
        &w.base.join("bin/claude"),
        &format!("#!/bin/sh\n{}\n", starts_a_child(&w)),
    );

    stop_and_check(&w, start_run(&w));
}
