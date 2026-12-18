//! A quick fix that changes a template, stylesheet or script is told to name the pages that show the change on a
//! marked `Pages:` line of its finish note, so orq can take their screenshots; the pages that need a signed-in
//! user go on a `Signed-in pages:` line. A session that is no quick fix is not told.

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
        changed_crates: None,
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

#[test]
fn a_quick_fix_session_is_told_to_name_the_pages_that_show_a_template_stylesheet_or_script_change()
{
    for harness in ["claude", "pi"] {
        let said = prompt(&request(harness, true));
        for wording in [
            "template, stylesheet or script",
            "`Pages: /account/dashboard/ /account/sign-in-security/`",
            "finish note",
            "`Signed-in pages:`",
        ] {
            assert!(said.contains(wording), "{harness}: {wording} in:\n{said}");
        }

        let said = prompt(&request(harness, false));
        assert!(!said.contains("Pages:"), "{harness}: {said}");
    }
}
