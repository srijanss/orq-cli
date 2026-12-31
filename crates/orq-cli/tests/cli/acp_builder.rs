//! A run whose implementer is a plug-in: an agent orq drives over the Agent Client Protocol. The agent is a
//! stand-in, described in orq-agents for debug builds only.

use orq_test_support::{write_acp_agent, write_ledger, LedgerEntry};

use crate::support::{github, path_with, stderr, World};

/// A project with the feature COM-01 and a profile of the stand-in agent.
fn world(name: &str) -> World {
    let w = World::new("orq-acp-builder", name);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    std::fs::write(
        w.repo.root().join(".orq.toml"),
        "[models.stand-in]\nharness = \"orq-stand-in\"\nmodel = \"large\"\nthinking = \"high\"\n",
    )
    .unwrap();
    w
}

#[test]
fn a_plug_in_whose_program_is_missing_stops_the_run_and_names_the_program() {
    let w = world("missing");
    let provider = github().build();

    let out = w
        .run_feature(&path_with(&[provider.bin_dir()]), "COM-01")
        .args(["--no-ci-check", "--implementer", "stand-in"])
        .output()
        .unwrap();

    let stderr = stderr(&out);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("orq-stand-in-agent") && stderr.contains("not on PATH"),
        "{stderr}"
    );
}

#[test]
fn a_run_is_built_by_a_plug_in_agent_under_the_runs_own_rules() {
    let w = world("build");
    // A project of the TDD server has the edit guard: in the test phase it refuses other files.
    std::fs::write(
        w.repo.root().join(".mcp.json"),
        r#"{"mcpServers": {"outside-in-tdd": {"command": "outside-in-tdd"}}}"#,
    )
    .unwrap();
    crate::review_report_cli::commit(w.repo.root(), "project");
    let bin = w.base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let agent = bin.join("orq-stand-in-agent");
    // The finish marker is outside the worktree, in the run's logs, where the task says it goes.
    write_acp_agent(
        &agent,
        "printf 'started with %s\\n' \"$*\" >> \"$log\"",
        "say 'Adding the feature'\n\
         printf '%s' '{\"stack\":[{\"testFile\":\"t.rs\",\"targetFiles\":[\"lib.rs\"],\"phase\":\"red\"}]}' > .tdd-state.json\n\
         edit \"$PWD/README.md\" early\n\
         rm .tdd-state.json\n\
         edit \"$PWD/feature.txt\" done\n\
         command_line 'git add feature.txt'\n\
         command_line 'git commit -m feature'\n\
         marker=$(printf '%s' \"$line\" | grep -o '/[^ \"]*/implement.done' | head -1)\n\
         edit \"$marker\" OK\n\
         command_line 'git push origin HEAD'\n\
         end_turn",
    );
    let provider = github().build();

    let out = w
        .run_feature(&path_with(&[bin, provider.bin_dir()]), "COM-01")
        .args(["--no-ci-check", "--implementer", "stand-in"])
        .output()
        .unwrap();

    let stderr = stderr(&out);
    let sent = std::fs::read_to_string(format!("{}.log", agent.display())).unwrap_or_default();
    assert!(out.status.success(), "{stderr}\n{sent}");
    let run = w.only_run();
    let events = w.stage_events(&run);
    assert!(
        events
            .iter()
            .any(|event| event.contains("implement_and_review") && event.contains("completed")),
        "{events:?}"
    );
    let logs = w.state.join("orq/runs").join(&run).join("logs");
    let log = std::fs::read_to_string(logs.join("implement.log")).unwrap_or_default();
    assert!(log.contains("said Adding the feature"), "{log}");
    assert!(
        log.contains("refused git push origin HEAD"),
        "a push is refused by the run's own rules: {log}"
    );
    assert!(
        stderr.contains("1 edit refused by the TDD phase guard"),
        "{stderr}\n{log}"
    );
    let prompts = sent.matches("\"session/prompt\"").count();
    assert_eq!(
        prompts, 1,
        "its work is done, so it is not told to go on after the refusal: {sent}"
    );
    // It is never started the way claude is, not for the pull request's description either.
    let starts: Vec<&str> = sent
        .lines()
        .filter_map(|line| line.strip_prefix("started with "))
        .collect();
    assert_eq!(starts, ["acp"], "{sent}");
}
