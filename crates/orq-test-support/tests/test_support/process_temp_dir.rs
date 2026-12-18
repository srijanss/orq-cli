use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

use orq_test_support::{process_temp_dir, TempDir};

const CHILD: &str = "ORQ_PROCESS_TEMP_DIR_CHILD";

/// Run only as the child of the test below: makes a mess in the process temp dir and reports where.
#[test]
fn child_leaves_a_mess() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let dir = process_temp_dir();
    assert_eq!(
        dir,
        process_temp_dir(),
        "one directory for the whole process"
    );
    std::fs::create_dir_all(dir.join("a/b")).unwrap();
    std::fs::write(dir.join("a/b/file"), "x").unwrap();
    println!("dir={}", dir.display());
}

#[test]
fn the_process_temp_dir_is_private_inside_the_temp_dir_and_gone_when_the_process_exits() {
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "process_temp_dir::child_leaves_a_mess",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let dir = PathBuf::from(
        stdout
            .lines()
            .find_map(|l| l.split_once("dir=").map(|(_, dir)| dir))
            .expect(&stdout),
    );
    assert!(dir.starts_with(std::env::temp_dir()), "{dir:?}");
    assert!(!dir.exists(), "{dir:?} was left behind");

    // While alive, it exists, is private, and is the same directory every time.
    let mine = process_temp_dir();
    assert!(mine.is_dir());
    assert_eq!(
        std::fs::metadata(&mine).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_ne!(mine, dir);
}

#[test]
fn the_first_use_removes_roots_left_by_test_processes_that_no_longer_exist() {
    // A process that was killed (SIGKILL, the OOM killer) never runs its exit cleanup.
    let mut finished = Command::new("true").spawn().unwrap();
    let dead = finished.id();
    finished.wait().unwrap();
    // The fixtures live in a private temp dir of their own, which the child takes as its temp
    // dir: no other test's sweep can reach them, and nothing is made in the shared temp dir.
    let temp = TempDir::new("orq-sweep-fixture");
    let killed = temp.join(format!("orq-tests-{dead}-0"));
    std::fs::create_dir_all(killed.join("a/b")).unwrap();
    std::fs::write(killed.join("a/b/file"), "x").unwrap();
    let alive = temp.join(format!("orq-tests-{}-999999", std::process::id()));
    std::fs::create_dir(&alive).unwrap();
    let not_ours = temp.join(format!("orq-other-{dead}-0"));
    std::fs::create_dir(&not_ours).unwrap();

    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "process_temp_dir::child_leaves_a_mess",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .env("TMPDIR", temp.path())
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        (killed.exists(), alive.is_dir(), not_ours.is_dir()),
        (false, true, true),
        "only the root of the process that no longer exists is removed"
    );
}

extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
}

#[test]
fn a_root_still_locked_by_its_process_is_kept_even_when_its_pid_is_not_seen_here() {
    use std::os::fd::AsRawFd;
    // A test process in another PID namespace (a container sharing this temp dir) has a PID this
    // process cannot see, but it still holds the lock on its root.
    let mut finished = Command::new("true").spawn().unwrap();
    let unseen = finished.id();
    finished.wait().unwrap();
    let temp = TempDir::new("orq-sweep-fixture");
    let elsewhere = temp.join(format!("orq-tests-{unseen}-0"));
    std::fs::create_dir(&elsewhere).unwrap();
    let held = std::fs::File::open(&elsewhere).unwrap();
    // SAFETY: an exclusive lock on a descriptor this test owns.
    assert_eq!(unsafe { flock(held.as_raw_fd(), 2) }, 0);

    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "process_temp_dir::child_leaves_a_mess",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .env("TMPDIR", temp.path())
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        elsewhere.is_dir(),
        "a root whose process still holds its lock was removed"
    );
    drop(held);
}

#[test]
fn a_sweep_never_follows_a_symlink_never_takes_a_malformed_name_and_keeps_a_root_whose_pid_exists_for_another_user(
) {
    let mut finished = Command::new("true").spawn().unwrap();
    let dead = finished.id();
    finished.wait().unwrap();
    let temp = TempDir::new("orq-sweep-fixture");
    // A symlink with a root's name, pointing at a directory that must not be emptied.
    let target = TempDir::new("orq-sweep-target");
    std::fs::write(target.join("keep"), "x").unwrap();
    let link = temp.join(format!("orq-tests-{dead}-0"));
    std::os::unix::fs::symlink(target.path(), &link).unwrap();
    // Names a sweep must not read as a root: no PID, a zero or negative PID, no number after it.
    let malformed: Vec<PathBuf> = [
        "orq-tests-x-0".to_string(),
        "orq-tests-0-0".to_string(),
        "orq-tests--1-0".to_string(),
        format!("orq-tests-{dead}-x"),
        format!("orq-tests-{dead}"),
    ]
    .iter()
    .map(|name| temp.join(name))
    .collect();
    for dir in &malformed {
        std::fs::create_dir(dir).unwrap();
    }
    // PID 1 always exists; to a user who may not signal it, kill answers "not permitted".
    let init = temp.join("orq-tests-1-0");
    std::fs::create_dir(&init).unwrap();

    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "process_temp_dir::child_leaves_a_mess",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .env("TMPDIR", temp.path())
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "the symlink was removed"
    );
    assert!(target.join("keep").is_file(), "the symlink was followed");
    for dir in &malformed {
        assert!(dir.is_dir(), "{dir:?} was taken for a root");
    }
    assert!(init.is_dir(), "a root whose PID exists was removed");
}
