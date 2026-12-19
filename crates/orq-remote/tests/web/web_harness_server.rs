//! The web harness server (`tests/web_react_harness.mjs --serve`) when it holds more scenarios than
//! it has workers: a scenario's time starts when a worker takes it, not while it waits for one.

use crate::web_deps;

use serde_json::Value;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

const SCENARIO: &str = r#"{"responses": [], "steps": []}"#;
const FINE_PAGE: &str = "document.getElementById('app').textContent = 'ready';";
const HANGING_PAGE: &str = "for (;;) {}";

/// A server of its own, with one worker and a short scenario limit; stopped when dropped.
struct Server {
    child: Child,
    dir: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn start(tag: &str, limit: Duration) -> Option<Server> {
        if !web_deps::ready() {
            return None;
        }
        let dir = web_deps::private_temp_dir(tag);
        let child = web_deps::node()
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/web_react_harness.mjs"))
            .arg("--serve")
            .arg(&dir)
            .env("ORQ_WEB_HARNESS_WORKERS", "1")
            .env(
                "ORQ_WEB_HARNESS_SCENARIO_LIMIT_MS",
                limit.as_millis().to_string(),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let server = Server { child, dir };
        let deadline = Instant::now() + Duration::from_secs(60);
        while UnixStream::connect(server.socket()).is_err() {
            assert!(
                Instant::now() < deadline,
                "the harness server did not listen"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        Some(server)
    }

    fn socket(&self) -> PathBuf {
        self.dir.join("server.sock")
    }

    fn page(&self, name: &str, script: &str) -> PathBuf {
        let path = self.dir.join(name);
        std::fs::write(&path, script).unwrap();
        path
    }

    /// Sends a scenario the way `web_deps::react_harness` does.
    fn send(&self, page: &Path) -> UnixStream {
        let mut stream = UnixStream::connect(self.socket()).unwrap();
        let request = serde_json::json!({"bundle": page.to_str().unwrap(), "scenario": SCENARIO});
        stream.write_all(format!("{request}\n").as_bytes()).unwrap();
        stream
    }
}

/// The first line the server sent within `wait`: what it says once a worker runs the scenario.
fn first_line(stream: &mut UnixStream, wait: Duration) -> String {
    stream.set_read_timeout(Some(wait)).unwrap();
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while let Ok(1) = stream.read(&mut byte) {
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
    }
    String::from_utf8_lossy(&line).into_owned()
}

/// The result line that follows "accepted".
fn result(stream: &mut UnixStream) -> Value {
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    let mut rest = String::new();
    stream.read_to_string(&mut rest).unwrap();
    serde_json::from_str(rest.trim()).unwrap_or_else(|_| panic!("not a result: {rest:?}"))
}

#[test]
fn a_scenario_waiting_for_a_worker_is_accepted_only_when_the_worker_takes_it_and_gets_its_full_time(
) {
    let Some(server) = Server::start("queued-accept", Duration::from_secs(3)) else {
        return;
    };
    let hanging = server.page("hanging.js", HANGING_PAGE);
    let fine = server.page("fine.js", FINE_PAGE);

    let mut busy = server.send(&hanging);
    assert_eq!(first_line(&mut busy, Duration::from_secs(30)), "accepted");
    let mut queued = server.send(&fine);
    assert_eq!(
        first_line(&mut queued, Duration::from_secs(1)),
        "",
        "a scenario still waiting for the only worker is not accepted yet"
    );

    assert_eq!(first_line(&mut queued, Duration::from_secs(30)), "accepted");
    let answer = result(&mut queued);
    assert_eq!(answer["status"], 0, "{answer}");
    let hung = result(&mut busy);
    assert_eq!(hung["status"], 1, "{hung}");
    assert!(
        hung["stderr"]
            .as_str()
            .unwrap()
            .contains("did not finish within 3 s"),
        "{hung}"
    );
}

#[test]
fn a_scenario_no_worker_takes_in_time_runs_in_a_node_of_its_own_within_the_test_deadline() {
    if !web_deps::ready() {
        return;
    }
    // A server that holds every request and never accepts one: all its workers are busy.
    let dir = web_deps::private_temp_dir("queued-fallback");
    let listener = std::os::unix::net::UnixListener::bind(dir.join("server.sock")).unwrap();
    let held = std::thread::spawn(move || {
        let (mut held, _) = listener.accept().unwrap();
        // The client withdraws: its connection closes without a scenario ever being accepted.
        let mut rest = Vec::new();
        held.read_to_end(&mut rest).unwrap();
        String::from_utf8_lossy(&rest).contains("\"scenario\"")
    });
    let page = dir.join("fine.js");
    std::fs::write(&page, FINE_PAGE).unwrap();

    let started = Instant::now();
    let output = web_deps::react_harness_in(
        &dir,
        &page,
        SCENARIO,
        Duration::from_secs(2),
        Duration::from_secs(60),
    )
    .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        started.elapsed() < web_deps::TEST_DEADLINE,
        "queue wait and run took {:?}, past the runner's deadline",
        started.elapsed()
    );
    assert!(
        held.join().unwrap(),
        "the server saw the request before it was withdrawn"
    );
}

#[test]
fn a_hanging_scenario_run_in_a_node_of_its_own_is_stopped_at_the_answer_limit() {
    if !web_deps::ready() {
        return;
    }
    let dir = web_deps::private_temp_dir("queued-fallback-hang");
    let listener = std::os::unix::net::UnixListener::bind(dir.join("server.sock")).unwrap();
    let _held = std::thread::spawn(move || {
        let (mut held, _) = listener.accept().unwrap();
        let mut rest = Vec::new();
        let _ = held.read_to_end(&mut rest);
    });
    let page = dir.join("hanging.js");
    std::fs::write(&page, HANGING_PAGE).unwrap();

    let started = Instant::now();
    let output = web_deps::react_harness_in(
        &dir,
        &page,
        SCENARIO,
        Duration::from_secs(1),
        Duration::from_secs(5),
    )
    .unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("did not finish within 5 s"),
        "{output:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(40),
        "took {:?}",
        started.elapsed()
    );
}

#[test]
fn the_queue_and_answer_limits_fit_the_runners_deadline() {
    assert!(
        web_deps::QUEUE_LIMIT + web_deps::ANSWER_LIMIT <= web_deps::TEST_DEADLINE,
        "{:?} + {:?}",
        web_deps::QUEUE_LIMIT,
        web_deps::ANSWER_LIMIT
    );
}

#[test]
fn a_scenario_whose_test_went_away_while_it_waited_is_never_run() {
    let limit = Duration::from_secs(4);
    let Some(server) = Server::start("queued-gone", limit) else {
        return;
    };
    let hanging = server.page("hanging.js", HANGING_PAGE);
    let fine = server.page("fine.js", FINE_PAGE);

    let mut busy = server.send(&hanging);
    assert_eq!(first_line(&mut busy, Duration::from_secs(30)), "accepted");
    drop(server.send(&hanging));
    // The server has read the request of the test that went away before this one comes.
    std::thread::sleep(Duration::from_millis(200));
    let sent = Instant::now();
    let mut waiting = server.send(&fine);

    assert_eq!(
        first_line(&mut waiting, Duration::from_secs(60)),
        "accepted"
    );
    let answer = result(&mut waiting);
    assert_eq!(answer["status"], 0, "{answer}");
    // Behind the hanging scenario only, not also behind the one nobody waits for.
    assert!(
        sent.elapsed() < limit * 2 - Duration::from_millis(500),
        "the scenario waited {:?}, so the one whose test went away ran first",
        sent.elapsed()
    );
}
