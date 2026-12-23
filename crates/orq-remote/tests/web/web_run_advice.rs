//! The run page shows the advice on how the run ended under its reason. Resume opens with the advice's answer
//! and sends it only once confirmed, and the feature it suggests becomes a draft only on "Create draft".

use crate::web_deps::{
    has as shows, last, posted as posts, projects, quiet_stream, run, run_row as one, texts,
    with_token,
};

use serde_json::{json, Value};

const SELECTORS: [&str; 7] = [
    "[data-ending-reason]",
    "[data-run-advice]",
    "[data-answer]",
    "[data-answer-suggested]",
    "[data-create-draft]",
    "[data-draft-created]",
    "[data-resume]",
];

/// The server's answer for the page of the run.
fn answered(state: &str, advice: Option<Value>) -> Value {
    let mut row = one("r-block", state);
    if state == "blocked" {
        row["ending_reason"] = json!("the gate failed twice");
    }
    if let Some(advice) = advice {
        row["advice"] = advice;
    }
    let body = json!({"run": row, "events": [], "next_cursor": null, "remote_actions": true});
    json!({"status": 200, "json": body})
}

fn page(state: &str, advice: Option<Value>, extra: Vec<Value>, steps: Vec<Value>) -> Option<Value> {
    let mut responses = vec![answered(state, advice), projects(), quiet_stream()];
    responses.extend(extra);
    run(
        json!({"url": "/projects/alpha/orchestrations/r-block", "responses": responses, "steps": with_token(steps), "selectors": SELECTORS}),
    )
}

fn advised(current: bool) -> Value {
    json!({
        "status": "advised",
        "what_happened": "The gate failed on a test of an older feature.",
        "recommendation": "resume with this answer",
        "why": "The run did not cause it.",
        "answer": "Leave that test alone.",
        "usage": {"input": 1200, "cached_input": 800, "output": 90},
        "current": current,
    })
}

fn count(frame: &Value, selector: &str) -> Value {
    frame["settled"]["matches"][selector].clone()
}

fn resume_check() -> Value {
    json!({"status": 200, "json": {"next": "implement"}})
}

#[test]
fn resume_opens_with_the_advices_answer_and_sends_it_only_once_confirmed() {
    let click = |on: &str| json!({"click": on});
    let accepted = json!({"status": 202, "json": {"run": "r-next"}});
    let resume = "/api/projects/alpha/runs/r-block/resume".to_string();
    let Some(out) = page(
        "blocked",
        Some(advised(true)),
        vec![resume_check()],
        vec![click("[data-resume]")],
    ) else {
        return;
    };
    let frame = last(&out);
    for text in [
        "the gate failed twice",
        "The gate failed on a test of an older feature.",
        "The run did not cause it.",
    ] {
        assert!(shows(frame, text), "{text}: {:?}", texts(frame));
    }
    let tokens = texts(frame).iter().any(|text| text.contains("1,200 input"));
    assert!(tokens, "{:?}", texts(frame));
    assert_eq!(count(frame, "[data-answer-suggested]"), json!(1), "{frame}");
    assert_eq!(posts(&out), vec![], "nothing is sent by opening it");

    // What was suggested, what the owner made of it, and none once they cleared it.
    let set = |value: &str| json!({"set": "[data-answer]", "value": value});
    let cases = [
        (vec![], json!({"answer": "Leave that test alone."})),
        (vec![set("Fix it.")], json!({"answer": "Fix it."})),
        (vec![set("")], json!({})),
    ];
    for (changes, body) in cases {
        let mut steps = vec![click("[data-resume]")];
        steps.extend(changes);
        steps.push(click("[data-confirm]"));
        let Some(out) = page(
            "blocked",
            Some(advised(true)),
            vec![resume_check(), accepted.clone()],
            steps,
        ) else {
            return;
        };
        assert_eq!(posts(&out), vec![(resume.clone(), body)]);
    }

    // The advice on an ending the run no longer stands at is not offered.
    let Some(out) = page(
        "blocked",
        Some(advised(false)),
        vec![resume_check(), accepted],
        vec![click("[data-resume]"), click("[data-confirm]")],
    ) else {
        return;
    };
    assert_eq!(posts(&out), vec![(resume, json!({}))]);
}

#[test]
fn a_suggested_answer_that_is_withdrawn_or_replaced_while_the_question_is_open_is_not_sent() {
    let mut replaced = advised(true);
    replaced["answer"] = json!("Fix that test.");
    let typed = json!({"set": "[data-answer]", "value": "Mine."});
    let cases = [
        (
            advised(true),
            None,
            json!({"answer": "Leave that test alone."}),
        ),
        (advised(false), None, json!({})),
        (replaced, None, json!({})),
        (advised(false), Some(typed), json!({"answer": "Mine."})),
    ];
    for (refreshed, change, body) in cases {
        let mut steps = vec![json!({"click": "[data-resume]"})];
        steps.extend(change);
        steps.push(json!({"tick": 30000}));
        steps.push(json!({"click": "[data-confirm]"}));
        let Some(out) = page(
            "blocked",
            Some(advised(true)),
            vec![
                resume_check(),
                answered("blocked", Some(refreshed.clone())),
                json!({"status": 202, "json": {"run": "r-next"}}),
            ],
            steps,
        ) else {
            return;
        };
        let resume = "/api/projects/alpha/runs/r-block/resume".to_string();
        assert_eq!(posts(&out), vec![(resume, body)], "{refreshed}: {out}");
    }
}

#[test]
fn the_page_says_that_the_advice_is_being_worked_on_or_that_there_is_none() {
    let cases = [
        (Some(json!({"status": "working"})), 1),
        (
            Some(json!({"status": "none", "reason": "the adviser timed out", "current": true})),
            1,
        ),
        (None, 0),
    ];
    for (advice, lines) in cases {
        let Some(out) = page("blocked", advice.clone(), vec![], vec![]) else {
            return;
        };
        let frame = last(&out);
        assert_eq!(
            count(frame, "[data-run-advice]"),
            json!(lines),
            "{advice:?}"
        );
        assert_eq!(count(frame, "[data-ending-reason]"), json!(1), "{advice:?}");
        assert_eq!(count(frame, "[data-resume]"), json!(1), "{advice:?}");
        assert_eq!(count(frame, "[data-create-draft]"), json!(0), "{advice:?}");
    }
}

#[test]
fn a_suggested_feature_becomes_a_draft_only_on_create_draft_and_only_once() {
    let suggested = |created: bool| json!({"name": "old-gap", "description": "It was there before.", "created": created});
    let with_feature = |created: bool| {
        let mut advice = advised(false);
        advice["suggested"] = suggested(created);
        advice
    };
    let left = json!({"status": "suggested", "suggested": suggested(false), "current": false});
    let draft = json!({"fields": {"name": "old-gap", "description": "It was there before."}, "from_run": "r-block"});
    // On a stopped run, one that was resumed, and one that was discarded.
    let cases = [
        ("blocked", with_feature(false)),
        ("resumed", with_feature(false)),
        ("discarded", left),
    ];
    for (state, advice) in cases {
        let Some(out) = page(state, Some(advice.clone()), vec![], vec![]) else {
            return;
        };
        assert_eq!(count(last(&out), "[data-create-draft]"), json!(1), "{out}");
        assert_eq!(posts(&out), vec![], "{state}: showing it creates nothing");

        let created = json!({"status": 201, "json": {"feature": "old-gap"}});
        let Some(out) = page(
            state,
            Some(advice),
            vec![created],
            vec![json!({"click": "[data-create-draft]"})],
        ) else {
            return;
        };
        let features = "/api/projects/alpha/features".to_string();
        assert_eq!(posts(&out), vec![(features, draft.clone())], "{state}");
        assert_eq!(count(last(&out), "[data-create-draft]"), json!(0), "{out}");
        assert_eq!(count(last(&out), "[data-draft-created]"), json!(1), "{out}");
    }

    let Some(out) = page("blocked", Some(with_feature(true)), vec![], vec![]) else {
        return;
    };
    assert_eq!(count(last(&out), "[data-create-draft]"), json!(0), "{out}");
    assert_eq!(count(last(&out), "[data-draft-created]"), json!(1), "{out}");
}
