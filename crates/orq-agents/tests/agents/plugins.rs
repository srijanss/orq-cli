//! Agents described as plug-ins, tried with the stand-in that debug builds of orq have.

use orq_agents::{
    adapter_for, effort_levels, implementer_choice_refusal, plugin_session, AdapterError,
    AgentFailure, FixRequest, ImplementRequest, InvestigateRequest, ModelSpec, GATE_FIX_RERUN_RULE,
};

use crate::agy_reviewer_prompt::{request, spec};

const STAND_IN: &str = "orq-stand-in";

fn stand_in() -> ModelSpec {
    ModelSpec {
        harness: STAND_IN.to_string(),
        model: "large".to_string(),
        thinking: Some("high".to_string()),
    }
}

#[test]
fn a_plug_in_is_found_by_its_name_and_its_arguments_order_a_session_from_orq() {
    let rules = [GATE_FIX_RERUN_RULE.to_string()];
    let adapter = adapter_for(STAND_IN).unwrap();
    let fix = adapter
        .fix_argv(&FixRequest {
            implementer: stand_in(),
            task: "Repair the red check",
            exit_marker: None,
            attended: false,
            allowed_commands: &rules,
        })
        .unwrap();
    let investigate = adapter
        .investigate_argv(&InvestigateRequest {
            feature: "why-slow",
            spec: Some("Why is it slow?"),
            implementer: stand_in(),
            report: "/logs/report.md",
            exit_marker: None,
            attended: false,
            unattended: true,
            allowed_commands: &[],
            context: None,
        })
        .unwrap();

    assert_eq!(adapter.name(), STAND_IN);
    assert_eq!(effort_levels(STAND_IN), ["low", "high"]);
    let session = plugin_session(&fix).unwrap();
    assert_eq!(session.plugin.name, STAND_IN);
    assert_eq!(session.model, "large");
    assert_eq!(session.thinking.as_deref(), Some("high"));
    assert_eq!(
        session.allowed, rules,
        "the rule only this session gets goes with it"
    );
    assert!(session.prompt.contains("Repair the red check"));
    let session = plugin_session(&investigate).unwrap();
    assert!(session.prompt.contains("Why is it slow?"));
    assert!(session.allowed.is_empty());
    // An argument list of another harness orders nothing.
    assert!(plugin_session(&["--model".to_string(), "opus".to_string()]).is_none());
}

#[test]
fn a_plug_in_builds_with_any_of_its_models_and_never_reviews() {
    let order = |reviewer: &str| {
        adapter_for(STAND_IN)
            .unwrap()
            .implement_argv(&ImplementRequest {
                features: &["COM-01"],
                implementer: ModelSpec {
                    model: "Large Neon (High)".to_string(),
                    ..stand_in()
                },
                reviewer: ModelSpec {
                    harness: reviewer.to_string(),
                    model: "kimi-k3".to_string(),
                    thinking: None,
                },
                backup_reviewer: None,
                context: None,
                exit_marker: Some("/logs/implement.done"),
                attended: false,
                unattended: true,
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
            })
    };

    let session = plugin_session(&order("pi").unwrap()).unwrap();
    assert_eq!(session.model, "Large Neon (High)");
    // The agent has no command for the skill: it is told which file to follow, for which feature.
    let (first, _) = session
        .prompt
        .split_once("--reviewer pi --model kimi-k3")
        .unwrap();
    assert!(
        first.contains("implement-and-review/SKILL.md") && first.contains("COM-01"),
        "{first}"
    );
    assert_eq!(
        order(STAND_IN).unwrap_err(),
        AdapterError::UnknownHarness(STAND_IN.to_string())
    );
}

#[test]
fn a_description_says_how_the_agents_models_tokens_and_errors_are_read() {
    let plugin = orq_agents::plugins()
        .iter()
        .find(|plugin| plugin.name == STAND_IN)
        .unwrap();

    assert_eq!(
        (plugin.offered_models)("small\nlarge\ninternal-test\n"),
        ["small", "large"]
    );
    let answer = serde_json::json!({"stopReason": "end_turn", "usage": {"totalTokens": 160,
        "inputTokens": 100, "cachedReadTokens": 40, "cachedWriteTokens": 5, "outputTokens": 20}});
    let counts = (plugin.tokens)(&answer).unwrap();
    assert_eq!(
        (counts.input, counts.cached_input, counts.output),
        (105, 40, 20)
    );
    assert!((plugin.tokens)(&serde_json::json!({"stopReason": "end_turn"})).is_none());
    for (message, failure) in [
        (
            "Individual QUOTA reached. Resets in 2h",
            AgentFailure::Quota,
        ),
        ("Please sign in to continue", AgentFailure::SignIn),
        ("The model is overloaded", AgentFailure::Passing),
        ("no such file", AgentFailure::Other),
    ] {
        assert_eq!(plugin.failure(message), failure, "{message}");
    }
}

#[test]
fn agy_can_build_a_run_it_also_reviews_but_not_with_a_claude_model() {
    let order = |model: &str| {
        adapter_for("agy")
            .unwrap()
            .implement_argv(&ImplementRequest {
                implementer: spec("agy", model),
                ..request("Gemini Neon")
            })
    };
    let refused = |effort, model| implementer_choice_refusal("agy", effort, model, &|| None);

    let session = plugin_session(&order("gemini-4-neon").unwrap()).unwrap();
    assert!(session.prompt.contains("--reviewer agy"));
    assert!(matches!(
        order("claude-opus-5-5"),
        Err(AdapterError::InvalidValue { .. })
    ));
    assert_eq!(refused(Some("high"), Some("gemini-4-neon")), None);
    let why = refused(None, Some("claude-opus-5-5")).unwrap();
    assert!(why.contains("claude-opus-5-5"), "{why}");
}

#[test]
fn agy_builds_with_googles_own_models_and_starts_without_approving_by_itself() {
    let agy = orq_agents::plugins()
        .iter()
        .find(|plugin| plugin.name == "agy")
        .unwrap();

    assert_eq!(agy.program, "agy");
    assert_eq!(
        agy.start,
        [
            "acp",
            "--no-server",
            "--model",
            "{model}",
            "--effort={thinking}"
        ]
    );
    assert_eq!(agy.thinking_levels, effort_levels("agy"));
    // A model is offered once, without the effort in its name, when it takes each effort orq offers.
    let listed = "Fetching available models...\n\
        gemini-4-neon-high\tGemini Neon (High)\n\
        gemini-4-neon-medium\tGemini Neon (Medium)\n\
        gemini-4-neon-low\tGemini Neon (Low)\n\
        gemini-pro-orchestrator\tGemini Pro Orchestrator\n\
        claude-opus-5-5-low\tClaude Opus 5.5 (Low)\n\
        claude-opus-5-5-medium\tClaude Opus 5.5 (Medium)\n\
        claude-opus-5-5-high\tClaude Opus 5.5 (High)\n";
    assert_eq!((agy.offered_models)(listed), ["gemini-4-neon"]);
    for (message, failure) in [
        ("RESOURCE_EXHAUSTED: try later", AgentFailure::Quota),
        ("Individual quota reached", AgentFailure::Quota),
        ("You are not signed in", AgentFailure::SignIn),
        ("UNAUTHENTICATED", AgentFailure::SignIn),
        ("NOT_FOUND: no such entity", AgentFailure::Passing),
        ("no space left on device", AgentFailure::Other),
    ] {
        assert_eq!(agy.failure(message), failure, "{message}");
    }
}
