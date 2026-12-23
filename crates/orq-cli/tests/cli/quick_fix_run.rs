//! A ledger entry still marked `quickFix: true` (from before the quick-fix lane was removed) runs as a normal run:
//! the project's full gate, and in a merge-local project it is merged.

use orq_core::project_settings::Delivery;
use orq_test_support::{git, FakeAgent, FakeProvider};

use crate::support::{agent_script, printed, World};

#[test]
fn a_feature_marked_quick_fix_runs_the_full_gate_and_is_merged() {
    let world = World::new("orq-quick-fix-run", "merged");
    let entry = serde_json::json!({"featureName": "fix", "status": "pending", "dependsOn": [], "testFile": "tests/fix_test.rs", "targetFiles": ["src/fix.rs"], "quickFix": true, "description": "Pad the button."});
    std::fs::write(
        world.repo.root().join(".tdd-features.json"),
        serde_json::json!([entry]).to_string(),
    )
    .unwrap();
    // The full gate and the member gate each say which ran.
    let gated = world.base.join("gated");
    world.run_settings(&format!(
        "explain_failures = false\ngate = [\"sh\", \"-c\", \"echo full >> '{gated}'\"]\nmember_gate = [\"sh\", \"-c\", \"echo scoped >> '{gated}'\"]\n",
        gated = gated.display()
    ));
    world.save_delivery(Delivery::MergeLocal);
    let main_before = git(world.repo.root(), &["rev-parse", "main"]);

    let agent = FakeAgent::builder()
        .write_file("src/fix.rs", "changed\n")
        .commit("fix: pad the button")
        .build();
    for harness in ["claude", "pi"] {
        agent_script(&world.base.join("bin").join(harness), "", &agent);
    }
    let forge = FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .build();
    let w = world.with_provider(forge);

    let out = w
        .run_feature(&w.path, "fix")
        .arg("--no-ci-check")
        .env_remove("TDD_FEATURES_PATH")
        .env_remove("TDD_CONFIG_PATH")
        .output()
        .unwrap();
    let said = printed(&out);

    let gates = std::fs::read_to_string(&gated).unwrap_or_default();
    assert!(gates.lines().any(|line| line == "full"), "{gates}\n{said}");
    assert!(
        !gates.lines().any(|line| line == "scoped"),
        "{gates}\n{said}"
    );
    assert!(said.contains("state: merged"), "{said}");
    assert_ne!(git(w.repo.root(), &["rev-parse", "main"]), main_before);
}
