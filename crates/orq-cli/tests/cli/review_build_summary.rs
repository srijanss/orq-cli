use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use orq_test_support::{write_executable, GitFixture};

use crate::review_report_cli::{commit, Sandbox};
use crate::support::{head_of, path_with, stderr};

fn new_sandbox(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new("orq-summary", tag);
    std::fs::create_dir_all(sandbox.home.join("bin")).unwrap();
    sandbox
}

impl Sandbox {
    /// A fake `claude` that records its arguments and prints `answer`.
    fn fake_claude(&self, body: &str) {
        write_executable(
            &self.home.join("bin/claude"),
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\n{body}\n",
                self.home.join("argv.txt").display()
            ),
        );
    }
}

fn report(sandbox: &Sandbox) -> serde_json::Value {
    let fixture = GitFixture::new();
    let base = head_of(fixture.root());
    std::fs::write(fixture.root().join("a.rs"), "fn a() {}\n").unwrap();
    commit(fixture.root(), "a");
    let out = sandbox
        .build_command("run-1", fixture.root(), "feat", &base)
        .env("PATH", path_with(&[sandbox.home.join("bin")]))
        .env("ORQ_REVIEW_SUMMARY_TIMEOUT_MS", "1500")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let shown = sandbox.orq(&["review", "show", "run-1", "--json"]);
    serde_json::from_slice(&shown.stdout).unwrap()
}

#[test]
fn no_model_is_run_unless_the_config_enables_the_summary() {
    let sandbox = new_sandbox("off");
    sandbox.fake_claude("echo should not run");
    let value = report(&sandbox);
    assert!(value.get("generated_summary").is_none(), "{value}");
    assert!(
        !sandbox.home.join("argv.txt").exists(),
        "claude was started"
    );
}

#[test]
fn an_enabled_summary_is_generated_labelled_and_run_without_tools() {
    let sandbox = new_sandbox("on");
    sandbox.config("[review_summary]\nenabled = true\nmodel = \"haiku\"\n");
    sandbox.fake_claude("echo 'One file changed.'");
    let value = report(&sandbox);
    assert_eq!(value["generated_summary"]["generated"], true, "{value}");
    assert_eq!(value["generated_summary"]["model"], "haiku");
    assert_eq!(value["generated_summary"]["text"], "One file changed.");
    let argv = std::fs::read_to_string(sandbox.home.join("argv.txt")).unwrap();
    assert!(
        argv.contains("--setting-sources") && argv.contains("a.rs"),
        "{argv}"
    );
}

#[test]
fn a_failing_model_or_bad_config_still_builds_the_report_without_a_summary() {
    let sandbox = new_sandbox("fail");
    sandbox.config("[review_summary]\nenabled = true\nmodel = \"haiku\"\n");
    sandbox.fake_claude("exit 3");
    let value = report(&sandbox);
    assert!(value.get("generated_summary").is_none(), "{value}");

    let sandbox = new_sandbox("bad");
    sandbox.config("[review_summary]\nenabled = true\n");
    sandbox.fake_claude("echo nope");
    let value = report(&sandbox);
    assert!(value.get("generated_summary").is_none(), "{value}");
    assert!(
        value["gaps"].to_string().contains("review_summary"),
        "{value}"
    );
}

fn enabled(tag: &str, body: &str) -> (serde_json::Value, std::time::Duration) {
    let sandbox = new_sandbox(tag);
    sandbox.config("[review_summary]\nenabled = true\nmodel = \"haiku\"\n");
    sandbox.fake_claude(body);
    let started = std::time::Instant::now();
    let value = report(&sandbox);
    (value, started.elapsed())
}

#[test]
fn a_descendant_holding_stdout_open_cannot_stall_the_report_past_the_timeout() {
    let (value, took) = enabled("descendant", "sleep 20 &\necho 'late'\nexit 0");
    assert!(took < std::time::Duration::from_secs(15), "took {took:?}");
    assert!(value.get("generated_summary").is_none(), "{value}");
}

#[test]
fn a_session_that_never_finishes_is_dropped_at_the_timeout() {
    let (value, took) = enabled("hang", "sleep 20");
    assert!(took < std::time::Duration::from_secs(15), "took {took:?}");
    assert!(value.get("generated_summary").is_none(), "{value}");
}

#[test]
fn output_past_the_size_limit_is_refused_rather_than_truncated() {
    let (value, _) = enabled("big", "head -c 200000 /dev/zero | tr '\\0' 'x'");
    assert!(value.get("generated_summary").is_none(), "{value}");
}

#[test]
fn a_config_parse_error_does_not_copy_config_text_into_the_report() {
    let sandbox = new_sandbox("secret");
    sandbox.config("token = \"SENTINEL-SECRET-VALUE\nmore = 1\n");
    sandbox.fake_claude("echo nope");
    let value = report(&sandbox);
    assert!(
        !value.to_string().contains("SENTINEL-SECRET-VALUE"),
        "{value}"
    );
}

/// Still running. A killed orphan left as a zombie (state Z), waiting on a reaper outside the
/// test's control, is not.
fn alive(pid: &str) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    // The command name is in parentheses and may hold spaces; the state follows it.
    let state = stat
        .rfind(')')
        .and_then(|end| stat[end + 1..].split_whitespace().next());
    state != Some("Z")
}

#[test]
fn a_timed_out_session_and_its_descendants_are_killed() {
    let sandbox = new_sandbox("cleanup");
    sandbox.config("[review_summary]\nenabled = true\nmodel = \"haiku\"\n");
    let pids = sandbox.home.join("pids.txt");
    sandbox.fake_claude(&format!(
        "sleep 30 &\necho $! > \"{}\"\nsleep 30",
        pids.display()
    ));
    report(&sandbox);
    let pid = std::fs::read_to_string(&pids).unwrap().trim().to_string();
    std::thread::sleep(std::time::Duration::from_millis(300));
    let still = alive(&pid);
    if still {
        let _ = Command::new("kill").arg(&pid).status();
    }
    assert!(!still, "descendant {pid} survived the timeout");
}

#[test]
fn a_session_that_exits_at_once_stays_unreaped_until_its_group_is_killed() {
    let sandbox = new_sandbox("exits");
    sandbox.config("[review_summary]\nenabled = true\nmodel = \"haiku\"\n");
    let states = sandbox.home.join("states.txt");
    let child = sandbox.home.join("child.txt");
    // The session prints its answer and exits at once. A child left in its group watches the
    // session's own /proc entry while it keeps the output open for a while, then lets go of the
    // output and keeps running.
    sandbox.fake_claude(&format!(
        "leader=$$\n\
         (\n\
           i=0\n\
           while [ $i -lt 30 ]; do\n\
             if [ -r /proc/$leader/stat ]; then cut -d' ' -f3 /proc/$leader/stat >> \"{states}\" 2>/dev/null\n\
             else echo gone >> \"{states}\"; fi\n\
             sleep 0.01\n\
             i=$((i+1))\n\
           done\n\
           exec >/dev/null\n\
           exec sleep 30\n\
         ) &\n\
         echo $! > \"{child}\"\n\
         echo 'One file changed.'\n\
         exit 0",
        states = states.display(),
        child = child.display(),
    ));
    let value = report(&sandbox);
    let pid = std::fs::read_to_string(&child).unwrap().trim().to_string();
    std::thread::sleep(std::time::Duration::from_millis(300));
    let still = alive(&pid);
    if still {
        let _ = Command::new("kill").arg(&pid).status();
    }
    assert!(!still, "the session's child {pid} survived it");
    assert_eq!(
        value["generated_summary"]["text"], "One file changed.",
        "{value}"
    );
    let seen = std::fs::read_to_string(&states).unwrap();
    assert!(
        seen.lines().any(|state| state == "Z"),
        "the session never showed as exited: {seen}"
    );
    assert!(
        !seen.lines().any(|state| state == "gone"),
        "the session was reaped while its group still ran: {seen}"
    );
}

#[test]
fn a_duplicate_key_error_does_not_copy_the_key_into_the_report() {
    let sandbox = new_sandbox("dupkey");
    sandbox.config("\"SENTINEL-KEY\" = 1\n\"SENTINEL-KEY\" = 2\n");
    sandbox.fake_claude("echo nope");
    let value = report(&sandbox);
    assert!(!value.to_string().contains("SENTINEL-KEY"), "{value}");
}

#[test]
fn a_program_that_cannot_start_leaves_the_report_without_a_summary() {
    let sandbox = new_sandbox("nospawn");
    sandbox.config("[review_summary]\nenabled = true\nmodel = \"haiku\"\n");
    // Executable bit set but not a runnable program (no interpreter line, bad format).
    let path = sandbox.home.join("bin/claude");
    std::fs::write(&path, [0u8, 1, 2, 3]).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let value = report(&sandbox);
    assert!(value.get("generated_summary").is_none(), "{value}");
}
