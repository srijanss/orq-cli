//! A run that ended blocked, failed or needing review gets advice: one read-only session looks into why it
//! ended and says what to do. It only advises, and the run's ending never waits for it.

use std::fs;
use std::path::Path;
use std::time::Duration;

use orq_orchestrator::{
    advise_next, discard_run, reconcile_interrupted, record_launch, record_run_completed,
    request_advice, request_pause, run_advice, AdviceBrief, Adviser, AgentDeliveryReviewer,
    ReviewerAgent, ReviewerAnswer, RunRecord, RunStore,
};
use serde_json::{json, Value};

use crate::support::{append_event, open_leak, repo_world, write_review, RepoWorld as World};

const SECRET: &str = "ghp_0123456789abcdefghij0123";

fn world(tag: &str) -> World {
    repo_world("orq-run-advice", tag, Default::default())
}

/// A session that gives `answer`, after doing `meanwhile`, and keeps the prompts it was given.
struct FakeAdviser<'a> {
    answer: Result<String, String>,
    prompts: Vec<String>,
    meanwhile: Box<dyn FnMut() + 'a>,
    investigates: bool,
}

impl<'a> FakeAdviser<'a> {
    fn answering(answer: impl ToString) -> Self {
        FakeAdviser {
            answer: Ok(answer.to_string()),
            prompts: Vec::new(),
            meanwhile: Box::new(|| {}),
            investigates: false,
        }
    }

    fn while_it_works(mut self, meanwhile: impl FnMut() + 'a) -> Self {
        self.meanwhile = Box::new(meanwhile);
        self
    }
}

impl Adviser for FakeAdviser<'_> {
    fn brief(&mut self, _: &RunRecord, _: &Path) -> Option<AdviceBrief> {
        (!self.investigates).then(|| AdviceBrief {
            specs: vec![(
                "COM-02".into(),
                format!("Write mine.txt. Accepted: no newline. Not {SECRET}."),
            )],
            ledger: vec![(
                "known-gap".into(),
                format!("the gap everyone knows, {SECRET}"),
            )],
            usable_name: |name| !name.contains(' '),
        })
    }

    fn advise(
        &mut self,
        _: &RunRecord,
        _: &Path,
        prompt: &str,
        stop: &dyn Fn() -> bool,
    ) -> Result<ReviewerAnswer, String> {
        self.prompts.push(prompt.to_string());
        (self.meanwhile)();
        if stop() {
            return Err("the adviser was stopped".to_string());
        }
        self.answer
            .clone()
            .map(|text| ReviewerAnswer { text, usage: None })
    }
}

fn end(w: &World, ending: &str, reason: &str) {
    record_run_completed(
        &w.store,
        &w.store.load("run-1").unwrap(),
        ending,
        Some(reason),
    )
    .unwrap();
}

fn work(w: &World, adviser: &mut FakeAdviser) -> bool {
    advise_next(&w.store, adviser, &|| false).unwrap()
}

fn shown(w: &World) -> Option<Value> {
    run_advice(&w.store, "run-1").unwrap()
}

fn resume_answer() -> Value {
    json!({
        "what_happened": "The session stopped to ask which file to write. Nothing is broken.",
        "recommendation": "resume with this answer",
        "why": "The spec already names the file.",
        "answer": "Write mine.txt.",
        "suggested_feature": {"name": "other-gap", "description": "Reads fail; they should not."},
    })
}

#[test]
fn a_blocked_run_gets_stored_advice_after_its_ending_is_recorded() {
    let w = world("blocked");
    fs::create_dir_all(run_logs(&w)).unwrap();
    fs::write(run_logs(&w).join("implement.log"), "asked which file\n").unwrap();
    let head = crate::support::head(&w.worktree);
    write_review(&w.worktree, &w.base, &head, 3, &[open_leak()]);
    end(&w, "blocked", "needs a decision: which file");
    assert_eq!(shown(&w), None);

    assert!(request_advice(&w.store, "run-1", Some(&w.repo)).unwrap());
    // The run has ended, and its page says that the session is still to come.
    assert_eq!(shown(&w).unwrap()["status"], "working");
    let mut adviser = FakeAdviser::answering(resume_answer());
    assert!(work(&w, &mut adviser));

    let advice = shown(&w).unwrap();
    assert_eq!(advice["status"], "advised");
    assert_eq!(advice["recommendation"], "resume with this answer");
    assert_eq!(advice["answer"], "Write mine.txt.");
    assert_eq!(advice["current"], true);
    assert_eq!(advice["suggested"]["name"], "other-gap");
    let prompt = &adviser.prompts[0];
    for given in [
        "needs a decision: which file",
        "asked which file",
        "claim of leak",
        "Accepted: no newline.",
        "known-gap",
        "+mine",
    ] {
        assert!(prompt.contains(given), "{given} is not in {prompt}");
    }
    // One ending is looked into once.
    assert!(!work(&w, &mut adviser));

    // The next ending has advice of its own: the last one's answer is not offered for it.
    end(&w, "failed", "the tests failed");
    assert_eq!(shown(&w).unwrap()["current"], false);
    assert!(request_advice(&w.store, "run-1", None).unwrap());
    let mut again = FakeAdviser::answering(json!({
        "what_happened": "A test failed.", "recommendation": "resume as it is", "why": "It is flaky.",
    }));
    assert!(work(&w, &mut again));
    let advice = shown(&w).unwrap();
    assert_eq!(advice["recommendation"], "resume as it is");
    assert_eq!(advice.get("answer"), None);
}

fn run_logs(w: &World) -> std::path::PathBuf {
    w.repo.parent().unwrap().join("state/runs/run-1/logs")
}

#[test]
fn endings_that_get_no_advice() {
    type Ending = fn(&World);
    let cases: [(&str, Ending); 8] = [
        ("review-ready", |w| end(w, "review_ready", "")),
        ("resumed", |w| {
            end(w, "failed", "x");
            append_event(
                &w.store,
                "run-1",
                "run.resumed",
                json!({"resumed_as": "run-2"}),
            );
        }),
        ("stopped", |w| {
            append_event(
                &w.store,
                "run-1",
                "run.failed",
                json!({"reason": "stopped by the user"}),
            );
        }),
        ("paused", |w| {
            append_event(&w.store, "run-1", "run.launched", json!({}));
            request_pause(&w.store, "run-1").unwrap();
            append_event(&w.store, "run-1", "run.paused", json!({}));
        }),
        ("design-files", |w| end(w, "design_files_needed", "x")),
        ("plan", |w| {
            append_event(&w.store, "run-1", "plan.requested", json!({}));
            end(w, "failed", "x");
        }),
        ("dirty-checkout", |w| {
            append_event(
                &w.store,
                "run-1",
                "merge.refused",
                json!({"reason": "dirty_checkout", "files": ["a.txt"]}),
            );
            end(w, "blocked", "uncommitted changes");
        }),
        ("still-running", |w| {
            append_event(&w.store, "run-1", "run.launched", json!({}))
        }),
    ];
    for (name, ending) in cases {
        let w = world(name);
        ending(&w);
        assert!(
            !request_advice(&w.store, "run-1", None).unwrap(),
            "{name} was given advice"
        );
        assert_eq!(shown(&w), None, "{name}");
    }

    // Only the ledger tells an investigate run, so its request is dropped when its turn comes.
    let w = world("investigate");
    end(&w, "failed", "x");
    request_advice(&w.store, "run-1", None).unwrap();
    let mut adviser = FakeAdviser::answering(resume_answer());
    adviser.investigates = true;
    work(&w, &mut adviser);
    assert!(adviser.prompts.is_empty());
    assert_eq!(shown(&w), None);
}

#[test]
fn an_interrupted_run_and_one_needing_review_get_advice_too() {
    let w = world("interrupted");
    record_launch(&w.store, "run-1", 4242, Path::new("/tmp/x.log")).unwrap();
    assert!(reconcile_interrupted(&w.store, "run-1", &|_, _| false).unwrap());
    assert_eq!(shown(&w).unwrap()["status"], "working");

    // Review again takes no answer, so advice with one is not advice that can be followed.
    let w = world("needs-review");
    end(&w, "needs_review", "a finding is open");
    assert!(request_advice(&w.store, "run-1", None).unwrap());
    work(&w, &mut FakeAdviser::answering(resume_answer()));
    assert_eq!(shown(&w).unwrap()["status"], "none");
}

#[test]
fn a_session_that_gives_no_readable_advice_leaves_a_reason_and_is_not_tried_again() {
    let without = |field: &str| {
        let mut answer = resume_answer();
        answer.as_object_mut().unwrap().remove(field);
        Ok(answer.to_string())
    };
    let with = |field: &str, value: Value| {
        let mut answer = resume_answer();
        answer[field] = value;
        Ok(answer.to_string())
    };
    let cases = [
        (
            "late",
            Err("the adviser did not answer within 15s".to_string()),
        ),
        ("prose", Ok("Just resume it.".to_string())),
        ("no-answer", without("answer")),
        ("no-reason", without("why")),
        ("unknown", with("recommendation", json!("merge it"))),
        ("too-long", with("answer", json!("a".repeat(8001)))),
    ];
    for (name, answer) in cases {
        let w = world(name);
        end(&w, "failed", "x");
        request_advice(&w.store, "run-1", None).unwrap();
        let mut adviser = FakeAdviser::answering("");
        adviser.answer = answer;
        assert!(work(&w, &mut adviser));

        let advice = shown(&w).unwrap();
        assert_eq!(advice["status"], "none", "{name}: {advice}");
        assert!(advice["reason"].is_string(), "{name}: {advice}");
        assert_eq!(advice.get("answer"), None, "{name}: {advice}");
        assert!(!work(&w, &mut adviser), "{name} was tried again");
    }
}

#[test]
fn a_run_resumed_or_discarded_meanwhile_ends_the_session_and_drops_its_answer() {
    let w = world("resumed-meanwhile");
    end(&w, "blocked", "x");
    request_advice(&w.store, "run-1", None).unwrap();
    let mut adviser = FakeAdviser::answering(resume_answer()).while_it_works(|| {
        append_event(
            &w.store,
            "run-1",
            "run.resumed",
            json!({"resumed_as": "run-2"}),
        )
    });
    work(&w, &mut adviser);
    assert_eq!(shown(&w), None);

    let w = world("discarded-meanwhile");
    end(&w, "blocked", "x");
    request_advice(&w.store, "run-1", None).unwrap();
    let mut adviser = FakeAdviser::answering(resume_answer())
        .while_it_works(|| drop(discard_run(&w.store, "run-1", &w.repo).unwrap()));
    work(&w, &mut adviser);
    assert_eq!(shown(&w), None);
}

#[test]
fn a_run_that_ends_again_meanwhile_keeps_the_request_of_its_new_ending() {
    let w = world("ended-again-meanwhile");
    end(&w, "blocked", "x");
    request_advice(&w.store, "run-1", None).unwrap();
    let mut adviser = FakeAdviser::answering(resume_answer()).while_it_works(|| {
        end(&w, "failed", "the tests failed");
        assert!(request_advice(&w.store, "run-1", None).unwrap());
    });
    work(&w, &mut adviser);
    assert_eq!(shown(&w).unwrap()["status"], "working");

    let mut next = FakeAdviser::answering(resume_answer());
    assert!(work(&w, &mut next));
    assert!(next.prompts[0].contains("the tests failed"));
    assert_eq!(shown(&w).unwrap()["current"], true);
}

#[test]
fn a_server_that_stops_leaves_the_request_for_the_next_one() {
    let w = world("server-stops");
    end(&w, "blocked", "x");
    request_advice(&w.store, "run-1", None).unwrap();
    let stopping = std::cell::Cell::new(false);
    let mut stopped = FakeAdviser::answering(resume_answer()).while_it_works(|| stopping.set(true));
    advise_next(&w.store, &mut stopped, &|| stopping.get()).unwrap();
    assert_eq!(stopped.prompts.len(), 1);
    assert_eq!(shown(&w).unwrap()["status"], "working");
    let mut adviser = FakeAdviser::answering(resume_answer());
    assert!(work(&w, &mut adviser));
    assert_eq!(shown(&w).unwrap()["status"], "advised");
}

#[test]
fn one_session_works_at_a_time() {
    let w = world("one-at-a-time");
    end(&w, "blocked", "x");
    request_advice(&w.store, "run-1", None).unwrap();
    let mut second = FakeAdviser::answering(resume_answer());
    let mut first = FakeAdviser::answering(resume_answer()).while_it_works(|| {
        // Another server on the same state finds one working.
        assert!(!advise_next(&w.store, &mut second, &|| false).unwrap());
    });
    assert!(work(&w, &mut first));
    drop(first);
    assert!(second.prompts.is_empty());
}

#[test]
fn a_suggested_feature_outlives_the_run_unless_the_ledger_has_it_or_its_name_is_unusable() {
    let w = world("suggested-kept");
    end(&w, "blocked", "x");
    request_advice(&w.store, "run-1", None).unwrap();
    work(&w, &mut FakeAdviser::answering(resume_answer()));
    discard_run(&w.store, "run-1", &w.repo).unwrap();
    let advice = shown(&w).unwrap();
    assert_eq!(advice["suggested"]["name"], "other-gap");
    assert_eq!(advice["project_id"], "repo-1");
    assert_eq!(advice["current"], false);
    assert_eq!(advice.get("answer"), None);

    for name in ["known-gap", "not a name", ""] {
        let w = world(&format!("suggested-{}", name.len()));
        end(&w, "blocked", "x");
        request_advice(&w.store, "run-1", None).unwrap();
        let mut answer = resume_answer();
        answer["suggested_feature"]["name"] = json!(name);
        work(&w, &mut FakeAdviser::answering(answer));
        let advice = shown(&w).unwrap();
        assert_eq!(advice["status"], "advised");
        assert_eq!(advice.get("suggested"), None, "{name:?}: {advice}");
        discard_run(&w.store, "run-1", &w.repo).unwrap();
        assert_eq!(shown(&w), None);
    }
}

#[test]
fn a_secret_reaches_neither_the_session_nor_the_stored_advice() {
    let w = world("secret");
    fs::create_dir_all(run_logs(&w)).unwrap();
    fs::write(
        run_logs(&w).join("gate.log"),
        // Long enough to be cut, wherever that is: cut before the redaction, half a secret would stay.
        format!("{SECRET} line\n").repeat(2000),
    )
    .unwrap();
    let mut finding = open_leak();
    finding["claim"] = json!(format!("the file holds {SECRET}"));
    let head = crate::support::commit_file(&w.worktree, "key.txt", SECRET, "key");
    write_review(&w.worktree, &w.base, &head, 3, &[finding]);
    end(&w, "failed", &format!("refused {SECRET}"));
    request_advice(&w.store, "run-1", None).unwrap();
    let mut answer = resume_answer();
    for field in ["what_happened", "why", "answer"] {
        answer[field] = json!(format!("it is {SECRET}"));
    }
    answer["suggested_feature"]["description"] = json!(format!("rotate {SECRET}"));
    let mut adviser = FakeAdviser::answering(answer);
    work(&w, &mut adviser);

    for given in ["the file holds", "+++ b/key.txt", "Accepted: no newline."] {
        assert!(adviser.prompts[0].contains(given), "{given}");
    }
    assert!(!adviser.prompts[0].contains("ghp_"));
    assert!(!adviser.prompts[0].contains("ghij0123"));
    let advice = shown(&w).unwrap();
    assert_eq!(advice["status"], "advised");
    assert!(!advice.to_string().contains("ghp_"), "{advice}");
}

/// The run's implementer as orq starts it, with a program that keeps its arguments and does `body`.
fn agent(harness: &str, body: &str) -> AgentDeliveryReviewer {
    let dir = crate::support::scratch("orq-run-adviser", harness);
    let program = dir.join(harness);
    orq_test_support::write_executable(
        &program,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}/args'\n{body}\n",
            dir.display()
        ),
    );
    AgentDeliveryReviewer {
        agent: ReviewerAgent {
            program,
            harness: harness.to_string(),
            model: "m".to_string(),
            thinking: None,
        },
        cwd: dir,
        timeout: Duration::from_secs(30),
    }
}

#[test]
fn the_session_gets_no_tool_that_writes_or_runs_commands_and_ends_when_told_to() {
    for (harness, tools) in [("claude", "Read,Grep,Glob"), ("pi", "read,grep,find,ls")] {
        let session = agent(harness, "echo the-answer");
        let answer = session.advise("look into it", &|| false).unwrap();
        assert_eq!(answer.text.trim(), "the-answer");
        let args = fs::read_to_string(session.cwd.join("args")).unwrap();
        assert!(args.contains(&format!("--tools\n{tools}\n")), "{args}");
        assert!(args.ends_with("look into it\n"), "{args}");
    }

    let asked = std::time::Instant::now();
    let stopped = agent("claude", "sleep 20").advise("look into it", &|| true);
    assert!(stopped.is_err());
    assert!(asked.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_request_for_a_run_that_is_gone_is_dropped() {
    let w = world("gone");
    end(&w, "blocked", "x");
    request_advice(&w.store, "run-1", None).unwrap();
    discard_run(&w.store, "run-1", &w.repo).unwrap();
    let mut adviser = FakeAdviser::answering(resume_answer());
    assert!(!work(&w, &mut adviser));
    assert!(adviser.prompts.is_empty());
    let store: &RunStore = &w.store;
    assert_eq!(run_advice(store, "run-1").unwrap(), None);
}
