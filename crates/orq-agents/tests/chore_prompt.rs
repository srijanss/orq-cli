//! A chore feature (ledger `kind: chore`) runs without the TDD cycle: the prompt names the chores, says how to
//! do them and how their review is handled, and a run of chores only says nothing of the TDD tools.

use orq_agents::{adapter_for, ImplementRequest, ModelSpec, ReviewAgain};

fn spec(harness: &str, model: &str) -> ModelSpec {
    ModelSpec { harness: harness.to_string(), model: model.to_string(), thinking: None }
}

fn request<'a>(implementer: &str, features: &'a [&'a str], chore_features: &'a [&'a str]) -> ImplementRequest<'a> {
    ImplementRequest {
        features,
        implementer: spec(implementer, "opus"),
        reviewer: spec("pi", "openai/gpt-6-astra"),
        context: None,
        exit_marker: Some("/logs/implement.done"),
        attended: false,
        unattended: false,
        remote_control: None,
        handoff: None,
        continuing: None,
        review_again: None,
        leave_full_suite_to_gate: false,
        allowed_commands: &[],
        declared_files: &[],
        answer: None,
        undeclared_files: &[],
        reopened_findings: &[],
        frontend: false,
        design_in_session: false,
        changed_crates: None,
        refactor_features: &[],
        chore_features,
        feature_specs: &[],
    }
}

fn prompt(request: &ImplementRequest<'_>) -> Result<String, orq_agents::AdapterError> {
    Ok(adapter_for(&request.implementer.harness).unwrap().implement_argv(request)?.last().unwrap().clone())
}

const WORDING: &str = "Each is a chore (a dependency upgrade, a migration, a build step, a config change) and runs without the TDD cycle, whatever the skill says: open no TDD feature for it and make the change with your own file tools. Do what the spec says; add or change tests only where behaviour changes. Run the project's allowed commands the change needs, and run the affected suites before finishing, through run_tests with no feature open (a check, with a regressionScope naming them). Commit the change, with a message that starts `chore(<feature>):`.";

const REVIEW_WORDING: &str = "Review runs as usual, and this is a chore: the review checks the change does what the spec says and breaks nothing, and does not ask for tests of behaviour the chore did not change. Fix a finding without the TDD cycle too, adding a test only where the fix changes behaviour; reject a finding that only asks for tests of unchanged behaviour (record_review_finding, status rejected, with that reason). The finish rule applies.";

#[test]
fn the_chore_features_of_a_run_are_named_with_how_to_do_and_review_them() {
    for harness in ["claude", "pi"] {
        let prompt = prompt(&request(harness, &["a", "b", "c"], &["a", "c"])).unwrap();
        assert!(prompt.contains(&format!("\n\nChore features: a, c. {WORDING} {REVIEW_WORDING}")), "{harness}: {prompt}");
        assert_eq!(prompt.matches("Chore features").count(), 1, "{prompt}");
    }
}

/// A resumed run of chores carries on from the branch's commits without opening a feature, and is still told the
/// work is a chore.
#[test]
fn a_resumed_chore_run_is_still_told_it_is_a_chore() {
    let continuing = orq_agents::Continuing { run: "run-1", base: "0123456789abcdef", log: "abc chore(a): bump\n", open_feature: None };
    let mut resumed = request("claude", &["a"], &["a"]);
    resumed.continuing = Some(continuing.clone());
    let said = prompt(&resumed).unwrap();
    assert!(said.contains("This run continues run-1, which started a and did not finish it."), "{said}");
    assert!(said.contains("Continue a from those commits, without the TDD cycle, as the chore wording below says."), "{said}");
    assert!(!said.contains("init_feature"), "{said}");
    assert!(said.contains("Review runs as usual, and this is a chore"), "{said}");
}

/// A resumed group of chores and tdd features opens only the tdd ones again in the TDD state; a chore carries on
/// from the commits.
#[test]
fn a_resumed_group_opens_only_its_tdd_features_again() {
    let continuing = orq_agents::Continuing { run: "run-1", base: "0123456789abcdef", log: "abc feat(a): first\n", open_feature: None };
    let mut mixed = request("claude", &["a", "b", "c"], &["b"]);
    mixed.continuing = Some(continuing);
    let said = prompt(&mixed).unwrap();
    assert!(said.contains("This run continues run-1, which started a, b, c and did not finish it."), "{said}");
    assert!(said.contains("Continue a, c under the same featureName: call init_feature with \"a\", \"c\" and never create a new feature for this work. Continue b from those commits, without the TDD cycle, as the chore wording below says."), "{said}");
    assert!(!said.contains("\"b\""), "the chore is never opened in the TDD state: {said}");
}

/// A review asked for again is still told the work is a chore.
#[test]
fn a_chore_run_reviewed_again_is_still_told_it_is_a_chore() {
    let mut again = request("pi", &["a"], &["a"]);
    again.review_again = Some(ReviewAgain { from: "0123456789abcdef", findings: "F1 medium: missing test", failed: false });
    let said = prompt(&again).unwrap();
    assert!(said.contains("Review runs as usual, and this is a chore"), "{said}");
}

/// The TDD tools no chore uses.
const TDD_TOOLS: [&str; 4] = ["init_feature", "write_code", "drill_down", "complete_feature"];

#[test]
fn a_run_of_chores_only_says_nothing_of_the_tdd_tools_and_still_stops_on_a_refusal() {
    let declared = ["Cargo.toml".to_string()];
    let mut chores = request("claude", &["a", "b"], &["a", "b"]);
    chores.declared_files = &declared;
    let said = prompt(&chores).unwrap();
    for tool in TDD_TOOLS {
        assert!(!said.contains(tool), "{tool} in:\n{said}");
    }
    for wording in [
        "When an edit, a file change or a command the work needs is refused (by a hook or the run's permissions), never edit around it silently: commit what is done and passing, then stop and say PROBLEM in implement.done: each refused file or command, why the work needs it, and what is left.",
        "The features declare the files listed below.",
        "Before start_review, check each committed file outside them is needed and tested, and name it and why in implement.done.",
    ] {
        assert!(said.contains(wording), "{wording:?} missing from:\n{said}");
    }

    let mut mixed = request("claude", &["a", "b"], &["b"]);
    mixed.declared_files = &declared;
    let prompt = prompt(&mixed).unwrap();
    for tool in ["init_feature(reviewFindingId=...)", "write_code", "drill_down"] {
        assert!(prompt.contains(tool), "a run with a tdd feature keeps {tool}:\n{prompt}");
    }
}
