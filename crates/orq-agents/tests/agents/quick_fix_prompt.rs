//! A quick fix runs light: the session is told to make the smallest change, add one regression test where
//! behaviour changes, run only the related tests, have one review round and fix its findings, with no planning
//! step; it is not told to run crate suites.

use orq_agents::{adapter_for, ImplementRequest, ModelSpec};

fn spec(harness: &str, model: &str) -> ModelSpec {
    ModelSpec {
        harness: harness.to_string(),
        model: model.to_string(),
        thinking: None,
    }
}

fn request<'a>(implementer: &str, quick_fix: bool) -> ImplementRequest<'a> {
    ImplementRequest {
        features: &["pad-button"],
        implementer: spec(implementer, "sonnet"),
        reviewer: spec("pi", "openai/gpt-6-astra"),
        context: None,
        exit_marker: Some("/logs/implement.done"),
        attended: false,
        unattended: true,
        remote_control: None,
        handoff: None,
        continuing: None,
        review_again: None,
        leave_full_suite_to_gate: true,
        allowed_commands: &[],
        declared_files: &[],
        answer: None,
        undeclared_files: &[],
        reopened_findings: &[],
        frontend: false,
        design_in_session: false,
        changed_crates: Some(orq_agents::ChangedCrates::Unknown {
            base: "0123456789abcdef",
            time_limit_seconds: 1800,
        }),
        refactor_features: &[],
        chore_features: &[],
        quick_fix,
        feature_specs: &[],
    }
}

fn prompt(request: &ImplementRequest<'_>) -> String {
    adapter_for(&request.implementer.harness)
        .unwrap()
        .implement_argv(request)
        .unwrap()
        .last()
        .unwrap()
        .clone()
}

const QUICK_FIX: &str = "\n\nQuick fix: pad-button. It runs light, whatever the skill says: no planning step, and no TDD feature for the change itself. Open none for it: make the smallest change that gives the expected result, with your own file tools. Then add or adjust one regression test when behaviour changes (none for pure styling or CI config). Testing: run only the tests related to what changed, through run_tests with no feature open (a check, with a regressionScope naming them); don't run the full suite, crate suites or workspace-wide test commands, as the full suite is left to CI. Commit the change. Review: one external review round, then fix its findings as the review loop says, each with init_feature(reviewFindingId=..., reviewFindingScope=...) under the finding's own name; run no second round. The finish rule applies.";

#[test]
fn a_quick_fix_session_is_told_to_run_light_and_not_to_sweep_crates() {
    for harness in ["claude", "pi"] {
        let said = prompt(&request(harness, true));
        assert!(said.contains(QUICK_FIX), "{harness}: {said}");
        for heavy in [
            "Crate suites: run the full test suites",
            "orq's gate runs the full suite after review",
        ] {
            assert!(!said.contains(heavy), "{harness}: {heavy} in:\n{said}");
        }

        let said = prompt(&request(harness, false));
        assert!(!said.contains("Quick fix"), "{harness}: {said}");
        // Without the quick fix the gate still runs the full suite, so the session closes its cycles narrowly
        // and runs no crate sweep either.
        assert!(
            said.contains("orq's gate runs the full suite after review"),
            "{harness}: {said}"
        );
        assert!(
            said.contains("close each cycle's base-level REFACTOR with a narrow regressionScope"),
            "{harness}: {said}"
        );
        assert!(
            !said.contains("Crate suites: run the full test suites"),
            "{harness}: {said}"
        );
    }
}
