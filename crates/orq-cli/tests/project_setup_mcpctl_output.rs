//! `orq project setup --repo <path>` keeps only the tail of what `mcpctl setup --all` prints: a
//! `mcpctl` that prints a lot does not grow setup's memory, nor stall it, and a failure still
//! reports the last line.

use std::fs;
use std::path::Path;
use std::process::Output;

use orq_test_support::{write_executable, GitFixture, TempDir};

/// A fake `mcpctl` that writes its config and lock, then prints `$FAKE_MCPCTL_STDOUT_BYTES` bytes
/// of lines to stdout and `$FAKE_MCPCTL_STDERR_BYTES` to stderr, then `$FAKE_MCPCTL_LAST` (when
/// set) to stderr, records the peak resident memory of its parent (setup) in `$FAKE_MCPCTL_HWM`,
/// and exits with `$FAKE_MCPCTL_EXIT`.
const FAKE_MCPCTL: &str = r#"#!/bin/sh
printf '[project]\nname = "repo"\n' > .mcpctl.toml
printf 'version = 1\n\n[[mcp]]\nname = "outside-in-tdd-mcp"\nversion = "0.9.0"\n' > .mcpctl.lock
LINE='xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx'
if [ -n "$FAKE_MCPCTL_STDOUT_BYTES" ]; then
  yes "$LINE" | head -c "$FAKE_MCPCTL_STDOUT_BYTES"
fi
if [ -n "$FAKE_MCPCTL_STDERR_BYTES" ]; then
  yes "$LINE" | head -c "$FAKE_MCPCTL_STDERR_BYTES" >&2
fi
if [ -n "$FAKE_MCPCTL_LAST" ]; then
  printf '\n%s\n' "$FAKE_MCPCTL_LAST" >&2
fi
grep VmHWM "/proc/$PPID/status" > "$FAKE_MCPCTL_HWM"
exit "${FAKE_MCPCTL_EXIT:-0}"
"#;

/// A recording-free stand-in for a language tool.
const FAKE_TOOL: &str = "#!/bin/sh\nexit 0\n";

const MIB: u64 = 1024 * 1024;

struct Setup {
    repo: GitFixture,
    bin: TempDir,
    scratch: TempDir,
}

impl Setup {
    fn new() -> Self {
        let repo = GitFixture::new();
        let bin = TempDir::new("orq-mcpctl-output-bin");
        let scratch = TempDir::new("orq-mcpctl-output-scratch");
        // `git` for setup, the rest for the fake mcpctl: nothing else is on its PATH.
        for program in ["git", "yes", "head", "grep"] {
            let real = real_program(program);
            write_executable(
                &bin.join(program),
                &format!("#!/bin/sh\nexec '{}' \"$@\"\n", real.display()),
            );
        }
        write_executable(&bin.join("mcpctl"), FAKE_MCPCTL);
        for tool in ["cargo", "uv", "node", "npm"] {
            write_executable(&bin.join(tool), FAKE_TOOL);
        }
        let setup = Setup { repo, bin, scratch };
        fs::write(
            setup.root().join("Cargo.toml"),
            "[package]\nname = \"repo\"\n",
        )
        .unwrap();
        setup
    }

    fn root(&self) -> &Path {
        self.repo.root()
    }

    fn exists(&self, name: &str) -> bool {
        self.root().join(name).exists()
    }

    /// Runs setup with the fake mcpctl set by `env`; returns its output and the peak resident
    /// memory (kB) setup had when the fake finished printing: read from `/proc`, so only on Linux,
    /// where a missing reading is a failure; elsewhere it is `None`.
    fn run(&self, env: &[(&str, String)]) -> (Output, Option<u64>) {
        let hwm = self.scratch.join("hwm");
        let mut command = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"));
        command
            .args(["project", "setup", "--no-check", "--yes", "--repo"])
            .arg(self.root())
            .env("PATH", self.bin.path())
            .env("FAKE_MCPCTL_HWM", &hwm)
            .stdin(std::process::Stdio::null());
        for (name, value) in env {
            command.env(name, value);
        }
        let output = output_within(&mut command, &self.scratch, DEADLINE);
        let kb = fs::read_to_string(&hwm)
            .unwrap_or_default()
            .split_whitespace()
            .nth(1)
            .and_then(|number| number.parse::<u64>().ok());
        assert!(
            kb.is_some() || !cfg!(target_os = "linux"),
            "the fake mcpctl did not record memory: {}",
            text(&output)
        );
        (output, kb)
    }
}

/// Long enough for setup and a fake mcpctl printing 100 MiB, short enough that a setup that stops
/// draining a pipe fails the test instead of hanging it.
const DEADLINE: std::time::Duration = std::time::Duration::from_secs(120);

/// Runs `command` to its end, or kills it and fails the test when it takes longer than `deadline`.
/// Its output goes to files in `scratch`, so nothing here can stall on a full pipe.
fn output_within(
    command: &mut std::process::Command,
    scratch: &TempDir,
    deadline: std::time::Duration,
) -> Output {
    let stdout_path = scratch.join("orq-stdout");
    let stderr_path = scratch.join("orq-stderr");
    let mut child = command
        .stdout(fs::File::create(&stdout_path).unwrap())
        .stderr(fs::File::create(&stderr_path).unwrap())
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("orq project setup did not finish within {deadline:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    Output {
        status,
        stdout: fs::read(&stdout_path).unwrap(),
        stderr: fs::read(&stderr_path).unwrap(),
    }
}

fn real_program(name: &str) -> std::path::PathBuf {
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

#[test]
fn fifty_mib_on_stderr_then_exit_1_fails_setup_with_the_last_line_of_that_output() {
    let setup = Setup::new();

    let (output, peak_kb) = setup.run(&[
        ("FAKE_MCPCTL_STDERR_BYTES", (50 * MIB).to_string()),
        ("FAKE_MCPCTL_EXIT", "1".to_string()),
    ]);

    let out = text(&output);
    assert!(!output.status.success(), "{out}");
    let line = out
        .lines()
        .find(|line| line.contains("mcpctl setup --all failed: "))
        .unwrap_or_else(|| panic!("{out}"));
    let reported = line.split("failed: ").nth(1).unwrap();
    assert!(reported.starts_with("xxxxxxxx"), "{line}");
    assert!(reported.chars().count() <= 300, "{line}");
    assert!(!setup.exists(".mcpctl.toml"), "{out}");
    assert!(!setup.exists(".mcpctl.lock"), "{out}");
    assert_bounded(peak_kb);
}

#[test]
fn one_mib_on_stdout_and_stderr_then_success_does_not_stall_setup() {
    let setup = Setup::new();

    let (output, _) = setup.run(&[
        ("FAKE_MCPCTL_STDOUT_BYTES", MIB.to_string()),
        ("FAKE_MCPCTL_STDERR_BYTES", MIB.to_string()),
    ]);

    let out = text(&output);
    assert!(output.status.success(), "{out}");
    assert!(setup.exists(".mcpctl.toml"), "{out}");
}

/// Setup's own footprint stays well under what 50 MiB of kept output would add.
const MEMORY_LIMIT_KB: u64 = 30 * 1024;

/// Fails when setup's peak memory (known on Linux only) says it kept the 50 MiB mcpctl printed.
fn assert_bounded(peak_kb: Option<u64>) {
    if let Some(peak_kb) = peak_kb {
        assert!(
            peak_kb < MEMORY_LIMIT_KB,
            "setup peaked at {peak_kb} kB while mcpctl printed 50 MiB"
        );
    }
}

#[test]
fn fifty_mib_on_stdout_then_a_last_stderr_line_fails_setup_with_that_line_in_bounded_memory() {
    let setup = Setup::new();

    let (output, peak_kb) = setup.run(&[
        ("FAKE_MCPCTL_STDOUT_BYTES", (50 * MIB).to_string()),
        ("FAKE_MCPCTL_LAST", "boom: last line".to_string()),
        ("FAKE_MCPCTL_EXIT", "1".to_string()),
    ]);

    let out = text(&output);
    assert!(!output.status.success(), "{out}");
    assert!(
        out.contains("mcpctl setup --all failed: boom: last line"),
        "{out}"
    );
    assert!(!setup.exists(".mcpctl.toml"), "{out}");
    assert!(!setup.exists(".mcpctl.lock"), "{out}");
    assert_bounded(peak_kb);
}
