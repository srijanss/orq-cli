//! A project's backup reviewer does the reviews of its runs once the usage limit of their reviewer
//! is reached.

use std::process::Output;

use orq_core::project_settings::{ProjectAgent, ProjectSettings};
use orq_test_support::{write_executable, write_ledger, FakeAgent, LedgerEntry};
use serde_json::{json, Value};

use crate::delivery_review_stage::answer;
use crate::support::{
    agent_script, committing_agent, github, printed, ProviderWorld, World, SKIP_GATE_FIX,
};

const BACKUP_MODEL: &str = "backup-model";

/// A project whose reviewer is pi and whose backup is claude with [`BACKUP_MODEL`]. The backup answers
/// a review with "ready"; asked with any other model, claude does the run's work.
fn world(tag: &str) -> (ProviderWorld, FakeAgent) {
    let agent = committing_agent();
    let w = World::new("orq-backup-reviewer", tag);
    // The TDD tooling's own files are ignored, as a project ignores them.
    std::fs::create_dir_all(w.repo.root().join(".git/info")).unwrap();
    std::fs::write(
        w.repo.root().join(".git/info/exclude"),
        ".tdd-config.json\n.tdd-review-rounds.json\n",
    )
    .unwrap();
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    backup_does(&w, &agent, "cat \"$0.answer\"; exit 0");
    let review = json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "result": answer("ready", json!([])),
    });
    std::fs::write(w.base.join("bin/claude.answer"), format!("{review}\n")).unwrap();
    chosen(&w, Some("claude"));
    (w.with_provider(github().build()), agent)
}

/// The project's settings name [`BACKUP_MODEL`] on this harness as the backup, or no backup.
fn chosen(w: &World, harness: Option<&str>) {
    w.save_settings(&ProjectSettings {
        backup_reviewer: harness.map(|harness| ProjectAgent {
            harness: harness.into(),
            model: BACKUP_MODEL.into(),
            effort: None,
        }),
        ..ProjectSettings::default()
    });
}

/// claude runs the shell line `does` when it is asked with the backup's model.
fn backup_does(w: &World, agent: &FakeAgent, does: &str) {
    let first =
        format!("case \"$*\" in *'--model {BACKUP_MODEL}'*) {does};; esac\n{SKIP_GATE_FIX}");
    agent_script(&w.base.join("bin/claude"), &first, agent);
}

/// The project's reviewer ends with this error of its model's provider.
fn reviewer_reports(w: &World, error: &str) {
    let ended = json!({
        "type": "message_end",
        "message": {
            "role": "assistant",
            "content": [],
            "stopReason": "error",
            "errorMessage": error,
        },
    });
    write_executable(
        &w.base.join("bin/pi"),
        &format!("#!/bin/sh\ncat <<'EOF'\n{ended}\nEOF\n"),
    );
}

/// Runs the feature to its end, merged into its target.
fn finished(w: &ProviderWorld) -> Output {
    let mut run = w.run_feature(&w.path, "COM-01");
    run.args(["--no-ci-check", "--delivery", "merge-local"]);
    let out = run.output().unwrap();
    // The exit code last: a failure's message is cut to its end.
    assert!(
        out.status.success(),
        "{}\nexit {:?}",
        printed(&out),
        out.status.code()
    );
    out
}

/// Runs the feature to its end, and returns the delivery review stored with it.
fn delivery_review(w: &ProviderWorld) -> Value {
    finished(w);
    orq_orchestrator::stored_delivery_review(&w.store(), &w.only_run())
        .unwrap()
        .expect("the delivery review is stored with the run")
}

#[test]
fn a_delivery_review_moves_to_the_backup_when_its_reviewer_reports_a_usage_limit() {
    let (w, _agent) = world("moves");
    reviewer_reports(&w, "429 You have hit your usage limit, key sk-secret");

    let stored = delivery_review(&w);

    assert_eq!(stored["status"], "reviewed", "{stored}");
    let by = &stored["reviewed_by"];
    assert_eq!(by["harness"], "claude", "{stored}");
    assert_eq!(by["model"], BACKUP_MODEL, "{stored}");
    assert_eq!(by["backup"], true, "{stored}");
    let why = by["why"].as_str().unwrap_or_default();
    assert!(why.contains("usage limit"), "{stored}");
    assert!(!stored.to_string().contains("sk-secret"), "{stored}");
}

#[test]
fn a_delivery_review_whose_backup_fails_too_is_unavailable_with_both_reasons() {
    let (w, agent) = world("both-fail");
    reviewer_reports(&w, "429 You have hit your usage limit");
    backup_does(&w, &agent, "exit 3");

    let stored = delivery_review(&w);

    assert_eq!(stored["status"], "unavailable", "{stored}");
    let reason = stored["reason"].as_str().unwrap_or_default();
    for said in ["usage limit", "backup", BACKUP_MODEL, "3"] {
        assert!(reason.contains(said), "{said}: {stored}");
    }
}

/// The review rounds are started by the session, so it is told the backup. The project's choice changes
/// while the run is paused, which is for its next runs.
#[test]
fn a_run_hands_its_backup_to_its_review_rounds_and_keeps_it_when_it_is_resumed() {
    for (tag, started_with, changed_to) in [
        ("kept", Some("claude"), None),
        ("none-added", None, Some("claude")),
    ] {
        let (w, agent) = world(tag);
        reviewer_reports(&w, "429 You have hit your usage limit");
        chosen(&w, started_with);
        let gate_runs = w.gate_pausing_once();
        let first = w
            .run_feature(&w.path, "COM-01")
            .arg("--no-ci-check")
            .output()
            .unwrap();
        let (run_id, store) = w.paused_run(&first, &gate_runs);
        let prompt = agent.first_run().unwrap().args.join(" ");
        let told = r#"backup={"model":"backup-model","reviewer":"claude"}"#;
        assert_eq!(prompt.contains(told), started_with.is_some(), "{prompt}");

        chosen(&w, changed_to);
        let out = w.resume(&run_id);

        assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
        let stored = orq_orchestrator::stored_delivery_review(&store, &w.resumed_run(&run_id))
            .unwrap()
            .expect("the delivery review is stored with the run");
        let moved = stored["reviewed_by"]["backup"] == true;
        assert_eq!(moved, started_with.is_some(), "{tag}: {stored}");
    }
}

/// The run says at its start why it goes on without the backup, and asks nobody to use it.
#[test]
fn a_run_goes_on_without_a_backup_that_cannot_review_here() {
    for (tag, backup, backup_model, allowed, why) in [
        ("not-here", "agy", BACKUP_MODEL, None, "agy"),
        (
            "not-allowed",
            "claude",
            BACKUP_MODEL,
            Some("main-model"),
            "allowedModels",
        ),
        ("the-reviewer", "pi", "main-model", None, "is the reviewer"),
    ] {
        let (w, agent) = world(tag);
        reviewer_reports(&w, "429 You have hit your usage limit");
        let agent_of = |harness: &str, model: &str| ProjectAgent {
            harness: harness.into(),
            model: model.into(),
            effort: None,
        };
        w.save_settings(&ProjectSettings {
            reviewer: Some(agent_of("pi", "main-model")),
            backup_reviewer: Some(agent_of(backup, backup_model)),
            ..ProjectSettings::default()
        });
        if let Some(model) = allowed {
            let config = json!({"reviewers": {"allowedModels": [model]}});
            std::fs::write(w.repo.root().join(".tdd-config.json"), config.to_string()).unwrap();
        }

        let out = finished(&w);

        let said = String::from_utf8_lossy(&out.stderr);
        assert!(
            said.lines()
                .any(|line| line.contains("backup reviewer") && line.contains(why)),
            "{tag}: {said}"
        );
        let events = w.payloads_of("backup_reviewer.dropped");
        assert_eq!(events.len(), 1, "{tag}: {events:?}");
        let message = events[0]["message"].as_str().unwrap_or_default();
        assert!(message.contains(why), "{tag}: {events:?}");
        let prompt = agent.first_run().unwrap().args.join(" ");
        assert!(!prompt.contains("backup="), "{tag}: {prompt}");
        let record = w.store().load(&w.only_run()).unwrap();
        assert!(!record.profiles.contains_key("backup_reviewer"), "{tag}");
    }
}

/// The session's tooling moves a review round to the backup by itself, and records who did each round.
#[test]
fn a_run_says_how_many_of_its_review_rounds_the_backup_did() {
    let (w, agent) = world("rounds");
    let round = |number: u32, reviewer: &str, model: &str| {
        format!(
            r#"{{"start":"BASE","head":"BASE","reviewer":"{reviewer}","model":"{model}","round":{number},"findings":[]}}"#
        )
    };
    let rounds = format!(
        r#"{{"review:x":[{},{}]}}"#,
        round(1, "pi", "main-model"),
        round(2, "claude", BACKUP_MODEL)
    );
    // Asked with the backup's model claude reviews; the implement session leaves the rounds.
    let first = format!(
        "case \"$*\" in *'--model {BACKUP_MODEL}'*) cat \"$0.answer\"; exit 0;; esac\n\
         {SKIP_GATE_FIX}\n\
         sed \"s/BASE/$(git rev-parse HEAD)/g\" > .tdd-review-rounds.json <<'EOF'\n{rounds}\nEOF"
    );
    agent_script(&w.base.join("bin/claude"), &first, &agent);

    finished(&w);

    let events = w.payloads_of("backup_reviewer.used");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["harness"], "claude", "{events:?}");
    assert_eq!(events[0]["model"], BACKUP_MODEL, "{events:?}");
    assert_eq!(events[0]["rounds"], 1, "{events:?}");
}

#[test]
fn a_reviewer_that_fails_for_another_reason_is_not_replaced_by_the_backup() {
    let (w, agent) = world("another-failure");
    reviewer_reports(&w, "500 internal server error");
    backup_does(&w, &agent, "touch \"$0.asked\"; cat \"$0.answer\"; exit 0");

    let stored = delivery_review(&w);

    assert_eq!(stored["status"], "unavailable", "{stored}");
    assert!(!w.base.join("bin/claude.asked").exists(), "{stored}");
}
