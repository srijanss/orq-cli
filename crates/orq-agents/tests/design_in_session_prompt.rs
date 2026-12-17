//! A frontend run whose design is reviewed in the session tells its implement session where the
//! package is, what binds, and how to work with the person. Other runs' prompts are unchanged.

use orq_agents::{adapter_for, ImplementRequest, ModelSpec};

/// Words of each part of the session-review wording.
const WORDING: [&str; 6] = [
    "The design package is at .orq-design/",
    "DESIGN.md, UX.md and RESPONSIVE.md bind",
    "show the person the first component at desktop, tablet and mobile",
    "wait for their word before building the rest",
    "open copy questions",
    "HTML semantics and accessibility checks, put their findings to the person and apply only what they choose",
];

fn spec(harness: &str, model: &str) -> ModelSpec {
    ModelSpec {
        harness: harness.to_string(),
        model: model.to_string(),
        thinking: None,
    }
}

fn request(
    implementer: &str,
    frontend: bool,
    design_in_session: bool,
) -> ImplementRequest<'static> {
    ImplementRequest {
        features: &["home"],
        implementer: spec(implementer, "opus"),
        reviewer: spec("pi", "openai/gpt-6-astra"),
        context: None,
        exit_marker: Some("/logs/implement.done"),
        attended: true,
        unattended: false,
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
        feature_specs: &[],
        frontend,
        design_in_session,
        changed_crates: None,
        refactor_features: &[],
        chore_features: &[],
        quick_fix: false,
    }
}

fn has_any(text: &str) -> bool {
    WORDING.iter().any(|part| text.contains(part))
}

#[test]
fn a_frontend_session_reviewed_run_is_told_the_package_and_how_to_review_with_the_person() {
    for harness in ["claude", "pi"] {
        let adapter = adapter_for(harness).unwrap();
        let argv = adapter
            .implement_argv(&request(harness, true, true))
            .unwrap();
        let prompt = argv.last().unwrap();
        for part in WORDING {
            assert!(
                prompt.contains(part),
                "{harness}: missing {part:?} in {prompt}"
            );
        }

        // With the rounds, or for a standard feature, nothing of it is said.
        let rounds = adapter
            .implement_argv(&request(harness, true, false))
            .unwrap();
        assert!(!rounds.iter().any(|a| has_any(a)), "{harness}: {rounds:?}");
        let standard = adapter
            .implement_argv(&request(harness, false, true))
            .unwrap();
        assert!(
            !standard.iter().any(|a| has_any(a)),
            "{harness}: {standard:?}"
        );
    }
}
