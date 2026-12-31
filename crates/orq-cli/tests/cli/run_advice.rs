//! A run that stops asks for advice as it ends and does not wait for it; `orq serve` gives it, with the
//! run's implementer as a read-only session in the run's worktree, and resumes the run with it where the
//! project asks for that.

use orq_core::project_settings::ProjectSettings;
use orq_test_support::{write_executable, write_ledger_bytes};
use serde_json::json;

use crate::chore_kind_run::orq_in_project;
use crate::orq_serve::{announced, plain_serve};
use crate::support::{github, printed, wait_until, ProviderWorld, World};

/// A project with a `kind` feature whose sessions fail, with a `claude` that answers a read-only session.
fn failing_world(tag: &str, kind: &str) -> ProviderWorld {
    let w = World::new("orq-cli-run-advice", tag);
    let entries = json!([{"featureName": "COM-01", "status": "pending", "dependsOn": [], "kind": kind,
        "description": "Keep the total in cents.", "testFile": "tests/feature_test.rs", "targetFiles": []}]);
    write_ledger_bytes(w.repo.root(), entries.to_string().as_bytes());
    w.run_settings("explain_failures = false\n");
    let bin = w.base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let answer = json!({
        "what_happened": "The session ended before it wrote anything.",
        "recommendation": "resume as it is",
        "why": "Nothing in the code is wrong.",
        "needs_owner": false,
    });
    std::fs::write(bin.join("advice.json"), answer.to_string()).unwrap();
    write_executable(
        &bin.join("claude"),
        &format!(
            "#!/bin/sh\ncase \"$*\" in *Read,Grep,Glob*) pwd -P > '{dir}/advised-in'; \
             printf '%s' \"$*\" > '{dir}/advice-prompt'; cat '{dir}/advice.json'; exit 0;; esac\n\
             printf '%s\\n' \"$*\" >> '{dir}/prompts'\nexit 1\n",
            dir = bin.display()
        ),
    );
    w.with_provider(github().build())
}

/// Runs the project's feature, which fails.
fn fail(w: &ProviderWorld) {
    let args = ["run", "--feature", "COM-01", "--remote", "origin"];
    let out = orq_in_project(
        w,
        &[&args[..], &["--target", "main", "--no-ci-check"]].concat(),
    );
    assert!(!out.status.success(), "{}", printed(&out));
}

fn failed_run(tag: &str, kind: &str) -> ProviderWorld {
    let w = failing_world(tag, kind);
    fail(&w);
    w
}

#[test]
fn a_failed_run_ends_without_its_advice_and_orq_serve_gives_it() {
    let w = failed_run("failed", "tdd");
    let (store, run_id) = (w.store(), w.only_run());
    let advice = || orq_orchestrator::run_advice(&store, &run_id).unwrap();
    assert!(store
        .events(&run_id)
        .unwrap()
        .iter()
        .any(|event| event.kind == "run.completed"));
    assert_eq!(advice(), Some(json!({"status": "working"})));

    let mut serve = plain_serve(&w.base, w.repo.root());
    serve.env("PATH", &w.path);
    let _server = announced(serve);
    wait_until("the advice is stored", || {
        advice().is_some_and(|advice| advice["status"] != "working")
    });

    let given = advice().unwrap();
    assert_eq!(given["recommendation"], "resume as it is", "{given}");
    let implementer = &store.load(&run_id).unwrap().profiles["implementer"];
    assert_eq!(
        given["given_by"],
        json!({"harness": "claude", "model": implementer.model}),
        "{given}"
    );
    let seen = |name: &str| std::fs::read_to_string(w.base.join("bin").join(name)).unwrap();
    let worktree = std::fs::canonicalize(store.load(&run_id).unwrap().worktree).unwrap();
    assert_eq!(seen("advised-in").trim(), worktree.to_str().unwrap());
    assert!(seen("advice-prompt").contains("Keep the total in cents."));
}

#[test]
fn a_run_built_by_agy_gets_its_advice_from_its_reviewer_when_its_project_names_no_implementer() {
    let w = failing_world("agy", "tdd");
    write_executable(
        &w.base.join("bin/agy"),
        "#!/bin/sh\n[ \"$1\" = models ] && printf 'gemini-4-neon-high\\tGemini Neon\\n' && exit\nexit 1\n",
    );
    std::fs::write(
        w.repo.root().join(".orq.toml"),
        "[models.second]\nharness = \"claude\"\nmodel = \"sonnet\"\n",
    )
    .unwrap();
    let out = w
        .run_feature(&w.path, "COM-01")
        .args(["--no-ci-check", "--implementer", "agy/gemini-4-neon/high"])
        .args(["--reviewer", "second"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", printed(&out));
    let (store, run_id) = (w.store(), w.only_run());
    let built_by = &store.load(&run_id).unwrap().profiles["implementer"];
    assert_eq!(built_by.harness, "agy", "{}", printed(&out));

    let mut serve = plain_serve(&w.base, w.repo.root());
    serve.env("PATH", &w.path);
    let _server = announced(serve);
    let advice = || orq_orchestrator::run_advice(&store, &run_id).unwrap();
    wait_until("the advice is stored", || {
        advice().is_some_and(|advice| advice["status"] != "working")
    });

    let given = advice().unwrap();
    assert_eq!(given["recommendation"], "resume as it is", "{given}");
    assert_eq!(
        given["given_by"],
        json!({"harness": "claude", "model": "sonnet"}),
        "{given}"
    );
}

#[test]
fn orq_serve_resumes_a_failed_run_with_its_advice_and_its_owner_hears_only_of_the_stop_that_is_theirs(
) {
    let w = failing_world("resumed", "tdd");
    let bin = w.base.join("bin");
    let answer = "Round each line to whole cents,\nand keep the \"total\" name.";
    let advice = json!({
        "what_happened": "The session could not tell how to round.",
        "recommendation": "resume with this answer",
        "answer": answer,
        "why": "The feature asks for cents.",
        "needs_owner": false,
    });
    std::fs::write(bin.join("advice.json"), advice.to_string()).unwrap();
    let heard = w.base.join("heard.txt");
    w.run_settings(&format!(
        "explain_failures = false\nnotify_cmd = [\"sh\", \"-c\", \"printf '%s\\\\n' \\\"$NOTIFY_MESSAGE\\\" >> '{}'\"]\n",
        heard.display()
    ));
    let root = std::fs::canonicalize(w.repo.root()).unwrap();
    w.save_settings(&ProjectSettings {
        resume_stopped_runs: true,
        ..ProjectSettings::default()
    });
    let mut serve = World::orq(&w, &w.path);
    serve
        .args(["serve", "--listen", "127.0.0.1:0"])
        .env("ORQ_REMOTE_PROJECTS_ROOT", root.parent().unwrap())
        .current_dir(&root);
    let _server = announced(serve);

    fail(&w);
    let store = w.store();
    wait_until("the run is resumed", || store.run_ids().unwrap().len() == 2);
    wait_until("the owner is told", || heard.exists());
    // Only the advice has the answer, so a session was given it by the resume.
    let prompts = std::fs::read_to_string(bin.join("prompts")).unwrap();
    assert!(prompts.contains(answer), "{prompts}");

    // The resumed run stopped on the same problem, which leaves it to the owner.
    let heard = std::fs::read_to_string(&heard).unwrap();
    assert_eq!(heard.lines().count(), 1, "{heard}");
    assert!(
        heard.contains("COM-01") && heard.contains("a decision is needed"),
        "{heard}"
    );
    assert_eq!(store.run_ids().unwrap().len(), 2);
}

#[test]
fn a_failed_investigate_run_asks_for_no_advice() {
    let w = failed_run("investigate", "investigate");
    let advice = orq_orchestrator::run_advice(&w.store(), &w.only_run()).unwrap();
    assert_eq!(advice, None);
}
