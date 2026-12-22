//! While something holds the queue's next start, the queue says why in `held`: a pending server
//! restart, or being outside the project's queue hours. A release still landing is in release_on_merge.

use crate::support::{self, git_repo_on_main, queue, queue_features, Setup};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use orq_core::project_settings::ProjectSettings;
use orq_core::remote_inbox::ServerControl;
use orq_remote::projects::StoreProjects;
use serde_json::{json, Value};

/// A server that waits for `runs` runs to end before it restarts, while `pending`.
#[derive(Default)]
struct Server {
    pending: AtomicBool,
    runs: usize,
}

impl ServerControl for Server {
    fn status(&self) -> Value {
        json!({"restart_pending": self.restart_pending(), "waiting_for": self.runs})
    }

    fn restart_when_idle(&self) -> Result<usize, String> {
        Err("not used".into())
    }

    fn cancel_restart(&self) -> bool {
        false
    }

    fn restart_pending(&self) -> bool {
        self.pending.load(Ordering::SeqCst)
    }
}

/// Project `alpha` with COM-01 queued.
fn queued(label: &str) -> Setup {
    let s = support::setup_with_actions(label);
    std::fs::create_dir_all(&s.scan).unwrap();
    let repo = git_repo_on_main(&s.scan, "alpha");
    let ledger = json!([{"featureName": "COM-01", "dependsOn": [], "status": "pending"}]);
    std::fs::write(repo.join(".tdd-features.json"), ledger.to_string()).unwrap();
    queue_features(&s.roots, &support::plain_provider(&s), &["COM-01"]);
    s
}

fn held(s: &Setup, provider: &StoreProjects) -> Value {
    queue(&s.roots, provider)["held"].clone()
}

#[test]
fn a_pending_restart_is_named_with_the_runs_it_waits_for_until_it_is_dropped() {
    let s = queued("held-restart");
    let server = Arc::new(Server {
        runs: 2,
        ..Server::default()
    });
    server.pending.store(true, Ordering::SeqCst);
    let provider = support::plain_provider(&s).with_server(server.clone());

    let why = held(&s, &provider);
    let why = why.as_str().expect("the hold is named");
    assert!(why.contains("restart") && why.contains("2 runs"), "{why}");

    server.pending.store(false, Ordering::SeqCst);
    assert_eq!(held(&s, &provider), Value::Null);
}

/// Its releases still owed, or its own tick, can keep a restart pending with no run left.
#[test]
fn a_pending_restart_with_no_run_left_does_not_count_runs() {
    let s = queued("held-restart-no-run");
    let server = Arc::new(Server::default());
    server.pending.store(true, Ordering::SeqCst);

    let why = held(&s, &support::plain_provider(&s).with_server(server));
    let why = why.as_str().expect("the hold is named");
    assert!(why.contains("restart") && !why.contains('0'), "{why}");
}

/// The server's local time `ahead` hours from now, as `HH:MM`; the queue reads its hours in local time.
pub(crate) fn local_time_in(ahead: u32) -> String {
    let now = std::process::Command::new("date")
        .arg("+%H:%M")
        .output()
        .unwrap();
    let now = String::from_utf8(now.stdout).unwrap();
    let (hour, minute) = now.trim().split_once(':').unwrap();
    format!(
        "{:02}:{minute}",
        (hour.parse::<u32>().unwrap() + ahead) % 24
    )
}

#[test]
fn outside_the_queue_hours_the_reason_says_when_starts_begin() {
    let s = queued("held-hours");
    let start = local_time_in(2);
    let settings = ProjectSettings {
        queue_hours: Some(format!("{start}-{}", local_time_in(3))),
        ..ProjectSettings::default()
    };
    support::save_settings(&s.roots, &s.scan.join("alpha"), &settings);

    let why = held(&s, &support::plain_provider(&s));
    let why = why.as_str().expect("the hold is named");
    assert!(why.contains("queue hours") && why.contains(&start), "{why}");
}

#[test]
fn a_next_entry_that_nothing_holds_has_no_reason() {
    let s = queued("held-nothing");
    let provider = support::plain_provider(&s).with_server(Arc::new(Server::default()));

    let queue = queue(&s.roots, &provider);
    assert_eq!(queue["entries"][0]["state"], "next", "{queue}");
    assert_eq!(queue["held"], Value::Null, "{queue}");
}
