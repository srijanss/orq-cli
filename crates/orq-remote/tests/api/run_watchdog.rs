//! The watchdog of `orq serve`: a running run with no new event and no log output for 45 minutes sends
//! the "stalled" notification, once for each quiet spell. The clock is the time each look is given, and
//! the times of the run's files are set, so nothing here waits.

use crate::support::{self, Setup};

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use orq_core::store::push::NewSubscription;
use orq_core::store::Store;
use orq_orchestrator::RunStore;
use orq_remote::projects::StoreProjects;
use orq_remote::web_push::{base64url_encode, RunWatch};
use serde_json::json;

const RUN: &str = "run-1";

/// A push service on loopback that takes everything sent to it; its endpoint.
fn push_service() -> String {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/push/one", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut length, mut header) = (0, String::new());
            while reader.read_line(&mut header).unwrap_or(0) > 2 {
                if let Some((name, value)) = header.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                header.clear();
            }
            let _ = reader.read_exact(&mut vec![0u8; length]);
            let _ = stream.write_all(
                b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    endpoint
}

/// A run of project `alpha` in its implement stage, one subscribed device, and the time all began.
struct Watched {
    s: Setup,
    projects: StoreProjects,
    start: SystemTime,
}

impl Watched {
    fn new(label: &str) -> Watched {
        use p256::elliptic_curve::sec1::ToEncodedPoint;
        let s = support::setup(label);
        let repo = support::git_repo_on_main(&s.scan, "alpha");
        let device = p256::SecretKey::random(&mut p256::elliptic_curve::rand_core::OsRng);
        let public = device.public_key().to_encoded_point(false);
        let subscription = NewSubscription {
            endpoint: push_service(),
            p256dh: base64url_encode(public.as_bytes()),
            auth: base64url_encode(&[7u8; 16]),
            label: "phone".into(),
        };
        let store = Store::open(&s.roots.database()).unwrap();
        store.add_push_subscription(&subscription, 1).unwrap();
        let record = support::repo_run(&repo, RUN, "COM-01", "github", "a".repeat(40));
        support::seed_run(&s.roots.state, &record, "2026-12-01T10:00:00Z");
        let watched = Watched {
            projects: support::plain_provider(&s),
            start: SystemTime::now(),
            s,
        };
        watched.wrote(&watched.events_file(), 0);
        watched
    }

    fn at(&self, minute: u64) -> SystemTime {
        self.start + Duration::from_secs(minute * 60)
    }

    fn events_file(&self) -> PathBuf {
        self.s
            .roots
            .state
            .join("runs")
            .join(RUN)
            .join("events.jsonl")
    }

    /// Makes `file` last written at `minute`.
    fn wrote(&self, file: &Path, minute: u64) {
        let file = std::fs::File::options().append(true).open(file).unwrap();
        file.set_modified(self.at(minute)).unwrap();
    }

    /// The run writes to its log at `minute`.
    fn log_output(&self, minute: u64) {
        let logs = orq_core::storage::run_log_dir(&self.s.roots.state, RUN);
        std::fs::create_dir_all(&logs).unwrap();
        let log = logs.join("implement.log");
        std::fs::write(&log, format!("output at {minute}\n")).unwrap();
        self.wrote(&log, minute);
    }

    /// The run records `kind` at `minute`, as its last event when that ends a run.
    fn event(&self, kind: &str, minute: u64) {
        let store = RunStore::new(&self.s.roots.state);
        let payload = json!({ "ending": "completed" });
        support::event(&store, RUN, kind, payload, "2026-12-01T10:00:00Z");
        self.wrote(&self.events_file(), minute);
    }

    /// How many notifications reach the device from a look at `minute`.
    fn sent_at(&self, watch: &mut RunWatch, minute: u64) -> usize {
        self.projects
            .push_round_at(watch, self.at(minute))
            .into_iter()
            .map(|send| send.join().unwrap())
            .sum()
    }
}

#[test]
fn a_quiet_run_notifies_once_a_spell_and_not_again_after_a_serve_restart() {
    let w = Watched::new("watchdog-spell");
    let mut watch = RunWatch::new(&w.s.roots);
    assert_eq!(w.sent_at(&mut watch, 44), 0, "not quiet for long enough");
    assert_eq!(w.sent_at(&mut watch, 46), 1);
    assert_eq!(w.sent_at(&mut watch, 47), 0, "the same spell");

    let mut restarted = RunWatch::new(&w.s.roots);
    assert_eq!(
        w.sent_at(&mut restarted, 48),
        0,
        "the same spell, after a restart"
    );

    w.log_output(50);
    assert_eq!(
        w.sent_at(&mut restarted, 94),
        0,
        "log output 44 minutes ago"
    );
    assert_eq!(w.sent_at(&mut restarted, 96), 1, "quiet again");

    w.event("review.started", 100);
    assert_eq!(w.sent_at(&mut restarted, 144), 0, "an event 44 minutes ago");
    assert_eq!(w.sent_at(&mut restarted, 146), 1, "quiet again");
}

#[test]
fn a_run_quiet_while_its_project_cannot_be_seen_notifies_once_it_can() {
    let w = Watched::new("watchdog-unseen");
    let mut watch = RunWatch::new(&w.s.roots);
    let (repo, away) = (w.s.scan.join("alpha"), w.s.roots.state.join("alpha-away"));
    std::fs::rename(&repo, &away).unwrap();
    assert_eq!(w.sent_at(&mut watch, 46), 0, "no project to name");

    std::fs::rename(&away, &repo).unwrap();
    assert_eq!(w.sent_at(&mut watch, 60), 1);
    assert_eq!(w.sent_at(&mut watch, 75), 0, "the same spell");
}

#[test]
fn a_run_whose_events_are_a_pipe_does_not_hold_up_the_news_of_another() {
    let w = Watched::new("watchdog-pipe");
    let mut record = RunStore::new(&w.s.roots.state).load(RUN).unwrap();
    record.run_id = "run-0".into();
    support::seed_run(&w.s.roots.state, &record, "2026-12-01T10:00:00Z");
    let events = w.s.roots.state.join("runs/run-0/events.jsonl");
    std::fs::remove_file(&events).unwrap();
    let made = std::process::Command::new("mkfifo").arg(&events).status();
    assert!(made.unwrap().success());

    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut watch = RunWatch::new(&w.s.roots);
        let _ = tell.send(w.sent_at(&mut watch, 46));
    });
    let sent = told.recv_timeout(Duration::from_secs(20));
    assert_eq!(sent, Ok(1), "the watch opened the pipe and never came back");
}

#[test]
fn a_run_not_expected_to_move_never_notifies_until_it_goes_on() {
    let w = Watched::new("watchdog-waiting");
    let mut watch = RunWatch::new(&w.s.roots);
    w.event("run.needs_input", 0);
    // The news of the question itself goes out first.
    w.sent_at(&mut watch, 1);
    assert_eq!(w.sent_at(&mut watch, 500), 0, "waiting for an answer");

    w.event("run.input_given", 600);
    assert_eq!(w.sent_at(&mut watch, 646), 1, "answered, then quiet");

    w.event("run.completed", 700);
    assert_eq!(w.sent_at(&mut watch, 1500), 0, "finished");
}

#[test]
fn a_stall_refused_because_too_many_pushes_wait_notifies_once_there_is_room() {
    use orq_remote::web_push::{
        nothing_in_flight, notify_later, Push, SENDS_IN_FLIGHT, SENDS_WAITING,
    };
    let w = Watched::new("watchdog-refused");
    let mut watch = RunWatch::new(&w.s.roots);
    // With the database held no push can be claimed, so the outbox fills up.
    let held = rusqlite::Connection::open(w.s.roots.database()).unwrap();
    held.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let filler = Push {
        kind: "queue_paused",
        project_id: "alpha".into(),
        run_id: None,
        event_id: None,
        once: None,
    };
    // A sender that has yet to take its push would still make room, so go on until each holds one.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut accepted = 0;
    while accepted < SENDS_WAITING + SENDS_IN_FLIGHT {
        if notify_later(&w.s.roots, filler.clone()).is_some() {
            accepted += 1;
        } else {
            assert!(
                std::time::Instant::now() < deadline,
                "the outbox never filled"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    let refused = w.projects.push_round_at(&mut watch, w.at(46));
    assert!(refused.is_empty(), "no room for the stall");

    held.execute_batch("COMMIT").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while !nothing_in_flight(&w.s.roots) {
        assert!(std::time::Instant::now() < deadline, "the outbox is stuck");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(w.sent_at(&mut watch, 47), 1);
    assert_eq!(w.sent_at(&mut watch, 48), 0, "the same spell");
}

#[test]
fn a_finished_runs_events_are_not_read_again_until_their_file_changes() {
    let w = Watched::new("watchdog-finished");
    let mut watch = RunWatch::new(&w.s.roots);
    let going = std::fs::read(w.events_file()).unwrap();
    w.event("run.completed", 0);
    assert_eq!(w.sent_at(&mut watch, 46), 0, "finished");

    // Only a look that reads the file again could tell it now holds a run still going.
    std::fs::write(w.events_file(), going).unwrap();
    w.wrote(&w.events_file(), 0);
    assert_eq!(w.sent_at(&mut watch, 100), 0, "read again for nothing");

    w.wrote(&w.events_file(), 100);
    assert_eq!(w.sent_at(&mut watch, 146), 1, "its file changed");
}
