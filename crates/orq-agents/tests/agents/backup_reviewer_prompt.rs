//! A run's backup reviewer is named to the implement session, which hands it to each review round.

use orq_agents::{adapter_for, AdapterError, ModelSpec, ReviewAgain};

use crate::agy_reviewer_prompt::{request, spec};

#[test]
fn a_session_is_told_to_hand_the_backup_to_every_review_round() {
    let claude = adapter_for("claude").unwrap();
    let mut asked = request("Gemini Neon");
    let plain = claude.implement_argv(&asked).unwrap();
    assert!(!plain.last().unwrap().contains("backup"), "{plain:?}");
    asked.reviewer = spec("pi", "openai/gpt-6-astra");
    asked.backup_reviewer = Some(spec("agy", "Gemini Neon"));
    let mut again = asked.clone();
    again.review_again = Some(ReviewAgain {
        from: "0123456789abcdef0123456789abcdef01234567",
        findings: "- one",
        failed: false,
    });

    for request in [&asked, &again] {
        let argv = claude.implement_argv(request).unwrap();
        let prompt = argv.last().unwrap();
        // The arguments of the review tool, as the session passes them on.
        assert!(
            prompt.contains(r#"backup={"model":"Gemini Neon","reviewer":"agy","thinking":"high"}"#),
            "{prompt}"
        );
        // An older review tool refuses an argument it does not know, and then no round would run.
        assert!(prompt.contains("has no backup parameter"), "{prompt}");
    }

    asked.backup_reviewer = Some(ModelSpec {
        thinking: Some("high\nmore".to_string()),
        ..spec("agy", "Gemini Neon")
    });
    let refused = claude.implement_argv(&asked);
    assert!(
        matches!(refused, Err(AdapterError::InvalidValue { .. })),
        "{refused:?}"
    );
}
