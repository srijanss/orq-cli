use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use orq_test_support::{write_ledger, FakeAgent, FakeProvider, GitFixture, LedgerEntry};

const PR_URL: &str = "https://github.example/o/r/pull/7";

struct World {
    repo: GitFixture,
    state: PathBuf,
    config: PathBuf,
    ssh: PathBuf,
    base: PathBuf,
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn world(tag: &str) -> World {
    let repo = GitFixture::new();
    let remote = repo.add_bare_remote();
    git(repo.root(), &["branch", "-M", "main"]);
    git(repo.root(), &["push", "--quiet", "origin", "main"]);
    git(
        repo.root(),
        &[
            "remote",
            "set-url",
            "origin",
            &format!("forge.example:{}", remote.display()),
        ],
    );
    let base = orq_test_support::process_temp_dir()
        .join(format!("orq-run-env-table-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("config/orq")).unwrap();
    std::fs::create_dir_all(base.join("state")).unwrap();
    let ssh = base.join("ssh");
    std::fs::write(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    write_ledger(repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    World {
        repo,
        state: base.join("state"),
        config: base.join("config"),
        ssh,
        base,
    }
}

fn github() -> FakeProvider {
    FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .reply(&["pr", "create"], &format!("{PR_URL}\n"))
        .reply(
            &["pr", "view"],
            &format!("{{\"number\":7,\"url\":\"{PR_URL}\"}}\n"),
        )
        .build()
}

/// A `claude` that appends `CARGO_INCREMENTAL` as it was started with to `seen` (`unset` when it is
/// not in the environment), then behaves as `agent`.
fn path_with(
    w: &World,
    agent: &FakeAgent,
    provider: &FakeProvider,
    seen: &Path,
) -> std::ffi::OsString {
    let bin = w.base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let claude = bin.join("claude");
    std::fs::write(
        &claude,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"${{CARGO_INCREMENTAL-unset}}\" >> '{}'\nexec '{}' \"$@\"\n",
            seen.display(),
            agent.path().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&claude, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut dirs = vec![bin, provider.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    std::env::join_paths(dirs).unwrap()
}

fn run(w: &World, agent: &FakeAgent, seen: &Path) -> Output {
    orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["run", "--repo"])
        .arg(w.repo.root())
        .args([
            "--feature",
            "COM-01",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
        ])
        .env("XDG_CONFIG_HOME", &w.config)
        .env("XDG_STATE_HOME", &w.state)
        .env("ORQ_FORGE", "gh")
        .env("GIT_SSH_COMMAND", &w.ssh)
        .env("PATH", path_with(w, agent, &github(), seen))
        // A value orq itself was started with, which the project's own setting replaces.
        .env("CARGO_INCREMENTAL", "1")
        .env_remove("HERDR_ACTIVE_PANE_CWD")
        .output()
        .unwrap()
}

fn settings(w: &World, text: &str) {
    std::fs::create_dir_all(w.repo.root().join(".orq")).unwrap();
    std::fs::write(w.repo.root().join(".orq/run.toml"), text).unwrap();
}

fn agent() -> FakeAgent {
    FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build()
}

fn events(w: &World) -> Vec<serde_json::Value> {
    std::fs::read_dir(w.state.join("orq/runs"))
        .unwrap()
        .flat_map(|dir| {
            std::fs::read_to_string(dir.unwrap().path().join("events.jsonl"))
                .unwrap_or_default()
                .lines()
                .map(String::from)
                .collect::<Vec<_>>()
        })
        .map(|line| serde_json::from_str(&line).unwrap())
        .collect()
}

#[test]
fn the_session_and_the_gate_run_with_the_env_table_and_the_settings_event_lists_its_names() {
    let w = world("applied");
    let (agent_seen, gate_seen) = (w.base.join("agent-seen"), w.base.join("gate-seen"));
    settings(
        &w,
        &format!(
            "gate = [\"sh\", \"-c\", \"printf '%s' \\\"${{CARGO_INCREMENTAL-unset}}\\\" > {}\"]\n\n[env]\nCARGO_INCREMENTAL = \"0\"\n",
            gate_seen.display()
        ),
    );

    let out = run(&w, &agent(), &agent_seen);

    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let seen = std::fs::read_to_string(&agent_seen).unwrap_or_default();
    assert_eq!(seen.lines().next(), Some("0"), "the implement session");
    assert_eq!(
        std::fs::read_to_string(&gate_seen).unwrap_or_default(),
        "0",
        "the gate"
    );
    let events = events(&w);
    let event = events
        .iter()
        .find(|event| event["type"] == "run.settings")
        .expect("a run.settings event");
    assert_eq!(
        event["payload"]["env_names"],
        serde_json::json!(["CARGO_INCREMENTAL"])
    );
    assert!(
        !event.to_string().contains("\"0\""),
        "no value in the event: {event}"
    );
}

#[test]
fn a_variable_orq_derives_for_the_run_wins_over_the_same_name_in_the_env_table() {
    let w = world("precedence");
    std::fs::write(w.repo.root().join(".env"), "DB_NAME=shop\n").unwrap();
    let (agent_seen, gate_seen) = (w.base.join("agent-seen"), w.base.join("gate-seen"));
    settings(
        &w,
        &format!(
            "gate = [\"sh\", \"-c\", \"printf '%s %s' \\\"$DB_NAME\\\" \\\"${{CARGO_INCREMENTAL-unset}}\\\" > {}\"]\n\n[env]\nDB_NAME = \"mine\"\nCARGO_INCREMENTAL = \"0\"\n",
            gate_seen.display()
        ),
    );

    let out = run(&w, &agent(), &agent_seen);

    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&gate_seen).unwrap_or_default(),
        "shop_fix_com_01 0",
        "the gate: orq's database name, the project's own setting beside it"
    );
}
