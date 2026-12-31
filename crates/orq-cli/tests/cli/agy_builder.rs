//! A run built by Google Antigravity (`agy`), the first agent described as a plug-in. Here `agy` is a stand-in.

use std::process::Output;

use orq_test_support::{write_agy_agent, write_ledger, LedgerEntry};
use serde_json::json;

use crate::support::{github, stderr, ProviderWorld, World};

/// What `agy models` prints, a Claude model among them.
const MODELS: &str = "[ \"$1\" = models ] && {\n\
    for effort in high medium low; do\n\
    printf 'gemini-4-neon-%s\\tGemini Neon\\nclaude-opus-5-%s\\tClaude Opus\\n' $effort $effort\n\
    done\n\
    exit\n\
    }\n\
    printf 'started with %s\\n' \"$*\" >> \"$log\"\n";

/// The turn of an agent that builds the feature and says it is done.
const BUILD: &str = "edit \"$PWD/feature.txt\" done\n\
    command_line 'git add feature.txt'\n\
    command_line 'git commit -m feature'\n\
    marker=$(printf '%s' \"$line\" | grep -o '/[^ \"]*/implement.done' | head -1)\n\
    edit \"$marker\" OK\n\
    answer '{\"stopReason\":\"end_turn\",\"usage\":{\"inputTokens\":120,\"cachedReadTokens\":80,\"outputTokens\":30}}'";

/// A project with the feature COM-01, on a machine where `agy` does `turns`.
fn world(tag: &str, turns: &str) -> ProviderWorld {
    let w = World::new("orq-agy-builder", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    crate::review_report_cli::commit(w.repo.root(), "project");
    let (bin, home) = (w.base.join("bin"), w.base.join("home"));
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(home.join(".gemini/antigravity-cli")).unwrap();
    // Who commits is in the person's home, which the agent keeps.
    std::fs::write(
        home.join(".gitconfig"),
        "[user]\nname = t\nemail = t@example.com\n",
    )
    .unwrap();
    write_agy_agent(&bin.join("agy"), MODELS, turns);
    w.with_provider(github().build())
}

/// Runs COM-01 with `agy` as the implementer.
fn run(w: &ProviderWorld) -> Output {
    run_with(w, "agy/gemini-4-neon/high", &[])
}

/// The same with the implementer named and `extra` arguments.
fn run_with(w: &ProviderWorld, implementer: &str, extra: &[&str]) -> Output {
    w.run_feature(&w.path, "COM-01")
        .args(["--no-ci-check", "--implementer", implementer])
        .args(extra)
        .env("HOME", w.base.join("home"))
        .output()
        .unwrap()
}

#[test]
fn a_claude_model_named_for_the_run_or_in_its_settings_is_refused_before_agy_starts() {
    for (tag, settings, extra) in [
        ("flag", "", &["--model", "claude-opus-5"][..]),
        ("flag-check", "", &["--model", "claude-opus-5", "--check"]),
        ("settings", "model = \"claude-opus-5\"\n", &[]),
    ] {
        let w = world(tag, BUILD);
        w.run_settings(settings);

        let refused = run_with(&w, "agy/gemini-4-neon/high", extra);

        let said = stderr(&refused);
        assert!(!refused.status.success(), "{tag}: {said}");
        assert!(
            said.contains("does not run agy with claude-opus-5"),
            "{tag}: {said}"
        );
        assert!(!sent(&w).contains("started with"), "{tag}: {}", sent(&w));
    }
}

/// What `agy` was started with and sent.
fn sent(w: &ProviderWorld) -> String {
    std::fs::read_to_string(w.base.join("bin/agy.log")).unwrap_or_default()
}

#[test]
fn a_run_is_built_by_agy_from_start_to_delivery_and_shows_its_tokens() {
    let w = world("build", BUILD);

    let out = run(&w);

    let sent = sent(&w);
    assert!(out.status.success(), "{sent}\n{}", stderr(&out));
    let implemented = w
        .payloads_of("stage.completed")
        .into_iter()
        .find(|ended| !ended["usage"].is_null());
    assert_eq!(
        implemented.expect("the build's tokens are stored")["usage"],
        json!({"input": 120, "cached_input": 80, "output": 30})
    );
    // Started once, for the build: over the protocol, with no server of its own and no way to approve by itself.
    let starts: Vec<&str> = sent
        .lines()
        .filter_map(|line| line.strip_prefix("started with "))
        .collect();
    assert_eq!(starts, ["--no-server acp"], "{sent}");
}

#[test]
fn agy_builds_with_the_model_and_the_thinking_level_chosen_for_the_run() {
    let turns = format!("echo \"builds with $model $effort\" >> \"$log\"\n{BUILD}");
    let w = world("chosen", &turns);

    let out = run_with(&w, "agy/gemini-helium/low", &[]);

    let sent = sent(&w);
    assert!(out.status.success(), "{sent}\n{}", stderr(&out));
    assert!(sent.contains("builds with gemini-helium low"), "{sent}");
}

#[test]
fn a_used_up_quota_and_a_missing_sign_in_stop_the_run_with_that_reason_until_it_is_resumed() {
    for (tag, error, reason) in [
        (
            "quota",
            "429 'RESOURCE_EXHAUSTED: try later'",
            "agy has used up its quota",
        ),
        (
            "sign-in",
            "401 'You are not signed in'",
            "agy is not signed in",
        ),
    ] {
        let turns = format!("[ -e \"$0.settled\" ] || {{ fail {error}; return; }}\n{BUILD}");
        let w = world(tag, &turns);

        let stopped = run(&w);

        let said = stderr(&stopped);
        assert!(!stopped.status.success(), "{tag}: {said}");
        assert!(said.contains(reason), "{tag}: {said}");
        let run_id = w.only_run();
        let ended = w.stage_events(&run_id).join("\n");
        assert!(!ended.contains("push"), "{tag}: {ended}");

        std::fs::write(w.base.join("bin/agy.settled"), "").unwrap();
        let resumed = World::orq(&w, &w.path)
            .args(["run", "resume", &run_id, "--yes", "--no-ci-check"])
            .arg("--repo")
            .arg(w.repo.root())
            .env("HOME", w.base.join("home"))
            .output()
            .unwrap();
        assert!(resumed.status.success(), "{tag}: {}", stderr(&resumed));
    }
}
