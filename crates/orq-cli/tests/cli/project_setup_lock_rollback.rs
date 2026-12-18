//! `orq project setup --repo <path>` when `mcpctl setup --all` succeeds but writing
//! `.tdd-config.json` then fails: the setup is undone, the lock `mcpctl` rewrote included. The
//! path where `mcpctl` itself fails is `project_setup.rs`'s.

use std::fs;
use std::path::Path;
use std::process::Output;

use orq_test_support::{write_executable, GitFixture, TempDir};

/// The fake `mcpctl` of `project_setup.rs`, in its one mode this file needs: it rewrites the lock,
/// writes its config and a scaffolded `.tdd-config.json` that is not a JSON object, then exits 0,
/// so the setup's own config write fails.
const FAKE_MCPCTL: &str = r#"#!/bin/sh
printf '[project]\nname = "repo"\n' > .mcpctl.toml
printf 'version = 1\n\n[[mcp]]\nname = "outside-in-tdd-mcp"\nversion = "0.9.0"\n' > .mcpctl.lock
printf '[1, 2]\n' > .tdd-config.json
exit 0
"#;

/// A recording-free stand-in for a language tool.
const FAKE_TOOL: &str = "#!/bin/sh\nexit 0\n";

const OLD_LOCK: &str =
    "version = 1\n\n[[mcp]]\nname = \"outside-in-tdd-mcp\"\nversion = \"0.7.2\"\n";

struct Setup {
    repo: GitFixture,
    bin: TempDir,
}

impl Setup {
    fn new() -> Self {
        let repo = GitFixture::new();
        let bin = TempDir::new("orq-lock-rollback-bin");
        let git = real_program("git");
        write_executable(
            &bin.join("git"),
            &format!("#!/bin/sh\nexec '{}' \"$@\"\n", git.display()),
        );
        write_executable(&bin.join("mcpctl"), FAKE_MCPCTL);
        for tool in ["cargo", "uv", "node", "npm"] {
            write_executable(&bin.join(tool), FAKE_TOOL);
        }
        let setup = Setup { repo, bin };
        setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");
        setup
    }

    fn root(&self) -> &Path {
        self.repo.root()
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.root().join(name), text).unwrap();
    }

    fn exists(&self, name: &str) -> bool {
        self.root().join(name).exists()
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.root().join(name)).unwrap()
    }

    fn run(&self) -> Output {
        let mut command = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"));
        command
            .args(["project", "setup", "--no-check", "--yes", "--repo"])
            .arg(self.root())
            .env("PATH", self.bin.path())
            .stdin(std::process::Stdio::null());
        command.output().unwrap()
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
fn an_existing_lock_is_put_back_byte_for_byte_when_the_config_write_fails_after_mcpctl_succeeds() {
    let config = "{\n  \"reviewers\": {\n    \"maxRounds\": 3\n  }\n}\n";
    let setup = Setup::new();
    setup.write(".mcpctl.lock", OLD_LOCK);
    setup.write(".tdd-config.json", config);

    let output = setup.run();

    let out = text(&output);
    assert!(!output.status.success(), "{out}");
    assert!(
        out.contains(".tdd-config.json is not a JSON object"),
        "{out}"
    );
    assert_eq!(setup.read(".mcpctl.lock"), OLD_LOCK, "{out}");
    assert!(!setup.exists(".mcpctl.toml"), "{out}");
    assert_eq!(setup.read(".tdd-config.json"), config, "{out}");
}

#[test]
fn no_lock_is_left_when_there_was_none_and_the_config_write_fails_after_mcpctl_succeeds() {
    let setup = Setup::new();

    let output = setup.run();

    let out = text(&output);
    assert!(!output.status.success(), "{out}");
    assert!(
        out.contains(".tdd-config.json is not a JSON object"),
        "{out}"
    );
    assert!(!setup.exists(".mcpctl.lock"), "{out}");
    assert!(!setup.exists(".mcpctl.toml"), "{out}");
    assert!(!setup.exists(".tdd-config.json"), "{out}");
}
