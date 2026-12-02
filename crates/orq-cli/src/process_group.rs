//! A child run in its own process group, ended so that its group id cannot have been reused.

/// Whether `child` has exited, observed without reaping it (`WNOWAIT`), so its pid, and the
/// process group it leads, stay its own until [`end_and_reap`] reaps it.
pub(crate) fn exited(child: &std::process::Child) -> std::io::Result<bool> {
    // SAFETY: an all-zero siginfo_t is a valid value; waitid only writes into it.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: waits on this process's own child, writing only into `info`.
    let result = unsafe {
        libc::waitid(
            libc::P_PID,
            child.id() as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if result == -1 {
        let err = std::io::Error::last_os_error();
        return match err.kind() {
            std::io::ErrorKind::Interrupted => Ok(false),
            _ => Err(err),
        };
    }
    // With WNOHANG, waitid leaves si_pid 0 while the child is still running.
    // SAFETY: `info` was zeroed and then filled by waitid; si_pid reads its pid field.
    Ok(unsafe { info.si_pid() } != 0)
}

/// Kills everything left in the process group `child` leads, then reaps `child`. The caller must
/// not have reaped it before (watch it with [`exited`], never `try_wait`), whether it has exited
/// or is still running.
pub(crate) fn end_and_reap(
    child: &mut std::process::Child,
) -> std::io::Result<std::process::ExitStatus> {
    // SAFETY: killpg only signals the group the child leads. The leader is unreaped whenever this
    // runs (exited or not), so its pid, and with it the group's id, cannot have been reused by
    // another process.
    unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
    // The leader itself too, should it have moved to another group: still unreaped, so its pid is
    // still its own, and the wait below cannot block.
    let _ = child.kill();
    child.wait()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The state letter in /proc/<pid>/stat, or None once the pid is gone.
    fn state(pid: u32) -> Option<String> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // The command name is in parentheses and may hold spaces; the state follows it.
        let after = &stat[stat.rfind(')')? + 1..];
        after.split_whitespace().next().map(str::to_string)
    }

    #[test]
    fn an_exited_leader_stays_a_zombie_until_its_group_is_ended() {
        let mut command = std::process::Command::new("true");
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command.spawn().unwrap();
        let pid = child.id();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !exited(&child).unwrap() {
            assert!(std::time::Instant::now() < deadline, "never saw it exit");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            state(pid).as_deref(),
            Some("Z"),
            "reaped before the group was ended"
        );
        let status = end_and_reap(&mut child).unwrap();
        assert!(status.success(), "{status}");
        assert_eq!(state(pid), None, "still not reaped");
    }
}
