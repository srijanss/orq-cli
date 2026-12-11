//! Git calls that talk to a remote have a time limit: a connection that goes silent fails the fetch
//! instead of holding its caller for ever, and takes git's own ssh child with it.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use orq_git::{fetch_target_base, pull_target, PullOutcome};
use orq_test_support::{in_own_process_with_env, process_temp_dir, write_executable};

const TIMEOUT_VAR: &str = "ORQ_GIT_NETWORK_TIMEOUT_SECS";

/// Runs git in `dir`, which must succeed.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A new directory for the test `name`.
fn scratch(name: &str) -> PathBuf {
    let dir = process_temp_dir().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A repository in `dir` with one commit on `main` and an `origin` reached over ssh.
fn project_with_ssh_remote(dir: &Path) -> PathBuf {
    let project = dir.join("project");
    std::fs::create_dir_all(&project).unwrap();
    git(&project, &["init", "-q"]);
    git(&project, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    std::fs::write(project.join("README"), "start\n").unwrap();
    git(&project, &["add", "README"]);
    git(&project, &["commit", "-q", "-m", "start"]);
    git(
        &project,
        &["remote", "add", "origin", "ssh://hang.invalid/repo.git"],
    );
    project
}

/// An ssh that never answers: it records its own pid and its child's, then sleeps. Whatever is
/// still alive is killed on drop, so a failing test leaves nothing behind.
struct SilentSsh {
    script: PathBuf,
    pids: PathBuf,
}

impl SilentSsh {
    fn new(dir: &Path) -> Self {
        let script = dir.join("silent-ssh");
        let pids = dir.join("silent-ssh.pids");
        write_executable(
            &script,
            &format!(
                "#!/bin/sh\necho $$ >> '{pids}'\nsleep 600 &\necho $! >> '{pids}'\nwait\n",
                pids = pids.display()
            ),
        );
        SilentSsh { script, pids }
    }

    fn pids(&self) -> Vec<u32> {
        std::fs::read_to_string(&self.pids)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.parse().ok())
            .collect()
    }

    /// Asserts the script ran and that neither it nor its child is left, not even as a zombie.
    fn assert_gone(&self) {
        let pids = self.pids();
        assert!(!pids.is_empty(), "the ssh script never ran");
        let deadline = Instant::now() + Duration::from_secs(5);
        for pid in pids {
            while Path::new(&format!("/proc/{pid}")).exists() {
                assert!(Instant::now() < deadline, "process {pid} is still there");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

impl Drop for SilentSsh {
    fn drop(&mut self) {
        for pid in self.pids() {
            if Path::new(&format!("/proc/{pid}")).exists() {
                let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
            }
        }
    }
}

/// For a test in its own process: no ssh command of the person's reaches it, from the environment
/// or their git config.
fn forget_the_persons_ssh_choice() {
    std::env::remove_var("GIT_SSH_COMMAND");
    std::env::remove_var("GIT_SSH");
    std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
    std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
}

/// A script at `path` that appends the `GIT_SSH_COMMAND` it sees to `record` and fails.
fn recording_ssh(path: &Path, record: &Path) {
    write_executable(
        path,
        &format!(
            "#!/bin/sh\necho \"$GIT_SSH_COMMAND\" >> '{}'\nexit 255\n",
            record.display()
        ),
    );
}

/// Puts `dir` first on this process's `PATH`.
fn first_on_path(dir: &Path) {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs = vec![dir.to_path_buf()];
    dirs.extend(std::env::split_paths(&path));
    std::env::set_var("PATH", std::env::join_paths(dirs).unwrap());
}

/// What `call` returns, which it must do within 10 s.
fn within_10_seconds<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || sender.send(call()));
    receiver
        .recv_timeout(Duration::from_secs(10))
        .expect("the git call was still waiting after 10 s")
}

#[test]
fn test_acceptance_a_fetch_from_a_silent_ssh_remote_times_out() {
    let name = "test_acceptance_a_fetch_from_a_silent_ssh_remote_times_out";
    if in_own_process_with_env(name, &[(TIMEOUT_VAR, OsStr::new("2"))]) {
        return;
    }
    let dir = scratch("fetch-times-out");
    let project = project_with_ssh_remote(&dir);
    let ssh = SilentSsh::new(&dir);
    std::env::set_var("GIT_SSH_COMMAND", &ssh.script);

    let error =
        within_10_seconds(move || fetch_target_base(&project, "origin", "main")).unwrap_err();

    let text = error.to_string();
    assert!(
        text.contains("`git ls-remote` timed out after 2 s"),
        "{text}"
    );
    ssh.assert_gone();
}

#[test]
fn test_a_pull_from_a_silent_remote_is_a_failed_fetch_and_leaves_the_checkout() {
    let name = "test_a_pull_from_a_silent_remote_is_a_failed_fetch_and_leaves_the_checkout";
    if in_own_process_with_env(name, &[(TIMEOUT_VAR, OsStr::new("2"))]) {
        return;
    }
    let dir = scratch("pull-times-out");
    let project = project_with_ssh_remote(&dir);
    let head = git(&project, &["rev-parse", "HEAD"]);
    let ssh = SilentSsh::new(&dir);
    std::env::set_var("GIT_SSH_COMMAND", &ssh.script);

    let pulled = {
        let project = project.clone();
        within_10_seconds(move || pull_target(&project, "origin", "main"))
    };

    let PullOutcome::FetchFailed { message } = pulled else {
        panic!("{pulled:?}");
    };
    assert!(
        message.contains("`git ls-remote` timed out after 2 s"),
        "{message}"
    );
    assert_eq!(git(&project, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&project, &["status", "--porcelain"]), "");
    ssh.assert_gone();
}

#[test]
fn test_a_fetch_that_goes_silent_after_listing_times_out_and_the_next_pull_succeeds() {
    let name = "test_a_fetch_that_goes_silent_after_listing_times_out_and_the_next_pull_succeeds";
    if in_own_process_with_env(name, &[(TIMEOUT_VAR, OsStr::new("2"))]) {
        return;
    }
    let dir = scratch("fetch-phase-times-out");
    let project = project_with_ssh_remote(&dir);
    let head = git(&project, &["rev-parse", "HEAD"]);
    // The origin is one commit ahead of the project.
    git(&project, &["commit", "-q", "--allow-empty", "-m", "merged"]);
    let merged = git(&project, &["rev-parse", "HEAD"]);
    let origin = dir.join("origin.git");
    git(
        &dir,
        &["clone", "-q", "--bare", "project", origin.to_str().unwrap()],
    );
    git(&project, &["reset", "-q", "--hard", &head]);
    // Serves the origin, except the second connection (the first fetch), which goes silent.
    let silent = SilentSsh::new(&dir);
    let ssh = dir.join("ssh-silent-once");
    write_executable(
        &ssh,
        &format!(
            "#!/bin/sh\n[ \"$1\" = -G ] && exit 1\n\
             if [ -e '{dir}/listed' ] && [ ! -e '{dir}/hung' ]; then\n\
             touch '{dir}/hung'\nexec '{silent}'\nfi\n\
             touch '{dir}/listed'\nexec git upload-pack '{origin}'\n",
            dir = dir.display(),
            silent = silent.script.display(),
            origin = origin.display(),
        ),
    );
    std::env::set_var("GIT_SSH_COMMAND", &ssh);
    let pull = || {
        let project = project.clone();
        within_10_seconds(move || pull_target(&project, "origin", "main"))
    };

    let pulled = pull();

    let PullOutcome::FetchFailed { message } = pulled else {
        panic!("{pulled:?}");
    };
    assert!(
        message.contains("`git fetch` timed out after 2 s"),
        "{message}"
    );
    assert_eq!(git(&project, &["rev-parse", "HEAD"]), head);
    silent.assert_gone();
    assert_eq!(
        pull(),
        PullOutcome::FastForwarded {
            from: head.clone(),
            to: merged
        }
    );
}

#[test]
fn test_a_limit_of_zero_or_nonsense_is_not_a_limit_that_cuts_the_fetch_short() {
    let name = "test_a_limit_of_zero_or_nonsense_is_not_a_limit_that_cuts_the_fetch_short";
    if in_own_process_with_env(name, &[]) {
        return;
    }
    let dir = scratch("unreadable-limit");
    let project = project_with_ssh_remote(&dir);
    let ssh = dir.join("slow-ssh");
    // Slow enough that a limit of nothing, looked at every few milliseconds,
    // would cut it long before it answers.
    write_executable(&ssh, "#!/bin/sh\nsleep 0.2\necho no route >&2\nexit 255\n");
    std::env::set_var("GIT_SSH_COMMAND", &ssh);

    for value in ["0", "-3", "1.5", "soon", ""] {
        std::env::set_var(TIMEOUT_VAR, value);
        let text = fetch_target_base(&project, "origin", "main")
            .unwrap_err()
            .to_string();
        assert!(text.contains("no route"), "{value:?}: {text}");
    }
}

#[test]
fn test_with_no_ssh_command_chosen_git_gets_one_that_gives_up_on_a_dead_connection() {
    let name = "test_with_no_ssh_command_chosen_git_gets_one_that_gives_up_on_a_dead_connection";
    if in_own_process_with_env(name, &[]) {
        return;
    }
    let dir = scratch("default-ssh");
    let project = project_with_ssh_remote(&dir);
    let record = dir.join("seen");
    forget_the_persons_ssh_choice();
    recording_ssh(&dir.join("ssh"), &record);
    first_on_path(&dir);

    fetch_target_base(&project, "origin", "main").unwrap_err();

    let seen = std::fs::read_to_string(&record).expect("the ssh on PATH never ran");
    for line in seen.lines() {
        assert_eq!(
            line,
            "ssh -o ServerAliveInterval=15 -o ServerAliveCountMax=4 -o ConnectTimeout=20"
        );
    }
}

#[test]
fn test_an_ssh_the_person_chose_is_not_replaced() {
    let name = "test_an_ssh_the_person_chose_is_not_replaced";
    if in_own_process_with_env(name, &[]) {
        return;
    }
    let dir = scratch("chosen-ssh");
    let project = project_with_ssh_remote(&dir);
    let record = dir.join("seen");
    let chosen = dir.join("chosen-ssh-script");
    recording_ssh(&chosen, &record);
    let chosen = chosen.to_str().unwrap();
    // The `GIT_SSH_COMMAND` the chosen script saw, each time it ran.
    let seen = || {
        fetch_target_base(&project, "origin", "main").unwrap_err();
        let seen = std::fs::read_to_string(&record).expect("the chosen ssh never ran");
        std::fs::remove_file(&record).unwrap();
        seen.lines().map(str::to_string).collect::<Vec<_>>()
    };

    forget_the_persons_ssh_choice();
    std::env::set_var("GIT_SSH_COMMAND", chosen);
    assert!(seen().iter().all(|line| line == chosen));

    forget_the_persons_ssh_choice();
    std::env::set_var("GIT_SSH", chosen);
    assert!(seen().iter().all(String::is_empty));

    forget_the_persons_ssh_choice();
    git(&project, &["config", "core.sshCommand", chosen]);
    assert!(seen().iter().all(String::is_empty));
}
