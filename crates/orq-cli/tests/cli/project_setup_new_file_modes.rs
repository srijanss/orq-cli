//! `orq project setup --repo <path>`: the permissions of the files it creates and rewrites. A file
//! it creates gets what any new file gets (0666 less the umask); a file that existed keeps its own.
//! Fake `mcpctl`, `cargo`, `uv`, `node` and `npm` on PATH stand in for the real tools.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Output;

use orq_test_support::{GitFixture, TempDir};

use crate::project_setup::{quiet_tools, setup_command};
use crate::support::printed;

/// What `mcpctl setup --all` writes: its config, its lock and a scaffolded `.tdd-config.json`.
const FAKE_MCPCTL: &str = r#"#!/bin/sh
printf '[project]\nname = "repo"\n' > .mcpctl.toml
printf '{\n  "reviewers": {\n    "maxRounds": 2\n  }\n}\n' > .tdd-config.json
printf 'version = 1\n\n[[mcp]]\nname = "outside-in-tdd-mcp"\nversion = "0.9.0"\n' > .mcpctl.lock
"#;

/// A repository with a Rust manifest, and a PATH holding only the fake tools (and git).
struct Setup {
    repo: GitFixture,
    bin: TempDir,
}

impl Setup {
    fn new() -> Self {
        let setup = Setup {
            repo: GitFixture::new(),
            bin: quiet_tools("orq-setup-modes-bin", &["git"], FAKE_MCPCTL),
        };
        setup.write("Cargo.toml", "[package]\nname = \"repo\"\n");
        setup
    }

    fn root(&self) -> &Path {
        self.repo.root()
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.root().join(name), text).unwrap();
    }

    fn write_with_mode(&self, name: &str, text: &str, mode: u32) {
        self.write(name, text);
        fs::set_permissions(self.root().join(name), fs::Permissions::from_mode(mode)).unwrap();
    }

    fn mode(&self, name: &str) -> u32 {
        fs::metadata(self.root().join(name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    }

    /// Runs the setup under `umask`.
    fn orq_with_umask(&self, umask: libc::mode_t) -> Output {
        let mut command = setup_command(self.root(), &self.bin);
        command.arg("--yes");
        // SAFETY: umask is async-signal-safe and touches only the child's own process.
        unsafe {
            command.pre_exec(move || {
                libc::umask(umask);
                Ok(())
            });
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "orq failed: {}", printed(&output));
        output
    }
}

#[test]
fn a_gitignore_setup_creates_gets_the_default_permissions_under_umask_022() {
    let setup = Setup::new();
    assert!(!setup.root().join(".gitignore").exists());

    setup.orq_with_umask(0o022);

    assert_eq!(setup.mode(".gitignore"), 0o644);
}

#[test]
fn a_tdd_config_setup_creates_without_running_mcpctl_gets_the_default_permissions() {
    let setup = Setup::new();
    setup.write(".mcpctl.toml", "[project]\nname = \"repo\"\n");
    assert!(!setup.root().join(".tdd-config.json").exists());

    setup.orq_with_umask(0o022);

    assert_eq!(setup.mode(".tdd-config.json"), 0o644);
}

#[test]
fn a_new_gitignore_respects_a_stricter_umask() {
    let setup = Setup::new();

    setup.orq_with_umask(0o077);

    assert_eq!(setup.mode(".gitignore"), 0o600);
}

#[test]
fn files_that_existed_keep_exactly_their_own_permissions() {
    let setup = Setup::new();
    setup.write(".mcpctl.toml", "[project]\nname = \"repo\"\n");
    setup.write_with_mode(".gitignore", "target/\n", 0o600);
    setup.write_with_mode(".tdd-config.json", "{\n  \"reviewers\": {}\n}\n", 0o640);

    setup.orq_with_umask(0o022);

    assert_eq!(setup.mode(".gitignore"), 0o600);
    assert_eq!(setup.mode(".tdd-config.json"), 0o640);
    let gitignore = fs::read_to_string(setup.root().join(".gitignore")).unwrap();
    assert!(
        gitignore.contains(".tdd-*.json"),
        "setup rewrote it: {gitignore}"
    );
}
