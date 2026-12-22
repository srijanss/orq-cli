use std::os::fd::AsRawFd;

use crate::review_report_cli::Sandbox;
use crate::support::printed;

impl Sandbox {
    /// A failed run from long before any retention limit.
    fn old_run(&self, run_id: &str) {
        self.failed_run(run_id, "2020-01-01T00:00:00Z", 512);
    }
}

const ON: &str = "[storage_maintenance]\nenabled = true\ninterval_days = 1\n";

#[test]
fn maintenance_is_off_by_default_and_removes_nothing() {
    let s = Sandbox::new("orq-maintain", "off");
    s.old_run("old-run");
    let out = s.orq(&["storage", "maintain"]);
    assert!(out.status.success(), "{}", printed(&out));
    assert!(printed(&out).contains("off"), "{}", printed(&out));
    assert!(s.data_file("runs/old-run/events.jsonl").exists());
    assert!(!s.data_file("last-cleanup").exists());
}

#[test]
fn an_enabled_maintenance_prunes_once_per_interval_and_records_the_cleanup() {
    let s = Sandbox::new("orq-maintain", "on");
    s.config(ON);
    s.old_run("old-run");
    let out = s.orq(&["storage", "maintain"]);
    assert!(out.status.success(), "{}", printed(&out));
    assert!(
        !s.data_file("runs/old-run/events.jsonl").exists(),
        "{}",
        printed(&out)
    );
    assert!(s.data_file("last-cleanup").exists());
    assert!(printed(&s.orq(&["storage", "status"])).contains("last cleanup: 20"));

    s.old_run("another-old-run");
    let again = s.orq(&["storage", "maintain"]);
    assert!(again.status.success(), "{}", printed(&again));
    assert!(printed(&again).contains("not due"), "{}", printed(&again));
    assert!(s.data_file("runs/another-old-run/events.jsonl").exists());
}

#[test]
fn maintenance_keeps_what_a_manual_prune_keeps() {
    let s = Sandbox::new("orq-maintain", "kept");
    s.config(ON);
    s.old_run("kept");
    s.old_run("gone");
    // A run whose worktree is still there is kept by a manual prune, so maintenance keeps it too.
    let kept_dir = s.home.join("kept-worktree");
    std::fs::create_dir_all(&kept_dir).unwrap();
    let record = s.home.join("state/orq/runs/kept/run.json");
    let mut run: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    run["worktree"] = serde_json::Value::from(kept_dir.to_str().unwrap());
    std::fs::write(&record, serde_json::to_vec(&run).unwrap()).unwrap();
    assert!(s.orq(&["storage", "maintain"]).status.success());
    assert!(s.data_file("runs/kept/events.jsonl").exists());
    assert!(!s.data_file("runs/gone/events.jsonl").exists());
}

#[test]
fn maintenance_never_runs_while_another_prune_holds_the_lock() {
    let s = Sandbox::new("orq-maintain", "locked");
    s.config(ON);
    s.old_run("old-run");
    let held = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(s.data_file("prune.lock"))
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let out = s.orq(&["storage", "maintain"]);
    assert!(out.status.success(), "{}", printed(&out));
    assert!(printed(&out).contains("another prune"), "{}", printed(&out));
    assert!(s.data_file("runs/old-run/events.jsonl").exists());
    assert!(!s.data_file("last-cleanup").exists());
    let manual = s.orq(&["storage", "prune"]);
    assert!(!manual.status.success(), "{}", printed(&manual));
    assert!(s.data_file("runs/old-run/events.jsonl").exists());
    drop(held);
    assert!(s.orq(&["storage", "prune"]).status.success());
    assert!(!s.data_file("runs/old-run/events.jsonl").exists());
}

#[test]
fn an_invalid_maintenance_setting_is_refused_and_prunes_nothing() {
    let s = Sandbox::new("orq-maintain", "bad");
    s.old_run("old-run");
    for bad in [
        "[storage_maintenance]\nenabled = true\n",
        "[storage_maintenance]\nenabled = true\ninterval_days = 0\n",
        "[storage_maintenance]\nenabled = true\ninterval_days = 1\nbogus = 1\n",
    ] {
        s.config(bad);
        let out = s.orq(&["storage", "maintain"]);
        assert!(!out.status.success(), "{bad}: {}", printed(&out));
        assert!(s.data_file("runs/old-run/events.jsonl").exists());
    }
}

#[test]
fn an_unreadable_or_malformed_cleanup_time_stops_maintenance_instead_of_repeating_it() {
    let s = Sandbox::new("orq-maintain", "stamp");
    s.config(ON);
    s.old_run("old-run");
    std::fs::create_dir_all(s.data_file("last-cleanup")).unwrap();
    let out = s.orq(&["storage", "maintain"]);
    assert!(!out.status.success(), "{}", printed(&out));
    assert!(s.data_file("runs/old-run/events.jsonl").exists());

    std::fs::remove_dir_all(s.data_file("last-cleanup")).unwrap();
    std::fs::write(s.data_file("last-cleanup"), "not a time").unwrap();
    let out = s.orq(&["storage", "maintain"]);
    assert!(!out.status.success(), "{}", printed(&out));
    assert!(s.data_file("runs/old-run/events.jsonl").exists());
}

/// Runs `maintain`, killing it after ten seconds; `None` means it hung.
fn maintain_within_timeout(s: &Sandbox) -> Option<std::process::ExitStatus> {
    let mut child = s
        .command(&["storage", "maintain"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        if started.elapsed() > std::time::Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn mkfifo(path: &std::path::Path) {
    let path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
}

#[test]
fn a_fifo_planted_at_the_lock_path_cannot_hang_maintenance() {
    let s = Sandbox::new("orq-maintain", "fifo");
    s.config(ON);
    s.old_run("old-run");
    mkfifo(&s.data_file("prune.lock"));
    let status = maintain_within_timeout(&s).expect("maintenance hung on a FIFO at the lock path");
    assert!(!status.success());
    assert!(s.data_file("runs/old-run/events.jsonl").exists());
}

#[test]
fn a_fifo_planted_at_the_cleanup_time_path_cannot_hang_maintenance_or_status() {
    let s = Sandbox::new("orq-maintain", "stampfifo");
    s.config(ON);
    s.old_run("old-run");
    mkfifo(&s.data_file("last-cleanup"));
    let status =
        maintain_within_timeout(&s).expect("maintenance hung on a FIFO at the cleanup time path");
    assert!(!status.success());
    assert!(s.data_file("runs/old-run/events.jsonl").exists());
    let mut child = s
        .command(&["storage", "status"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > std::time::Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("storage status hung on a FIFO at the cleanup time path");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[test]
fn the_off_and_not_due_paths_do_not_open_or_create_the_database() {
    let s = Sandbox::new("orq-maintain", "nodb");
    assert!(s.orq(&["storage", "maintain"]).status.success());
    assert!(
        !s.data_file("orq.db").exists(),
        "disabled maintenance opened the database"
    );

    s.config(ON);
    std::fs::create_dir_all(s.data_file("")).unwrap();
    std::fs::write(s.data_file("last-cleanup"), "99999999999").unwrap();
    let out = s.orq(&["storage", "maintain"]);
    assert!(printed(&out).contains("not due"), "{}", printed(&out));
    assert!(
        !s.data_file("orq.db").exists(),
        "a not-due check opened the database"
    );
}

#[test]
fn maintenance_runs_again_once_the_interval_has_passed() {
    let s = Sandbox::new("orq-maintain", "due");
    s.config(ON);
    s.old_run("old-run");
    // A cleanup at the start of the epoch is long past a one-day interval.
    std::fs::write(s.data_file("last-cleanup"), "1").unwrap();
    let out = s.orq(&["storage", "maintain"]);
    assert!(out.status.success(), "{}", printed(&out));
    assert!(
        !s.data_file("runs/old-run/events.jsonl").exists(),
        "{}",
        printed(&out)
    );
    let stamp: u64 = std::fs::read_to_string(s.data_file("last-cleanup"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        stamp > 1_000_000_000,
        "the cleanup time was not renewed: {stamp}"
    );
}

#[test]
fn a_cleanup_time_that_cannot_be_recorded_stops_maintenance_before_it_deletes_anything() {
    use std::os::unix::process::CommandExt;
    let s = Sandbox::new("orq-maintain", "norecord");
    s.config(ON);
    s.old_run("old-run");
    // Create the database and lock first, so that only writing the cleanup time can hit the limit.
    assert!(s.orq(&["storage", "status"]).status.success());
    std::fs::write(s.data_file("prune.lock"), "").unwrap();
    let mut command = s.command(&["storage", "maintain"]);
    // No file may grow: a new file's first write fails. SIGXFSZ is ignored so the write returns an error.
    unsafe {
        command.pre_exec(|| {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            let limit = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
    }
    let out = command.output().unwrap();
    assert!(!out.status.success(), "{}", printed(&out));
    assert!(
        printed(&out).contains("cannot record the cleanup time"),
        "{}",
        printed(&out)
    );
    assert!(
        s.data_file("runs/old-run/events.jsonl").exists(),
        "{}",
        printed(&out)
    );
    assert!(!s.data_file("last-cleanup").exists());
}

#[test]
fn disabled_maintenance_creates_no_storage_directories() {
    let s = Sandbox::new("orq-maintain", "nodirs");
    let out = s.orq(&["storage", "maintain"]);
    assert!(out.status.success(), "{}", printed(&out));
    for dir in ["data", "state", "cache"] {
        assert!(
            !s.home.join(dir).exists(),
            "disabled maintenance created {dir}"
        );
    }
}

#[test]
fn a_cleanup_time_longer_than_the_limit_is_refused_not_truncated() {
    let s = Sandbox::new("orq-maintain", "longstamp");
    s.config(ON);
    s.old_run("old-run");
    // A valid, long-expired time followed by junk past the 64-byte read limit.
    std::fs::write(
        s.data_file("last-cleanup"),
        format!("1{}junk", " ".repeat(100)),
    )
    .unwrap();
    let out = s.orq(&["storage", "maintain"]);
    assert!(!out.status.success(), "{}", printed(&out));
    assert!(s.data_file("runs/old-run/events.jsonl").exists());
}
