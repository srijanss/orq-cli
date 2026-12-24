//! The run page shows the advice on how the run ended under its reason. Resume opens with the advice's answer
//! and sends it only once confirmed, and the feature it suggests becomes a draft only on "Create draft".

use crate::web_deps::{
    has as shows, last, posted as posts, projects, quiet_stream, run, run_row as one, texts,
    with_token,
};

use serde_json::{json, Value};

const SELECTORS: [&str; 9] = [
    "[data-ending-reason]",
    "[data-run-advice]",
    "[data-advice-needs-owner=\"true\"]",
    "[data-advice-needs-owner=\"false\"]",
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
fn the_advice_shows_the_decision_it_needs_from_the_owner() {
    let decision = "Whether to accept the open security finding.";
    // Only a plain "no" says that it needs none.
    let cases = [
        (json!({"needs_owner": true, "decision": decision}), [1, 0]),
        (json!({"needs_owner": true}), [1, 0]),
        (json!({}), [1, 0]),
        (json!({"needs_owner": false}), [0, 1]),
    ];
    for (said, counts) in cases {
        let mut advice = advised(true);
        for (field, value) in said.as_object().unwrap() {
            advice[field.as_str()] = value.clone();
        }
        let Some(out) = page("blocked", Some(advice), vec![], vec![]) else {
            return;
        };
        let frame = last(&out);
        let shown = ["true", "false"]
            .map(|needs| count(frame, &format!("[data-advice-needs-owner=\"{needs}\"]")));
        assert_eq!(shown, counts.map(|n| json!(n)), "{said}: {out}");
        let named = texts(frame).iter().any(|text| text.contains(decision));
        assert_eq!(named, said.get("decision").is_some(), "{said}: {out}");
    }
}

#[test]
fn each_resume_orq_did_by_itself_shows_with_the_answer_it_used() {
    let mut reply = answered("running", None);
    reply["json"]["run"]["auto_resumes"] = json!([
        {"run_id": "r-first", "at": 1_798_000_000, "answer": "Leave <b>that</b> test alone.", "resumed_as": "r-second"},
        {"run_id": "r-second", "at": 1_798_003_600, "answer": null, "resumed_as": "r-block"},
    ]);
    let selectors = [
        "[data-auto-resume]",
        "[data-auto-resume=\"r-first\"] [data-auto-resume-answer]",
        "[data-auto-resume=\"r-second\"]",
        "[data-auto-resume=\"r-second\"] [data-auto-resume-answer]",
        "[data-auto-resume] time",
    ];
    let responses = vec![reply, projects(), quiet_stream()];
    let Some(out) = run(
        json!({"url": "/projects/alpha/orchestrations/r-block", "responses": responses, "steps": with_token(json!([])), "selectors": selectors}),
    ) else {
        return;
    };
    let frame = last(&out);
    let counts = selectors.map(|selector| count(frame, selector));
    assert_eq!(counts, [2, 1, 1, 0, 2].map(|n| json!(n)), "{out}");
    let answer = "Leave <b>that</b> test alone.";
    assert!(shows(frame, answer), "{:?}", texts(frame));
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

/// The messages the finished run of the tests below left.
const LEFT: [&str; 4] = [
    "The old gap is still there.",
    "The gap shows on the list too.",
    "Set the key in production.",
    "This one got no answer.",
];

/// The server's answer for the page of a finished run that left [`LEFT`], with `advice` on them and `review`.
fn finished(advice: Value, review: Value) -> Value {
    let mut reply = answered("completed", Some(advice));
    let row = &mut reply["json"]["run"];
    row["ending"] = json!("review_ready");
    row["tasks_for_you"] = json!(LEFT);
    row["delivery_review"] = review;
    reply
}

/// The page of that run as `replies` give it one after the other, after `steps`.
fn finished_page(replies: Vec<Value>, steps: Vec<Value>, selectors: &[&str]) -> Option<Value> {
    let mut replies = replies.into_iter();
    let mut responses = vec![replies.next().unwrap(), projects(), quiet_stream()];
    responses.extend(replies);
    run(
        json!({"url": "/projects/alpha/orchestrations/r-block", "responses": responses, "steps": with_token(steps), "selectors": selectors}),
    )
}

/// Advice on [`LEFT`]: two messages share a feature, one is for the owner to do, one has no answer.
fn answers() -> Value {
    json!({
        "status": "advised", "about": "messages", "current": true,
        "usage": {"input": 1200, "cached_input": 800, "output": 90},
        "messages": [
            {"message": LEFT[0], "meaning": "An empty limit counts as 0.", "recommendation": "new feature", "why": "It is older than this run.", "suggested": "old-gap"},
            {"message": LEFT[1], "meaning": "The list has it as well.", "recommendation": "new feature", "why": "It has the same cause.", "suggested": "old-gap"},
            {"message": LEFT[2], "meaning": "The key is not set.", "recommendation": "do it yourself", "why": "It is outside the code.", "what_to_do": "Add the key to the settings."},
        ],
        "suggested_features": [{"name": "old-gap", "description": "It was there before.", "created": false}],
    })
}

#[test]
fn a_finished_runs_messages_get_their_answers_without_a_reload_and_a_draft_only_on_create_draft() {
    let selectors = [
        "[data-run-advice=\"working\"]",
        "[data-task-for-you]",
        "[data-task-for-you]:nth-child(1) [data-message-advice=\"new feature\"] [data-create-draft]",
        "[data-task-for-you]:nth-child(2) [data-message-advice=\"new feature\"]",
        "[data-task-for-you]:nth-child(3) [data-message-advice=\"do it yourself\"]",
        "[data-message-advice]",
        "[data-create-draft]",
        "[data-draft-created]",
    ];
    let working = json!({"status": "working", "about": "messages"});
    let refresh = json!({"tick": 30000});
    let replies = || {
        vec![
            finished(working.clone(), Value::Null),
            finished(answers(), Value::Null),
        ]
    };

    let Some(out) = finished_page(replies()[..1].to_vec(), vec![], &selectors) else {
        return;
    };
    let counts = |out: &Value| selectors.map(|selector| count(last(out), selector));
    assert_eq!(counts(&out), [1, 4, 0, 0, 0, 0, 0, 0].map(|n| json!(n)));

    let Some(out) = finished_page(replies(), vec![refresh.clone()], &selectors) else {
        return;
    };
    let frame = last(&out);
    assert_eq!(counts(&out), [0, 4, 1, 1, 1, 3, 1, 0].map(|n| json!(n)));
    for text in LEFT.into_iter().chain([
        "An empty limit counts as 0.",
        "It has the same cause.",
        "Add the key to the settings.",
    ]) {
        assert!(shows(frame, text), "{text}: {:?}", texts(frame));
    }
    let tokens = texts(frame).iter().any(|text| text.contains("1,200 input"));
    assert!(tokens, "{:?}", texts(frame));
    assert_eq!(posts(&out), vec![], "showing it creates nothing");

    let mut replies = replies();
    replies.push(json!({"status": 201, "json": {"feature": "old-gap"}}));
    let create = json!({"click": "[data-create-draft]"});
    let Some(out) = finished_page(replies, vec![refresh, create], &selectors) else {
        return;
    };
    let draft = json!({"fields": {"name": "old-gap", "description": "It was there before."}, "from_run": "r-block"});
    let features = "/api/projects/alpha/features".to_string();
    assert_eq!(posts(&out), vec![(features, draft)]);
    assert_eq!(count(last(&out), "[data-draft-created]"), json!(1), "{out}");
}

#[test]
fn messages_without_advice_show_as_they_were_left_with_one_line_that_says_so() {
    let advice = json!({"status": "none", "about": "messages", "reason": "the adviser timed out", "current": true});
    let selectors = [
        "[data-run-advice=\"none\"]",
        "[data-task-for-you]",
        "[data-message-advice]",
    ];
    let Some(out) = finished_page(vec![finished(advice, Value::Null)], vec![], &selectors) else {
        return;
    };
    let counts = selectors.map(|selector| count(last(&out), selector));
    assert_eq!(counts, [1, 4, 0].map(|n| json!(n)), "{out}");
}

#[test]
fn a_send_back_note_goes_into_the_note_field_and_is_sent_only_once_confirmed() {
    let review = |left: u64| {
        json!({"status": "reviewed", "verdict": "hold", "send_back": {"left": left}, "areas": [], "where_to_look": [],
            "findings": [{"area": "correctness", "severity": "high", "file": "src/a.rs", "line": 3, "problem": "p", "failure_scenario": "f", "check": "c"}]})
    };
    let mut advice = answers();
    advice["messages"][0] = json!({"message": LEFT[0], "meaning": "m", "recommendation": "send back", "why": "w", "note": "Treat an empty limit as none."});
    let selectors = ["[data-use-note]", "[data-send-back-note]"];
    let click = |on: &str| json!({"click": on});
    let send = [
        click("[data-send-back-finding=\"0\"]"),
        click("[data-send-back]"),
        click("[data-confirm]"),
    ];
    let typed = json!({"set": "[data-send-back-note]", "value": "Mine."});
    let cases = [
        (vec![], "Treat an empty limit as none."),
        (vec![typed], "Mine.\nTreat an empty limit as none."),
    ];
    for (before, note) in cases {
        let mut steps = before;
        steps.push(click("[data-use-note]"));
        let page = vec![finished(advice.clone(), review(2))];
        let Some(out) = finished_page(page.clone(), steps.clone(), &selectors) else {
            return;
        };
        assert_eq!(posts(&out), vec![], "putting it in the field sends nothing");

        steps.extend(send.clone());
        let mut replies = page;
        replies.push(json!({"status": 202, "json": {"run": "r-next"}}));
        let Some(out) = finished_page(replies, steps, &selectors) else {
            return;
        };
        let to = "/api/projects/alpha/runs/r-block/send-back".to_string();
        let sent = json!({"findings": [0], "note": note});
        assert_eq!(posts(&out), vec![(to, sent)], "{out}");
    }

    // Without a Send back on the page there is no field to put it in.
    let page = vec![finished(advice, review(0))];
    let Some(out) = finished_page(page, vec![], &selectors) else {
        return;
    };
    let counts = selectors.map(|selector| count(last(&out), selector));
    assert_eq!(counts, [json!(0), json!(0)], "{out}");
}

#[test]
fn answers_on_an_earlier_ending_say_so_and_offer_no_send_back_note() {
    let review = json!({"status": "reviewed", "verdict": "hold", "send_back": {"left": 2}, "areas": [], "where_to_look": [],
        "findings": [{"area": "correctness", "severity": "high", "file": "src/a.rs", "line": 3, "problem": "p", "failure_scenario": "f", "check": "c"}]});
    let selectors = [
        "[data-advice-earlier]",
        "[data-use-note]",
        "[data-message-advice]",
        "[data-create-draft]",
    ];
    for (current, counts) in [(true, [0, 1, 3, 1]), (false, [1, 0, 3, 1])] {
        let mut advice = answers();
        advice["current"] = json!(current);
        advice["messages"][2] = json!({"message": LEFT[2], "meaning": "m", "recommendation": "send back", "why": "w", "note": "Set it."});
        let page = vec![finished(advice, review.clone())];
        let Some(out) = finished_page(page, vec![], &selectors) else {
            return;
        };
        let shown = selectors.map(|selector| count(last(&out), selector));
        assert_eq!(shown, counts.map(|n| json!(n)), "current: {current}: {out}");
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
