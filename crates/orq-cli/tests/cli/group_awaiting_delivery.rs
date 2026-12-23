//! A group's members wait for delivery in a status of their own, `awaiting_delivery`, which only a run sets;
//! a group run needs a TDD server that accepts it as a met dependency (outside-in-tdd-mcp 0.5.0).

use std::process::Output;

use orq_test_support::{git, write_ledger, FakeAgent, GitFixture, LedgerEntry};

use crate::support::{agent_script, github, status_of, stderr, ProviderWorld, World};

/// The group `a,b,c`, committed: b depends on a, c on b.
fn group(tag: &str) -> ProviderWorld {
    let repo = GitFixture::new();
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
    git(repo.root(), &["add", "-A"]);
    git(
        repo.root(),
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "ledger",
        ],
    );
    World::of(repo, "orq-group-await", tag).with_provider(github().build())
}

/// `orq <command> --repo <repo> <args>` with a fake claude that writes each session's task to `$HOME/sessions`, then is
/// `agent`.
fn orq(w: &ProviderWorld, agent: &FakeAgent, command: &[&str], args: &[&str]) -> Output {
    agent_script(
        &w.base.join("bin/claude"),
        "printf '%s\\n----\\n' \"$*\" >> \"$HOME/sessions\"",
        agent,
    );
    World::orq(w, &w.path)
        .args(command)
        .arg("--repo")
        .arg(w.repo.root())
        .args(args)
        .env("HOME", &w.base)
        .env("ORQ_CHROMIUM", w.base.join("no-chromium"))
        .env_remove("TDD_FEATURES_PATH")
        .env_remove("ORQ_GATE")
        .env_remove("ORQ_MEMBER_GATE")
        .output()
        .unwrap()
}

/// `orq run` of the group, with `flag`.
fn run_group(w: &ProviderWorld, agent: &FakeAgent, flag: &str) -> Output {
    let target = ["--remote", "origin", "--target", "main", flag];
    orq(w, agent, &["run", "--group", "a,b,c"], &target)
}

#[test]
fn set_status_refuses_awaiting_delivery() {
    let w = group("set-status");
    let agent = FakeAgent::builder().build();

    let out = orq(
        &w,
        &agent,
        &["feature", "set-status"],
        &["--id", "a", "--status", "awaiting_delivery"],
    );

    assert!(!out.status.success());
    let stderr = stderr(&out);
    assert!(stderr.contains("only a run sets it"), "{stderr}");
    assert_eq!(status_of(w.repo.root(), "a"), "pending");
    let _ = std::fs::remove_dir_all(&w.base);
}

#[test]
fn a_group_run_is_refused_before_anything_is_recorded_when_the_lock_pins_an_older_tdd_server() {
    let w = group("old-server");
    std::fs::write(w.repo.root().join(".mcpctl.lock"), "[[mcp]]\nname = \"project-mcp\"\nversion = \"0.9.0\"\n\n[[mcp]]\nname = \"outside-in-tdd-mcp\"\nversion = \"0.4.3\"\n").unwrap();
    let agent = FakeAgent::builder().commit("feat: a member").build();

    let out = run_group(&w, &agent, "--no-ci-check");

    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("update outside-in-tdd-mcp to 0.5.0 (mcpctl) for group runs"),
        "{}",
        stderr(&out)
    );
    let runs = w.store().run_ids().unwrap();
    assert!(runs.is_empty(), "nothing was recorded: {runs:?}");
    assert_eq!(status_of(w.repo.root(), "a"), "pending");
    let sessions = std::fs::read_to_string(w.base.join("sessions")).unwrap_or_default();
    assert!(sessions.is_empty(), "{sessions}");

    // 0.5.0 lets it start.
    std::fs::write(
        w.repo.root().join(".mcpctl.lock"),
        "[[mcp]]\nname = \"outside-in-tdd-mcp\"\nversion = \"0.5.0\"\n",
    )
    .unwrap();
    let started = stderr(&run_group(&w, &agent, "--check"));
    assert!(!started.contains("update outside-in-tdd-mcp"), "{started}");
    let _ = std::fs::remove_dir_all(&w.base);
}

#[test]
fn a_group_run_is_refused_when_the_lock_pins_a_prerelease_of_the_tdd_server_0_5_0_and_started_from_0_5_1(
) {
    let w = group("prerelease-server");
    let agent = FakeAgent::builder().commit("feat: a member").build();
    let check = |version: &str| {
        std::fs::write(
            w.repo.root().join(".mcpctl.lock"),
            format!("[[mcp]]\nname = \"outside-in-tdd-mcp\"\nversion = \"{version}\"\n"),
        )
        .unwrap();
        stderr(&run_group(&w, &agent, "--check"))
            .contains("update outside-in-tdd-mcp to 0.5.0 (mcpctl) for group runs")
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
    let _ = std::fs::remove_dir_all(&w.base);
}
