//! In a project that asks for it, a stopped run is resumed with its advice by itself, at most twice, and its
//! owner is told of the stop only once it stays stopped. Each round is driven here, with a fake launcher and
//! the advice given by a fake adviser.

use crate::support::{self, events_of, git_repo_on_main, project_id, repo_run, Setup};

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use orq_core::project_settings::ProjectSettings;
use orq_core::remote_inbox::{ProjectsProvider, RunControlOutcome};
use orq_core::review_lifecycle::ProviderState;
use orq_core::store::run_queue::{QueueAction, QueueKind};
use orq_core::store::Store;
use orq_orchestrator::{
    advise_next, hold_stop, request_advice, AdviceBrief, Adviser, ReviewerAnswer, RunRecord,
    RunStore,
};
use orq_remote::projects::{
    start_resume_rounds, LaunchError, ResumeRequest, RunLauncher, StoreProjects,
};
use orq_remote::web_push::RunWatch;
use serde_json::{json, Value};

const MINUTE: &str = "2026-12-20T10:00";

/// What the fake launcher was asked to resume: the run and the answer given.
pub type Resumed = (String, Option<String>);

/// Resumes runs the way `orq run resume` records them.
pub struct Launcher {
    state: PathBuf,
    pub resumed: Mutex<Vec<Resumed>>,
    /// The runs whose owner it was to tell, and why each stays stopped.
    pub told: Mutex<Vec<(String, String)>>,
    /// Whether the run a resume starts has yet to record itself.
    pub slow: AtomicBool,
    /// Whether no resume can start its run.
    pub broken: AtomicBool,
    /// What the forge shows of every merge request, or why it cannot be asked.
    pub forge: Mutex<Result<ProviderState, String>>,
    /// What happens while the forge is asked for the first time, if anything.
    pub while_asked: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Launcher {
    pub fn new(state: &Path) -> Arc<Launcher> {
        Arc::new(Launcher {
            state: state.to_path_buf(),
            resumed: Mutex::default(),
            told: Mutex::default(),
            slow: AtomicBool::new(false),
            broken: AtomicBool::new(false),
            forge: Mutex::new(Ok(ProviderState::Open)),
            while_asked: Mutex::default(),
        })
    }

    /// Asserts that the owner of alpha's `run` was told once, with `why`, which a push of the event `left`
    /// says too.
    pub fn assert_told(&self, projects: &StoreProjects, run: &str, left: &str, why: &str) {
        let text = projects.push_text("alpha", Some(run), left).unwrap();
        let body = text.unwrap()["body"].to_string();
        assert!(body.contains(why), "{body}");
        let told = self.told.lock().unwrap();
        let told: Vec<_> = told.iter().filter(|(told, _)| told == run).collect();
        assert!(told.len() == 1 && told[0].1.contains(why), "{told:?}");
    }
}

impl RunLauncher for Launcher {
    fn start(&self, _: &Path, _: &str) -> Result<String, LaunchError> {
        Err(LaunchError::Refused("nothing starts here".into()))
    }

    fn resume_with(
        &self,
        _: &Path,
        run: &str,
        request: &ResumeRequest,
    ) -> Result<String, LaunchError> {
        let mut resumed = self.resumed.lock().unwrap();
        resumed.push((run.to_string(), request.answer.map(str::to_string)));
        if self.broken.load(Ordering::SeqCst) {
            return Err(LaunchError::Failed("orq could not be run".into()));
        }
        if self.slow.load(Ordering::SeqCst) {
            return Ok(format!("{run}-r"));
        }
        let store = RunStore::new(&self.state);
        let next = RunRecord {
            run_id: format!("{run}-r"),
            ..store.load(run).unwrap()
        };
        support::seed_run(&self.state, &next, "2026-12-20T11:00:00Z");
        let carried = json!({ "from": run });
        support::event_counted(
            &store,
            &next.run_id,
            "run.sessions_carried",
            carried,
            MINUTE,
        );
        let superseded = json!({ "resumed_as": next.run_id });
        support::event_counted(&store, run, "run.resumed", superseded, MINUTE);
        Ok(next.run_id)
    }

    fn review_state(&self, _: &str) -> Result<ProviderState, String> {
        if let Some(happens) = self.while_asked.lock().unwrap().take() {
            happens();
        }
        self.forge.lock().unwrap().clone()
    }

    fn tell_owner(&self, _: &Path, run: &str, why: &str) {
        let mut told = self.told.lock().unwrap();
        told.push((run.to_string(), why.to_string()));
    }
}

/// An adviser whose session answers with the text.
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

/// Project `alpha`, whose stopped runs are resumed by themselves.
struct Stopped {
    s: Setup,
    repo: PathBuf,
    launcher: Arc<Launcher>,
    projects: StoreProjects,
}

impl Stopped {
    fn new(label: &str) -> Stopped {
        Stopped::with(label, true)
    }

    /// The project with the setting `on` or off.
    fn with(label: &str, on: bool) -> Stopped {
        let s = support::setup_with_actions(label);
        let repo = git_repo_on_main(&s.scan, "alpha");
        let settings = ProjectSettings {
            resume_stopped_runs: on,
            max_active_runs: Some(1),
            queue_stop_on_failure: true,
            ..ProjectSettings::default()
        };
        support::save_settings(&s.roots, &repo, &settings);
        let launcher = Launcher::new(&s.roots.state);
        support::subscribe_device(&s.roots);
        let projects = support::provider_with(&s, Some(&launcher));
        Stopped {
            s,
            repo,
            launcher,
            projects,
        }
    }

    fn store(&self) -> RunStore {
        RunStore::new(&self.s.roots.state)
    }

    /// `run` of COM-01 starts.
    fn start(&self, run: &str) {
        let head = support::git(&self.repo, &["rev-parse", "HEAD"]);
        let record = repo_run(&self.repo, run, "COM-01", "gitlab", head);
        assert_eq!(record.project_id, project_id(&self.repo));
        support::seed_run(&self.s.roots.state, &record, "2026-12-20T10:00:00Z");
    }

    /// `run` ends blocked, as `orq run` records it, and asks for advice.
    fn block(&self, run: &str) {
        let store = self.store();
        hold_stop(&store, run, true).unwrap();
        let ending = json!({"ending": "blocked", "reason": "two names fit"});
        support::event_counted(&store, run, "run.completed", ending, MINUTE);
        assert!(request_advice(&store, run, Some(&self.repo)).unwrap());
    }

    /// The run that waits for advice is told to resume with "Keep the old name.", changed by `change`.
    fn advise(&self, change: Value) {
        let mut answer = json!({
            "what_happened": "The session stopped at a choice.",
            "recommendation": "resume with this answer",
            "why": "The spec settles it.",
            "answer": "Keep the old name.",
            "needs_owner": false,
        });
        for (field, value) in change.as_object().unwrap() {
            answer[field] = value.clone();
        }
        assert!(advise_next(&self.store(), &mut Answers(answer), &|| false).unwrap());
    }

    /// One look at the stopped runs, `minutes` from now, with no restart pending: how many notifications
    /// reached the owner's device.
    fn round(&self, minutes: u64) -> usize {
        let now = SystemTime::now() + Duration::from_secs(minutes * 60);
        self.projects.auto_resume_round(now, false)
    }

    /// How many notifications of what runs recorded since `watch` last looked reach the owner's device.
    fn pushed(&self, watch: &mut RunWatch) -> usize {
        support::reached(self.projects.push_round(watch))
    }

    /// Whom the launcher was to tell, less why.
    fn told(&self) -> Vec<String> {
        let told = self.launcher.told.lock().unwrap();
        told.iter().map(|(run, _)| run.clone()).collect()
    }

    /// Asserts that `run`'s owner was told once that it stays stopped because of `why`, on their device too.
    fn assert_told(&self, run: &str, why: &str) {
        let left = events_of(&self.s.roots, run, "run.left_stopped");
        assert_eq!(left.len(), 1, "{left:?}");
        self.launcher
            .assert_told(&self.projects, run, &left[0].event_id, why);
    }

    fn resumed(&self) -> Vec<Resumed> {
        self.launcher.resumed.lock().unwrap().clone()
    }
}

fn with_the_answer(run: &str) -> Resumed {
    (run.to_string(), Some("Keep the old name.".to_string()))
}

#[test]
fn a_stopped_run_is_resumed_with_the_answer_of_its_advice() {
    let p = Stopped::new("auto-resume-answer");
    p.start("r-1");
    p.block("r-1");
    p.round(0);
    assert_eq!(p.resumed(), [], "its advice is still to come");
    p.advise(json!({}));

    p.round(0);
    p.round(0);

    assert_eq!(p.resumed(), [with_the_answer("r-1")]);
    assert_eq!(events_of(&p.s.roots, "r-1", "run.resumed").len(), 1);
    assert!(p.told().is_empty(), "nothing is left to its owner");
}

#[test]
fn the_servers_rounds_resume_a_stopped_run_once_no_restart_is_pending() {
    let p = Stopped::new("auto-resume-rounds");
    p.start("r-1");
    p.block("r-1");
    p.advise(json!({}));
    p.projects.auto_resume_round(SystemTime::now(), true);
    assert_eq!(p.resumed(), [], "the server is about to restart");

    let projects = Arc::new(support::provider_with(&p.s, Some(&p.launcher)));
    let rounds = start_resume_rounds(projects, Duration::from_millis(10), || false);
    let since = Instant::now();
    while p.resumed().is_empty() && since.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(rounds);

    assert_eq!(p.resumed(), [with_the_answer("r-1")]);
}

#[test]
fn the_page_of_a_run_gives_the_resumes_orq_did_by_itself_with_the_answer_each_used() {
    let p = Stopped::new("auto-resume-page");
    p.start("r-1");
    p.block("r-1");
    let resumes = |run: &str| {
        let path = format!("/api/projects/alpha/runs/{run}");
        support::read_ok(&p.s.roots, &p.projects, &path)["run"]["auto_resumes"].clone()
    };
    assert_eq!(resumes("r-1"), Value::Null);
    p.advise(json!({}));

    p.round(0);

    for run in ["r-1", "r-1-r"] {
        let mut shown = resumes(run);
        assert!(shown[0]["at"].take().is_u64(), "{shown}");
        let resume = json!({"run_id": "r-1", "at": null, "answer": "Keep the old name.", "resumed_as": "r-1-r"});
        assert_eq!(shown, json!([resume]), "{run}");
    }
}

#[test]
fn the_owner_is_told_of_a_stop_once_it_stays_stopped_and_of_the_decision_it_needs() {
    let p = Stopped::new("auto-resume-told");
    let mut watch = RunWatch::new(&p.s.roots);
    p.start("r-1");
    p.block("r-1");
    let decision = json!({"needs_owner": true, "decision": "Drop the old API."});
    assert_eq!(
        (p.pushed(&mut watch), p.round(0)),
        (0, 0),
        "orq may resume it"
    );
    p.advise(decision);

    assert_eq!(p.round(0), 1);

    p.assert_told("r-1", "Drop the old API.");
    assert_eq!((p.pushed(&mut watch), p.round(5)), (0, 0), "told twice");
    assert_eq!(p.told(), ["r-1"]);
    assert_eq!(p.resumed(), []);
}

#[test]
fn a_notice_that_could_not_be_sent_is_sent_by_the_next_server() {
    let mut p = Stopped::new("auto-resume-unsent");
    p.start("r-1");
    p.block("r-1");
    p.advise(json!({"needs_owner": true, "decision": "Drop the old API."}));
    // Without its database the server cannot send a push.
    let database = p.s.roots.database();
    let aside = database.with_extension("aside");
    std::fs::rename(&database, &aside).unwrap();
    std::fs::create_dir(&database).unwrap();
    assert_eq!(p.round(0), 0);
    std::fs::remove_dir(&database).unwrap();
    std::fs::rename(&aside, &database).unwrap();

    p.projects = support::provider_with(&p.s, Some(&p.launcher));

    assert_eq!((p.round(0), p.round(0)), (1, 0));
    p.assert_told("r-1", "Drop the old API.");
}

#[test]
fn a_repository_that_took_the_place_of_the_runs_project_is_not_asked_to_tell_its_owner() {
    let another = |repo: &Path| {
        std::fs::remove_dir_all(repo).unwrap();
        support::git_repo(repo.parent().unwrap(), "alpha");
        let commit = ["commit", "-q", "--allow-empty", "-m", "another project"];
        support::git(repo, &commit);
    };
    // Has the run's base commit, and the project id its record names.
    let cloned = |repo: &Path| {
        let clone = repo.with_extension("clone");
        let paths = [repo, &clone].map(|path| path.to_str().unwrap());
        support::git(repo.parent().unwrap(), &["clone", "-q", paths[0], paths[1]]);
        std::fs::remove_dir_all(repo).unwrap();
        std::fs::rename(&clone, repo).unwrap();
    };
    let checkouts: [(&str, &dyn Fn(&Path)); 3] = [
        ("original", &|_| {}),
        ("another", &another),
        ("clone", &cloned),
    ];
    for (checkout, take_place) in checkouts {
        let mut p = Stopped::new(&format!("auto-resume-replaced-{checkout}"));
        p.start("r-1");
        p.block("r-1");
        p.advise(json!({"needs_owner": true, "decision": "Drop the old API."}));
        // The server no longer sees the project.
        p.s.scan = p.s.scan.join("elsewhere");
        std::fs::create_dir_all(&p.s.scan).unwrap();
        p.projects = support::provider_with(&p.s, Some(&p.launcher));
        take_place(&p.repo);

        let reached = (p.round(0), p.round(1));

        assert!(p.told().is_empty(), "{checkout}: {:?}", p.told());
        assert_eq!(reached, (1, 0), "{checkout}");
        let left = events_of(&p.s.roots, "r-1", "run.left_stopped");
        assert_eq!(left.len(), 1, "{checkout}");
    }
}

#[test]
fn one_stop_is_resumed_once_also_when_the_owner_resumes_it_too_or_the_server_restarts() {
    for first in ["owner", "orq"] {
        let mut p = Stopped::new(&format!("auto-resume-once-{first}"));
        p.start("r-1");
        p.block("r-1");
        p.advise(json!({}));
        // The run it goes on as records itself only a while after it was started.
        p.launcher.slow.store(true, Ordering::SeqCst);
        let owner = |p: &Stopped| {
            let resume = p.projects.resume_with_answer("alpha", "r-1", "Drop it.");
            resume.unwrap()
        };

        let resumed = if first == "owner" {
            assert!(matches!(owner(&p), RunControlOutcome::Done(_)));
            ("r-1".to_string(), Some("Drop it.".to_string()))
        } else {
            p.round(0);
            assert!(matches!(owner(&p), RunControlOutcome::Refused(_)));
            with_the_answer("r-1")
        };
        p.projects = support::provider_with(&p.s, Some(&p.launcher));
        p.round(1);

        assert_eq!(p.resumed(), [resumed]);
        assert!(p.told().is_empty());
    }
}

/// What pauses the queue, and the run each of its entries follows.
fn queue_of(p: &Stopped) -> (Option<String>, Vec<Option<String>>) {
    let store = Store::open(&p.s.roots.database()).unwrap();
    let queue = store.queue(&p.repo).unwrap();
    assert!(!queue.entries[0].failed || queue.paused.is_some());
    let runs = queue.entries.into_iter().map(|entry| entry.run);
    (queue.paused, runs.collect())
}

/// Queues COM-01, whose run `r-1` started, and COM-02 after it.
fn queue_two(p: &Stopped) -> Store {
    let queued = ["COM-01", "COM-02"];
    support::write_pending(&p.repo, &queued);
    support::queue_features(&p.s.roots, &p.projects, &queued);
    p.start("r-1");
    let store = Store::open(&p.s.roots.database()).unwrap();
    store.queue_started(&p.repo, "COM-01", "r-1").unwrap();
    store
}

#[test]
fn a_queued_resume_of_a_run_orq_is_resuming_does_not_pause_the_queue() {
    let p = Stopped::new("auto-resume-queued-resume");
    p.start("r-1");
    p.block("r-1");
    p.advise(json!({}));
    let store = Store::open(&p.s.roots.database()).unwrap();
    let resume = QueueAction {
        kind: QueueKind::Resume,
        run: "r-1".into(),
        answer: Some("Drop it.".into()),
    };
    let queued = store.queue_add_action(&p.repo, &resume, "web", 0);
    assert!(queued.unwrap().is_some());
    p.launcher.slow.store(true, Ordering::SeqCst);

    p.round(0);
    p.projects.queue_round(&support::NOON);

    assert_eq!(queue_of(&p), (None, vec![None]));
    assert_eq!(p.resumed(), [with_the_answer("r-1")]);
}

#[test]
fn a_queue_waits_for_a_stop_orq_may_resume_and_keeps_the_pause_of_its_owner() {
    for owner in [None, Some("I am looking at it")] {
        for needs_owner in [false, true] {
            let label = format!("auto-resume-queue-{}-{needs_owner}", owner.is_some());
            let p = Stopped::new(&label);
            let store = queue_two(&p);
            if let Some(why) = owner {
                store.queue_pause(&p.repo, why).unwrap();
            }
            let owner = owner.map(str::to_string);
            let follows = |run: &str| vec![Some(run.to_string()), None];

            p.block("r-1");
            p.projects.queue_round(&support::NOON);
            assert_eq!(queue_of(&p), (owner.clone(), follows("r-1")));
            assert!(!p.projects.queued_run_ended(), "it is still held");

            p.advise(match needs_owner {
                true => json!({"needs_owner": true, "decision": "Drop the old API."}),
                false => json!({}),
            });
            p.round(0);
            // The resumed run holds the only slot, so nothing starts after it.
            p.projects.queue_round(&support::NOON);

            let (paused, runs) = queue_of(&p);
            if needs_owner {
                assert!(paused.unwrap().contains("the run r-1 of COM-01 failed"));
                assert_eq!(runs, follows("r-1"));
            } else {
                assert_eq!((paused, runs), (owner, follows("r-1-r")));
            }
        }
    }
}

/// `r-1` died, and the server found it so.
fn died(p: &Stopped) {
    hold_stop(&p.store(), "r-1", false).unwrap();
    let reason = json!({"reason": "its process is gone"});
    support::event_counted(&p.store(), "r-1", "run.failed", reason, MINUTE);
}

/// `r-1` recorded that it is blocked, before its process ended.
fn blocked_early(p: &Stopped) {
    let reason = json!({"reason": "its process is gone"});
    support::event_counted(&p.store(), "r-1", "run.blocked", reason, MINUTE);
}

#[test]
fn a_queue_waits_for_a_stop_recorded_before_the_run_ended() {
    let p = Stopped::new("auto-resume-queue-early");
    let _store = queue_two(&p);
    blocked_early(&p);
    assert!(p.projects.queued_run_ended());

    p.projects.queue_round(&support::NOON);
    let at_once = queue_of(&p).0;
    assert!(!p.projects.queued_run_ended(), "it is held now");
    p.round(2);
    p.projects.queue_round(&support::NOON);

    assert_eq!(at_once, None);
    p.assert_told("r-1", "there is no advice");
    assert!(queue_of(&p).0.is_some());
}

#[test]
fn a_stop_the_run_did_not_leave_to_the_server_is_told_once_whether_or_not_the_setting_is_on() {
    let stops: [(&str, fn(&Stopped)); 2] = [("died", died), ("early", blocked_early)];
    for (name, stop) in stops {
        for on in [true, false] {
            let p = Stopped::with(&format!("auto-resume-{name}-{on}"), on);
            let mut watch = RunWatch::new(&p.s.roots);
            p.start("r-1");
            stop(&p);

            let at_once = p.pushed(&mut watch);
            let later = p.round(2);

            let expected = if on { (0, 1) } else { (1, 0) };
            assert_eq!((at_once, later), expected, "{name}, on: {on}");
            assert_eq!(
                (p.pushed(&mut watch), p.round(4)),
                (0, 0),
                "{name}, on: {on}"
            );
            if on {
                p.assert_told("r-1", "there is no advice");
            }
        }
    }
}
