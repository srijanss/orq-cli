//! A resumed run's session is told when its worktree's TDD state still has the run's feature open, and
//! after a session orq puts back the declared files a TDD tool dropped from the ledger entry.

use std::process::Output;

use orq_test_support::FakeAgent;

use crate::support::{agent_script, github, ledger, printed, stderr, text, ProviderWorld, World};

fn ledger_text() -> String {
    let entries = vec![serde_json::json!({
        "featureName": "COM-01",
        "status": "pending",
        "dependsOn": [],
        "testFile": "tests/feature_test.rs",
        "targetFiles": ["src/feature.rs"],
    })];
    serde_json::to_string_pretty(&entries).unwrap() + "\n"
}

fn world(tag: &str) -> ProviderWorld {
    let w = World::new("orq-tdd-state", tag);
    std::fs::write(w.repo.root().join(".tdd-features.json"), ledger_text()).unwrap();
    w.run_settings("explain_failures = false\n");
    w.with_provider(github().build())
}

/// `orq` with a `claude` that runs the shell lines `script` and then `agent`.
fn orq(w: &ProviderWorld, agent: &FakeAgent, script: &str, args: &[&str]) -> Output {
    agent_script(&w.base.join("bin/claude"), script, agent);
    World::orq(w, &w.path)
        .args(args)
        .arg("--repo")
        .arg(w.repo.root())
        .env_remove("TDD_FEATURES_PATH")
        .output()
        .unwrap()
}

fn run(w: &ProviderWorld, agent: &FakeAgent, script: &str) -> Output {
    orq(
        w,
        agent,
        script,
        &[
            "run",
            "--feature",
            "COM-01",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
        ],
    )
}

/// The resumed session's prompt names the phase and depth the first session left open.
#[test]
fn a_resumed_session_is_told_the_feature_is_still_open_in_the_tdd_state() {
    let w = world("open");
    let ledger_path = w
        .repo
        .root()
        .join(".tdd-features.json")
        .display()
        .to_string();
    let prompt_file = w.base.join("prompt.txt");
    let open_state = r#"{"featureName":"fix-the-finding","stack":[{"testFile":"tests/feature_test.rs","targetFiles":[],"phase":"implement"},{"testFile":"tests/inner.rs","targetFiles":["src/feature.rs"],"phase":"verify_red"}],"phase":"verify_red"}"#;
    let script = format!(
        "case \"$*\" in\n*'This run continues'*) printf '%s' \"$*\" > '{}';;\n*) printf '%s' '{open_state}' > .tdd-state.json;;\nesac\nsed -i -E 's/\"status\": \"[a-z_]+\"/\"status\": \"in_progress\"/' '{ledger_path}'",
        prompt_file.display()
    );
    let failing = FakeAgent::builder()
        .write_file("src/feature.rs", "half\n")
        .commit("wip")
        .exit_code(3)
        .build();
    let failed = run(&w, &failing, &script);
    assert!(
        text(&failed.stdout).contains("failed"),
        "{}",
        printed(&failed)
    );
    let run_id = w.only_run();

    let finishing = FakeAgent::builder()
        .write_file("src/feature.rs", "done\n")
        .commit("feat: add the feature")
        .build();
    let resumed = orq(
        &w,
        &finishing,
        &script,
        &["run", "resume", &run_id, "--yes", "--no-ci-check"],
    );

    assert!(
        text(&resumed.stdout).contains("state: review_ready"),
        "{}",
        printed(&resumed)
    );
    let prompt = std::fs::read_to_string(&prompt_file).unwrap();
    assert!(prompt.contains("The feature fix-the-finding is still open in the TDD state: phase verify_red, depth 2."), "the feature the state names, not the run's: {prompt}");
}

/// A session whose TDD tool leaves the entry without the files it declared gets them back, and adds
/// the files the session declared.
#[test]
fn a_session_that_drops_the_declared_target_files_gets_them_put_back_with_its_own_kept() {
    let w = world("restore");
    let after = w.base.join("ledger-after.json");
    let mut entries: serde_json::Value = serde_json::from_str(&ledger_text()).unwrap();
    entries[0]["status"] = "completed".into();
    entries[0]["targetFiles"] = serde_json::json!(["src/added.rs"]);
    std::fs::write(&after, entries.to_string()).unwrap();
    let once = w.base.join("copied");
    let script = format!(
        "[ -e '{once}' ] || {{ cp '{}' '{}'; touch '{once}'; }}",
        after.display(),
        w.repo.root().join(".tdd-features.json").display(),
        once = once.display()
    );
    let agent = FakeAgent::builder()
        .write_file("src/feature.rs", "done\n")
        .write_file("src/added.rs", "done\n")
        .commit("feat: add the feature")
        .build();

    let output = run(&w, &agent, &script);

    assert!(
        text(&output.stdout).contains("state: review_ready"),
        "{}",
        printed(&output)
    );
    assert_eq!(
        ledger(w.repo.root())[0]["targetFiles"],
        serde_json::json!(["src/feature.rs", "src/added.rs"])
    );
    assert_eq!(
        w.payloads_of("ledger.target_files_restored"),
        vec![serde_json::json!({"feature": "COM-01", "restored": ["src/feature.rs"]})]
    );
}

/// A ledger a session leaves unreadable cannot get its files back: that is said, and no restoration is recorded.
#[test]
fn a_ledger_that_cannot_be_read_after_the_session_says_the_declared_files_were_not_put_back() {
    let w = world("unreadable");
    let script = format!(
        "printf 'not json' > '{}'",
        w.repo.root().join(".tdd-features.json").display()
    );
    let agent = FakeAgent::builder()
        .write_file("src/feature.rs", "done\n")
        .commit("feat: add the feature")
        .build();

    let output = run(&w, &agent, &script);

    assert!(
        stderr(&output)
            .contains("cannot read the feature ledger to put back the files its features declared"),
        "{}",
        stderr(&output)
    );
    assert_eq!(
        w.payloads_of("ledger.target_files_restored"),
        Vec::<serde_json::Value>::new()
    );
}

/// A ledger a session deleted cannot get its files back: that is said, and nothing is recreated.
#[test]
fn a_ledger_deleted_by_the_session_says_the_declared_files_were_not_put_back() {
    let w = world("deleted");
    let script = format!(
        "rm -f '{}'",
        w.repo.root().join(".tdd-features.json").display()
    );
    let agent = FakeAgent::builder()
        .write_file("src/feature.rs", "done\n")
        .commit("feat: add the feature")
        .build();

    let output = run(&w, &agent, &script);

    assert!(
        stderr(&output).contains(
            "the feature ledger is gone, so the files its features declared are not put back"
        ),
        "{}",
        stderr(&output)
    );
    assert_eq!(
        w.payloads_of("ledger.target_files_restored"),
        Vec::<serde_json::Value>::new()
    );
}

/// A feature a session removed from the ledger is said, and the others still get their files back.
#[test]
fn a_feature_missing_from_the_ledger_after_the_session_is_said() {
    let w = world("missing-entry");
    let script = format!(
        "printf '[]' > '{}'",
        w.repo.root().join(".tdd-features.json").display()
    );
    let agent = FakeAgent::builder()
        .write_file("src/feature.rs", "done\n")
        .commit("feat: add the feature")
        .build();

    let output = run(&w, &agent, &script);

    assert!(
        stderr(&output).contains(
            "COM-01 is no longer in the feature ledger, so the files it declared are not put back"
        ),
        "{}",
        stderr(&output)
    );
}

/// The ledger of a group of COM-01 (declaring src/feature.rs) and COM-02 (declaring src/other.rs).
fn group_ledger_text() -> String {
    let entries: Vec<serde_json::Value> =
        [("COM-01", "src/feature.rs"), ("COM-02", "src/other.rs")]
            .iter()
            .map(|(name, file)| {
                serde_json::json!({
                    "featureName": name,
                    "status": "pending",
                    "dependsOn": [],
                    "testFile": "tests/feature_test.rs",
                    "targetFiles": [file],
                })
            })
            .collect();
    serde_json::to_string_pretty(&entries).unwrap() + "\n"
}

/// `orq run` of the group COM-01,COM-02.
fn run_group(w: &ProviderWorld, agent: &FakeAgent, script: &str) -> Output {
    orq(
        w,
        agent,
        script,
        &[
            "run",
            "--group",
            "COM-01,COM-02",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
        ],
    )
}

/// In a group, a feature the session removed from the ledger is said, and a member that dropped its file
/// still gets it back, with its restoration recorded.
#[test]
fn a_group_member_missing_from_the_ledger_is_said_and_the_other_member_still_gets_its_file_back() {
    let w = world("group-missing");
    std::fs::write(
        w.repo.root().join(".tdd-features.json"),
        group_ledger_text(),
    )
    .unwrap();
    let after = w.base.join("ledger-after.json");
    let mut entries: serde_json::Value = serde_json::from_str(&group_ledger_text()).unwrap();
    entries.as_array_mut().unwrap().remove(0);
    entries[0]["targetFiles"] = serde_json::json!([]);
    std::fs::write(&after, entries.to_string()).unwrap();
    let script = format!(
        "cp '{}' '{}'",
        after.display(),
        w.repo.root().join(".tdd-features.json").display()
    );
    let agent = FakeAgent::builder()
        .write_file("src/feature.rs", "done\n")
        .write_file("src/other.rs", "done\n")
        .commit("feat: add both")
        .build();

    let output = run_group(&w, &agent, &script);

    let stderr = stderr(&output);
    assert!(
        stderr.contains(
            "COM-01 is no longer in the feature ledger, so the files it declared are not put back"
        ),
        "{stderr}"
    );
    assert!(!stderr.contains("COM-02 is no longer"), "{stderr}");
    assert_eq!(
        ledger(w.repo.root())[0]["targetFiles"],
        serde_json::json!(["src/other.rs"])
    );
    assert_eq!(
        w.payloads_of("ledger.target_files_restored"),
        vec![serde_json::json!({"feature": "COM-02", "restored": ["src/other.rs"]})]
    );
}

/// A ledger that cannot be saved (its lock path is a directory) is said once, nothing is recorded, the
/// entry stays as the session left it, and the run goes on.
#[test]
fn a_ledger_that_cannot_be_saved_says_the_files_were_not_put_back_and_the_run_goes_on() {
    let w = world("save-fails");
    let after = w.base.join("ledger-after.json");
    let mut entries: serde_json::Value = serde_json::from_str(&ledger_text()).unwrap();
    entries[0]["targetFiles"] = serde_json::json!([]);
    std::fs::write(&after, entries.to_string()).unwrap();
    let lock = w.repo.root().join(".tdd-features.json.lock");
    let script = format!(
        "cp '{}' '{}'\nrm -rf '{lock}'\nmkdir '{lock}'",
        after.display(),
        w.repo.root().join(".tdd-features.json").display(),
        lock = lock.display()
    );
    let agent = FakeAgent::builder()
        .write_file("src/feature.rs", "done\n")
        .commit("feat: add the feature")
        .build();

    let output = run(&w, &agent, &script);

    let stderr = stderr(&output);
    assert_eq!(
        stderr
            .matches("orq: cannot put the files COM-01 declared back in the ledger: could not write the ledger")
            .count(),
        1,
        "{stderr}"
    );
    assert_eq!(
        ledger(w.repo.root())[0]["targetFiles"],
        serde_json::json!([])
    );
    assert_eq!(
        w.payloads_of("ledger.target_files_restored"),
        Vec::<serde_json::Value>::new()
    );
    assert!(
        text(&output.stdout).contains("state: review_ready"),
        "{}\n{stderr}",
        text(&output.stdout)
    );
}

/// A feature that declared no files has nothing to put back, so a ledger or an entry the session removed
/// is not said.
#[test]
fn a_ledger_or_feature_removed_by_the_session_is_not_said_when_no_files_were_declared() {
    for (tag, script) in [
        ("nothing-gone", "rm -f"),
        ("nothing-missing", "printf '[]' >"),
    ] {
        let w = world(tag);
        let mut entries: serde_json::Value = serde_json::from_str(&ledger_text()).unwrap();
        entries[0]["targetFiles"] = serde_json::json!([]);
        std::fs::write(
            w.repo.root().join(".tdd-features.json"),
            entries.to_string(),
        )
        .unwrap();
        let script = format!(
            "{script} '{}'",
            w.repo.root().join(".tdd-features.json").display()
        );
        let agent = FakeAgent::builder()
            .write_file("src/feature.rs", "done\n")
            .commit("feat: add the feature")
            .build();

        let output = run(&w, &agent, &script);

        let stderr = stderr(&output);
        assert!(!stderr.contains("not put back"), "{tag}: {stderr}");
        assert_eq!(
            w.payloads_of("ledger.target_files_restored"),
            Vec::<serde_json::Value>::new(),
            "{tag}"
        );
    }
}

/// A session that keeps every declared file changes nothing and records nothing.
#[test]
fn a_session_that_keeps_the_declared_files_records_nothing() {
    let w = world("kept");
    let agent = FakeAgent::builder()
        .write_file("src/feature.rs", "done\n")
        .commit("feat: add the feature")
        .build();

    let output = run(&w, &agent, "");

    assert!(
        text(&output.stdout).contains("state: review_ready"),
        "{}",
        printed(&output)
    );
    assert_eq!(
        w.payloads_of("ledger.target_files_restored"),
        Vec::<serde_json::Value>::new()
    );
}
