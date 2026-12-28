//! `agy` (Google Antigravity) only reviews: the implement session is told to review with it, and no
//! session is started on it.

use orq_agents::{adapter_for, AdapterError, ImplementRequest, ModelSpec};

pub(crate) fn spec(harness: &str, model: &str) -> ModelSpec {
    ModelSpec {
        harness: harness.to_string(),
        model: model.to_string(),
        thinking: Some("high".to_string()),
    }
}

pub(crate) fn request(reviewer_model: &str) -> ImplementRequest<'static> {
    ImplementRequest {
        features: &["COM-01"],
        implementer: spec("claude", "opus"),
        reviewer: spec("agy", reviewer_model),
        backup_reviewer: None,
        context: None,
        exit_marker: None,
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
        changed_crates: None,
        refactor_features: &[],
        chore_features: &[],
        feature_specs: &[],
    }
}

#[test]
fn a_session_is_told_to_review_with_agy_and_its_model_whose_name_can_have_spaces() {
    let claude = adapter_for("claude").unwrap();

    let argv = claude.implement_argv(&request("Gemini Neon")).unwrap();
    let unsafe_name = claude.implement_argv(&request("Neon\" --reviewer \"pi"));

    let prompt = argv.last().unwrap();
    assert!(
        prompt.starts_with(
            "/implement-and-review COM-01 --reviewer agy --model \"Gemini Neon\" --thinking high"
        ),
        "{prompt}"
    );
    assert!(
        matches!(unsafe_name, Err(AdapterError::InvalidValue { .. })),
        "{unsafe_name:?}"
    );
    assert!(adapter_for("agy").is_err());
}
