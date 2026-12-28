//! A delivery review moves to the backup reviewer only when the reviewer it started with lost its
//! access to its model. orq-cli's `backup_reviewer` tests cover the review of a whole run.

use std::fs;
use std::time::Duration;

use orq_orchestrator::{
    DeliveryAgents, DeliveryReviewer, LostAccess, NamedReviewer, ReviewFailure, ReviewerAnswer,
};
use serde_json::{json, Value};

use crate::agy_review::World as AgyWorld;
use crate::delivery_review::{
    acted_finding, json_session, pi_events, pi_reviewer, recommended_answer, reviewed_detail,
    stored, world,
};

/// Gives the same answer each time, to a review and to a second look, once it is told the commit.
struct Always {
    answer: Result<String, ReviewFailure>,
    commit: Option<String>,
}

impl DeliveryReviewer for Always {
    fn reviews(&mut self, commit: &str) {
        self.commit = Some(commit.to_string());
    }

    fn review(&mut self, _prompt: &str) -> Result<ReviewerAnswer, ReviewFailure> {
        self.commit.as_ref().expect("it was told no commit");
        let text = self.answer.clone()?;
        Ok(ReviewerAnswer { text, usage: None })
    }

    fn second_look(&mut self, prompt: &str) -> Result<ReviewerAnswer, ReviewFailure> {
        self.review(prompt)
    }
}

fn named(harness: &str, answer: Result<String, ReviewFailure>) -> NamedReviewer {
    let commit = None;
    NamedReviewer {
        harness: harness.to_string(),
        model: "m1".to_string(),
        agent: Ok(Box::new(Always { answer, commit })),
    }
}

#[test]
fn a_second_look_moves_to_the_backup_when_its_agent_has_no_access() {
    let w = world("backup-second-look");
    let findings = json!([acted_finding("security", "high", "fix now", "a real 500")]);
    let judged = json!({"answers": [{"finding": 0, "answer": "skip", "reason": "Not served."}]});
    let no_access = ReviewFailure {
        why: "the second agent failed".to_string(),
        lost_access: Some(LostAccess::NoAccess),
    };
    let mut agents = DeliveryAgents::new(
        named("pi", Ok(recommended_answer("fix now", findings))),
        named("claude", Err(no_access)),
        Some(named("agy", Ok(judged.to_string()))),
    );
    reviewed_detail(&w, &mut agents);

    let stored = stored(&w);
    assert_eq!(
        stored["reviewed_by"],
        json!({"harness": "pi", "model": "m1", "backup": false})
    );
    let looked = &stored["second_look"];
    assert_eq!(looked["answers"][0]["answer"], "skip", "{looked}");
    let by = &looked["reviewed_by"];
    assert_eq!(
        (&by["harness"], &by["backup"]),
        (&json!("agy"), &json!(true))
    );
    let why = by["why"].as_str().unwrap();
    assert!(why.contains("claude") && why.contains("access"), "{why}");
}

#[test]
fn agy_as_the_backup_gives_a_second_look_after_its_review() {
    let name = "agy_as_the_backup_gives_a_second_look_after_its_review";
    let Some(world) = AgyWorld::of_test("backup_reviewer", name) else {
        return;
    };
    let mut agy = world.reviewer(Duration::from_secs(60));
    agy.review("Review it.")
        .unwrap_or_else(|why| panic!("{why}"));
    let review = world.calls();
    // What it is to judge can be in a file that is written after the review.
    let input = world.base.join("missing.md");
    fs::write(&input, "the findings").unwrap();

    let judged = agy.second_look("Judge the findings.");

    assert_eq!(judged.unwrap_or_else(|why| panic!("{why}")).text, "fine");
    let calls = world.calls();
    let look = &calls[review.len()..];
    // Another answer than a review's is asked for.
    let schema = |calls: &str| -> Value {
        let (_, after) = calls.split_once("--json-schema\n").unwrap();
        serde_json::from_str(after.lines().next().unwrap()).unwrap()
    };
    assert!(schema(&review)["properties"]["findings"].is_object());
    let answer = &schema(look)["properties"]["answers"]["items"];
    assert_eq!(answer["required"], json!(["finding", "answer", "reason"]));
    assert!(look.contains(input.to_str().unwrap()), "{look}");
}

#[test]
fn a_reviewer_that_lost_its_access_is_told_apart_from_one_that_failed() {
    use LostAccess::{Billing, NoAccess, RateLimit, UsageLimit};
    let cases = [
        (
            "429 You have hit your ChatGPT usage limit",
            Some(UsageLimit),
        ),
        ("You exceeded your current quota", Some(UsageLimit)),
        ("You've hit your limit · resets 3pm", Some(UsageLimit)),
        (
            "{\"error\":{\"code\":429,\"message\":\"slow down\"}}",
            Some(RateLimit),
        ),
        ("429 rate limit exceeded", Some(RateLimit)),
        ("rate_limit_exceeded", Some(RateLimit)),
        ("402 Payment Required", Some(Billing)),
        ("Your credit balance is too low", Some(Billing)),
        ("401 Invalid API key", Some(NoAccess)),
        ("API Error: 403 Forbidden", Some(NoAccess)),
        ("Not logged in · Please run /login", Some(NoAccess)),
        ("529 overloaded", None),
        ("request 429 of the session was cut off", None),
        ("write failed: disk quota exceeded", None),
        ("insufficient_quota", Some(UsageLimit)),
        ("billing_hard_limit_reached", Some(Billing)),
        (
            "Quota exceeded, see your plan and billing details: https://example.com/docs/errors",
            Some(UsageLimit),
        ),
        ("terminated", None),
        ("ENOENT: no such file, open 'src/billing.rs'", None),
        ("could not parse billing_error.rs:12:3", None),
        ("the quota module did not load", None),
    ];
    for (at, (said, lost)) in cases.into_iter().enumerate() {
        let pi = json!({"type": "message_end", "message": {
            "role": "assistant", "content": [], "stopReason": "error", "errorMessage": said}});
        let claude = json!({"type": "result", "is_error": true, "result": said});
        let printed = |text: &str| vec![vec![text.to_string()]];
        let stderr = format!("cat >&2 <<'EOF'\n{said}\nEOF\nexit 1\n");
        let mut reviewers = [
            pi_events(&format!("lost-pi-{at}"), &printed(&pi.to_string())),
            json_session(
                "claude",
                &format!("lost-claude-{at}"),
                &printed(&claude.to_string()),
            ),
            pi_reviewer(
                &format!("lost-stderr-{at}"),
                &stderr,
                Duration::from_secs(30),
            )
            .0,
        ];
        for (way, reviewer) in reviewers.iter_mut().enumerate() {
            let failed = reviewer.review("the prompt").err();
            let failed = failed.unwrap_or_else(|| panic!("{said}, way {way}: taken as an answer"));
            assert_eq!(failed.lost_access, lost, "{said}, way {way}");
        }
        // Claude lists the errors of a session that ended without a result, a tool's among them: that is
        // no answer, and only the status of its API request says that the access was lost.
        for (status, lost) in [(None, None), (Some(429), Some(RateLimit))] {
            let ended = json!({"type": "result", "is_error": true, "errors": [said],
                "api_error_status": status});
            let ended = printed(&ended.to_string());
            let mut claude = json_session("claude", &format!("lost-errors-{at}"), &ended);
            let failed = claude.review("the prompt").err();
            let failed = failed.unwrap_or_else(|| panic!("{said}: it was taken as an answer"));
            assert_eq!(failed.lost_access, lost, "{said}, status {status:?}");
            assert!(!failed.why.contains(said), "{failed}");
        }
    }
}

/// The project's code goes to the backup's company only for what the provider said, never for what a
/// tool of the session printed.
#[test]
fn what_a_tool_prints_as_an_error_is_no_reason_to_use_the_backup() {
    let name = "what_a_tool_prints_as_an_error_is_no_reason_to_use_the_backup";
    let Some(world) = AgyWorld::of_test("backup_reviewer", name) else {
        return;
    };
    let worked = json!({"type": "message_end", "message": {
        "role": "assistant", "content": [], "stopReason": "toolUse"}});
    let limit = "429 rate limit exceeded";
    let in_a_file = format!("docs/errors.md: {limit}");
    let lost_of = |reviewer: &mut dyn DeliveryReviewer| {
        let failed = reviewer.review("the prompt").err();
        failed.expect("it gave an answer").lost_access
    };
    let started = json!({"type": "system", "subtype": "init"}).to_string();
    let answering = format!("{started}\n{}", json!({"type": "assistant", "message": {}}));
    let hook = json!({"type": "system", "subtype": "hook_response"});
    let hook = format!("{started}\n{hook}");
    let cut_off = format!("{started}\n{{\"type\":\"assistant\",\"mess");
    let refused = json!({"type": "result", "is_error": true, "api_error_status": 429,
        "result": "API Error"});
    let refused = refused.to_string();
    let rate_limit = Some(LostAccess::RateLimit);
    for (tag, harness, stdout, stderr, lost) in [
        ("no-start", "pi", "", limit, rate_limit),
        ("worked", "pi", &*worked.to_string(), limit, None),
        ("file", "pi", "", &*in_a_file, None),
        // Claude says it in its result, never only on its error output.
        ("claude-refused", "claude", &*refused, "", rate_limit),
        ("claude-empty", "claude", "", limit, None),
        ("claude-text", "claude", "Starting.", limit, None),
        ("claude-started", "claude", &*started, limit, None),
        ("claude-worked", "claude", &*answering, limit, None),
        ("claude-cut-off", "claude", &*cut_off, limit, None),
        ("claude-hook", "claude", &*hook, limit, None),
    ] {
        let script = format!("printf '%s' '{stdout}'\necho '{stderr}' >&2\nexit 1\n");
        let (mut agent, _) = pi_reviewer(&format!("tool-{tag}"), &script, Duration::from_secs(30));
        agent.agent.harness = harness.to_string();
        assert_eq!(lost_of(&mut agent), lost, "{tag}");
    }
    // Asked again for plain text, it prints no events that say whether the model worked.
    for (harness, events) in [("pi", &worked.to_string()), ("claude", &answering)] {
        let script = format!(
            "case \"$*\" in *json*) echo '{events}'; exit;; esac\ntouch retried\necho '{limit}' >&2\nexit 1\n"
        );
        let tag = format!("tool-retry-{harness}");
        let (mut agent, dir) = pi_reviewer(&tag, &script, Duration::from_secs(30));
        agent.agent.harness = harness.to_string();
        assert_eq!(lost_of(&mut agent), None, "{tag}");
        assert!(
            dir.join("retried").exists(),
            "{tag}: it was not asked again"
        );
    }
    // The answer to that second call is the review.
    let mut claude = json_session("claude", "tool-retry-answer", &[vec![answering]]);
    let answer = claude.review("the prompt");
    let answer = answer.unwrap_or_else(|why| panic!("{why}"));
    assert_eq!(answer.text.trim(), "the-answer");

    let said = |error: &str| {
        let response = "The code handles a 429 rate limit.";
        let printed = json!({"status": "ERROR", "error": error, "response": response});
        format!("printf '%s' '{printed}'")
    };
    for (agy, lost) in [
        (said(limit), Some(LostAccess::UsageLimit)),
        (said(""), None),
        (said("cannot open src/quota.rs"), None),
        (format!("echo '{in_a_file}' >&2; exit 1"), None),
    ] {
        world.agy_does(&agy);
        let mut reviewer = world.reviewer(Duration::from_secs(60));
        assert_eq!(lost_of(&mut reviewer), lost, "{agy}");
    }
}
