//! A group's members wait for delivery in a status of their own, `awaiting_delivery`, which only a run sets;
//! a group run needs a TDD server that accepts it as a met dependency (outside-in-tdd-mcp 0.5.0).

use std::path::PathBuf;
use std::process::{Command, Output};

use orq_test_support::{write_ledger, FakeAgent, FakeProvider, GitFixture, LedgerEntry};

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The group `a,b,c`: b depends on a, c on b. Each implement session is a fake claude that writes its task to
/// `$HOME/sessions`.
struct Group {
    repo: GitFixture,
    home: PathBuf,
}

fn group(tag: &str) -> Group {
    let repo = GitFixture::new();
    let remote = repo.add_bare_remote();
    let home = orq_test_support::process_temp_dir()
        .join(format!("orq-group-await-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("bin")).unwrap();
    let git_q = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(repo.root())
            .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", text(&out.stderr));
    };
    std::fs::create_dir_all(repo.root().join(".orq")).unwrap();
    std::fs::write(
        repo.root().join(".orq/run.toml"),
        "explain_failures = false\n",
    )
    .unwrap();
    write_ledger(
        repo.root(),
        &[
            LedgerEntry::new("a", "pending"),
            LedgerEntry::new("b", "pending").depends_on(&["a"]),
            LedgerEntry::new("c", "pending").depends_on(&["b"]),
        ],
    );
    git_q(&["add", "-A"]);
    git_q(&["commit", "--quiet", "-m", "ledger"]);
    git_q(&["branch", "-M", "main"]);
    git_q(&["push", "--quiet", "origin", "main"]);
    git_q(&[
        "remote",
        "set-url",
        "origin",
        &format!("forge.example:{}", remote.display()),
    ]);
    let ssh = home.join("ssh");
    std::fs::write(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    Group { repo, home }
}

impl Group {
    fn command(&self) -> Command {
        let mut command = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"));
        command
            .env("HOME", &self.home)
            .env("XDG_DATA_HOME", self.home.join("data"))
            .env("XDG_STATE_HOME", self.home.join("state"))
            .env("XDG_CONFIG_HOME", self.home.join("config"))
            .env("XDG_CACHE_HOME", self.home.join("cache"))
            .env("ORQ_CHROMIUM", self.home.join("no-chromium"))
            .env("ORQ_FORGE", "gh")
            .env("GIT_SSH_COMMAND", self.home.join("ssh"))
            .env_remove("TDD_FEATURES_PATH")
            .env_remove("ORQ_GATE")
            .env_remove("ORQ_MEMBER_GATE");
        command
    }

    /// `orq <args>` with a fake claude that writes each session's task to `$HOME/sessions`, then is `agent`.
    fn orq(&self, agent: &FakeAgent, provider: &FakeProvider, args: &[&str]) -> Output {
        let bin = self.home.join("bin");
        let claude = format!(
            "#!/bin/sh\nprintf '%s\\n----\\n' \"$*\" >> \"$HOME/sessions\"\nexec '{agent}' \"$@\"\n",
            agent = agent.path().display(),
        );
        std::fs::write(bin.join("claude"), claude).unwrap();
        std::fs::set_permissions(
            bin.join("claude"),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        let mut dirs = vec![bin, provider.bin_dir()];
        dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        self.command()
            .args(args)
            .env("PATH", std::env::join_paths(dirs).unwrap())
            .output()
            .unwrap()
    }

    fn root(&self) -> String {
        self.repo.root().to_str().unwrap().to_string()
    }

    fn run_group(&self, agent: &FakeAgent, provider: &FakeProvider) -> Output {
        self.orq(
            agent,
            provider,
            &[
                "run",
                "--repo",
                &self.root(),
                "--group",
                "a,b,c",
                "--remote",
                "origin",
                "--target",
                "main",
                "--no-ci-check",
            ],
        )
    }

    /// What `$HOME/<name>` holds, one entry per line.
    fn lines_of(&self, name: &str) -> Vec<String> {
        std::fs::read_to_string(self.home.join(name))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn status_of(&self, name: &str) -> String {
        let ledger: serde_json::Value = serde_json::from_slice(
            &std::fs::read(self.repo.root().join(".tdd-features.json")).unwrap(),
        )
        .unwrap();
        ledger
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["featureName"] == name)
            .unwrap()["status"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn run_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = std::fs::read_dir(self.home.join("state/orq/runs"))
            .map(|dir| {
                dir.map(|d| d.unwrap().file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        ids.sort();
        ids
    }
}

fn delivering() -> FakeProvider {
    FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .reply(&["pr", "create"], "https://github.example/o/r/pull/7\n")
        .reply(
            &["pr", "view"],
            "{\"number\":7,\"url\":\"https://github.example/o/r/pull/7\"}\n",
        )
        .build()
}

#[test]
fn set_status_refuses_awaiting_delivery() {
    let w = group("set-status");
    let agent = FakeAgent::builder().build();
    let provider = delivering();

    let out = w.orq(
        &agent,
        &provider,
        &[
            "feature",
            "set-status",
            "--repo",
            &w.root(),
            "--id",
            "a",
            "--status",
            "awaiting_delivery",
        ],
    );

    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("only a run sets it"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(w.status_of("a"), "pending");
    let _ = std::fs::remove_dir_all(&w.home);
}

#[test]
fn a_group_run_is_refused_before_anything_is_recorded_when_the_lock_pins_an_older_tdd_server() {
    let w = group("old-server");
    std::fs::write(w.repo.root().join(".mcpctl.lock"), "[[mcp]]\nname = \"project-mcp\"\nversion = \"0.9.0\"\n\n[[mcp]]\nname = \"outside-in-tdd-mcp\"\nversion = \"0.4.3\"\n").unwrap();
    let agent = FakeAgent::builder().commit("feat: a member").build();
    let provider = delivering();

    let out = w.run_group(&agent, &provider);

    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("update outside-in-tdd-mcp to 0.5.0 (mcpctl) for group runs"),
        "{}",
        text(&out.stderr)
    );
    assert!(
        w.run_ids().is_empty(),
        "nothing was recorded: {:?}",
        w.run_ids()
    );
    assert_eq!(w.status_of("a"), "pending");
    assert!(w.lines_of("sessions").is_empty());

    // 0.5.0 lets it start.
    std::fs::write(
        w.repo.root().join(".mcpctl.lock"),
        "[[mcp]]\nname = \"outside-in-tdd-mcp\"\nversion = \"0.5.0\"\n",
    )
    .unwrap();
    let started = w.orq(
        &agent,
        &provider,
        &[
            "run",
            "--repo",
            &w.root(),
            "--group",
            "a,b,c",
            "--remote",
            "origin",
            "--target",
            "main",
            "--check",
        ],
    );
    assert!(
        !text(&started.stderr).contains("update outside-in-tdd-mcp"),
        "{}",
        text(&started.stderr)
    );
    let _ = std::fs::remove_dir_all(&w.home);
}

#[test]
fn a_group_run_is_refused_when_the_lock_pins_a_prerelease_of_the_tdd_server_0_5_0_and_started_from_0_5_1(
) {
    let w = group("prerelease-server");
    let agent = FakeAgent::builder().commit("feat: a member").build();
    let provider = delivering();
    let check = |version: &str| {
        std::fs::write(
            w.repo.root().join(".mcpctl.lock"),
            format!("[[mcp]]\nname = \"outside-in-tdd-mcp\"\nversion = \"{version}\"\n"),
        )
        .unwrap();
        let out = w.orq(
            &agent,
            &provider,
            &[
                "run",
                "--repo",
                &w.root(),
                "--group",
                "a,b,c",
                "--remote",
                "origin",
                "--target",
                "main",
                "--check",
            ],
        );
        text(&out.stderr).contains("update outside-in-tdd-mcp to 0.5.0 (mcpctl) for group runs")
    };

    assert!(
        check("0.5.0-alpha.1"),
        "a prerelease of 0.5.0 is below 0.5.0"
    );
    assert!(check("v0.4.9+build.7"));
    assert!(
        !check("0.5.0+build.7"),
        "build metadata is not a prerelease"
    );
    assert!(
        !check("0.5.1-rc.1"),
        "a prerelease of a later version is past 0.5.0"
    );
    assert!(!check("1.0.0"));
    let _ = std::fs::remove_dir_all(&w.home);
}
