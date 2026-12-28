//! What becomes of a stopped run in a project that resumes them by itself: the advice decides whether it is
//! resumed, at most twice, and every stop that is not resumed is left to the owner with why.

use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use orq_core::project_settings::Delivery;
use orq_orchestrator::{
    advise_next, auto_resumes, claim_resume, held_stop, held_stops, hold_stop, leave_stopped,
    owner_resumes, reconcile_interrupted, record_auto_resume_failed, record_auto_resumed,
    record_launch, record_run_completed, release_stop, request_advice, request_pause,
    stopped_run_step, withhold_stop, RunRecord, StopLook, StopStep, DELIVERY_REVIEW_FILE,
    LEFT_STOPPED,
};
use serde_json::{json, Value};

use crate::run_advice::{resume_answer, FakeAdviser};
use crate::support::{append_event, repo_world, RepoWorld as World};

const HOUR: u64 = 3600;

fn world(tag: &str) -> World {
    repo_world("orq-stopped-run", tag, Default::default())
}

/// `run` ends blocked for `reason` and its stop is held.
fn block_run(w: &World, run: &str, reason: &str) {
    hold_stop(&w.store, run, true).unwrap();
    let record = w.store.load(run).unwrap();
    record_run_completed(&w.store, &record, "blocked", Some(reason)).unwrap();
}

fn block(w: &World) {
    block_run(w, "run-1", "which file");
}

/// The advice on `run` is to resume with "Write mine.txt.", changed by `change`.
fn advise_run(w: &World, run: &str, change: Value) {
    let mut answer = resume_answer();
    answer["needs_owner"] = false.into();
    for (field, value) in change.as_object().unwrap() {
        answer[field] = value.clone();
    }
    advised(w, run, FakeAdviser::answering(answer));
}

fn advise(w: &World, change: Value) {
    advise_run(w, "run-1", change);
}

fn advised(w: &World, run: &str, mut adviser: FakeAdviser) {
    assert!(request_advice(&w.store, run, Some(&w.repo)).unwrap());
    assert!(advise_next(&w.store, &mut adviser, &|| false).unwrap());
}

/// What is to be done about the stop of `run`, `later` seconds from now, in a project that resumes when it
/// is `on`.
fn step_of(w: &World, run: &str, later: u64, on: bool) -> StopStep {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = now.as_secs() + later;
    let look = StopLook {
        resumes: on,
        sends_back: false,
        now,
        since: 0,
    };
    look_at(w, run, look)
}

fn look_at(w: &World, run: &str, look: StopLook) -> StopStep {
    let held = held_stop(&w.store, run).unwrap().unwrap();
    stopped_run_step(&w.store, &held, look).unwrap()
}

fn step_when(w: &World, later: u64, on: bool) -> StopStep {
    step_of(w, "run-1", later, on)
}

fn step(w: &World) -> StopStep {
    step_when(w, 0, true)
}

/// `run` is resumed as `next`, by orq when `claimed` or else by its owner.
fn resume(w: &World, run: &str, next: &str, claimed: bool) {
    if claimed {
        let StopStep::Resume { ending, answer } = step_of(w, run, 0, true) else {
            panic!("{run} is not resumed by itself");
        };
        assert!(claim_resume(&w.store, run, &ending, answer.as_deref()).unwrap());
        record_auto_resumed(&w.store, run, next).unwrap();
    }
    let record = RunRecord {
        run_id: next.to_string(),
        ..w.store.load(run).unwrap()
    };
    w.store.create(&record).unwrap();
    append_event(&w.store, next, "run.sessions_carried", json!({"from": run}));
    append_event(&w.store, run, "run.resumed", json!({"resumed_as": next}));
}

/// Why the run is left to its owner.
fn why(step: StopStep) -> String {
    match step {
        StopStep::Stay { why, .. } => why,
        other => panic!("not left to the owner: {other:?}"),
    }
}

#[test]
fn a_stopped_run_is_resumed_as_its_advice_says_or_left_to_its_owner_with_why() {
    let w = world("resumed");
    block(&w);
    assert_eq!(step(&w), StopStep::Wait, "its advice is still to come");
    advise(&w, json!({}));
    assert!(
        matches!(step(&w), StopStep::Resume { answer: Some(answer), .. } if answer == "Write mine.txt.")
    );

    let w = world("resumed-as-is");
    block(&w);
    advise(&w, json!({"recommendation": "resume as it is"}));
    assert!(matches!(step(&w), StopStep::Resume { answer: None, .. }));

    // Each stays stopped: how it got there, how much later it is looked at, whether the project still resumes
    // by itself, and what the owner is told.
    type Case = (&'static str, fn(&World), u64, bool, &'static str);
    let cases: [Case; 11] = [
        (
            "never-startable",
            |w| advise(w, json!({})),
            5 * HOUR,
            true,
            "could not resume it by itself",
        ),
        (
            "decision",
            |w| {
                let decision = json!({"needs_owner": true, "decision": "Drop the old API."});
                advise(w, decision);
            },
            0,
            true,
            "Drop the old API.",
        ),
        (
            "discard",
            |w| advise(w, json!({"recommendation": "discard"})),
            0,
            true,
            "discard",
        ),
        (
            "failed",
            |w| {
                let mut adviser = FakeAdviser::answering("");
                adviser.answer = Err("the session timed out".to_string());
                advised(w, "run-1", adviser);
            },
            0,
            true,
            "the session timed out",
        ),
        ("never-asked", |_| {}, 120, true, "no advice"),
        (
            "still-working",
            |w| assert!(request_advice(&w.store, "run-1", None).unwrap()),
            3 * HOUR,
            true,
            "no advice",
        ),
        (
            "unreadable",
            |w| {
                advise(w, json!({}));
                let state = w.repo.parent().unwrap().join("state");
                fs::write(state.join("run-advice/given/run-1.json"), "{").unwrap();
            },
            120,
            true,
            "could not be read",
        ),
        (
            "stopped-by-owner",
            |w| {
                advise(w, json!({}));
                let reason = json!({"reason": "stopped by the user"});
                append_event(&w.store, "run-1", "run.failed", reason);
            },
            0,
            true,
            "you stopped it",
        ),
        (
            "off-by-now",
            |w| advise(w, json!({})),
            0,
            false,
            "turned off",
        ),
        ("off-before-advice", |_| {}, 0, false, "turned off"),
        (
            "earlier-runs-unreadable",
            |w| {
                advise(w, json!({}));
                let gone = json!({"from": "run-0"});
                append_event(&w.store, "run-1", "run.sessions_carried", gone);
            },
            0,
            true,
            "run-0",
        ),
    ];
    for (name, stop, later, on, told) in cases {
        let w = world(name);
        block(&w);
        stop(&w);
        let why = why(step_when(&w, later, on));
        assert!(why.contains(told), "{name}: {why}");
    }

    let w = world("paused-by-owner");
    request_pause(&w.store, "run-1").unwrap();
    block(&w);
    advise(&w, json!({}));
    assert!(why(step(&w)).contains("pause"));
}

#[test]
fn a_server_that_restarts_puts_the_end_of_a_stops_wait_off_only_a_little() {
    const MINUTE: u64 = 60;
    let working = world("restarts-working");
    block(&working);
    assert!(request_advice(&working.store, "run-1", None).unwrap());
    let ready = world("restarts-ready");
    block(&ready);
    advise(&ready, json!({}));
    // How long ago the run stopped and the server started, and whether the run is left to its owner.
    let cases = [
        (&working, 3 * HOUR, 5 * MINUTE, false),
        (&working, 3 * HOUR, HOUR, true),
        (&working, 30 * HOUR, 5 * MINUTE, true),
        (&ready, 5 * HOUR, 5 * MINUTE, false),
        (&ready, 5 * HOUR, HOUR, true),
        (&ready, 30 * HOUR, 5 * MINUTE, true),
    ];
    let stopped = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    for (w, ago, up, left) in cases {
        let now = stopped.as_secs() + ago;
        let since = now - up;
        let step = look_at(
            w,
            "run-1",
            StopLook {
                resumes: true,
                sends_back: false,
                now,
                since,
            },
        );
        let stays = matches!(step, StopStep::Stay { .. });
        assert_eq!(stays, left, "{ago} s ago, up for {up} s: {step:?}");
    }
}

#[test]
fn a_finished_run_goes_by_the_setting_for_finished_runs_and_not_by_that_for_stopped_ones() {
    let w = repo_world("orq-stopped-run", "finished", Delivery::Review);
    let review = json!({
        "status": "reviewed",
        "review": {"findings": [{"action": "fix now", "problem": "orders are lost"}]},
        "second_look": {"answers": [{"finding": 0, "answer": "worth fixing", "reason": "seen"}]},
    });
    let review = serde_json::to_vec(&review).unwrap();
    w.store
        .write_run_file("run-1", DELIVERY_REVIEW_FILE, &review)
        .unwrap();
    hold_stop(&w.store, "run-1", true).unwrap();
    let record = w.store.load("run-1").unwrap();
    record_run_completed(&w.store, &record, "review_ready", None).unwrap();
    let step = |resumes: bool| {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let look = StopLook {
            resumes,
            sends_back: !resumes,
            now: now.as_secs(),
            since: 0,
        };
        look_at(&w, "run-1", look)
    };

    assert!(matches!(step(false), StopStep::SendBack { findings, .. } if findings == [0]));

    let StopStep::Stay { ending, why } = step(true) else {
        panic!("it is not left to its owner");
    };
    leave_stopped(&w.store, "run-1", &ending, &why).unwrap();
    assert!(matches!(step(true), StopStep::Tell { finished: true, .. }));
}

/// The run is blocked and orq claimed the resume its advice is for.
fn claimed(tag: &str) -> World {
    let w = world(tag);
    block(&w);
    advise(&w, json!({}));
    let StopStep::Resume { ending, answer } = step(&w) else {
        panic!("the run is not resumed by itself");
    };
    assert!(claim_resume(&w.store, "run-1", &ending, answer.as_deref()).unwrap());
    assert!(!claim_resume(&w.store, "run-1", &ending, answer.as_deref()).unwrap());
    w
}

#[test]
fn one_stop_is_resumed_once_and_left_to_the_owner_when_that_came_to_nothing() {
    // Nobody knows whether the resume a server claimed was started before the server went.
    let w = claimed("claimed");
    assert_eq!(step(&w), StopStep::Wait);
    assert!(why(step_when(&w, HOUR, true)).contains("may not have started"));

    let w = claimed("refused");
    record_auto_resume_failed(&w.store, "run-1", "the disk is full").unwrap();
    assert!(why(step(&w)).contains("the disk is full"));

    // It started, and its run has not taken over yet.
    let w = claimed("started");
    record_auto_resumed(&w.store, "run-1", "run-2").unwrap();
    let next = RunRecord {
        run_id: "run-2".to_string(),
        ..w.store.load("run-1").unwrap()
    };
    w.store.create(&next).unwrap();
    append_event(&w.store, "run-2", "run.started", json!({}));
    assert_eq!(step_when(&w, HOUR, true), StopStep::Wait);
    // The run ended before it took over.
    append_event(&w.store, "run-2", "run.failed", json!({"reason": "no"}));
    assert_eq!(step(&w), StopStep::Wait);
    assert!(why(step_when(&w, HOUR, true)).contains("run-2"));
    append_event(
        &w.store,
        "run-1",
        "run.resumed",
        json!({"resumed_as": "run-2"}),
    );
    assert_eq!(step(&w), StopStep::Gone);

    // The owner resumed it first, before its advice was there.
    let w = world("owner-resumes");
    block(&w);
    owner_resumes(&w.store, "run-1").unwrap();
    advise(&w, json!({}));
    assert_eq!(step(&w), StopStep::Wait);
    assert!(why(step_when(&w, HOUR, true)).contains("your resume"));
}

#[test]
fn a_stop_is_held_until_its_owner_was_told_also_that_of_a_run_whose_process_died() {
    let w = world("interrupted");
    record_launch(&w.store, "run-1", 4242, &w.repo.join("run.log")).unwrap();
    assert!(reconcile_interrupted(&w.store, "run-1", &|_, _| false).unwrap());
    // Its owner was told of it as before, unless the server held that back.
    assert_eq!(step_when(&w, 0, false), StopStep::Gone);
    withhold_stop(&w.store, "run-1").unwrap();
    let StopStep::Stay { ending, why } = step_when(&w, 0, false) else {
        panic!("the owner was not told");
    };

    leave_stopped(&w.store, "run-1", &ending, &why).unwrap();
    leave_stopped(&w.store, "run-1", &ending, &why).unwrap();

    let left = w.store.events("run-1").unwrap();
    let left: Vec<_> = left.iter().filter(|e| e.kind == LEFT_STOPPED).collect();
    assert_eq!(left.len(), 1);
    let StopStep::Tell {
        event_id,
        reason,
        finished,
    } = step(&w)
    else {
        panic!("the owner is not told");
    };
    assert_eq!((event_id, finished), (left[0].event_id.clone(), false));
    assert!(reason.contains(&why) && reason.contains("4242"), "{reason}");
    let held = held_stops(&w.store).unwrap();
    assert_eq!(held.len(), 1);
    release_stop(&w.store, &held[0]).unwrap();
    assert_eq!(held_stops(&w.store).unwrap(), []);

    // A run that is removed takes its held stop with it.
    hold_stop(&w.store, "run-1", true).unwrap();
    w.store.remove_run("run-1").unwrap();
    assert_eq!(held_stops(&w.store).unwrap(), []);
}

#[test]
fn a_run_lists_each_resume_by_itself_over_the_runs_it_continued_as_with_its_answer() {
    let w = world("listed");
    block_run(&w, "run-1", "which file");
    advise_run(&w, "run-1", json!({}));
    resume(&w, "run-1", "run-2", true);
    block_run(&w, "run-2", "which name");
    resume(&w, "run-2", "run-3", false);
    block_run(&w, "run-3", "which port");
    advise_run(&w, "run-3", json!({"recommendation": "resume as it is"}));
    resume(&w, "run-3", "run-4", true);

    let listed: Vec<_> = auto_resumes(&w.store, "run-4")
        .unwrap()
        .into_iter()
        .map(|resume| (resume.run_id, resume.answer, resume.resumed_as))
        .collect();
    let id = |run: &str| run.to_string();
    let first = (id("run-1"), Some(id("Write mine.txt.")), Some(id("run-2")));
    assert_eq!(listed, [first, (id("run-3"), None, Some(id("run-4")))]);
}

#[test]
fn a_run_is_resumed_by_itself_at_most_twice_over_the_runs_it_continued_as() {
    // Who resumed each stop, orq or the owner, and whether orq resumes the next one.
    let cases = [
        (vec![true], true),
        (vec![true, true], false),
        (vec![true, false, true], false),
        (vec![true, true, false], false),
        (vec![false, true, false], true),
    ];
    for (n, (by_orq, resumed)) in cases.into_iter().enumerate() {
        let w = world(&format!("twice-{n}"));
        // A stop on the same problem as before needs the owner, so each has a reason of its own.
        let reasons = ["which file", "which name", "which port", "which date"];
        for (at, by_orq) in by_orq.iter().enumerate() {
            let run = format!("run-{}", at + 1);
            block_run(&w, &run, reasons[at]);
            advise_run(&w, &run, json!({}));
            resume(&w, &run, &format!("run-{}", at + 2), *by_orq);
        }
        let last = format!("run-{}", by_orq.len() + 1);
        block_run(&w, &last, reasons[by_orq.len()]);
        advise_run(&w, &last, json!({}));

        let step = step_of(&w, &last, 0, true);
        if resumed {
            assert!(matches!(step, StopStep::Resume { .. }), "{by_orq:?}");
        } else {
            assert!(why(step).contains("both"), "{by_orq:?}");
        }
    }
}
