//! `orq project setup --repo <path>`: gets an existing repository ready for orq, with fake
//! `mcpctl`, `cargo`, `uv`, `node` and `npm` on PATH that record their calls. The setups run
//! with `--no-check`: the adapter check at the end is `project_setup_check.rs`'s.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use orq_test_support::{sandboxed_command, write_executable, GitFixture, TempDir};

use crate::support::{printed, real_program};

const GITIGNORE_LINES: [&str; 10] = [
    ".agents/",
    ".claude/",
    ".codex/",
    ".pi/",
    ".project-mcp/",
    ".mcp.json",
    ".tdd-*.json",
    ".tdd-*.lock",
    ".tdd-session.log",
    ".mcpctl.*",
];

/// What `mcpctl setup --all` writes in the repository it runs in: its config, its lock, and a
/// scaffolded `.tdd-config.json` with a key of its own and no adapter. `FAKE_MCPCTL_FAIL` fails
/// before writing anything, `FAKE_MCPCTL_FAIL_LATE` after writing its config and scaffold,
/// `FAKE_MCPCTL_FAIL_AFTER_LOCK` after writing its lock too, and `FAKE_MCPCTL_BAD_SCAFFOLD`
/// succeeds with a scaffold that is not JSON.
const FAKE_MCPCTL: &str = r#"#!/bin/sh
printf '%s|mcpctl %s\n' "$(pwd)" "$*" >> "$FAKE_CALLS"
if [ -n "$FAKE_MCPCTL_FAIL" ]; then
  echo "resolving outside-in-tdd-mcp"
  echo "error: catalog unreachable"
  exit 1
fi
printf '[project]\nname = "repo"\n' > .mcpctl.toml
if [ -n "$FAKE_MCPCTL_BAD_SCAFFOLD" ]; then
  printf '{scaffold' > .tdd-config.json
  exit 0
fi
printf '{\n  "reviewers": {\n    "maxRounds": 2\n  }\n}\n' > .tdd-config.json
if [ -n "$FAKE_MCPCTL_FAIL_LATE" ]; then
  echo "error: project-mcp install failed" >&2
  exit 1
fi
printf 'version = 1\n\n[[mcp]]\nname = "outside-in-tdd-mcp"\nversion = "0.9.0"\n\n[[mcp]]\nname = "project-mcp"\nversion = "1.3.1"\n' > .mcpctl.lock
if [ -n "$FAKE_MCPCTL_FAIL_AFTER_LOCK" ]; then
  echo "error: project-mcp check failed" >&2
  exit 1
fi
"#;

/// A recording stand-in for a language tool.
fn fake_tool(name: &str) -> String {
    format!("#!/bin/sh\nprintf '%s|{name} %s\\n' \"$(pwd)\" \"$*\" >> \"$FAKE_CALLS\"\n")
}

/// A repository, a PATH holding only the given fake tools (and git), and the file their calls go to.
struct Setup {
    repo: GitFixture,
    bin: TempDir,
    calls: PathBuf,
}

impl Setup {
    fn new(tools: &[&str]) -> Self {
        let repo = GitFixture::new();
        let bin = real_programs("orq-setup-bin", &["git"]);
        let calls = bin.join("calls.log");
        fs::write(&calls, "").unwrap();
        for tool in tools {
            let body = if *tool == "mcpctl" {
                FAKE_MCPCTL.to_string()
            } else {
                fake_tool(tool)
            };
            write_executable(&bin.join(tool), &body);
        }
        Setup { repo, bin, calls }
    }

    fn all_tools() -> Self {
        Self::new(&["mcpctl", "cargo", "uv", "node", "npm"])
    }

    /// Takes git off the setup's PATH.
    fn without_git(self) -> Self {
        fs::remove_file(self.bin.join("git")).unwrap();
        self
    }

    fn root(&self) -> &Path {
        self.repo.root()
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.root().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.root().join(name)).unwrap()
    }

    fn config(&self) -> serde_json::Value {
        serde_json::from_str(&self.read(".tdd-config.json")).unwrap()
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(&self.calls)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn orq(&self, args: &[&str]) -> Output {
        self.orq_in(self.root(), args, &[])
    }

    /// Runs the setup with `answer` typed on its standard input.
    fn orq_answering(&self, args: &[&str], answer: &str) -> Output {
        use std::io::Write;
        let mut child = setup_command(self.root(), &self.bin)
            .args(args)
            .env("FAKE_CALLS", &self.calls)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(answer.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    fn orq_in(&self, repo: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
        setup_command(repo, &self.bin)
            .args(args)
            .env("FAKE_CALLS", &self.calls)
            .envs(env.iter().copied())
            .output()
            .unwrap()
    }
}

/// A folder for a PATH that holds only these programs of the machine.
pub(crate) fn real_programs(folder: &str, programs: &[&str]) -> TempDir {
    let bin = TempDir::new(folder);
    for program in programs {
        let real = real_program(program);
        write_executable(
            &bin.join(program),
            &format!("#!/bin/sh\nexec '{}' \"$@\"\n", real.display()),
        );
    }
    bin
}

/// As [`real_programs`], with `mcpctl` as the fake one and language tools that do nothing.
pub(crate) fn quiet_tools(folder: &str, programs: &[&str], mcpctl: &str) -> TempDir {
    let bin = real_programs(folder, programs);
    write_executable(&bin.join("mcpctl"), mcpctl);
    for tool in ["cargo", "uv", "node", "npm"] {
        write_executable(&bin.join(tool), "#!/bin/sh\n");
    }
    bin
}

/// `orq project setup --no-check` of `repo`, with only `bin` on its PATH and nothing to read.
pub(crate) fn setup_command(repo: &Path, bin: &Path) -> Command {
    let mut command = sandboxed_command(env!("CARGO_BIN_EXE_orq"));
    command
        .args(["project", "setup", "--no-check", "--repo"])
        .arg(repo)
        .env("PATH", bin)
        .stdin(Stdio::null());
    command
}

fn succeeded(output: &Output) -> String {
    assert!(output.status.success(), "orq failed: {}", printed(output));
    printed(output)
}

#[test]
fn a_rust_repo_gets_its_mcps_cargo_adapter_ledger_and_gitignore_lines() {
    let setup = Setup::all_tools();
    setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");

    let out = succeeded(&setup.orq(&["--yes"]));

    let root = setup.root().canonicalize().unwrap();
    assert_eq!(
        setup.calls(),
        vec![format!("{}|mcpctl setup --all", root.display())]
    );
    let config = setup.config();
    assert_eq!(config["adapter"], "cargo-adapter");
    assert_eq!(config["defaultTestDir"], "--tests");
    assert_eq!(
        config["reviewers"]["maxRounds"], 2,
        "scaffold keys are kept"
    );
    assert!(config.get("regressionScopeDefault").is_none());
    let ledger: serde_json::Value =
        serde_json::from_str(&setup.read(".tdd-features.json")).unwrap();
    assert_eq!(ledger, serde_json::json!([]));
    let gitignore = setup.read(".gitignore");
    for line in GITIGNORE_LINES {
        assert!(
            gitignore.lines().any(|l| l == line),
            "{line} missing from .gitignore:\n{gitignore}"
        );
    }
    assert!(out.contains("rust"), "{out}");
    assert!(out.contains("cargo-adapter"), "{out}");
    assert!(out.contains("outside-in-tdd-mcp 0.9.0"), "{out}");
    assert!(out.contains("project-mcp 1.3.1"), "{out}");
}

#[test]
fn a_rust_workspace_with_crates_tests_every_crate_and_sweeps_the_changed_scope() {
    let setup = Setup::all_tools();
    setup.write("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n");
    setup.write("crates/one/Cargo.toml", "[package]\nname = \"one\"\n");

    succeeded(&setup.orq(&["--yes"]));

    let config = setup.config();
    assert_eq!(config["adapter"], "cargo-adapter");
    assert_eq!(config["defaultTestDir"], "--workspace --tests");
    assert_eq!(config["regressionScopeDefault"], "changed");
}

/// `--workspace --tests` is an argument list for cargo. A workspace that names an adapter of
/// its own keeps it, and gets the folders of its crates' tests for that adapter to run.
#[test]
fn a_rust_workspace_with_its_own_adapter_gets_folders_not_cargo_arguments() {
    let setup = Setup::all_tools();
    setup.write("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n");
    setup.write("crates/one/Cargo.toml", "[package]\nname = \"one\"\n");
    setup.write(".tdd-config.json", "{\"adapter\": \"custom-adapter\"}\n");

    succeeded(&setup.orq(&["--yes"]));

    let config = setup.config();
    assert_eq!(config["adapter"], "custom-adapter");
    assert_eq!(config["defaultTestDir"], "crates/*/tests/");
    assert_eq!(config["regressionScopeDefault"], "changed");
}

#[test]
fn python_and_js_repos_get_the_pytest_and_vitest_adapters() {
    for (marker, adapter, language) in [
        ("pyproject.toml", "pytest-adapter", "python"),
        ("package.json", "vitest-adapter", "js"),
    ] {
        let setup = Setup::all_tools();
        setup.write(marker, "{}\n");

        let out = succeeded(&setup.orq(&["--yes"]));

        let config = setup.config();
        assert_eq!(config["adapter"], adapter, "{marker}");
        assert_eq!(config["defaultTestDir"], "tests/", "{marker}");
        assert!(out.contains(language), "{out}");
    }
}

/// Fails unless the repository holds exactly what the fixture committed plus `extra`.
fn assert_unchanged(setup: &Setup, extra: &[&str]) {
    let mut names: Vec<String> = fs::read_dir(setup.root())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name != ".git")
        .collect();
    names.sort();
    let mut expected: Vec<String> = ["README.md", "src"]
        .iter()
        .chain(extra)
        .map(|name| name.to_string())
        .collect();
    expected.sort();
    assert_eq!(names, expected, "the repository was changed");
}

#[test]
fn a_missing_tool_stops_before_anything_changes_naming_it_and_what_to_install() {
    for (missing, present, language) in [
        ("mcpctl", &["cargo", "uv", "node", "npm"][..], "rust"),
        ("uv", &["mcpctl", "cargo", "node", "npm"][..], "rust"),
        ("cargo", &["mcpctl", "uv", "node", "npm"][..], "rust"),
        ("node", &["mcpctl", "uv", "cargo", "npm"][..], "js"),
        ("npm", &["mcpctl", "uv", "cargo", "node"][..], "js"),
    ] {
        let setup = Setup::new(present);
        setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");

        let output = setup.orq(&["--yes", "--language", language]);

        let out = printed(&output);
        assert!(!output.status.success(), "{missing}: {out}");
        assert!(out.contains(&format!("{missing} is not on PATH")), "{out}");
        assert!(out.contains("install"), "{out}");
        assert!(setup.calls().is_empty(), "{:?}", setup.calls());
        assert_unchanged(&setup, &["Cargo.toml"]);
    }
}

#[test]
fn a_missing_git_stops_naming_it_and_what_to_install() {
    let setup = Setup::all_tools().without_git();
    setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");

    let output = setup.orq(&["--yes"]);

    let out = printed(&output);
    assert!(!output.status.success(), "{out}");
    assert!(out.contains("git is not on PATH: install git"), "{out}");
    assert!(setup.calls().is_empty(), "{:?}", setup.calls());
    assert_unchanged(&setup, &["Cargo.toml"]);
}

#[test]
fn a_folder_that_is_not_a_git_repo_or_is_a_linked_worktree_is_refused() {
    let setup = Setup::all_tools();
    let plain = TempDir::new("orq-setup-plain");
    fs::write(plain.join("Cargo.toml"), "[package]\nname = \"plain\"\n").unwrap();

    let output = setup.orq_in(plain.path(), &["--yes"], &[]);

    let out = printed(&output);
    assert!(!output.status.success(), "{out}");
    assert!(out.contains("is not a git repository"), "{out}");
    let names: Vec<_> = fs::read_dir(plain.path()).unwrap().collect();
    assert_eq!(names.len(), 1, "nothing is written outside a repository");

    let worktree = setup.repo.add_linked_worktree("side");
    fs::write(worktree.join("Cargo.toml"), "[package]\nname = \"side\"\n").unwrap();

    let output = setup.orq_in(&worktree, &["--yes"], &[]);

    let out = printed(&output);
    assert!(!output.status.success(), "{out}");
    assert!(out.contains("linked worktree"), "{out}");
    assert!(out.contains("main checkout"), "{out}");
    assert!(!worktree.join(".tdd-config.json").exists());
    assert!(setup.calls().is_empty(), "{:?}", setup.calls());
}

#[test]
fn a_second_run_changes_nothing_and_says_what_it_kept() {
    let setup = Setup::all_tools();
    setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");
    succeeded(&setup.orq(&["--yes"]));
    let files = [
        ".mcpctl.toml",
        ".mcpctl.lock",
        ".tdd-config.json",
        ".tdd-features.json",
        ".gitignore",
    ];
    let before: Vec<String> = files.iter().map(|name| setup.read(name)).collect();

    let out = succeeded(&setup.orq(&["--yes"]));

    let after: Vec<String> = files.iter().map(|name| setup.read(name)).collect();
    assert_eq!(before, after, "the second run changed a file");
    assert_eq!(
        setup.calls().len(),
        1,
        "mcpctl ran again: {:?}",
        setup.calls()
    );
    let gitignore = setup.read(".gitignore");
    for line in GITIGNORE_LINES {
        assert_eq!(
            gitignore.lines().filter(|l| *l == line).count(),
            1,
            "{line} duplicated:\n{gitignore}"
        );
    }
    let kept = out
        .lines()
        .find(|line| line.starts_with("kept:"))
        .unwrap_or_else(|| panic!("no kept line: {out}"));
    for name in [
        ".mcpctl.toml",
        ".tdd-config.json",
        ".tdd-features.json",
        ".gitignore",
    ] {
        assert!(kept.contains(name), "{name} not reported kept: {out}");
    }
    assert!(
        !out.lines()
            .any(|line| line.starts_with("written:") && line.contains(".tdd")),
        "{out}"
    );
    assert!(out.contains("project-mcp 1.3.1"), "{out}");
}

#[test]
fn yes_with_no_detectable_language_and_no_language_flag_stops() {
    let setup = Setup::all_tools();

    let output = setup.orq(&["--yes"]);

    let out = printed(&output);
    assert!(!output.status.success(), "{out}");
    assert!(
        out.contains("no Cargo.toml, pyproject.toml or package.json"),
        "{out}"
    );
    assert!(out.contains("--language rust|python|js"), "{out}");
    assert!(setup.calls().is_empty(), "{:?}", setup.calls());
    assert_unchanged(&setup, &[]);
}

#[test]
fn a_partly_set_up_repo_keeps_its_adapter_ledger_and_lines_and_only_fills_what_is_missing() {
    let setup = Setup::all_tools();
    setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");
    setup.write(
        ".tdd-config.json",
        "{\"adapter\": \"custom-adapter\", \"maxAdapterTimeoutSeconds\": 900}\n",
    );
    let ledger = "[\n  {\"featureName\": \"one\", \"dependsOn\": [], \"status\": \"pending\"}\n]\n";
    setup.write(".tdd-features.json", ledger);
    setup.write(".gitignore", "target/\n.claude/");

    let out = succeeded(&setup.orq(&["--yes"]));

    // mcpctl's scaffold rewrites the config; what was there before wins over it.
    let config = setup.config();
    assert_eq!(config["adapter"], "custom-adapter");
    assert_eq!(config["maxAdapterTimeoutSeconds"], 900);
    // `--tests` is an argument for cargo: the repository's own adapter gets a folder.
    assert_eq!(config["defaultTestDir"], "tests/");
    assert_eq!(config["reviewers"]["maxRounds"], 2);
    assert_eq!(setup.read(".tdd-features.json"), ledger);
    let gitignore = setup.read(".gitignore");
    let lines: Vec<&str> = gitignore.lines().collect();
    assert_eq!(lines[..2], ["target/", ".claude/"], "{gitignore}");
    for line in GITIGNORE_LINES {
        assert_eq!(
            lines.iter().filter(|l| **l == line).count(),
            1,
            "{line}:\n{gitignore}"
        );
    }
    assert!(out.contains("adapter: custom-adapter"), "{out}");
    assert!(
        out.contains(".tdd-config.json adapter custom-adapter"),
        "{out}"
    );
    let kept = out.lines().find(|line| line.starts_with("kept:")).unwrap();
    assert!(kept.contains(".tdd-features.json"), "{out}");
}

#[test]
fn an_unreadable_config_stops_before_anything_changes() {
    let setup = Setup::all_tools();
    setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");
    setup.write(".tdd-config.json", "{not json");

    let output = setup.orq(&["--yes"]);

    let out = printed(&output);
    assert!(!output.status.success(), "{out}");
    assert!(out.contains(".tdd-config.json is not valid JSON"), "{out}");
    assert!(setup.calls().is_empty(), "{:?}", setup.calls());
    assert_eq!(setup.read(".tdd-config.json"), "{not json");
    assert_unchanged(&setup, &["Cargo.toml", ".tdd-config.json"]);
}

#[test]
fn a_file_it_writes_that_is_a_symlink_stops_it_before_anything_changes() {
    for name in [".gitignore", ".tdd-config.json", ".tdd-features.json"] {
        let setup = Setup::all_tools();
        setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");
        let outside = TempDir::new("orq-setup-outside");
        let target = outside.path().join("target");
        fs::write(&target, "{}\n").unwrap();
        std::os::unix::fs::symlink(&target, setup.root().join(name)).unwrap();

        let output = setup.orq(&["--yes"]);

        let out = printed(&output);
        assert!(!output.status.success(), "{name}: {out}");
        assert!(
            out.contains(&format!("{name} is a symlink")),
            "{name}: {out}"
        );
        assert!(setup.calls().is_empty(), "{name}: {:?}", setup.calls());
        assert_eq!(fs::read_to_string(&target).unwrap(), "{}\n", "{name}");
        assert!(
            fs::symlink_metadata(setup.root().join(name))
                .unwrap()
                .file_type()
                .is_symlink(),
            "{name}"
        );
        assert_unchanged(&setup, &["Cargo.toml", name]);
    }
}

#[test]
fn a_failing_mcpctl_setup_stops_with_its_last_line() {
    let setup = Setup::all_tools();
    setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");

    let output = setup.orq_in(setup.root(), &["--yes"], &[("FAKE_MCPCTL_FAIL", "1")]);

    let out = printed(&output);
    assert!(!output.status.success(), "{out}");
    assert!(out.contains("error: catalog unreachable"), "{out}");
    assert!(!out.contains("resolving outside-in-tdd-mcp"), "{out}");
    assert_unchanged(&setup, &["Cargo.toml"]);
}

#[test]
fn an_existing_config_survives_mcpctl_overwriting_it_and_then_failing_or_writing_no_json() {
    let original = "{\"adapter\": \"custom-adapter\",\n \"maxAdapterTimeoutSeconds\": 900}\n";
    for failure in ["FAKE_MCPCTL_FAIL_LATE", "FAKE_MCPCTL_BAD_SCAFFOLD"] {
        let setup = Setup::all_tools();
        setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");
        setup.write(".tdd-config.json", original);

        let output = setup.orq_in(setup.root(), &["--yes"], &[(failure, "1")]);

        let out = printed(&output);
        assert!(!output.status.success(), "{failure}: {out}");
        assert_eq!(setup.read(".tdd-config.json"), original, "{failure}: {out}");
    }
}

#[test]
fn a_run_whose_mcpctl_setup_fails_partway_is_finished_by_the_next_run() {
    let original = "{\"adapter\": \"custom-adapter\",\n \"maxAdapterTimeoutSeconds\": 900}\n";
    for failure in ["FAKE_MCPCTL_FAIL_LATE", "FAKE_MCPCTL_BAD_SCAFFOLD"] {
        let setup = Setup::all_tools();
        setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");
        setup.write(".tdd-config.json", original);

        let failed = setup.orq_in(setup.root(), &["--yes"], &[(failure, "1")]);
        assert!(!failed.status.success(), "{failure}: {}", printed(&failed));
        assert!(
            !setup.root().join(".mcpctl.toml").exists(),
            "{failure}: the half-made .mcpctl.toml is taken away: {}",
            printed(&failed)
        );

        let out = succeeded(&setup.orq(&["--yes"]));
        let setups = setup
            .calls()
            .iter()
            .filter(|call| call.ends_with("|mcpctl setup --all"))
            .count();
        assert_eq!(
            setups, 2,
            "{failure}: the next run sets up the MCPs again: {out}"
        );
        assert!(out.contains("custom-adapter"), "{failure}: {out}");
        assert_eq!(setup.config()["adapter"], "custom-adapter", "{failure}");
        assert_eq!(setup.config()["maxAdapterTimeoutSeconds"], 900, "{failure}");
        assert!(
            setup.root().join(".tdd-features.json").exists(),
            "{failure}"
        );
    }
}

#[test]
fn a_failed_setup_with_no_config_removes_the_config_and_lock_it_made_and_the_next_run_finishes() {
    let setup = Setup::all_tools();
    setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");

    let failed = setup.orq_in(
        setup.root(),
        &["--yes"],
        &[("FAKE_MCPCTL_FAIL_AFTER_LOCK", "1")],
    );

    let out = printed(&failed);
    assert!(!failed.status.success(), "{out}");
    assert!(out.contains("error: project-mcp check failed"), "{out}");
    for name in [".mcpctl.toml", ".mcpctl.lock", ".tdd-config.json"] {
        assert!(
            !setup.root().join(name).exists(),
            "{name} is left behind: {out}"
        );
    }
    assert_unchanged(&setup, &["Cargo.toml"]);

    let out = succeeded(&setup.orq(&["--yes"]));
    assert_eq!(setup.calls().len(), 2, "{:?}", setup.calls());
    assert_eq!(setup.config()["adapter"], "cargo-adapter", "{out}");
    assert!(out.contains("project-mcp 1.3.1"), "{out}");
}

#[test]
fn a_lock_it_cannot_read_does_not_stop_a_setup_that_keeps_the_mcps() {
    let setup = Setup::all_tools();
    setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");
    setup.write(".mcpctl.toml", "[project]\nname = \"repo\"\n");
    fs::create_dir(setup.root().join(".mcpctl.lock")).unwrap();

    let out = succeeded(&setup.orq(&["--yes"]));

    assert!(setup.calls().is_empty(), "{:?}", setup.calls());
    assert_eq!(setup.config()["adapter"], "cargo-adapter", "{out}");
}

#[test]
fn a_lock_that_is_not_a_regular_file_stops_a_setup_that_runs_mcpctl_before_anything_changes() {
    let setup = Setup::all_tools();
    setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");
    let fifo = std::ffi::CString::new(
        setup
            .root()
            .join(".mcpctl.lock")
            .to_string_lossy()
            .into_owned(),
    )
    .unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);

    // A read of the FIFO would wait for a writer forever; the setup must not open it.
    let mut command = sandboxed_command(env!("CARGO_BIN_EXE_orq"));
    command
        .args(["project", "setup", "--yes", "--repo"])
        .arg(setup.root())
        .env("PATH", setup.bin.path())
        .env("FAKE_CALLS", &setup.calls)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("orq project setup hung on the .mcpctl.lock FIFO");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let output = child.wait_with_output().unwrap();

    let out = printed(&output);
    assert!(!output.status.success(), "{out}");
    assert!(out.contains(".mcpctl.lock is not a regular file"), "{out}");
    assert!(setup.calls().is_empty(), "{:?}", setup.calls());
    assert_unchanged(&setup, &["Cargo.toml", ".mcpctl.lock"]);
}

#[test]
fn an_existing_lock_is_put_back_byte_for_byte_when_mcpctl_overwrites_it_and_fails() {
    let lock = "version = 1\n\n[[mcp]]\nname = \"outside-in-tdd-mcp\"\nversion = \"0.7.2\"\n";
    let setup = Setup::all_tools();
    setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");
    setup.write(".mcpctl.lock", lock);

    let output = setup.orq_in(
        setup.root(),
        &["--yes"],
        &[("FAKE_MCPCTL_FAIL_AFTER_LOCK", "1")],
    );

    let out = printed(&output);
    assert!(!output.status.success(), "{out}");
    assert!(out.contains("error: project-mcp check failed"), "{out}");
    assert_eq!(setup.read(".mcpctl.lock"), lock, "{out}");
    assert_unchanged(&setup, &["Cargo.toml", ".mcpctl.lock"]);
}

#[test]
fn without_yes_the_language_is_asked_with_the_detected_one_as_default() {
    // The answer picks the language over the detected one.
    let setup = Setup::all_tools();
    setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");
    let out = succeeded(&setup.orq_answering(&[], "python\n"));
    assert!(out.contains("Rust, Python, JS/TS"), "{out}");
    assert!(
        out.contains("[rust]"),
        "the detected default is offered: {out}"
    );
    assert_eq!(setup.config()["adapter"], "pytest-adapter");

    // An empty answer takes the detected default.
    let setup = Setup::all_tools();
    setup.write("package.json", "{}\n");
    succeeded(&setup.orq_answering(&[], "\n"));
    assert_eq!(setup.config()["adapter"], "vitest-adapter");

    // With nothing detected, an answer is needed.
    let setup = Setup::all_tools();
    succeeded(&setup.orq_answering(&[], "JS/TS\n"));
    assert_eq!(setup.config()["adapter"], "vitest-adapter");
    let setup = Setup::all_tools();
    let output = setup.orq_answering(&[], "\n");
    assert!(!output.status.success(), "{}", printed(&output));
    assert_unchanged(&setup, &[]);

    // An answer that is no language stops.
    let setup = Setup::all_tools();
    setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");
    let output = setup.orq_answering(&[], "cobol\n");
    assert!(!output.status.success(), "{}", printed(&output));
    assert!(printed(&output).contains("cobol"), "{}", printed(&output));
    assert_unchanged(&setup, &["Cargo.toml"]);
}
