//! Sessions get one general finish rule: they finish with OK when the only thing not done is a check
//! the gate runs anyway or an optional step, and report a problem only for what the gate cannot cover.

use orq_agents::{
    adapter_for, ChangedCrate, ChangedCrates, FixRequest, ImplementRequest, ModelSpec, ReviewAgain,
};

const HARNESSES: [(&str, &str); 2] = [("claude", "opus"), ("pi", "team/model")];

fn spec(harness: &str, model: &str) -> ModelSpec {
    ModelSpec {
        harness: harness.to_string(),
        model: model.to_string(),
        thinking: None,
    }
}

fn implement_request<'a>(
    harness: &str,
    model: &str,
    attended: bool,
    review_again: Option<ReviewAgain<'a>>,
) -> ImplementRequest<'a> {
    ImplementRequest {
        features: &["COM-01"],
        implementer: spec(harness, model),
        reviewer: spec("pi", "openai/gpt-6-astra"),
        context: None,
        exit_marker: Some("/logs/implement.done"),
        attended,
        unattended: !attended,
        remote_control: None,
        handoff: None,
        continuing: None,
        review_again,
        leave_full_suite_to_gate: true,
        allowed_commands: &[],
        declared_files: &[],
        answer: None,
        undeclared_files: &[],
        reopened_findings: &[],
        frontend: false,
        design_in_session: false,
        changed_crates: None,
        refactor_features: &[],
        chore_features: &[],
        quick_fix: false,
        feature_specs: &[],
    }
}

fn prompt_of(harness: &str, request: &ImplementRequest<'_>) -> String {
    adapter_for(harness)
        .unwrap()
        .implement_argv(request)
        .unwrap()
        .last()
        .unwrap()
        .clone()
}

/// Every implement prompt: each harness, attended or not.
fn each_implement_prompt(check: impl Fn(&str, &str)) {
    for (harness, model) in HARNESSES {
        for attended in [false, true] {
            let prompt = prompt_of(harness, &implement_request(harness, model, attended, None));
            check(&format!("{harness} attended={attended}"), &prompt);
        }
    }
}

const FINISH_WITH_OK: &str = "Finish rule: finish with OK, listing what was skipped in the notes, when the only thing not done is a check the gate runs anyway (tests, a crate suite, a build) or a step the spec marks optional.";

#[test]
fn an_implement_prompt_tells_the_session_to_finish_with_ok_when_only_a_gate_check_or_optional_step_is_left(
) {
    each_implement_prompt(|at, prompt| {
        assert!(prompt.contains(FINISH_WITH_OK), "{at}: {prompt}");
    });
}

const PROBLEM_CASES: [&str; 4] = [
    "Report a problem (PROBLEM on the first line) only when one of these holds, and say which one:",
    "the behaviour asked for (the spec's, or the fix's) is not done;",
    "a review finding of high severity or in the security category is still open;",
    "a step the gate cannot cover needs the person before the run can go on (a manual check, a command the run may not run, a decision the spec does not settle, a required review that could not run).",
];

#[test]
fn an_implement_prompt_reports_a_problem_only_in_the_three_cases_the_gate_cannot_cover() {
    each_implement_prompt(|at, prompt| {
        for case in PROBLEM_CASES {
            assert!(prompt.contains(case), "{at}: missing {case:?} in {prompt}");
        }
        // The case-by-case wording the rule replaces is gone.
        assert!(!prompt.contains("or tests are failing"), "{at}: {prompt}");
        assert!(
            !prompt.contains("If any part of this could not be done the way it was asked"),
            "{at}: {prompt}"
        );
    });
}

const LAST_ROUND_DONE: &str =
    "A review whose last round ended done is done, whatever happened in earlier rounds.";

#[test]
fn an_implement_prompt_says_a_review_whose_last_round_ended_done_is_done() {
    each_implement_prompt(|at, prompt| {
        assert!(prompt.contains(LAST_ROUND_DONE), "{at}: {prompt}");
    });
}

#[test]
fn the_crate_suites_wording_points_to_the_finish_rule() {
    let crates = [ChangedCrate {
        folder: "orq-agents".to_string(),
        package: "orq-agents".to_string(),
    }];
    let base = "0123456789abcdef0123456789abcdef01234567";
    for (harness, model) in HARNESSES {
        for changed in [
            ChangedCrates::Known {
                crates: &crates,
                time_limit_seconds: 1800,
            },
            ChangedCrates::Unknown {
                base,
                time_limit_seconds: 1800,
            },
        ] {
            let mut request = implement_request(harness, model, false, None);
            // The crate sweep is asked for only when the gate does not run the full suite.
            request.leave_full_suite_to_gate = false;
            request.changed_crates = Some(changed.clone());
            let prompt = prompt_of(harness, &request);
            assert!(
                prompt.contains("and finish normally: a crate suite is a check the gate runs anyway, so the finish rule says OK."),
                "{harness} {changed:?}: {prompt}"
            );
        }
    }
}

fn assert_carries_the_rule(at: &str, prompt: &str) {
    assert!(prompt.contains(FINISH_WITH_OK), "{at}: {prompt}");
    for case in PROBLEM_CASES {
        assert!(prompt.contains(case), "{at}: missing {case:?} in {prompt}");
    }
    assert!(prompt.contains(LAST_ROUND_DONE), "{at}: {prompt}");
    assert!(!prompt.contains("or tests are failing"), "{at}: {prompt}");
}

#[test]
fn gate_fix_and_review_fix_prompts_carry_the_finish_rule() {
    for (harness, model) in HARNESSES {
        for attended in [false, true] {
            let fix = FixRequest {
                implementer: spec(harness, model),
                task: "The gate failed. Fix it.",
                exit_marker: Some("/logs/gate-fix.done"),
                attended,
                allowed_commands: &[],
                frontend: false,
            };
            let prompt = adapter_for(harness)
                .unwrap()
                .fix_argv(&fix)
                .unwrap()
                .last()
                .unwrap()
                .clone();
            assert_carries_the_rule(&format!("gate fix {harness} attended={attended}"), &prompt);

            let again = ReviewAgain {
                from: "0123456789abcdef0123456789abcdef01234567",
                findings: "F1 medium: a bug",
                failed: false,
            };
            let prompt = prompt_of(
                harness,
                &implement_request(harness, model, attended, Some(again)),
            );
            assert_carries_the_rule(
                &format!("review fix {harness} attended={attended}"),
                &prompt,
            );
        }
    }
}
