//! A Claude fix session handed the gate-fix re-run rule is allowed it on its command line, since the
//! worktree's settings do not hold it; a fix session without the rule gets no extra tool.

use orq_agents::{adapter_for, FixRequest, ModelSpec, GATE_FIX_RERUN_RULE};

fn request<'a>(allowed: &'a [String], attended: bool) -> FixRequest<'a> {
    FixRequest {
        implementer: ModelSpec {
            harness: "claude".to_string(),
            model: "opus".to_string(),
            thinking: None,
        },
        task: "The gate failed. Fix it.",
        exit_marker: None,
        attended,
        allowed_commands: allowed,
        frontend: false,
    }
}

#[test]
fn a_claude_fix_session_handed_the_rerun_rule_is_allowed_it_and_one_without_it_is_not() {
    assert_eq!(GATE_FIX_RERUN_RULE, "Bash(cargo nextest run -p:*)");
    let with = [
        GATE_FIX_RERUN_RULE.to_string(),
        "Bash(node build.mjs)".to_string(),
    ];
    let without = ["Bash(node build.mjs)".to_string()];
    let adapter = adapter_for("claude").unwrap();
    for attended in [false, true] {
        let argv = adapter.fix_argv(&request(&with, attended)).unwrap();
        let at = argv
            .iter()
            .position(|a| a == "--allowedTools")
            .unwrap_or_else(|| panic!("attended={attended}: {argv:?}"));
        assert_eq!(argv[at + 1], GATE_FIX_RERUN_RULE, "{argv:?}");
        assert!(
            argv[at + 2].starts_with("--"),
            "only the rule is given, the prompt stays its own argument: {argv:?}"
        );
        assert!(
            argv.last().unwrap().starts_with("The gate failed. Fix it."),
            "{argv:?}"
        );

        let argv = adapter.fix_argv(&request(&without, attended)).unwrap();
        assert!(
            !argv.iter().any(|a| a == "--allowedTools"),
            "attended={attended}: {argv:?}"
        );
    }
}
