//! `orq serve` restarts itself into the installed orq once no run is active: Settings shows the running
//! and installed builds, `orq serve restart --when-idle` (or the web's button) asks for the restart, it
//! waits for active runs, Cancel stops it, `--now` refuses over active runs unless `--force`, a build under
//! `target/` is never re-executed, and the new server audits both versions.
//!
//! The installed orq is a stand-in script named by `ORQ_INSTALLED_BINARY`: asked for `--version` it prints
//! a version; started any other way it writes its arguments down and waits, as a new server would.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TOKEN: &str = "restart-token-0123456789abcdef01234567";
const WAIT: Duration = Duration::from_secs(15);
const INSTALLED_VERSION: &str = "orq 9.9.9 (fffffff 2030-01-01T00:00:00Z)";

/// A fresh root with a repository and a good token file.
struct World {
    root: PathBuf,
    repo: PathBuf,
}

impl World {
    fn new(tag: &str) -> World {
        let root = orq_test_support::process_temp_dir()
            .join(format!("orq-serve-restart-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        assert!(Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["init", "-q", "-b", "main"])
            .output()
            .unwrap()
            .status
            .success());
        let config = root.join("config/orq");
        fs::create_dir_all(&config).unwrap();
        let token = config.join("remote-token");
        fs::write(&token, TOKEN).unwrap();
        fs::set_permissions(&token, fs::Permissions::from_mode(0o600)).unwrap();
        World { root, repo }
    }

    /// A stand-in installed orq, outside any `target/` directory, of the running build: no news to the server.
    fn installed(&self) -> PathBuf {
        self.install(&format!("echo '{}'; exit 0", version_line()))
    }

    /// Puts a stand-in orq at the installed path as an install does, by renaming a new file over it:
    /// asked for `--version` it runs `version` (shell); started any other way it notes its arguments.
    fn install(&self, version: &str) -> PathBuf {
        let dir = self.root.join("bin");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("orq");
        let record = self.root.join("execd");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then {version}; fi\nprintf '%s\\n' \"$@\" > '{}.tmp' && mv '{}.tmp' '{}'\nexec sleep 30\n",
            record.display(),
            record.display(),
            record.display()
        );
        let new = dir.join("orq.new");
        fs::write(&new, script).unwrap();
        fs::set_permissions(&new, fs::Permissions::from_mode(0o755)).unwrap();
        fs::rename(&new, &path).unwrap();
        path
    }

    /// The arguments the installed orq was started with, once it has been.
    fn execd(&self) -> Option<Vec<String>> {
        fs::read_to_string(self.root.join("execd"))
            .ok()
            .map(|text| text.lines().map(String::from).collect())
    }

    fn command(&self, installed: &Path) -> Command {
        self.command_from(Path::new(env!("CARGO_BIN_EXE_orq")), installed)
    }

    /// `binary` run in this world.
    fn command_from(&self, binary: &Path, installed: &Path) -> Command {
        let mut command = orq_test_support::sandboxed_command(binary);
        for (name, dir) in [
            ("XDG_STATE_HOME", "state"),
            ("XDG_DATA_HOME", "data"),
            ("XDG_CONFIG_HOME", "config"),
            ("HOME", "home"),
        ] {
            command.env(name, self.root.join(dir));
        }
        command
            .env("ORQ_INSTALLED_BINARY", installed)
            .env_remove("INVOCATION_ID")
            .env_remove("NOTIFY_SOCKET");
        command
    }

    /// `orq serve restart <args>` as the same user, against this world's servers.
    fn restart(&self, installed: &Path, args: &[&str]) -> Output {
        self.command(installed)
            .arg("serve")
            .arg("restart")
            .args(args)
            .output()
            .unwrap()
    }

    /// Starts `orq serve` and waits, bounded, for its listening line.
    fn serve(&self, installed: &Path) -> Running {
        let mut child = self
            .command(installed)
            .arg("serve")
            .arg("--repo")
            .arg(&self.repo)
            .args(["--listen", "127.0.0.1:0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (stdout, stderr) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        let running = Running {
            child,
            out: Default::default(),
            err: Default::default(),
        };
        collect(stdout, running.out.clone());
        collect(stderr, running.err.clone());
        running.wait_for(
            |out| out.contains("http://127.0.0.1:"),
            "the server did not announce its address",
        );
        running
    }
}

/// A running server that is killed and reaped when the test ends, however it ends.
struct Running {
    child: std::process::Child,
    out: Arc<Mutex<String>>,
    err: Arc<Mutex<String>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn collect(stream: impl std::io::Read + Send + 'static, into: Arc<Mutex<String>>) {
    use std::io::BufRead;
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stream)
            .lines()
            .map_while(Result::ok)
        {
            let mut text = into.lock().unwrap();
            text.push_str(&line);
            text.push('\n');
        }
    });
}

impl Running {
    fn output(&self) -> String {
        format!("{}{}", self.out.lock().unwrap(), self.err.lock().unwrap())
    }

    fn wait_for(&self, done: impl Fn(&str) -> bool, what: &str) {
        let deadline = Instant::now() + WAIT;
        while !done(&self.output()) {
            assert!(Instant::now() < deadline, "{what}: {}", self.output());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The address of the newest listening line.
    fn addr(&self) -> String {
        let out = self.out.lock().unwrap();
        let line = out
            .lines()
            .rfind(|line| line.contains("listening on http://"))
            .unwrap()
            .to_string();
        line.trim().rsplit("http://").next().unwrap().to_string()
    }
}

/// `method path` with the bearer token; the status and the JSON body.
fn send(addr: &str, method: &str, path: &str, body: &str) -> (u16, serde_json::Value) {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect_timeout(&addr.parse().unwrap(), WAIT).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    write!(stream, "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    let status = reply.split(' ').nth(1).unwrap().parse().unwrap();
    let json = reply
        .split_once("\r\n\r\n")
        .map(|(_, body)| serde_json::from_str(body).unwrap_or(serde_json::Value::Null))
        .unwrap_or_default();
    (status, json)
}

fn version_line() -> String {
    let out = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .arg("--version")
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

#[test]
fn the_running_and_installed_builds_appear_in_the_settings() {
    let world = World::new("versions");
    let installed = world.install(&format!("echo '{INSTALLED_VERSION}'; exit 0"));
    // With the setting off, the other build installed stays as it is, for the settings to show.
    fs::write(
        world.root.join("config/orq/config.toml"),
        "restart_on_new_binary = false\n",
    )
    .unwrap();
    let server = world.serve(&installed);
    let (status, body) = send(&server.addr(), "GET", "/api/settings", "");
    assert_eq!(status, 200, "{body}");
    let running = version_line();
    assert!(
        running.contains(env!("CARGO_PKG_VERSION")) && running.contains('('),
        "the build carries a commit and time: {running}"
    );
    let server_info = &body["server"];
    assert_eq!(server_info["running"], running.as_str(), "{body}");
    assert_eq!(server_info["installed"], INSTALLED_VERSION, "{body}");
    assert_eq!(server_info["newer_installed"], true, "{body}");
    assert_eq!(server_info["restart_pending"], false, "{body}");
}

impl World {
    fn state(&self) -> PathBuf {
        self.root.join("state/orq")
    }

    /// A run of this repository's project, `stage.started` and still going.
    fn start_run(&self, run_id: &str) {
        use orq_orchestrator::{RunRecord, RunStore};
        RunStore::new(&self.state())
            .start_run(&RunRecord {
                delivery: Default::default(),
                run_id: run_id.into(),
                project_id: "restart-project".into(),
                feature_id: format!("F-{run_id}"),
                remote: "origin".into(),
                provider: "github".into(),
                target_branch: "main".into(),
                base_sha: "a".repeat(40),
                branch: format!("orq/{run_id}"),
                worktree: self.root.join("worktrees").join(run_id),
                repository: String::new(),
                profiles: Default::default(),
            })
            .unwrap();
        self.append(run_id, "stage.started", serde_json::json!({}));
    }

    fn append(&self, run_id: &str, kind: &str, payload: serde_json::Value) {
        self.append_in(run_id, kind, "gate", payload);
    }

    /// An event of `run_id` in `stage`.
    fn append_in(&self, run_id: &str, kind: &str, stage: &str, payload: serde_json::Value) {
        let store = orq_orchestrator::RunStore::new(&self.state());
        let n = store.events(run_id).unwrap().len();
        store
            .append_event(&orq_orchestrator::Event {
                schema_version: 1,
                event_id: format!("{run_id}-e{n}"),
                run_id: run_id.into(),
                project_id: "restart-project".into(),
                feature_id: format!("F-{run_id}"),
                kind: kind.into(),
                stage: Some(stage.into()),
                attempt: 1,
                occurred_at: format!("2026-01-01T00:00:{n:02}Z"),
                payload,
            })
            .unwrap();
    }

    fn finish_run(&self, run_id: &str) {
        self.append(
            run_id,
            "run.completed",
            serde_json::json!({"ending": "review_ready"}),
        );
    }

    /// Waits, bounded, for the installed orq to have been started.
    fn wait_for_exec(&self, server: &Running) -> Vec<String> {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(args) = self.execd() {
                return args;
            }
            assert!(
                Instant::now() < deadline,
                "the installed orq was never started: {}",
                server.output()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The arguments `serve` started the server with, as a restart passes them on.
    fn serve_args(&self) -> Vec<String> {
        vec![
            "serve".into(),
            "--repo".into(),
            self.repo.display().to_string(),
            "--listen".into(),
            "127.0.0.1:0".into(),
        ]
    }

    /// `orq serve` as systemd would start it from `binary`, in the unit `orq-serve.service`: `INVOCATION_ID` and
    /// `ORQ_SYSTEMD_UNIT` are set, and a stand-in `systemctl` on the PATH notes each call in
    /// [`Self::systemctl_calls`] and answers any query, whatever unit it names, with `answer`, a shell command.
    fn serve_under_systemd(&self, binary: &Path, installed: &Path, answer: &str) -> Running {
        let fake = self.root.join("fakebin");
        fs::create_dir_all(&fake).unwrap();
        let systemctl = fake.join("systemctl");
        let calls = self.root.join("systemctl-calls");
        fs::write(
            &systemctl,
            format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\n{answer}\n",
                calls.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&systemctl, fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!(
            "{}:{}",
            fake.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut command = self.command_from(binary, installed);
        command
            .env("INVOCATION_ID", "0123abcd")
            .env("ORQ_SYSTEMD_UNIT", "orq-serve.service")
            .env("PATH", path);
        let mut child = command
            .arg("serve")
            .arg("--repo")
            .arg(&self.repo)
            .args(["--listen", "127.0.0.1:0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (stdout, stderr) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        let running = Running {
            child,
            out: Default::default(),
            err: Default::default(),
        };
        collect(stdout, running.out.clone());
        collect(stderr, running.err.clone());
        running.wait_for(
            |out| out.contains("http://127.0.0.1:"),
            "the server did not announce its address",
        );
        running
    }

    /// Each call the stand-in `systemctl` of [`Self::serve_under_systemd`] saw, one per line.
    fn systemctl_calls(&self) -> String {
        fs::read_to_string(self.root.join("systemctl-calls")).unwrap_or_default()
    }
}

/// Waits, bounded, for the server to have taken up a restart it was asked for by signal.
fn wait_for_pending(addr: &str) -> serde_json::Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let (status, body) = send(addr, "GET", "/api/settings", "");
        if status == 200 && body["server"]["restart_pending"] == true {
            return body;
        }
        assert!(
            Instant::now() < deadline,
            "the restart never became pending: {body}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn with_no_active_run_a_restart_when_idle_restarts_at_once_into_the_installed_orq_never_a_target_build(
) {
    let world = World::new("idle");
    let installed = world.installed();
    let server = world.serve(&installed);
    let asked = world.restart(&installed, &["--when-idle"]);
    assert!(
        asked.status.success(),
        "{}{}",
        text(&asked.stdout),
        text(&asked.stderr)
    );
    assert!(
        text(&asked.stdout).contains("restart"),
        "{}",
        text(&asked.stdout)
    );
    // The test's orq is a build under target/, so the restart starts the installed one, with the same arguments.
    assert_eq!(world.wait_for_exec(&server), world.serve_args());
}

#[test]
fn a_restart_when_idle_waits_for_an_active_run_and_goes_ahead_once_it_ends() {
    let world = World::new("waits");
    let installed = world.installed();
    world.start_run("run-busy");
    let server = world.serve(&installed);
    let asked = world.restart(&installed, &["--when-idle"]);
    assert!(asked.status.success(), "{}", text(&asked.stderr));
    assert!(
        text(&asked.stdout).contains("waiting for 1 run"),
        "{}",
        text(&asked.stdout)
    );
    let body = wait_for_pending(&server.addr());
    assert_eq!(body["server"]["waiting_for"], 1, "{body}");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(world.execd().is_none(), "restarted over an active run");
    world.finish_run("run-busy");
    assert_eq!(world.wait_for_exec(&server), world.serve_args());
}

/// A run between its gate's failure and its gate fix, its process going on, is still active: a
/// restart waits for it to end.
#[test]
fn a_restart_when_idle_waits_for_a_run_whose_stage_failed_while_its_process_goes_on() {
    let world = World::new("gap");
    let installed = world.installed();
    world.start_run("run-gap");
    world.append(
        "run-gap",
        "run.launched",
        serde_json::json!({"pid": std::process::id()}),
    );
    world.append(
        "run-gap",
        "stage.failed",
        serde_json::json!({"reason": "gate step 1 (cargo) exited with status 100"}),
    );
    let server = world.serve(&installed);
    let asked = world.restart(&installed, &["--when-idle"]);
    assert!(asked.status.success(), "{}", text(&asked.stderr));
    assert!(
        text(&asked.stdout).contains("waiting for 1 run"),
        "{}",
        text(&asked.stdout)
    );
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        world.execd().is_none(),
        "restarted over a run that goes on to fix its failure"
    );
    world.append(
        "run-gap",
        "run.completed",
        serde_json::json!({"ending": "merged"}),
    );
    assert_eq!(world.wait_for_exec(&server), world.serve_args());
}

#[test]
fn cancel_stops_a_pending_restart() {
    let world = World::new("cancel");
    let installed = world.installed();
    world.start_run("run-busy");
    let server = world.serve(&installed);
    assert!(world.restart(&installed, &["--when-idle"]).status.success());
    wait_for_pending(&server.addr());
    let (status, body) = send(&server.addr(), "POST", "/api/server/restart/cancel", "");
    assert_eq!(
        (status, body["cancelled"].clone()),
        (200, serde_json::json!(true)),
        "{body}"
    );
    world.finish_run("run-busy");
    std::thread::sleep(Duration::from_millis(2000));
    assert!(
        world.execd().is_none(),
        "a cancelled restart went ahead: {}",
        server.output()
    );
    let (status, body) = send(&server.addr(), "GET", "/api/settings", "");
    assert_eq!(
        (status, body["server"]["restart_pending"].clone()),
        (200, serde_json::json!(false)),
        "{body}"
    );
}

#[test]
fn an_unforced_now_that_saw_no_run_still_waits_for_a_run_the_server_sees() {
    let world = World::new("now-race");
    let installed = world.installed();
    let server = world.serve(&installed);
    world.start_run("run-late");
    // The CLI looks at a store without the run, as when the run starts between its check and its signal;
    // it sees the same servers.
    let blind = world.root.join("blind");
    fs::create_dir_all(blind.join("orq")).unwrap();
    std::os::unix::fs::symlink(world.state().join("serve"), blind.join("orq/serve")).unwrap();
    let asked = world
        .command(&installed)
        .env("XDG_STATE_HOME", &blind)
        .args(["serve", "restart", "--now"])
        .output()
        .unwrap();
    assert!(
        asked.status.success(),
        "the CLI saw no run: {}",
        text(&asked.stderr)
    );
    let body = wait_for_pending(&server.addr());
    assert_eq!(body["server"]["waiting_for"], 1, "{body}");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        world.execd().is_none(),
        "restarted over a run that started after the CLI looked: {}",
        server.output()
    );
    world.finish_run("run-late");
    assert_eq!(world.wait_for_exec(&server), world.serve_args());
}

#[test]
fn now_is_refused_over_active_runs_and_names_them_unless_forced() {
    let world = World::new("now");
    let installed = world.installed();
    world.start_run("run-busy");
    let server = world.serve(&installed);
    let refused = world.restart(&installed, &["--now"]);
    assert!(!refused.status.success());
    assert!(
        text(&refused.stderr).contains("run-busy"),
        "{}",
        text(&refused.stderr)
    );
    std::thread::sleep(Duration::from_millis(500));
    assert!(world.execd().is_none());
    let forced = world.restart(&installed, &["--now", "--force"]);
    assert!(forced.status.success(), "{}", text(&forced.stderr));
    assert_eq!(world.wait_for_exec(&server), world.serve_args());
}

#[test]
fn a_restart_is_refused_with_the_reason_when_there_is_no_installed_orq_and_serve_runs_from_target()
{
    let world = World::new("no-installed");
    let missing = world.root.join("bin/missing-orq");
    let _server = world.serve(&missing);
    let refused = world.restart(&missing, &["--when-idle"]);
    assert!(!refused.status.success());
    assert!(
        text(&refused.stderr).contains("target/") && text(&refused.stderr).contains("missing-orq"),
        "{}",
        text(&refused.stderr)
    );
}

#[test]
fn a_restart_with_no_server_running_says_so() {
    let world = World::new("none");
    let installed = world.installed();
    let out = world.restart(&installed, &["--when-idle"]);
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("no orq serve is running"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn under_systemd_a_restart_re_executes_the_installed_orq_in_place_whatever_the_units_restart_policy(
) {
    let world = World::new("systemd");
    let installed = world.installed();
    // Even a unit that restarts on exit: its RestartPreventExitStatus= or SuccessExitStatus= could still keep
    // an exit from being restarted, so the server never exits for systemd; exec keeps the pid systemd tracks.
    let mut server = world.serve_under_systemd(
        Path::new(env!("CARGO_BIN_EXE_orq")),
        &installed,
        "echo always",
    );
    let asked = world.restart(&installed, &["--when-idle"]);
    assert!(asked.status.success(), "{}", text(&asked.stderr));
    assert_eq!(
        world.wait_for_exec(&server),
        world.serve_args(),
        "{}",
        server.output()
    );
    assert!(
        server.child.try_wait().unwrap().is_none(),
        "the same process goes on as the installed orq: {}",
        server.output()
    );
    assert_eq!(
        world.systemctl_calls(),
        "",
        "the unit's restart policy plays no part in a restart"
    );
}

#[test]
fn under_systemd_a_systemctl_that_never_answers_holds_up_neither_the_server_nor_its_restart() {
    let world = World::new("systemd-stall");
    let installed = world.installed();
    // serve_under_systemd waits, bounded, for the address, so a server stuck asking systemctl fails here.
    let server = world.serve_under_systemd(
        Path::new(env!("CARGO_BIN_EXE_orq")),
        &installed,
        "sleep 3600",
    );
    let asked = world.restart(&installed, &["--when-idle"]);
    assert!(asked.status.success(), "{}", text(&asked.stderr));
    assert_eq!(
        world.wait_for_exec(&server),
        world.serve_args(),
        "{}",
        server.output()
    );
    // The unit is named and any query stalls, so a lookup of the unit's policy, by name or by cgroup, shows here.
    assert_eq!(
        world.systemctl_calls(),
        "",
        "neither the server nor its restart asks systemctl: {}",
        server.output()
    );
}

#[test]
fn the_new_server_audits_the_restart_with_both_versions() {
    let world = World::new("audit");
    // The installed orq is this build, hard-linked outside target/, so the restart starts a real server.
    let dir = world.root.join("bin");
    fs::create_dir_all(&dir).unwrap();
    let installed = dir.join("orq");
    fs::hard_link(env!("CARGO_BIN_EXE_orq"), &installed)
        .or_else(|_| fs::copy(env!("CARGO_BIN_EXE_orq"), &installed).map(|_| ()))
        .unwrap();
    let server = world.serve(&installed);
    let first = server.addr();
    assert!(world.restart(&installed, &["--when-idle"]).status.success());
    server.wait_for(
        |out| out.matches("listening on http://").count() == 2,
        "the new server did not start",
    );
    assert_ne!(server.addr(), first, "a new server listens");
    let running = version_line();
    let log = fs::read_to_string(world.state().join("remote-actions.jsonl")).unwrap();
    let line: serde_json::Value = log
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|line| line["action"] == "server.restarted")
        .unwrap_or_else(|| panic!("{log}"));
    let reason = line["reason"].as_str().unwrap();
    assert!(
        reason.contains(&format!("from {running}")) && reason.contains(&format!("to {running}")),
        "{reason}"
    );
    let (status, _) = send(&server.addr(), "GET", "/api/settings", "");
    assert_eq!(status, 200);
}

#[test]
fn the_token_alone_cannot_restart_the_server_from_the_web() {
    let world = World::new("web-token");
    let installed = world.installed();
    fs::write(
        world.root.join("config/orq/config.toml"),
        "remote_actions = true\n",
    )
    .unwrap();
    let server = world.serve(&installed);
    let (status, body) = send(&server.addr(), "POST", "/api/server/restart", "");
    assert_eq!(status, 403, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("passkey"),
        "{body}"
    );
    assert!(world.execd().is_none());
}

const NEWER_VERSION: &str = "orq 10.0.0 (eeeeeee 2031-01-01T00:00:00Z)";

#[test]
fn a_new_installed_orq_makes_the_server_restart_when_idle_with_no_one_asking() {
    let world = World::new("new-binary");
    let installed = world.installed();
    world.start_run("run-busy");
    let server = world.serve(&installed);
    // The server keeps the orq installed when it started; a new one installed while it runs is the news.
    std::thread::sleep(Duration::from_millis(1500));
    assert!(world.execd().is_none(), "{}", server.output());
    world.install(&format!("echo '{NEWER_VERSION}'; exit 0"));
    let body = wait_for_pending(&server.addr());
    assert_eq!(body["server"]["waiting_for"], 1, "{body}");
    assert!(world.execd().is_none(), "restarted over an active run");
    world.finish_run("run-busy");
    assert_eq!(world.wait_for_exec(&server), world.serve_args());
}

#[test]
fn another_orq_installed_before_the_server_starts_asks_for_the_restart_with_no_further_change() {
    let world = World::new("installed-at-start");
    let installed = world.install(&format!("echo '{NEWER_VERSION}'; exit 0"));
    world.start_run("run-busy");
    let server = world.serve(&installed);
    // Nothing is installed after the server starts: the orq already there differs from it.
    let body = wait_for_pending(&server.addr());
    assert_eq!(body["server"]["waiting_for"], 1, "{body}");
    assert!(world.execd().is_none(), "restarted over an active run");
    world.finish_run("run-busy");
    assert_eq!(world.wait_for_exec(&server), world.serve_args());
}

/// Waits, bounded, for the dashboard's listing to say `done` of the server's notice; the listing.
fn wait_for_notice(addr: &str, done: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let (status, body) = send(addr, "GET", "/api/projects", "");
        if status == 200 && done(&body["server"]) {
            return body;
        }
        assert!(
            Instant::now() < deadline,
            "the dashboard never showed it: {body}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn an_installed_orq_that_fails_its_version_is_ignored_with_a_warning_on_the_dashboard() {
    let world = World::new("broken-binary");
    let installed = world.installed();
    world.start_run("run-busy");
    let server = world.serve(&installed);
    world.install("echo 'Segmentation fault' >&2; exit 139");
    let body = wait_for_notice(&server.addr(), |server| {
        server["installed_warning"].is_string()
    });
    let warning = body["server"]["installed_warning"].as_str().unwrap();
    assert!(warning.contains("--version"), "{warning}");
    assert!(
        !warning.contains(&world.root.display().to_string()),
        "the warning names no path: {warning}"
    );
    let (_, settings) = send(&server.addr(), "GET", "/api/settings", "");
    assert_eq!(settings["server"]["restart_pending"], false, "{settings}");
    // A good orq installed after it is news again, and clears the warning.
    world.install(&format!("echo '{NEWER_VERSION}'; exit 0"));
    let body = wait_for_pending(&server.addr());
    assert_eq!(body["server"]["waiting_for"], 1, "{body}");
    wait_for_notice(&server.addr(), |server| {
        server["installed_warning"].is_null()
    });
}

#[test]
fn with_restart_on_new_binary_off_a_new_installed_orq_changes_nothing() {
    let world = World::new("setting-off");
    let installed = world.installed();
    fs::write(
        world.root.join("config/orq/config.toml"),
        "restart_on_new_binary = false\n",
    )
    .unwrap();
    let server = world.serve(&installed);
    world.install(&format!("echo '{NEWER_VERSION}'; exit 0"));
    // The server looks about once a second; with no run active a restart would go at once.
    std::thread::sleep(Duration::from_millis(3000));
    assert!(
        world.execd().is_none(),
        "restarted with the setting off: {}",
        server.output()
    );
    let (_, body) = send(&server.addr(), "GET", "/api/settings", "");
    assert_eq!(body["server"]["restart_pending"], false, "{body}");
    assert_eq!(body["server"]["installed"], NEWER_VERSION, "{body}");
}

#[test]
fn a_broken_orq_installed_before_the_server_starts_gives_the_warning_and_no_restart() {
    let world = World::new("broken-at-start");
    let installed = world.install("echo 'Segmentation fault' >&2; exit 139");
    let server = world.serve(&installed);
    let body = wait_for_notice(&server.addr(), |server| {
        server["installed_warning"].is_string()
    });
    let warning = body["server"]["installed_warning"].as_str().unwrap();
    assert!(warning.contains("--version"), "{warning}");
    let (_, settings) = send(&server.addr(), "GET", "/api/settings", "");
    assert_eq!(settings["server"]["restart_pending"], false, "{settings}");
    assert!(world.execd().is_none(), "restarted into a broken orq");
}

/// `git` in `dir`, which must succeed; what it printed.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", text(&out.stderr));
    text(&out.stdout).trim().to_string()
}

/// A merge-local run whose merge git holds once it starts moving a ref; let go when dropped.
struct HeldMerge {
    started: PathBuf,
    release: PathBuf,
}

impl Drop for HeldMerge {
    fn drop(&mut self) {
        let _ = fs::write(&self.release, "");
    }
}

impl HeldMerge {
    /// Waits, bounded, for git to be holding the merge.
    fn wait_until_held(&self) {
        let deadline = Instant::now() + WAIT;
        while !self.started.exists() {
            assert!(Instant::now() < deadline, "the merge never reached git");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl World {
    /// A merge-local run of this repository, one commit ahead of `main` in its own worktree, past its
    /// delivery review as the pipeline leaves it before the merge; and a `reference-transaction` hook
    /// that, once armed, holds the first ref update git prepares (bounded) until the run is let go.
    fn merge_local_run(&self, run_id: &str) -> HeldMerge {
        self.merge_local_run_writing(run_id, "mine.txt")
    }

    /// [`World::merge_local_run`], whose commit writes `file`.
    fn merge_local_run_writing(&self, run_id: &str, file: &str) -> HeldMerge {
        use orq_orchestrator::{RunRecord, RunStore};
        for (key, value) in [
            ("user.name", "t"),
            ("user.email", "t@example.com"),
            ("commit.gpgsign", "false"),
        ] {
            git(&self.repo, &["config", key, value]);
        }
        fs::write(self.repo.join("a.txt"), "a\n").unwrap();
        git(&self.repo, &["add", "."]);
        git(&self.repo, &["commit", "-q", "-m", "base"]);
        let base_sha = git(&self.repo, &["rev-parse", "HEAD"]);
        let worktree = self.root.join("worktrees").join(run_id);
        let branch = format!("orq/{run_id}");
        git(
            &self.repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &branch,
                worktree.to_str().unwrap(),
            ],
        );
        fs::write(worktree.join(file), "mine\n").unwrap();
        git(&worktree, &["add", "."]);
        git(&worktree, &["commit", "-q", "-m", "mine"]);
        let hooks = self.root.join("hooks");
        fs::create_dir_all(&hooks).unwrap();
        let held = HeldMerge {
            started: self.root.join("merge-held"),
            release: self.root.join("merge-release"),
        };
        let arm = self.root.join("merge-armed");
        let hook = hooks.join("reference-transaction");
        fs::write(
            &hook,
            format!(
                "#!/bin/sh\nif [ \"$1\" = prepared ] && [ -e '{arm}' ]; then\n  touch '{started}'\n  n=0\n  while [ ! -e '{release}' ] && [ $n -lt 600 ]; do sleep 0.05; n=$((n+1)); done\nfi\nexit 0\n",
                arm = arm.display(),
                started = held.started.display(),
                release = held.release.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        git(
            &self.repo,
            &["config", "core.hooksPath", hooks.to_str().unwrap()],
        );
        fs::write(&arm, "").unwrap();
        RunStore::new(&self.state())
            .start_run(&RunRecord {
                delivery: orq_core::project_settings::Delivery::MergeLocal,
                run_id: run_id.into(),
                project_id: "restart-project".into(),
                feature_id: format!("F-{run_id}"),
                remote: "origin".into(),
                provider: "github".into(),
                target_branch: "main".into(),
                base_sha,
                branch,
                worktree,
                repository: String::new(),
                profiles: Default::default(),
            })
            .unwrap();
        self.append_in(run_id, "stage.started", "gate", serde_json::json!({}));
        self.append_in(run_id, "stage.completed", "gate", serde_json::json!({}));
        self.append_in(
            run_id,
            "stage.started",
            "delivery_review",
            serde_json::json!({}),
        );
        self.append_in(
            run_id,
            "stage.completed",
            "delivery_review",
            serde_json::json!({}),
        );
        held
    }
}

#[test]
fn past_restart_max_wait_a_restart_waits_for_a_merge_the_merge_local_producer_has_begun() {
    let world = World::new("mid-merge");
    let installed = world.installed();
    fs::write(
        world.root.join("config/orq/config.toml"),
        "restart_max_wait = 0\n",
    )
    .unwrap();
    let held = world.merge_local_run("run-merge");
    let server = world.serve(&installed);
    // The merge as the pipeline makes it, held by git mid-way.
    let store = orq_orchestrator::RunStore::new(&world.state());
    let merging =
        std::thread::spawn(move || orq_orchestrator::merge_into_base(&store, "run-merge"));
    held.wait_until_held();
    assert!(world.restart(&installed, &["--when-idle"]).status.success());
    wait_for_pending(&server.addr());
    holds(&world, &server, "restarted while git was merging");
    drop(held);
    let merged = merging.join().unwrap().unwrap();
    assert!(
        matches!(merged, orq_orchestrator::MergeOutcome::Merged { .. }),
        "{merged:?}"
    );
    world.finish_run("run-merge");
    assert_eq!(world.wait_for_exec(&server), world.serve_args());
}

#[test]
fn past_restart_max_wait_a_restart_waits_while_a_refused_merge_sets_the_checkouts_changes_aside() {
    let world = World::new("mid-set-aside");
    let installed = world.installed();
    fs::write(
        world.root.join("config/orq/config.toml"),
        "restart_max_wait = 0\n",
    )
    .unwrap();
    let held = world.merge_local_run_writing("run-aside", "a.txt");
    // The checkout's own change to the file the run changes refuses the first merge.
    fs::write(world.repo.join("a.txt"), "theirs\n").unwrap();
    let server = world.serve(&installed);
    // The landing as the pipeline makes it, setting the changes aside: git holds their stash.
    let store = orq_orchestrator::RunStore::new(&world.state());
    let landing = std::thread::spawn(move || {
        orq_orchestrator::land_on_target::<()>(
            &store,
            "run-aside",
            true,
            false,
            &mut |_| Ok(None),
            &mut || Ok(None),
        )
    });
    held.wait_until_held();
    assert!(world.restart(&installed, &["--when-idle"]).status.success());
    wait_for_pending(&server.addr());
    holds(
        &world,
        &server,
        "restarted while the checkout's changes were set aside",
    );
    drop(held);
    let landed = landing.join().unwrap().unwrap();
    assert!(
        matches!(landed, orq_orchestrator::Landing::Merged { .. }),
        "{landed:?}"
    );
    world.finish_run("run-aside");
    assert_eq!(world.wait_for_exec(&server), world.serve_args());
}

/// Asserts, after the server has had time to look a few times, that it has not restarted.
fn holds(world: &World, server: &Running, why: &str) {
    std::thread::sleep(Duration::from_millis(1500));
    assert!(world.execd().is_none(), "{why}: {}", server.output());
}

#[test]
fn past_restart_max_wait_a_restart_goes_between_a_runs_gate_merge_and_push_not_during_them() {
    let world = World::new("max-wait");
    let installed = world.installed();
    fs::write(
        world.root.join("config/orq/config.toml"),
        "restart_max_wait = 0\n",
    )
    .unwrap();
    world.start_run("run-long");
    world.append_in("run-long", "stage.started", "verify", serde_json::json!({}));
    let server = world.serve(&installed);
    assert!(world.restart(&installed, &["--when-idle"]).status.success());
    wait_for_pending(&server.addr());
    holds(&world, &server, "restarted during a gate");
    // A passed gate is followed by the merge.
    world.append_in(
        "run-long",
        "stage.completed",
        "verify",
        serde_json::json!({}),
    );
    holds(&world, &server, "restarted between a gate and its merge");
    world.append_in(
        "run-long",
        "merge.completed",
        "merge_local",
        serde_json::json!({}),
    );
    world.append_in("run-long", "stage.started", "push", serde_json::json!({}));
    holds(&world, &server, "restarted during a push");
    world.append_in("run-long", "stage.completed", "push", serde_json::json!({}));
    world.append_in("run-long", "stage.started", "ci", serde_json::json!({}));
    // The run goes on, waiting for its CI: the restart has waited long enough and goes now.
    assert_eq!(world.wait_for_exec(&server), world.serve_args());
}

#[test]
fn the_dashboard_shows_a_pending_restart_since_when_and_the_runs_it_waits_for() {
    let world = World::new("record");
    let installed = world.installed();
    world.start_run("run-busy");
    let server = world.serve(&installed);
    let (_, body) = send(&server.addr(), "GET", "/api/projects", "");
    assert!(body.get("server").is_none(), "nothing pending: {body}");
    assert!(world.restart(&installed, &["--when-idle"]).status.success());
    let body = wait_for_notice(&server.addr(), |server| {
        server["pending_restart"].is_object()
    });
    let pending = &body["server"]["pending_restart"];
    assert_eq!(pending["runs"], serde_json::json!(["run-busy"]), "{body}");
    let since = pending["since"].as_str().unwrap_or_default();
    assert!(
        since.len() == 20 && since.ends_with('Z') && since.as_bytes()[10] == b'T',
        "a UTC time: {body}"
    );
    let (_, body) = send(&server.addr(), "POST", "/api/server/restart/cancel", "");
    assert_eq!(body["cancelled"], true, "{body}");
    let (_, body) = send(&server.addr(), "GET", "/api/projects", "");
    assert!(body.get("server").is_none(), "cancelled: {body}");
    // The served app draws it on the dashboard.
    use std::io::{Read, Write};
    let addr = server.addr();
    let mut stream = std::net::TcpStream::connect_timeout(&addr.parse().unwrap(), WAIT).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    write!(
        stream,
        "GET /app.react.js HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).unwrap();
    let app = String::from_utf8_lossy(&reply);
    for wanted in [
        "data-restart-pending",
        "pending_restart",
        "installed_warning",
    ] {
        assert!(app.contains(wanted), "the served app has no {wanted:?}");
    }
}

#[test]
fn the_served_web_app_offers_the_restart_and_its_pending_state() {
    use std::io::{Read, Write};
    let world = World::new("web-app");
    let installed = world.installed();
    let server = world.serve(&installed);
    let addr = server.addr();
    let mut stream = std::net::TcpStream::connect_timeout(&addr.parse().unwrap(), WAIT).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    write!(
        stream,
        "GET /app.react.js HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).unwrap();
    let app = String::from_utf8_lossy(&reply);
    for wanted in [
        "/api/server/restart",
        "A newer orq is installed",
        "Restart pending: waiting for",
        "orq will restart after this run; start anyway?",
    ] {
        assert!(app.contains(wanted), "the served app has no {wanted:?}");
    }
}
