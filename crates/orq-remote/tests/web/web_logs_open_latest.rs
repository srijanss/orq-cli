//! A log longer than one page opens on its latest lines, scrolled to the end, and Follow keeps up
//! with it. The test scroller is ten pixels a line in a box 30 high, so ten lines can scroll to 70.

use crate::web_deps::{self, count, log_replies, ok, texts, urls, TOKEN};

use serde_json::{json, Value};

const LOG: &str = "/projects/alpha/orchestrations/run-1/logs/stage.log";
const API: &str = "/api/projects/alpha/runs/run-1/logs/stage.log";
const EVERY: u64 = 30000;
const BOX: &str = ".log-lines";
const FOLLOWING: &str = "[data-log-follow][aria-checked=true]";

fn run(url: &str, responses: Value, steps: Value) -> Option<Value> {
    web_deps::run(json!({"url": url, "responses": responses, "steps": steps,
        "scroller": {"client": 30}, "selectors": [FOLLOWING]}))
}

/// Ten lines of a longer log, the first of them after `start` others.
fn page(start: usize, next: Value) -> Value {
    let lines: Vec<String> = (start..start + 10).map(|n| format!("line {n}")).collect();
    ok(
        json!({"name": "stage.log", "lines": lines, "start": start, "next_cursor": next, "truncated": false}),
    )
}

fn top(frame: &Value) -> i64 {
    frame["settled"]["logTop"].as_i64().unwrap()
}

#[test]
fn a_long_log_opens_at_its_latest_lines_scrolled_to_the_end() {
    let Some(out) = run(
        LOG,
        log_replies("stage.log", &[page(700, Value::Null)]),
        json!([{"submit": TOKEN}]),
    ) else {
        return;
    };
    let frame = &out["frames"][1];
    assert!(urls(&out).contains(&format!("{API}/after/latest")), "{out}");
    assert_eq!(top(frame), 70, "scrolled to the end: {out}");
    assert_eq!(count(frame, FOLLOWING), 1, "{out}");
    for want in ["701", "710", "line 709"] {
        assert!(
            texts(frame).iter().any(|t| t == want),
            "{want}: {:?}",
            texts(frame)
        );
    }
}

#[test]
fn follow_keeps_up_past_the_end_of_a_page_and_turning_it_on_returns_to_the_latest_lines() {
    let mut responses = log_replies(
        "stage.log",
        &[page(700, Value::Null), page(703, Value::Null)],
    );
    let replies = responses.as_array_mut().unwrap();
    replies.push(page(203, json!("703")));
    replies.push(page(705, Value::Null));
    let Some(out) = run(
        LOG,
        responses,
        json!([{"submit": TOKEN}, {"tick": EVERY}, {"click": "[data-log-prev]"}, {"click": "[data-log-follow]"}]),
    ) else {
        return;
    };
    let grown = &out["frames"][2];
    assert!(texts(grown).iter().any(|t| t == "line 712"), "{out}");
    assert_eq!(top(grown), 70, "{out}");

    // Earlier lines, with their own numbers, and no longer following.
    let earlier = &out["frames"][3];
    assert!(urls(&out).contains(&format!("{API}/after/203")), "{out}");
    assert!(texts(earlier).iter().any(|t| t == "204"), "{out}");
    assert_eq!(count(earlier, FOLLOWING), 0, "{out}");

    let back = &out["frames"][4];
    assert!(texts(back).iter().any(|t| t == "line 714"), "{out}");
    assert_eq!((count(back, FOLLOWING), top(back)), (1, 70), "{out}");
}

#[test]
fn scrolling_up_keeps_the_lines_in_view_while_the_log_grows_past_them() {
    let mut responses = log_replies(
        "stage.log",
        &[page(700, Value::Null), page(703, Value::Null)],
    );
    let replies = responses.as_array_mut().unwrap();
    replies.push(page(700, json!("710")));
    let Some(out) = run(
        LOG,
        responses,
        json!([{"submit": TOKEN}, {"scrollto": BOX, "top": 0}, {"tick": EVERY}]),
    ) else {
        return;
    };
    let frame = &out["frames"][3];
    assert!(urls(&out).contains(&format!("{API}/after/700")), "{out}");
    let shown = texts(frame);
    assert!(shown.iter().any(|t| t == "line 700"), "{shown:?}");
    assert!(!shown.iter().any(|t| t == "line 712"), "{shown:?}");
    assert_eq!((count(frame, FOLLOWING), top(frame)), (0, 0), "{out}");
}

#[test]
fn a_paused_log_counts_the_lines_that_arrive_past_its_page_and_jumps_to_them() {
    // The same page as the log grows from 710 lines to 713: only the total says so.
    let of = |start: usize, next: Value, total: usize| {
        let mut reply = page(start, next);
        reply["json"]["total"] = json!(total);
        reply
    };
    let mut responses = log_replies(
        "stage.log",
        &[of(700, Value::Null, 710), of(703, Value::Null, 713)],
    );
    let replies = responses.as_array_mut().unwrap();
    replies.push(of(700, json!("710"), 713));
    replies.push(of(703, Value::Null, 713));
    let Some(out) = run(
        LOG,
        responses,
        json!([{"submit": TOKEN}, {"scrollto": BOX, "top": 0}, {"tick": EVERY}, {"click": "[data-jump-latest]"}]),
    ) else {
        return;
    };
    let shows = |frame: usize, want: &str| texts(&out["frames"][frame]).iter().any(|t| t == want);
    let jumped = &out["frames"][4];
    assert_eq!(
        (
            shows(3, "3 new lines"),
            shows(4, "line 712"),
            count(jumped, FOLLOWING),
            top(jumped)
        ),
        (true, true, 1, 70)
    );
}
