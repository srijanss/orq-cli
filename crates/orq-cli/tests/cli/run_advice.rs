//! A run that stops asks for advice as it ends and does not wait for it; `orq serve` gives it, with the
//! run's implementer as a read-only session in the run's worktree.

use orq_test_support::{write_executable, write_ledger_bytes};
use serde_json::json;

use crate::chore_kind_run::orq_in_project;
use crate::orq_serve::{announced, plain_serve};
use crate::support::{github, printed, wait_until, ProviderWorld, World};

/// A run of a `kind` feature whose session failed, with a `claude` that answers a read-only session.
fn failed_run(tag: &str, kind: &str) -> ProviderWorld {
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
    });
    std::fs::write(bin.join("advice.json"), answer.to_string()).unwrap();
    write_executable(
        &bin.join("claude"),
        &format!(
            "#!/bin/sh\ncase \"$*\" in *Read,Grep,Glob*) pwd -P > '{dir}/advised-in'; \
             printf '%s' \"$*\" > '{dir}/advice-prompt'; cat '{dir}/advice.json'; exit 0;; esac\nexit 1\n",
            dir = bin.display()
        ),
    );
    let w = w.with_provider(github().build());
    let args = ["run", "--feature", "COM-01", "--remote", "origin"];
    let out = orq_in_project(
        &w,
        &[&args[..], &["--target", "main", "--no-ci-check"]].concat(),
    );
    assert!(!out.status.success(), "{}", printed(&out));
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
    let seen = |name: &str| std::fs::read_to_string(w.base.join("bin").join(name)).unwrap();
    let worktree = std::fs::canonicalize(store.load(&run_id).unwrap().worktree).unwrap();
    assert_eq!(seen("advised-in").trim(), worktree.to_str().unwrap());
    assert!(seen("advice-prompt").contains("Keep the total in cents."));
}

#[test]
fn a_failed_investigate_run_asks_for_no_advice() {
    let w = failed_run("investigate", "investigate");
    let advice = orq_orchestrator::run_advice(&w.store(), &w.only_run()).unwrap();
    assert_eq!(advice, None);
}
