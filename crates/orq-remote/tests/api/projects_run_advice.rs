//! The run page's endpoint includes the advice on how the run ended, and still gives the feature it
//! suggested once the run is discarded.

use std::path::Path;

use crate::support::{
    self, plain_provider, project_id, read_ok, send, setup_with_project as setup, write_ledger,
    Setup,
};

use orq_orchestrator::{
    advise_next, request_advice, AdviceBrief, Adviser, ReviewerAnswer, RunRecord, RunStore,
};
use serde_json::{json, Value};

/// A session that answers with the text.
struct Answers(Value);

impl Adviser for Answers {
    fn brief(&mut self, _: &RunRecord, _: &Path) -> Option<AdviceBrief> {
        Some(AdviceBrief {
            specs: Vec::new(),
            ledger: Vec::new(),
            usable_name: |_| true,
        })
    }

    fn advise(
        &mut self,
        _: &RunRecord,
        _: &Path,
        _: &str,
        _: &dyn Fn() -> bool,
    ) -> Result<ReviewerAnswer, String> {
        Ok(ReviewerAnswer {
            text: self.0.to_string(),
            usage: None,
        })
    }
}

fn store(s: &Setup) -> RunStore {
    RunStore::new(&s.roots.state)
}

/// Run `r-1` of alpha, blocked, whose advice was asked for.
fn blocked_run(s: &Setup) {
    let events = [(
        "run.completed",
        json!({"ending": "blocked", "reason": "a decision is needed"}),
    )];
    let alpha = s.scan.join("alpha");
    support::add_run(s, "r-1", &project_id(&alpha), Some("implement"), &events);
    assert!(request_advice(&store(s), "r-1", Some(&alpha)).unwrap());
}

fn advise(s: &Setup) {
    let mut answers = Answers(json!({
        "what_happened": "The session stopped at a choice.",
        "recommendation": "resume with this answer",
        "why": "The spec settles it.",
        "answer": "Keep the old name.",
        "suggested_feature": {"name": "old-gap", "description": "It was there before."},
    }));
    assert!(advise_next(&store(s), &mut answers, &|| false).unwrap());
}

fn page(s: &Setup) -> Value {
    read_ok(&s.roots, &plain_provider(s), "/api/projects/alpha/runs/r-1")
}

#[test]
fn the_run_endpoint_gives_the_advice_and_whether_its_suggested_feature_is_a_draft() {
    let s = setup("run-advice-endpoint");
    blocked_run(&s);
    assert_eq!(page(&s)["run"]["advice"], json!({"status": "working"}));
    advise(&s);

    let run = page(&s)["run"].clone();

    let advice = &run["advice"];
    assert_eq!(run["ending_reason"], "a decision is needed", "{run}");
    assert_eq!(advice["status"], "advised", "{run}");
    assert_eq!(advice["answer"], "Keep the old name.", "{run}");
    assert_eq!(advice["current"], true, "{run}");
    assert_eq!(advice["suggested"]["name"], "old-gap", "{run}");
    assert_eq!(advice["suggested"]["created"], false, "{run}");
    write_ledger(&s.scan.join("alpha"), &[("old-gap", "draft", &[])]);
    let run = page(&s)["run"].clone();
    assert_eq!(run["advice"]["suggested"]["created"], true, "{run}");
}

#[test]
fn the_run_endpoint_gives_each_answer_with_its_message_as_the_page_shows_it() {
    let s = setup("run-advice-messages");
    let secret = "ghp_0123456789abcdefghij0123";
    let events = [
        (
            "session.tasks_for_you",
            json!({"tasks": [format!("Rotate {secret}."), "An empty limit is 0."]}),
        ),
        ("run.completed", json!({"ending": "review_ready"})),
    ];
    let alpha = s.scan.join("alpha");
    support::add_run(&s, "r-1", &project_id(&alpha), Some("implement"), &events);
    assert!(request_advice(&store(&s), "r-1", Some(&alpha)).unwrap());
    let working = json!({"status": "working", "about": "messages"});
    assert_eq!(page(&s)["run"]["advice"], working);
    let said = |message: usize| {
        json!({
            "message": message, "meaning": "It fails.", "recommendation": "new feature",
            "why": "It is real.", "suggested_feature": "old-gap",
        })
    };
    let mut answers = Answers(json!({
        "messages": [said(1), said(2)],
        "suggested_features": [{"name": "old-gap", "description": "It was there before."}],
    }));
    assert!(advise_next(&store(&s), &mut answers, &|| false).unwrap());

    let run = page(&s)["run"].clone();

    let answered: Vec<Value> = run["advice"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|answer| answer["message"].clone())
        .collect();
    assert_eq!(answered.len(), 2, "{run}");
    assert_eq!(run["tasks_for_you"], json!(answered), "{run}");
    assert!(!run.to_string().contains("ghp_"), "{run}");
    let created = |run: &Value| run["advice"]["suggested_features"][0]["created"].clone();
    assert_eq!(created(&run), false, "{run}");
    write_ledger(&alpha, &[("old-gap", "draft", &[])]);
    assert_eq!(created(&page(&s)["run"]), true);
}

#[test]
fn a_discarded_run_still_gives_the_feature_its_advice_suggested_to_its_own_project_only() {
    let s = setup("run-advice-discarded");
    support::git_repo(&s.scan, "beta");
    blocked_run(&s);
    advise(&s);
    store(&s).remove_run("r-1").unwrap();

    let shown = page(&s);

    let run = &shown["run"];
    assert_eq!(run["state"], "discarded", "{shown}");
    assert_eq!(run["feature"], "f-r-1", "{shown}");
    assert_eq!(run["advice"]["suggested"]["name"], "old-gap", "{shown}");
    assert_eq!(run["advice"]["suggested"]["created"], false, "{shown}");
    assert!(run["advice"].get("answer").is_none(), "{shown}");
    assert_eq!(shown["events"], json!([]), "{shown}");
    let provider = plain_provider(&s);
    let other = "/api/projects/beta/runs/r-1";
    let (status, body) = send(&s.roots, &provider, "GET", other, b"");
    assert_eq!(status, 404, "{body}");
}
