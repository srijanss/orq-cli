//! The check at the end of `orq project setup` and `orq project new`: orq runs the project's
//! adapter once, as outside-in-tdd does, from the outside-in-tdd-mcp that `mcpctl info` names,
//! and says whether the project's tests run. The fake `mcpctl info` points at a fake install
//! whose `adapters/cargo-adapter/run.sh` prints the JSON result in `FAKE_ADAPTER_RESULT`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use orq_test_support::{write_executable, GitFixture, TempDir};

/// `mcpctl setup --all` writes its config and a scaffolded `.tdd-config.json`; `mcpctl info
/// outside-in-tdd-mcp` describes the install at `$FAKE_TDD_HOME`, or fails with
/// `FAKE_MCPCTL_INFO_FAIL`.
const FAKE_MCPCTL: &str = r#"#!/bin/sh
printf '%s|mcpctl %s\n' "$(pwd)" "$*" >> "$FAKE_CALLS"
case "$1" in
  info)
    if [ -n "$FAKE_MCPCTL_INFO_FAIL" ]; then
      echo "error: $2 is not installed" >&2
      exit 1
    fi
    printf 'name: %s\nversion: 0.9.0\npath: %s\n' "$2" "$FAKE_TDD_HOME"
    ;;
  setup)
    printf '[project]\nname = "repo"\n' > .mcpctl.toml
    printf '{}\n' > .tdd-config.json
    ;;
esac
"#;

/// The adapter: records its call and prints the result it was given. With
/// `FAKE_ADAPTER_ERROR` it prints that on stderr and nothing on stdout and exits 1, as an
/// adapter does when its test runner cannot run at all. With `FAKE_ADAPTER_HANG` it hangs: it
/// starts a `$FAKE_SLEEP` that holds its output open, records that one's pid there, and sleeps.
/// With `FAKE_ADAPTER_LEAVE` it starts a `$FAKE_SLEEP` that holds its stdout and stderr open
/// (only the one `FAKE_ADAPTER_LEAVE_ON` names, when set), records its own pid and that one's
/// there, prints its result and exits at once. With `FAKE_ADAPTER_ESCAPE` it records its pid
/// there and becomes a `$FAKE_PYTHON` that moves itself into orq's process group and sleeps.
/// With `FAKE_ADAPTER_FLOOD` it first prints that many zero bytes on stdout, with `$FAKE_HEAD`.
/// It exits with `FAKE_ADAPTER_EXIT` after printing its result, 0 when unset.
const FAKE_RUN_SH: &str = r#"#!/bin/sh
printf '%s|run.sh %s\n' "$(pwd)" "$*" >> "$FAKE_CALLS"
if [ -n "$FAKE_ADAPTER_FLOOD" ]; then
  "$FAKE_HEAD" -c "$FAKE_ADAPTER_FLOOD" /dev/zero
fi
if [ -n "$FAKE_ADAPTER_HANG" ]; then
  "$FAKE_SLEEP" 60 &
  echo $! > "$FAKE_ADAPTER_HANG"
  "$FAKE_SLEEP" 60
fi
if [ -n "$FAKE_ADAPTER_LEAVE" ]; then
  case "$FAKE_ADAPTER_LEAVE_ON" in
    stdout) "$FAKE_SLEEP" 60 2>/dev/null & ;;
    stderr) "$FAKE_SLEEP" 60 >/dev/null & ;;
    *) "$FAKE_SLEEP" 60 & ;;
  esac
  printf '%s %s\n' "$$" "$!" > "$FAKE_ADAPTER_LEAVE"
  printf '%s\n' "$FAKE_ADAPTER_RESULT"
  exit 0
fi
if [ -n "$FAKE_ADAPTER_ESCAPE" ]; then
  echo $$ > "$FAKE_ADAPTER_ESCAPE"
  exec "$FAKE_PYTHON" -c 'import os, time; os.setpgid(0, os.getpgid(os.getppid())); time.sleep(40)'
fi
if [ -n "$FAKE_ADAPTER_ERROR" ]; then
  printf '%s\n' "$FAKE_ADAPTER_ERROR" >&2
  exit 1
fi
printf '%s\n' "$FAKE_ADAPTER_RESULT"
exit "${FAKE_ADAPTER_EXIT:-0}"
"#;

/// `cargo new --lib <name>` makes the crate and its git repository; `cargo generate-lockfile`
/// writes `Cargo.lock`.
const FAKE_CARGO: &str = r#"#!/bin/sh
printf '%s|cargo %s\n' "$(pwd)" "$*" >> "$FAKE_CALLS"
case "$1" in
  new)
    mkdir -p "$3/src"
    printf '[package]\nname = "%s"\nversion = "0.1.0"\nedition = "2021"\n' "$3" > "$3/Cargo.toml"
    printf 'pub fn add(left: u64, right: u64) -> u64 {\n    left + right\n}\n' > "$3/src/lib.rs"
    printf '/target\n' > "$3/.gitignore"
    git init -q "$3"
    ;;
  generate-lockfile)
    printf 'version = 4\n' > Cargo.lock
    ;;
esac
"#;

/// A PATH of fake tools (with the real git and mkdir), a fake outside-in-tdd-mcp install, and
/// the file every fake's calls go to.
struct Fixture {
    bin: TempDir,
    tdd_home: TempDir,
    calls: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let bin = TempDir::new("orq-check-bin");
        let tdd_home = TempDir::new("orq-check-tdd");
        let calls = bin.join("calls.log");
        fs::write(&calls, "").unwrap();
        for program in ["git", "mkdir"] {
            write_executable(
                &bin.join(program),
                &format!(
                    "#!/bin/sh\nexec '{}' \"$@\"\n",
                    real_program(program).display()
                ),
            );
        }
        write_executable(&bin.join("mcpctl"), FAKE_MCPCTL);
        write_executable(&bin.join("cargo"), FAKE_CARGO);
        for tool in ["uv", "node", "npm"] {
            write_executable(&bin.join(tool), "#!/bin/sh\n");
        }
        let adapter = tdd_home.join("adapters").join("cargo-adapter");
        fs::create_dir_all(&adapter).unwrap();
        write_executable(&adapter.join("run.sh"), FAKE_RUN_SH);
        Fixture {
            bin,
            tdd_home,
            calls,
        }
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(&self.calls)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn adapter_calls(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter(|call| call.contains("|run.sh "))
            .collect()
    }

    /// Runs `orq <args>` with the adapter printing `result`.
    fn orq(&self, args: &[&str], result: &str) -> Output {
        self.orq_with(args, result, &[])
    }

    fn orq_with(&self, args: &[&str], result: &str, env: &[(&str, &str)]) -> Output {
        self.command(args, result, env).output().unwrap()
    }

    /// `orq <args>` as `orq_with` runs it, not yet started.
    fn command(&self, args: &[&str], result: &str, env: &[(&str, &str)]) -> Command {
        let mut command = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"));
        command
            .args(args)
            .env("PATH", self.bin.path())
            .env("FAKE_CALLS", &self.calls)
            .env("FAKE_TDD_HOME", self.tdd_home.path())
            .env("FAKE_ADAPTER_RESULT", result)
            // `project new` commits: git stays away from the developer's config.
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .stdin(std::process::Stdio::null());
        for (name, value) in env {
            command.env(name, value);
        }
        command
    }

    /// A Rust repository, set up with `orq project setup --yes` and the adapter printing `result`.
    fn setup(&self, extra: &[&str], result: &str) -> (GitFixture, Output) {
        self.setup_with(extra, result, &[])
    }

    fn setup_with(
        &self,
        extra: &[&str],
        result: &str,
        env: &[(&str, &str)],
    ) -> (GitFixture, Output) {
        let repo = GitFixture::new();
        fs::write(
            repo.root().join("Cargo.toml"),
            "[package]\nname = \"repo\"\n",
        )
        .unwrap();
        let root = repo.root().display().to_string();
        let mut args = vec!["project", "setup", "--repo", root.as_str(), "--yes"];
        args.extend(extra);
        let out = self.orq_with(&args, result, env);
        (repo, out)
    }

    /// `orq project new demo --language rust --yes` in a new parent folder, with the adapter
    /// printing `result`; the parent and the project's path.
    fn new_project(&self, extra: &[&str], result: &str) -> (TempDir, PathBuf, Output) {
        let parent = TempDir::new("orq-check-parent");
        let dir = canonical(parent.path());
        let mut args = vec![
            "project",
            "new",
            "demo",
            "--dir",
            dir.as_str(),
            "--language",
            "rust",
            "--yes",
        ];
        args.extend(extra);
        let out = self.orq(&args, result);
        let project = Path::new(&dir).join("demo");
        (parent, project, out)
    }
}

fn real_program(name: &str) -> PathBuf {
    let path = std::env::var_os("PATH").expect("PATH is set");
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| panic!("{name} is not on PATH"))
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn result(passed: u64, failed: u64, failures: serde_json::Value) -> String {
    serde_json::json!({
        "passed": passed,
        "failed": failed,
        "duration_ms": 12,
        "failures": failures,
        "raw_output": "",
    })
    .to_string()
}

fn canonical(path: &Path) -> String {
    path.canonicalize().unwrap().display().to_string()
}

#[test]
fn a_setup_whose_adapter_passes_three_tests_says_ready() {
    let fixture = Fixture::new();

    let (repo, out) = fixture.setup(&[], &result(3, 0, serde_json::json!([])));

    assert!(out.status.success(), "orq failed: {}", text(&out));
    let root = canonical(repo.root());
    assert_eq!(
        fixture.adapter_calls(),
        vec![format!("{root}|run.sh tests/ {root}")],
        "the adapter runs once, on the test folder, in the repository"
    );
    let out = text(&out);
    assert!(
        out.contains("ready: 3 tests passed through cargo-adapter"),
        "{out}"
    );
}

#[test]
fn a_setup_whose_adapter_finds_no_tests_notes_it_and_succeeds() {
    let fixture = Fixture::new();

    let (_repo, out) = fixture.setup(&[], &result(0, 0, serde_json::json!([])));

    assert!(out.status.success(), "orq failed: {}", text(&out));
    assert_eq!(fixture.adapter_calls().len(), 1);
    let out = text(&out);
    assert!(out.contains("set up, no tests found under tests/"), "{out}");
    assert!(!out.contains("ready:"), "{out}");
}

#[test]
fn a_setup_whose_adapter_fails_a_test_names_it_and_fails_keeping_its_files() {
    let fixture = Fixture::new();
    let failures = serde_json::json!([
        {"name": "smoke::the_library_adds", "message": "assertion failed: add(2, 2) == 4"},
        {"name": "smoke::second", "message": "second failure"},
    ]);

    let (repo, out) = fixture.setup(&[], &result(2, 2, failures));

    assert!(!out.status.success(), "orq succeeded: {}", text(&out));
    let out = text(&out);
    assert!(out.contains("smoke::the_library_adds"), "{out}");
    assert!(out.contains("assertion failed: add(2, 2) == 4"), "{out}");
    assert!(
        !out.contains("second failure"),
        "only the first failure: {out}"
    );
    assert!(!out.contains("ready:"), "{out}");
    for kept in [
        ".tdd-config.json",
        ".tdd-features.json",
        ".gitignore",
        ".mcpctl.toml",
    ] {
        assert!(repo.root().join(kept).is_file(), "{kept} is kept");
    }
}

#[test]
fn a_failures_message_is_shown_with_secrets_redacted_and_cut_short() {
    let fixture = Fixture::new();
    let secret = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let message = format!(
        "token {secret} rejected\n{}END-OF-MESSAGE",
        "x".repeat(5000)
    );
    let failures = serde_json::json!([{"name": "smoke::auth", "message": message}]);

    let (_repo, out) = fixture.setup(&[], &result(0, 1, failures));

    assert!(!out.status.success(), "orq succeeded: {}", text(&out));
    let out = text(&out);
    assert!(out.contains("smoke::auth"), "{out}");
    assert!(out.contains("rejected"), "{out}");
    assert!(!out.contains(secret), "the token is redacted: {out}");
    assert!(out.contains("[REDACTED]"), "{out}");
    assert!(
        !out.contains("END-OF-MESSAGE"),
        "the message is capped: {out}"
    );
    assert!(
        out.len() < 2000,
        "the message is capped: {} bytes",
        out.len()
    );
}

#[test]
fn an_adapter_that_cannot_run_its_tests_fails_the_setup_with_its_last_line() {
    let fixture = Fixture::new();
    let error = "pytest-adapter: pytest produced no JSON report.\n\
                 error: unrecognized arguments: --json-report";

    let (repo, out) = fixture.setup_with(&[], "", &[("FAKE_ADAPTER_ERROR", error)]);

    assert!(!out.status.success(), "orq succeeded: {}", text(&out));
    let out = text(&out);
    assert!(out.contains("cargo-adapter"), "{out}");
    assert!(
        out.contains("error: unrecognized arguments: --json-report"),
        "{out}"
    );
    assert!(!out.contains("ready:"), "{out}");
    assert!(
        repo.root().join(".tdd-config.json").is_file(),
        "the setup is kept"
    );
}

#[test]
fn a_failures_terminal_escapes_are_shown_escaped_never_raw() {
    let fixture = Fixture::new();
    let failures = serde_json::json!([{
        "name": "smoke::\u{1b}[2Jcleared",
        "message": "\u{1b}]0;spoofed title\u{7}\u{1b}[32mready: 9 tests passed\u{1b}[0m\r",
    }]);

    let (_repo, out) = fixture.setup(&[], &result(0, 1, failures));

    assert!(!out.status.success(), "orq succeeded: {}", text(&out));
    for (stream, bytes) in [("stdout", &out.stdout), ("stderr", &out.stderr)] {
        for raw in [0x1b_u8, 0x07, b'\r'] {
            assert!(
                !bytes.contains(&raw),
                "{stream} carries the raw byte {raw:#04x}: {:?}",
                String::from_utf8_lossy(bytes)
            );
        }
    }
    let said = text(&out);
    assert!(said.contains("smoke::\\u{1b}[2Jcleared"), "{said}");
    assert!(said.contains("\\u{1b}]0;spoofed title\\u{7}"), "{said}");
}

#[test]
fn a_result_that_is_not_a_sound_pass_fails_the_setup_keeping_its_files() {
    let passing = result(3, 0, serde_json::json!([]));
    let cases: [(&str, String, &str, &str); 6] = [
        (
            "not JSON",
            "collected 3 items".into(),
            "0",
            "could not run the tests",
        ),
        (
            "cut short",
            r#"{"passed": 3, "failed": 0, "durat"#.into(),
            "0",
            "could not run the tests",
        ),
        (
            "no passed count",
            r#"{"failed": 0}"#.into(),
            "0",
            "run failed",
        ),
        (
            "a passed count as text",
            r#"{"passed": "3", "failed": 0}"#.into(),
            "0",
            "run failed",
        ),
        (
            "a negative passed count",
            r#"{"passed": -1, "failed": 0}"#.into(),
            "0",
            "run failed",
        ),
        (
            "a pass with a failing exit",
            passing.clone(),
            "1",
            "could not run the tests",
        ),
    ];
    for (case, printed, exit, said_part) in cases {
        let fixture = Fixture::new();

        let (repo, out) = fixture.setup_with(&[], &printed, &[("FAKE_ADAPTER_EXIT", exit)]);

        assert!(
            !out.status.success(),
            "{case}: orq succeeded: {}",
            text(&out)
        );
        let said = text(&out);
        assert!(said.contains("cargo-adapter"), "{case}: {said}");
        assert!(said.contains(said_part), "{case}: {said}");
        assert!(!said.contains("ready:"), "{case}: {said}");
        assert!(!said.contains("no tests found"), "{case}: {said}");
        for kept in [".tdd-config.json", ".tdd-features.json", ".mcpctl.toml"] {
            assert!(repo.root().join(kept).is_file(), "{case}: {kept} is kept");
        }
    }
}

#[test]
fn a_failing_mcpctl_info_fails_the_setup_with_its_last_line() {
    let fixture = Fixture::new();

    let (repo, out) = fixture.setup_with(
        &[],
        &result(3, 0, serde_json::json!([])),
        &[("FAKE_MCPCTL_INFO_FAIL", "1")],
    );

    assert!(!out.status.success(), "orq succeeded: {}", text(&out));
    assert_eq!(fixture.adapter_calls(), Vec::<String>::new());
    let out = text(&out);
    assert!(
        out.contains("error: outside-in-tdd-mcp is not installed"),
        "{out}"
    );
    assert!(
        repo.root().join(".tdd-config.json").is_file(),
        "the setup is kept"
    );
}

#[test]
fn an_install_without_the_adapter_fails_the_setup_naming_what_is_missing() {
    let fixture = Fixture::new();
    let empty = TempDir::new("orq-check-empty-tdd");
    let empty_path = empty.path().display().to_string();

    let (repo, out) = fixture.setup_with(
        &[],
        &result(3, 0, serde_json::json!([])),
        &[("FAKE_TDD_HOME", empty_path.as_str())],
    );

    assert!(!out.status.success(), "orq succeeded: {}", text(&out));
    assert_eq!(fixture.adapter_calls(), Vec::<String>::new());
    let out = text(&out);
    assert!(out.contains("adapters/cargo-adapter/run.sh"), "{out}");
    assert!(!out.contains("ready:"), "{out}");
    assert!(
        repo.root().join(".tdd-config.json").is_file(),
        "the setup is kept"
    );
}

#[test]
fn an_adapter_name_that_is_a_path_is_refused_without_running_anything() {
    let fixture = Fixture::new();
    let repo = GitFixture::new();
    fs::write(
        repo.root().join("Cargo.toml"),
        "[package]\nname = \"repo\"\n",
    )
    .unwrap();
    // `adapters/../adapters/cargo-adapter/run.sh` is the fake adapter itself.
    fs::write(
        repo.root().join(".tdd-config.json"),
        "{\"adapter\": \"../adapters/cargo-adapter\"}\n",
    )
    .unwrap();
    let root = repo.root().display().to_string();

    let out = fixture.orq(
        &["project", "setup", "--repo", root.as_str(), "--yes"],
        &result(3, 0, serde_json::json!([])),
    );

    assert!(!out.status.success(), "orq succeeded: {}", text(&out));
    assert_eq!(fixture.adapter_calls(), Vec::<String>::new());
    let out = text(&out);
    assert!(out.contains("../adapters/cargo-adapter"), "{out}");
    assert!(!out.contains("ready:"), "{out}");
}

#[test]
fn an_adapter_that_hangs_is_stopped_at_the_projects_time_limit_with_all_it_started() {
    let fixture = Fixture::new();
    let repo = GitFixture::new();
    fs::write(
        repo.root().join("Cargo.toml"),
        "[package]\nname = \"repo\"\n",
    )
    .unwrap();
    fs::write(
        repo.root().join(".tdd-config.json"),
        "{\"maxAdapterTimeoutSeconds\": 1}\n",
    )
    .unwrap();
    let root = repo.root().display().to_string();
    let pid_file = fixture.bin.join("hung.pid");
    let sleep = real_program("sleep").display().to_string();
    let started = std::time::Instant::now();

    let out = fixture.orq_with(
        &["project", "setup", "--repo", root.as_str(), "--yes"],
        &result(3, 0, serde_json::json!([])),
        &[
            ("FAKE_ADAPTER_HANG", pid_file.to_str().unwrap()),
            ("FAKE_SLEEP", sleep.as_str()),
        ],
    );

    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "the check stopped at its limit, not when the adapter's sleeps ended: {:?}",
        started.elapsed()
    );
    assert!(!out.status.success(), "orq succeeded: {}", text(&out));
    let said = text(&out);
    assert!(
        said.contains("the cargo-adapter adapter did not finish within 1 seconds"),
        "{said}"
    );
    assert!(said.contains("maxAdapterTimeoutSeconds"), "{said}");
    assert!(!said.contains("ready:"), "{said}");
    assert!(
        repo.root().join(".tdd-features.json").is_file(),
        "the setup is kept"
    );
    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_string();
    let gone = (0..100).any(|_| {
        let ended = matches!(process_state(&pid), None | Some('Z'));
        if !ended {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        ended
    });
    assert!(gone, "what the adapter started is stopped too (pid {pid})");
}

/// The state letter of process `pid` from `/proc/<pid>/stat` (`Z` for one exited but not yet
/// reaped), or `None` once it is gone.
fn process_state(pid: &str) -> Option<char> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit(')').next()?.trim_start().chars().next()
}

#[test]
fn an_adapter_that_exits_is_kept_unreaped_until_all_it_started_is_stopped() {
    let fixture = Fixture::new();
    let repo = GitFixture::new();
    fs::write(
        repo.root().join("Cargo.toml"),
        "[package]\nname = \"repo\"\n",
    )
    .unwrap();
    fs::write(
        repo.root().join(".tdd-config.json"),
        "{\"maxAdapterTimeoutSeconds\": 3}\n",
    )
    .unwrap();
    let root = repo.root().display().to_string();
    let pid_file = fixture.bin.join("left.pids");
    let sleep = real_program("sleep").display().to_string();

    let orq = fixture
        .command(
            &["project", "setup", "--repo", root.as_str(), "--yes"],
            &result(3, 0, serde_json::json!([])),
            &[
                ("FAKE_ADAPTER_LEAVE", pid_file.to_str().unwrap()),
                ("FAKE_SLEEP", sleep.as_str()),
            ],
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pids = (0..400)
        .find_map(|_| {
            let pids = fs::read_to_string(&pid_file).unwrap_or_default();
            if pids.ends_with('\n') {
                return Some(pids);
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
            None
        })
        .expect("the adapter ran");
    let (adapter, left) = pids.trim().split_once(' ').unwrap();
    // Long after the adapter exited, while what it left still holds its output open.
    std::thread::sleep(std::time::Duration::from_secs(1));
    let adapter_state = process_state(adapter);
    let out = orq.wait_with_output().unwrap();

    assert_eq!(
        adapter_state,
        Some('Z'),
        "the exited adapter stays unreaped, so its process group stays orq's, until orq stops \
         that group: {}",
        text(&out)
    );
    assert!(!out.status.success(), "orq succeeded: {}", text(&out));
    let gone = (0..100).any(|_| {
        let ended = matches!(process_state(left), None | Some('Z'));
        if !ended {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        ended
    });
    assert!(gone, "what the adapter left is stopped (pid {left})");
    assert_eq!(
        process_state(adapter),
        None,
        "the adapter is reaped in the end"
    );
}

#[test]
fn an_adapter_that_exits_leaving_its_output_held_open_is_stopped_at_the_time_limit() {
    for held in ["stdout", "stderr"] {
        let fixture = Fixture::new();
        let repo = GitFixture::new();
        fs::write(
            repo.root().join("Cargo.toml"),
            "[package]\nname = \"repo\"\n",
        )
        .unwrap();
        fs::write(
            repo.root().join(".tdd-config.json"),
            "{\"maxAdapterTimeoutSeconds\": 1}\n",
        )
        .unwrap();
        let root = repo.root().display().to_string();
        let pid_file = fixture.bin.join("left.pids");
        let sleep = real_program("sleep").display().to_string();
        let started = std::time::Instant::now();

        let out = fixture.orq_with(
            &["project", "setup", "--repo", root.as_str(), "--yes"],
            &result(3, 0, serde_json::json!([])),
            &[
                ("FAKE_ADAPTER_LEAVE", pid_file.to_str().unwrap()),
                ("FAKE_ADAPTER_LEAVE_ON", held),
                ("FAKE_SLEEP", sleep.as_str()),
            ],
        );

        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "with its {held} held, the check stopped at its limit, not when what the adapter \
             left ended: {:?}",
            started.elapsed()
        );
        assert!(!out.status.success(), "orq succeeded: {}", text(&out));
        let said = text(&out);
        assert!(
            said.contains("the cargo-adapter adapter did not finish within 1 seconds"),
            "{held}: {said}"
        );
        assert!(!said.contains("ready:"), "{held}: {said}");
        assert!(
            repo.root().join(".tdd-features.json").is_file(),
            "the setup is kept"
        );
        let pids = fs::read_to_string(&pid_file).unwrap();
        let (_, left) = pids.trim().split_once(' ').unwrap();
        let gone = (0..100).any(|_| {
            let ended = matches!(process_state(left), None | Some('Z'));
            if !ended {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            ended
        });
        assert!(
            gone,
            "what the adapter left holding {held} is stopped (pid {left})"
        );
    }
}

#[test]
fn an_adapter_that_leaves_its_process_group_is_still_stopped_at_the_time_limit() {
    let fixture = Fixture::new();
    let repo = GitFixture::new();
    fs::write(
        repo.root().join("Cargo.toml"),
        "[package]\nname = \"repo\"\n",
    )
    .unwrap();
    fs::write(
        repo.root().join(".tdd-config.json"),
        "{\"maxAdapterTimeoutSeconds\": 1}\n",
    )
    .unwrap();
    let root = repo.root().display().to_string();
    let pid_file = fixture.bin.join("escaped.pid");
    let python = real_program("python3").display().to_string();
    let started = std::time::Instant::now();

    let out = fixture.orq_with(
        &["project", "setup", "--repo", root.as_str(), "--yes"],
        &result(3, 0, serde_json::json!([])),
        &[
            ("FAKE_ADAPTER_ESCAPE", pid_file.to_str().unwrap()),
            ("FAKE_PYTHON", python.as_str()),
        ],
    );

    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "the check stopped the adapter at its limit, though it left its process group: {:?}",
        started.elapsed()
    );
    assert!(!out.status.success(), "orq succeeded: {}", text(&out));
    let said = text(&out);
    assert!(
        said.contains("the cargo-adapter adapter did not finish within 1 seconds"),
        "{said}"
    );
    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_string();
    assert_eq!(
        process_state(&pid),
        None,
        "the adapter is stopped and reaped"
    );
}

#[test]
fn a_time_limit_too_large_to_keep_is_refused_without_running_the_adapter() {
    let fixture = Fixture::new();
    let repo = GitFixture::new();
    fs::write(
        repo.root().join("Cargo.toml"),
        "[package]\nname = \"repo\"\n",
    )
    .unwrap();
    fs::write(
        repo.root().join(".tdd-config.json"),
        format!("{{\"maxAdapterTimeoutSeconds\": {}}}\n", u64::MAX),
    )
    .unwrap();
    let root = repo.root().display().to_string();

    let out = fixture.orq(
        &["project", "setup", "--repo", root.as_str(), "--yes"],
        &result(3, 0, serde_json::json!([])),
    );

    assert!(!out.status.success(), "orq succeeded: {}", text(&out));
    let said = text(&out);
    assert!(!said.contains("panicked"), "{said}");
    assert!(
        said.contains(&format!(
            "maxAdapterTimeoutSeconds {} in .tdd-config.json is too large",
            u64::MAX
        )),
        "{said}"
    );
    assert!(!said.contains("ready:"), "{said}");
    assert_eq!(fixture.adapter_calls(), Vec::<String>::new());
    assert!(
        repo.root().join(".tdd-features.json").is_file(),
        "the setup is kept"
    );
}

#[test]
fn an_adapter_that_prints_more_than_the_result_limit_fails_the_setup_saying_so() {
    let fixture = Fixture::new();
    let head = real_program("head").display().to_string();
    let flood = (17 * 1024 * 1024).to_string();

    let (repo, out) = fixture.setup_with(
        &[],
        &result(3, 0, serde_json::json!([])),
        &[
            ("FAKE_ADAPTER_FLOOD", flood.as_str()),
            ("FAKE_HEAD", head.as_str()),
        ],
    );

    assert!(!out.status.success(), "orq succeeded: {}", text(&out));
    let said = text(&out);
    assert!(said.len() < 2000, "orq said {} bytes", said.len());
    assert!(
        said.contains("the cargo-adapter adapter printed more than 16 MiB"),
        "{said}"
    );
    assert!(!said.contains("ready:"), "{said}");
    assert!(
        repo.root().join(".tdd-features.json").is_file(),
        "the setup is kept"
    );
}

#[test]
fn no_check_sets_up_without_calling_mcpctl_info_or_the_adapter() {
    let fixture = Fixture::new();

    let (_repo, out) = fixture.setup(&["--no-check"], &result(0, 1, serde_json::json!([])));

    assert!(out.status.success(), "orq failed: {}", text(&out));
    assert_eq!(fixture.adapter_calls(), Vec::<String>::new());
    assert!(
        !fixture
            .calls()
            .iter()
            .any(|call| call.contains("mcpctl info")),
        "{:?}",
        fixture.calls()
    );
    let out = text(&out);
    assert!(!out.contains("ready:"), "{out}");
    assert!(!out.contains("no tests found"), "{out}");
}

#[test]
fn a_new_project_whose_starter_test_passes_says_ready() {
    let fixture = Fixture::new();

    let (_parent, project, out) = fixture.new_project(&[], &result(1, 0, serde_json::json!([])));

    assert!(out.status.success(), "orq failed: {}", text(&out));
    let project = project.display().to_string();
    assert_eq!(
        fixture.adapter_calls(),
        vec![format!("{project}|run.sh tests/ {project}")]
    );
    let out = text(&out);
    assert!(
        out.contains("ready: 1 tests passed through cargo-adapter"),
        "{out}"
    );
}

#[test]
fn a_new_project_whose_adapter_finds_no_tests_fails_keeping_the_project() {
    let fixture = Fixture::new();

    let (_parent, project, out) = fixture.new_project(&[], &result(0, 0, serde_json::json!([])));

    assert!(!out.status.success(), "orq succeeded: {}", text(&out));
    let out = text(&out);
    assert!(out.contains("no tests found under tests/"), "{out}");
    assert!(!out.contains("ready:"), "{out}");
    assert!(
        project.join("tests/smoke.rs").is_file(),
        "the starter is kept"
    );
    assert!(
        project.join(".tdd-config.json").is_file(),
        "the setup is kept"
    );
}

#[test]
fn no_check_makes_a_new_project_without_calling_mcpctl_info_or_the_adapter() {
    let fixture = Fixture::new();

    let (_parent, _project, out) =
        fixture.new_project(&["--no-check"], &result(0, 0, serde_json::json!([])));

    assert!(out.status.success(), "orq failed: {}", text(&out));
    assert_eq!(fixture.adapter_calls(), Vec::<String>::new());
    assert!(
        !fixture
            .calls()
            .iter()
            .any(|call| call.contains("mcpctl info")),
        "{:?}",
        fixture.calls()
    );
}
