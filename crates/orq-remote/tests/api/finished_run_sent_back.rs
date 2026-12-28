//! In a project that asks for it, a finished run is sent back from its delivery review by itself, once, with
//! the findings its second look says are worth fixing; else it is left to its owner, who is told why. Each
//! round is driven here, with a fake launcher.

use crate::stopped_run_resumes::{Launcher, Resumed};
use crate::support::{self, events_of, git_repo_on_main, repo_run, Setup};

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use orq_core::project_settings::{Delivery, ProjectSettings};
use orq_core::remote_inbox::{ProjectsProvider, RunControlOutcome};
use orq_core::review_lifecycle::ProviderState;
use orq_core::store::Store;
use orq_orchestrator::{
    held_stops, hold_stop, record_review_action, RunRecord, RunStore, DELIVERY_REVIEW_FILE,
};
use orq_remote::projects::StoreProjects;
use orq_remote::web_push::RunWatch;
use serde_json::{json, Value};

const MINUTE: &str = "2026-12-20T10:00";

/// Project `alpha`, whose finished runs are sent back by themselves.
struct Finished {
    s: Setup,
    repo: PathBuf,
    launcher: Arc<Launcher>,
    projects: StoreProjects,
}

impl Finished {
    fn new(label: &str) -> Finished {
        let s = support::setup_with_actions(label);
        let repo = git_repo_on_main(&s.scan, "alpha");
        let settings = ProjectSettings {
            send_back_finished_runs: true,
            delivery: Delivery::Review,
            ..ProjectSettings::default()
        };
        support::save_settings(&s.roots, &repo, &settings);
        let launcher = Launcher::new(&s.roots.state);
        support::subscribe_device(&s.roots);
        let projects = support::provider_with(&s, Some(&launcher));
        Finished {
            s,
            repo,
            launcher,
            projects,
        }
    }

    fn store(&self) -> RunStore {
        RunStore::new(&self.s.roots.state)
    }

    /// `run` of COM-01 starts, to be delivered as a merge request.
    fn start(&self, run: &str) {
        let head = support::git(&self.repo, &["rev-parse", "HEAD"]);
        let record = RunRecord {
            delivery: Delivery::Review,
            ..repo_run(&self.repo, run, "COM-01", "gitlab", head)
        };
        support::seed_run(&self.s.roots.state, &record, "2026-12-20T10:00:00Z");
    }

    /// `run` ends with its merge request ready and `review` stored, as `orq run` records it.
    fn finish(&self, run: &str, review: &Value) {
        let store = self.store();
        let review = serde_json::to_vec(review).unwrap();
        store
            .write_run_file(run, DELIVERY_REVIEW_FILE, &review)
            .unwrap();
        hold_stop(&store, run, true).unwrap();
        let ending = json!({"ending": "review_ready"});
        support::event_counted(&store, run, "run.completed", ending, MINUTE);
    }

    /// One look at the held runs, `minutes` from now: how many notifications reached the owner's device.
    fn round(&self, minutes: u64) -> usize {
        let now = SystemTime::now() + Duration::from_secs(minutes * 60);
        self.projects.auto_resume_round(now, false)
    }

    fn resumed(&self) -> Vec<Resumed> {
        self.launcher.resumed.lock().unwrap().clone()
    }

    /// The owner sends `run` back with the first finding of its review: whether it went on.
    fn owner_sends_back(&self, run: &str) -> bool {
        let sent = self.projects.send_back_run("alpha", run, &[0], "");
        matches!(sent, Ok(RunControlOutcome::Done(_)))
    }

    /// The payload of each send back `run` recorded.
    fn sent_back(&self, run: &str) -> Vec<Value> {
        let sent = events_of(&self.s.roots, run, "delivery_review.sent_back");
        sent.into_iter().map(|event| event.payload).collect()
    }

    /// Asserts that orq did not send `run` back, and told its owner once that it is theirs because of `why`.
    fn assert_left(&self, run: &str, why: &str) {
        let left = events_of(&self.s.roots, run, "run.left_for_review");
        assert_eq!(left.len(), 1, "{why}: {left:?}");
        self.launcher
            .assert_told(&self.projects, run, &left[0].event_id, why);
        assert!(self.resumed().iter().all(|(resumed, _)| resumed != run));
    }
}

/// A delivery review with a finding to fix now per answer, "problem 0" first, and an optional one after
/// them; the second look gave the `answers`.
fn review(answers: &[&str]) -> Value {
    let finding = |at: usize, action: &str| {
        json!({"area": "correctness", "severity": "high", "action": action, "file": "src/a.rs", "line": 3,
            "problem": format!("problem {at}"), "failure_scenario": "an order is placed", "check": "the total"})
    };
    let mut findings: Vec<Value> = (0..answers.len())
        .map(|at| finding(at, "fix now"))
        .collect();
    findings.push(finding(answers.len(), "optional"));
    let judged = |(at, answer): (usize, &&str)| {
        let mut judged = json!({"finding": at, "answer": answer, "reason": "seen in the code"});
        if *answer == "needs decision" {
            judged["decision"] = json!("Add a migration for the totals?");
        }
        judged
    };
    let judged: Vec<Value> = answers.iter().enumerate().map(judged).collect();
    json!({
        "status": "reviewed",
        "review": {"verdict": "check findings", "recommendation": "fix now", "areas": [],
            "findings": findings, "where_to_look": []},
        "second_look": {"status": "answered", "answers": judged},
    })
}

#[test]
fn a_finished_run_is_sent_back_with_only_the_findings_worth_fixing() {
    let p = Finished::new("sent-back-worth-fixing");
    p.start("r-1");
    p.finish("r-1", &review(&["skip", "worth fixing"]));

    p.round(0);
    p.round(0);

    let sent = p.sent_back("r-1");
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(
        (&sent[0]["by"], &sent[0]["findings"]),
        (&json!("orq"), &json!([1]))
    );
    let resumed = p.resumed();
    assert!(resumed.len() == 1 && resumed[0].0 == "r-1", "{resumed:?}");
    let task = resumed[0].1.as_deref().unwrap();
    let given = |at: usize| task.contains(&format!("problem {at}"));
    assert_eq!(
        [given(0), given(1), given(2)],
        [false, true, false],
        "{task}"
    );
    assert!(!task.contains("The owner sent"), "{task}");
}

#[test]
fn a_run_with_a_finding_that_needs_a_decision_is_left_to_its_owner_who_is_told_which() {
    let p = Finished::new("sent-back-needs-decision");
    let mut watch = RunWatch::new(&p.s.roots);
    p.start("r-1");
    p.finish("r-1", &review(&["worth fixing", "needs decision"]));
    let pushed = |watch: &mut RunWatch| support::reached(p.projects.push_round(watch));
    assert_eq!(pushed(&mut watch), 0, "orq may send it back");

    assert_eq!(p.round(0), 1);

    p.assert_left("r-1", "Add a migration for the totals?");
    assert_eq!((pushed(&mut watch), p.round(5)), (0, 0), "told twice");
    assert!(p.sent_back("r-1").is_empty());
}

#[test]
fn a_run_is_left_to_its_owner_when_its_second_look_settles_nothing_or_things_changed_since() {
    type Case<'a> = (&'a str, &'a dyn Fn(&mut Value), &'a dyn Fn(&Finished));
    let turned_off = |p: &Finished| {
        let mut store = Store::open(&p.s.roots.database()).unwrap();
        let off = ProjectSettings::default();
        store.save_project_settings(&p.repo, 1, &off).unwrap();
    };
    let dismissed = |p: &Finished| {
        record_review_action(&p.store(), "r-1", "review.dismissed", "abc", "web").unwrap();
    };
    let cases: [Case; 11] = [
        (
            "nothing is worth fixing",
            &|stored| *stored = review(&["skip", "skip"]),
            &|_| {},
        ),
        (
            "no second look",
            &|review| review["second_look"] = Value::Null,
            &|_| {},
        ),
        (
            "timed out",
            &|review| review["second_look"] = json!({"status": "failed", "reason": "timed out"}),
            &|_| {},
        ),
        ("could not be read", &|_| {}, &|p| {
            let cut = b"{\"status\": \"revi";
            p.store()
                .write_run_file("r-1", DELIVERY_REVIEW_FILE, cut)
                .unwrap();
        }),
        (
            "did not judge every finding",
            &|review| {
                review["second_look"]["answers"]
                    .as_array_mut()
                    .unwrap()
                    .truncate(1)
            },
            &|_| {},
        ),
        (
            "too long to send back at once",
            &|review| review["review"]["findings"][0]["problem"] = "long ".repeat(2000).into(),
            &|_| {},
        ),
        ("was merged", &|_| {}, &|p| {
            support::save_mr(&p.s.roots, "r-1", ProviderState::Merged)
        }),
        // Closed since the server last looked.
        ("was closed", &|_| {}, &|p| {
            support::save_mr(&p.s.roots, "r-1", ProviderState::Open);
            *p.launcher.forge.lock().unwrap() = Ok(ProviderState::Closed);
        }),
        ("the forge is away", &|_| {}, &|p| {
            *p.launcher.forge.lock().unwrap() = Err("the forge is away".into());
        }),
        ("you already acted on its review", &|_| {}, &dismissed),
        ("was turned off", &|_| {}, &turned_off),
    ];
    for (why, change, then) in cases {
        let p = Finished::new(&format!("sent-back-left-{}", why.replace(' ', "-")));
        p.start("r-1");
        let mut review = review(&["worth fixing", "worth fixing"]);
        change(&mut review);
        p.finish("r-1", &review);
        then(&p);

        assert_eq!((p.round(0), p.round(5)), (1, 0), "{why}");

        p.assert_left("r-1", why);
        assert!(p.sent_back("r-1").is_empty(), "{why}");
    }
}

#[test]
fn a_run_is_sent_back_by_the_settings_its_project_has_once_the_forge_has_answered() {
    let p = Finished::new("sent-back-opted-out");
    p.start("r-1");
    p.finish("r-1", &review(&["worth fixing"]));
    let while_asked = |happens: Box<dyn FnOnce() + Send>| {
        *p.launcher.while_asked.lock().unwrap() = Some(happens);
    };
    let left = || events_of(&p.s.roots, "r-1", "run.left_for_review");

    // Settings that cannot be read then settle nothing.
    let (git, away) = (p.repo.join(".git"), p.repo.join("git-away"));
    let (from, to) = (git.clone(), away.clone());
    while_asked(Box::new(move || std::fs::rename(from, to).unwrap()));
    assert_eq!(p.round(0), 0);
    std::fs::rename(away, git).unwrap();
    assert!(p.sent_back("r-1").is_empty() && left().is_empty());

    let (database, repo) = (p.s.roots.database(), p.repo.clone());
    while_asked(Box::new(move || {
        let off = ProjectSettings::default();
        let mut store = Store::open(&database).unwrap();
        store.save_project_settings(&repo, 1, &off).unwrap();
    }));
    let reached = [p.round(0), p.round(1), p.round(5)];

    assert_eq!(reached.iter().sum::<usize>(), 1, "{reached:?}");
    p.assert_left("r-1", "was turned off");
    assert!(p.sent_back("r-1").is_empty());
}

#[test]
fn a_server_that_does_not_see_the_project_leaves_a_finished_run_to_one_that_does_for_a_while() {
    let mut p = Finished::new("sent-back-unseen");
    p.start("r-1");
    p.finish("r-1", &review(&["skip"]));
    let mut other = support::setup_with_actions("sent-back-unseen-other");
    other.roots = p.s.roots.clone();
    let others = support::provider_with(&other, Some(&p.launcher));
    let seeing = std::mem::replace(&mut p.projects, others);
    let left = |p: &Finished| events_of(&p.s.roots, "r-1", "run.left_for_review").len();
    let held = |p: &Finished| held_stops(&p.store()).unwrap().len();

    assert_eq!((p.round(0), p.round(9)), (0, 0));
    assert_eq!((left(&p), held(&p)), (0, 1), "taken from the other server");

    // The one that sees the project tells its owner as the project asks.
    let unseeing = std::mem::replace(&mut p.projects, seeing);
    assert_eq!(p.round(9), 1);
    p.assert_left("r-1", "nothing is worth fixing");

    // No server sees the project of a run that is still held after that.
    p.start("r-2");
    p.finish("r-2", &review(&["skip"]));
    p.projects = unseeing;
    assert_eq!((p.round(11), held(&p)), (1, 0), "held for ever");
}

#[test]
fn one_ending_is_sent_back_once_also_when_its_owner_does_it_too_or_the_server_restarts() {
    for first in ["owner", "orq", "both"] {
        let mut p = Finished::new(&format!("sent-back-once-{first}"));
        p.start("r-1");
        p.finish("r-1", &review(&["worth fixing", "worth fixing"]));
        // The run it goes on as records itself only a while after it was started.
        p.launcher.slow.store(true, Ordering::SeqCst);

        let by_owner = match first {
            "owner" => p.owner_sends_back("r-1"),
            "orq" => {
                p.round(0);
                p.owner_sends_back("r-1")
            }
            _ => std::thread::scope(|scope| {
                let owner = scope.spawn(|| p.owner_sends_back("r-1"));
                p.round(0);
                owner.join().unwrap()
            }),
        };
        assert!(first == "both" || by_owner == (first == "owner"), "{first}");
        p.projects = support::provider_with(&p.s, Some(&p.launcher));
        p.round(1);

        assert_eq!(p.resumed().len(), 1, "{first}: {:?}", p.resumed());
        let sent = p.sent_back("r-1");
        assert_eq!(sent.len(), 1, "{first}: {sent:?}");
        assert_eq!(sent[0]["by"] != "orq", by_owner, "{first}: {sent:?}");
        let cancelled = events_of(&p.s.roots, "r-1", "delivery_review.send_back_cancelled");
        assert!(cancelled.is_empty(), "{first}: {cancelled:?}");
        assert!(p.launcher.told.lock().unwrap().is_empty(), "{first}");
    }
}

#[test]
fn a_runs_page_shows_the_findings_orq_sent_it_back_with_and_not_those_its_owner_did() {
    for (by, shown) in [("orq", json!([1])), ("owner", Value::Null)] {
        let p = Finished::new(&format!("sent-back-shown-{by}"));
        p.start("r-1");
        p.finish("r-1", &review(&["skip", "worth fixing"]));
        if by == "owner" {
            assert!(p.owner_sends_back("r-1"));
        }
        p.round(0);

        let page = support::read_ok(&p.s.roots, &p.projects, "/api/projects/alpha/runs/r-1");

        let review = &page["run"]["delivery_review"];
        assert_eq!(review["status"], "reviewed", "{by}: {page}");
        assert_eq!(review["sent_back_by_orq"], shown, "{by}: {review}");
    }
}

#[test]
fn a_send_back_that_cannot_start_its_run_is_withdrawn_and_the_run_left_to_its_owner() {
    let p = Finished::new("sent-back-withdrawn");
    p.start("r-1");
    p.finish("r-1", &review(&["worth fixing"]));
    p.launcher.broken.store(true, Ordering::SeqCst);

    let reached = [p.round(0), p.round(1), p.round(5)];

    assert_eq!(reached.iter().sum::<usize>(), 1, "{reached:?}");
    assert_eq!(p.resumed().len(), 1, "tried again: {:?}", p.resumed());
    let cancelled = events_of(&p.s.roots, "r-1", "delivery_review.send_back_cancelled");
    assert_eq!((p.sent_back("r-1").len(), cancelled.len()), (1, 1));
    let left = events_of(&p.s.roots, "r-1", "run.left_for_review");
    assert_eq!(left.len(), 1, "{left:?}");
    let could_not = "orq could not be run";
    p.launcher
        .assert_told(&p.projects, "r-1", &left[0].event_id, could_not);
    // It counts for nothing: the owner has both of theirs.
    p.launcher.broken.store(false, Ordering::SeqCst);
    assert!(p.owner_sends_back("r-1"));
}

#[test]
fn work_that_was_sent_back_before_by_orq_or_its_owner_is_not_sent_back_by_itself_again() {
    for first in ["orq", "owner"] {
        let p = Finished::new(&format!("sent-back-again-{first}"));
        p.start("r-1");
        p.finish("r-1", &review(&["worth fixing"]));
        if first == "owner" {
            // One that could not start its run is withdrawn, and does not count.
            p.launcher.broken.store(true, Ordering::SeqCst);
            assert!(!p.owner_sends_back("r-1"));
            p.launcher.broken.store(false, Ordering::SeqCst);
            assert!(p.owner_sends_back("r-1"));
        }
        p.round(0);
        assert_eq!(
            events_of(&p.s.roots, "r-1", "run.resumed").len(),
            1,
            "{first}"
        );

        p.finish("r-1-r", &review(&["worth fixing"]));
        p.round(0);

        p.assert_left("r-1-r", "already sent back once");
        // The owner has one of the two left.
        assert!(p.owner_sends_back("r-1-r"), "{first}");
    }
}
