//! After each session stage orq compares the files the run's commits changed with the files its
//! features declare (their `targetFiles` and test files, and those of the features its sessions
//! started) and records any others as `session.undeclared_files`. Tests under `tests/`, lockfiles and
//! the web bundle rebuilt from a declared source are not counted. Nothing is blocked: the run goes on
//! and its ending note names the files.

use std::process::Output;

use orq_test_support::{git, write_ledger_bytes, FakeAgent, GitFixture};

use crate::support::{agent_script, github, printed, text, ProviderWorld, World};

/// A ledger whose COM-01 declares `src/feature.rs` and its test file, plus `extra` entries as given.
fn ledger(extra: &[serde_json::Value]) -> String {
    let mut entries = vec![serde_json::json!({
        "featureName": "COM-01",
        "status": "pending",
        "dependsOn": [],
        "testFile": "tests/feature_test.rs",
        "targetFiles": ["src/feature.rs"],
    })];
    entries.extend(extra.iter().cloned());
    serde_json::to_string_pretty(&entries).unwrap() + "\n"
}

/// A repository with a pushed `main` holding an existing test and lockfile, the ledger, and `run_toml`.
fn world(tag: &str, run_toml: &str, ledger_text: &str) -> ProviderWorld {
    let repo = GitFixture::new();
    std::fs::create_dir_all(repo.root().join("crates/app/tests")).unwrap();
    std::fs::write(repo.root().join("crates/app/tests/old.rs"), "old\n").unwrap();
    std::fs::write(repo.root().join("Cargo.lock"), "old\n").unwrap();
    git(repo.root(), &["add", "."]);
    git(
        repo.root(),
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-q",
            "-m",
            "an existing test and lockfile",
        ],
    );
    let w = World::of(repo, "orq-undeclared", tag);
    write_ledger_bytes(w.repo.root(), ledger_text.as_bytes());
    w.run_settings(run_toml);
    w.with_provider(github().build())
}

/// `orq <args> --repo <repo>` with a `claude` that runs `script` (a shell fragment) before running
/// `agent`.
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

/// `orq run` of COM-01 with `extra` arguments, and `agent` and `script` as in [`orq`].
fn run(w: &ProviderWorld, agent: &FakeAgent, script: &str, extra: &[&str]) -> Output {
    let mut args = vec![
        "run",
        "--feature",
        "COM-01",
        "--remote",
        "origin",
        "--target",
        "main",
        "--no-ci-check",
    ];
    args.extend_from_slice(extra);
    orq(w, agent, script, &args)
}

/// An implementer that writes each of `files` and commits them.
fn agent_writing(files: &[&str]) -> FakeAgent {
    let mut builder = FakeAgent::builder();
    for file in files {
        builder = builder.write_file(file, "changed\n");
    }
    builder.commit("feat: add the feature").build()
}

#[test]
fn a_change_outside_the_features_files_is_recorded_and_named_in_the_ending_note() {
    let w = world("outside", "explain_failures = false\n", &ledger(&[]));
    let agent = agent_writing(&["src/feature.rs", "src/other.rs"]);
    let output = run(&w, &agent, "", &[]);

    let stderr = text(&output.stderr);
    assert!(
        text(&output.stdout).contains("state: review_ready"),
        "{}\n{stderr}",
        text(&output.stdout)
    );
    assert_eq!(
        w.payloads_of("session.undeclared_files"),
        vec![serde_json::json!({"files": ["src/other.rs"], "stage": "implement_and_review"})]
    );
    assert!(
        stderr.contains("changed outside its features' files: src/other.rs (implement)"),
        "{stderr}"
    );
}

#[test]
fn changes_only_to_declared_files_tests_lockfiles_and_the_rebuilt_bundle_record_nothing() {
    let web = serde_json::json!({
        "featureName": "WEB-01",
        "status": "pending",
        "dependsOn": [],
        "testFile": "-p orq-remote --test web_run_steps",
        "targetFiles": ["crates/orq-remote/web-src/src/main.jsx"],
    });
    let w = world("declared", "explain_failures = false\n", &ledger(&[web]));
    // The session starts WEB-01, so its files are the run's too.
    let log =
        r#"printf '%s\n' '{"event": "init_feature", "featureName": "WEB-01"}' >> .tdd-session.log"#;
    let ledger_after = w.base.join("ledger-after.json");
    let mut after = crate::support::ledger(w.repo.root());
    after[0]["status"] = "in_progress".into();
    after[1]["status"] = "completed".into();
    std::fs::write(&ledger_after, after.to_string()).unwrap();
    let script = format!(
        "{log}\ncp '{}' '{}'",
        ledger_after.display(),
        w.repo.root().join(".tdd-features.json").display()
    );
    let agent = agent_writing(&[
        "src/feature.rs",
        "tests/feature_test.rs",
        "crates/app/tests/old.rs",
        "Cargo.lock",
        "crates/orq-remote/web-src/src/main.jsx",
        "crates/orq-remote/web/app.react.js",
        "crates/orq-remote/web/app.react.js.stamp",
        "crates/orq-remote/web/sw.js",
    ]);
    let output = run(&w, &agent, &script, &[]);

    let stderr = text(&output.stderr);
    assert!(
        text(&output.stdout).contains("state: review_ready"),
        "{}\n{stderr}",
        text(&output.stdout)
    );
    assert_eq!(
        w.payloads_of("session.undeclared_files"),
        Vec::<serde_json::Value>::new()
    );
    assert!(
        !stderr.contains("changed outside its features' files"),
        "{stderr}"
    );
}

#[test]
fn a_gate_fix_sessions_change_outside_the_features_files_is_recorded_under_its_stage() {
    let w = world(
        "gate-fix",
        "gate = [\"sh\", \"-c\", \"test -e fixed.txt\"]\nexplain_failures = false\n",
        &ledger(&[]),
    );
    let agent = agent_writing(&["src/feature.rs"]);
    let script = "case \"$*\" in *'local gate failed'*)\n  echo fixed > fixed.txt\n  git add fixed.txt\n  exec git -c user.name=Fixer -c user.email=fixer@example.invalid commit -q -m fix\nesac";
    let output = run(&w, &agent, script, &[]);

    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert_eq!(
        w.payloads_of("session.undeclared_files"),
        vec![serde_json::json!({"files": ["fixed.txt"], "stage": "gate_fix"})]
    );
    assert!(
        stderr.contains("changed outside its features' files: fixed.txt (gate fix)"),
        "{stderr}"
    );
}

/// A rebase-fix session's own file is recorded under its stage; what the moved main brought, here
/// `upstream.txt`, is not the run's change and is never named.
#[test]
fn a_rebase_fix_sessions_change_outside_the_features_files_is_recorded_and_upstream_files_are_not()
{
    let w = world(
        "rebase-fix",
        "gate = [\"true\"]\nexplain_failures = false\n",
        &ledger(&[]),
    );
    let agent = agent_writing(&["src/feature.rs"]);
    let root = w.repo.root().display().to_string();
    let done = w.base.join("moved").display().to_string();
    // While the implement session works, another run's local merge commits src/feature.rs and upstream.txt on main.
    let move_main = format!(
        "[ -f '{done}' ] || {{ touch '{done}'; mkdir -p '{root}/src' && printf 'theirs\\n' > '{root}/src/feature.rs' && printf 'up\\n' > '{root}/upstream.txt' && git -C '{root}' add src/feature.rs upstream.txt && git -C '{root}' -c user.name=Someone -c user.email=someone@example.invalid commit -q -m 'other: feature'; }}"
    );
    let resolve = "printf 'merged\\n' > src/feature.rs && printf 'x\\n' > resolve-extra.txt && git add src/feature.rs resolve-extra.txt && GIT_EDITOR=true git -c user.name=Fixer -c user.email=fixer@example.invalid rebase --continue";
    let script = format!(
        "case \"$*\" in\n*'The rebase of this run'*) {resolve}; exit 0;;\nesac\n{move_main}"
    );
    let output = run(&w, &agent, &script, &["--delivery", "merge-local"]);

    let stderr = text(&output.stderr);
    assert!(
        text(&output.stdout).contains("state: merged"),
        "{}\n{stderr}",
        text(&output.stdout)
    );
    assert_eq!(
        w.payloads_of("session.undeclared_files"),
        vec![serde_json::json!({"files": ["resolve-extra.txt"], "stage": "rebase_fix"})]
    );
    assert!(
        stderr.contains("changed outside its features' files: resolve-extra.txt (rebase fix)"),
        "{stderr}"
    );
    assert!(!stderr.contains("upstream.txt"), "{stderr}");
}

/// A resumed run's implement session is told, once each, the files the run it resumes changed
/// outside its features' files.
#[test]
fn a_resumed_runs_session_is_told_the_files_the_failed_run_changed_outside_its_features() {
    let w = world("resumed", "explain_failures = false\n", &ledger(&[]));
    let ledger_path = w
        .repo
        .root()
        .join(".tdd-features.json")
        .display()
        .to_string();
    let prompt_file = w.base.join("prompt.txt");
    // As the agent's TDD server does, the session marks COM-01 started; the implement prompt is kept.
    let script = format!(
        "sed -i -E 's/\"status\": \"[a-z_]+\"/\"status\": \"in_progress\"/' '{ledger_path}'\ncase \"$*\" in *'Before start_review'*) printf '%s' \"$*\" > '{}';; esac",
        prompt_file.display()
    );
    let failing = FakeAgent::builder()
        .write_file("src/feature.rs", "half\n")
        .write_file("src/other.rs", "x\n")
        .commit("wip")
        .exit_code(3)
        .build();
    let failed = run(&w, &failing, &script, &[]);
    assert!(
        text(&failed.stdout).contains("failed"),
        "{}",
        printed(&failed)
    );
    assert_eq!(
        w.payloads_of("session.undeclared_files"),
        vec![serde_json::json!({"files": ["src/other.rs"], "stage": "implement_and_review"})]
    );
    let run_id = w.only_run();

    let finishing = agent_writing(&["src/feature.rs"]);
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
    assert!(
        prompt.contains("<undeclared-files>\n\"src/other.rs\"\n</undeclared-files>"),
        "{prompt}"
    );
    assert_eq!(prompt.matches("\"src/other.rs\"").count(), 1, "{prompt}");
}
