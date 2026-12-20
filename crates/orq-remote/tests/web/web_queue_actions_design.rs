//! The project Queue page's actions ask and match the rest of the app: Resume asks first, naming the
//! feature the server starts next; Remove asks inside the entry it removes, not after the list.

use crate::web_deps;

use serde_json::{json, Value};

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";

fn selectors() -> Vec<String> {
    [
        "[data-queue-resume]",
        "[data-confirm]",
        "[data-cancel]",
        ".confirm",
        "[data-queue-section] > .confirm",
        "[data-queue-paused] .confirm",
        "[data-queue-paused]",
        "[data-queue-entry=\"COM-01\"] .confirm",
        "[data-queue-entry=\"COM-01\"] [data-queue-remove]",
        "[data-queue-entry]",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

fn entry(feature: &str, state: &str) -> Value {
    json!({"feature": feature, "state": state, "run": null, "reason": null, "added_at": 1, "added_by": "web", "implementer": null, "reviewer": null})
}

fn queue(entries: Vec<Value>, paused: Value) -> Value {
    json!({"entries": entries, "count": entries.len(), "paused": paused})
}

fn five(paused: Value) -> Value {
    queue(
        vec![
            entry("COM-01", "waiting"),
            entry("COM-02", "next"),
            entry("COM-03", "queued"),
            entry("COM-04", "queued"),
            entry("COM-05", "queued"),
        ],
        paused,
    )
}

fn reply(queue: Value) -> Value {
    json!({"status": 200, "json": {"queue": queue, "remote_actions": true}})
}

fn projects() -> Value {
    json!({"status": 200, "json": {"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 5, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]}})
}

fn run(responses: Vec<Value>, steps: Vec<Value>) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let mut all = vec![json!({"submit": TOKEN})];
    all.extend(steps);
    let dir = env!("CARGO_MANIFEST_DIR");
    let scenario = json!({"url": "/projects/alpha/queue", "responses": responses, "steps": all, "selectors": selectors()});
    let output =
        crate::web_deps::react_harness(format!("{dir}/web/app.react.js"), scenario.to_string())
            .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(serde_json::from_slice(&output.stdout).unwrap())
}

fn count(frame: &Value, selector: &str) -> u64 {
    frame["settled"]["matches"][selector]
        .as_u64()
        .unwrap_or_else(|| panic!("no count for {selector}: {frame}"))
}

fn texts(frame: &Value) -> Vec<String> {
    frame["settled"]["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .map(String::from)
        .collect()
}

fn shows(frame: &Value, wanted: &str) -> bool {
    texts(frame).iter().any(|t| t == wanted)
}

fn frame(out: &Value, at: usize) -> &Value {
    &out["frames"][at]
}

fn last(out: &Value) -> &Value {
    out["frames"].as_array().unwrap().last().unwrap()
}

fn posts(out: &Value) -> Vec<(String, Value)> {
    out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["method"] == "POST")
        .map(|r| {
            (
                r["url"].as_str().unwrap().to_string(),
                serde_json::from_str(r["body"].as_str().unwrap_or("null")).unwrap(),
            )
        })
        .collect()
}

#[test]
fn resume_asks_first_naming_the_next_feature_and_sends_one_post_once_answered() {
    let paused = five(json!("paused from the web"));
    let resumed = five(Value::Null);
    let Some(out) = run(
        vec![reply(paused.clone()), projects()],
        vec![json!({"click": "[data-queue-resume]"})],
    ) else {
        return;
    };
    assert_eq!(
        posts(&out),
        vec![],
        "clicking Resume sends nothing yet: {out}"
    );
    let steps = vec![
        json!({"click": "[data-queue-resume]"}),
        json!({"click": "[data-confirm]"}),
    ];
    let Some(out) = run(vec![reply(paused), projects(), reply(resumed)], steps) else {
        return;
    };
    let asked = frame(&out, 2);
    assert!(
        shows(asked, "Resume the queue? The server starts COM-02 now."),
        "{:?}",
        texts(asked)
    );
    assert_eq!(
        count(asked, "[data-queue-paused] .confirm"),
        1,
        "the question opens in the paused banner: {out}"
    );
    assert_eq!(
        count(asked, "[data-queue-resume]"),
        0,
        "the question replaces Resume: {out}"
    );
    assert_eq!(
        posts(&out),
        vec![("/api/projects/alpha/queue/resume".to_string(), json!({}))],
        "{out}"
    );
    assert_eq!(
        count(last(&out), "[data-queue-paused] .confirm"),
        0,
        "{out}"
    );

    let empty = queue(vec![], json!("paused from the web"));
    let Some(out) = run(
        vec![reply(empty), projects()],
        vec![
            json!({"click": "[data-queue-resume]"}),
            json!({"click": "[data-cancel]"}),
        ],
    ) else {
        return;
    };
    assert!(
        shows(frame(&out, 2), "Resume the queue? Nothing is queued yet."),
        "{:?}",
        texts(frame(&out, 2))
    );
    assert_eq!(
        (
            count(last(&out), ".confirm"),
            count(last(&out), "[data-queue-resume]")
        ),
        (0, 1),
        "Cancel brings Resume back: {out}"
    );
    assert_eq!(posts(&out), vec![], "{out}");
}

#[test]
fn resume_names_no_feature_when_none_is_next_to_start() {
    let held = queue(
        vec![
            entry("COM-01", "running"),
            entry("COM-02", "failed"),
            entry("COM-03", "waiting"),
        ],
        json!("paused from the web"),
    );
    let Some(out) = run(
        vec![reply(held), projects()],
        vec![json!({"click": "[data-queue-resume]"})],
    ) else {
        return;
    };
    let asked = last(&out);
    assert!(shows(asked, "Resume the queue? The server starts the next feature when the project's limits and queue hours allow."), "{:?}", texts(asked));
    for name in ["COM-01", "COM-02", "COM-03"] {
        assert!(
            !texts(asked)
                .iter()
                .any(|t| t.starts_with("Resume the queue?") && t.contains(name)),
            "{name} is not promised to start: {:?}",
            texts(asked)
        );
    }
}

#[test]
fn a_resume_the_server_refuses_or_never_answers_keeps_the_queue_paused_and_asks_again_on_retry() {
    let refused = json!({"status": 409, "json": {"error": "the project is at its run limit"}});
    let offline = json!({"reject": true});
    let resumed = reply(five(Value::Null));
    for (failure, says) in [
        (refused, "the project is at its run limit"),
        (offline, "The server could not be reached."),
    ] {
        let paused = || reply(five(json!("paused from the web")));
        let answer = vec![
            json!({"click": "[data-queue-resume]"}),
            json!({"click": "[data-confirm]"}),
        ];
        let Some(out) = run(vec![paused(), projects(), failure.clone()], answer.clone()) else {
            return;
        };
        let failed = last(&out);
        assert!(shows(failed, says), "{says}: {:?}", texts(failed));
        assert_eq!(
            (
                count(failed, "[data-queue-paused]"),
                count(failed, "[data-queue-resume]"),
                count(failed, ".confirm")
            ),
            (1, 1, 0),
            "still paused, with Resume back: {out}"
        );

        let mut retry = answer.clone();
        retry.push(json!({"click": "[data-queue-resume]"}));
        let Some(out) = run(vec![paused(), projects(), failure.clone()], retry) else {
            return;
        };
        assert_eq!(
            count(last(&out), "[data-queue-paused] .confirm"),
            1,
            "retrying asks again: {out}"
        );
        assert_eq!(
            posts(&out).len(),
            1,
            "and sends nothing until answered: {out}"
        );

        let mut steps = answer.clone();
        steps.extend(answer.clone());
        let Some(out) = run(vec![paused(), projects(), failure, resumed.clone()], steps) else {
            return;
        };
        let resume = ("/api/projects/alpha/queue/resume".to_string(), json!({}));
        assert_eq!(
            posts(&out),
            vec![resume.clone(), resume],
            "one POST per answer: {out}"
        );
        assert_eq!(count(last(&out), "[data-queue-paused]"), 0, "{out}");
    }
}

#[test]
fn remove_on_the_first_of_five_entries_asks_inside_that_entry_in_place_of_its_controls() {
    let steps = vec![json!({"click": "[data-queue-remove]", "index": 0})];
    let Some(out) = run(vec![reply(five(Value::Null)), projects()], steps) else {
        return;
    };
    let asked = last(&out);
    assert!(
        shows(asked, "Remove COM-01 from the queue?"),
        "{:?}",
        texts(asked)
    );
    assert_eq!(count(asked, ".confirm"), 1, "{out}");
    assert_eq!(
        count(asked, "[data-queue-entry=\"COM-01\"] .confirm"),
        1,
        "the question is inside entry 1: {out}"
    );
    assert_eq!(
        count(asked, "[data-queue-section] > .confirm"),
        0,
        "not after the list: {out}"
    );
    assert_eq!(
        count(asked, "[data-queue-entry=\"COM-01\"] [data-queue-remove]"),
        0,
        "it replaces the entry's controls: {out}"
    );
    assert_eq!(posts(&out), vec![], "{out}");
}
