//! Over the socket an action's JSON body reaches the handler: `{}` acts, any other body is refused
//! before the action runs, and a body over the cap is refused as too large, never cut short.

use crate::support;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use orq_core::remote_inbox::{
    action_body_cap, FeatureInput, FeatureSave, PlanRequest, PlanStart, ProjectsProvider,
    QueueChange, RemoteConfig, RunControl, RunControlOutcome, MAX_ACTION_BODY,
};
use orq_remote::{Server, ServerState};

const TOKEN: &str = "action-body-transport-token-0123";

struct Fake {
    asked: Arc<Mutex<Vec<String>>>,
}

impl ProjectsProvider for Fake {
    fn projects(&self) -> Result<serde_json::Value, String> {
        Ok(serde_json::json!([]))
    }

    fn resume_with_answer(
        &self,
        _id: &str,
        run: &str,
        _answer: &str,
    ) -> Result<RunControlOutcome, String> {
        self.asked.lock().unwrap().push(run.to_string());
        Ok(RunControlOutcome::Done(run.into()))
    }

    fn change_queue(&self, id: &str, _change: &QueueChange) -> Result<RunControlOutcome, String> {
        self.asked.lock().unwrap().push(id.to_string());
        Ok(RunControlOutcome::Done(id.into()))
    }

    fn setting_options(&self) -> Result<Option<serde_json::Value>, String> {
        Ok(Some(serde_json::json!([
            {"harness": "claude", "models": ["haiku"]}
        ])))
    }

    fn start_plan(&self, id: &str, _request: &PlanRequest) -> Result<PlanStart, String> {
        self.asked.lock().unwrap().push(id.to_string());
        Ok(PlanStart::Started("r-2".into()))
    }

    fn save_feature(
        &self,
        id: &str,
        _feature: Option<&str>,
        _fields: &FeatureInput,
        _version: Option<&str>,
    ) -> Result<FeatureSave, String> {
        self.asked.lock().unwrap().push(id.to_string());
        Ok(FeatureSave::Saved)
    }

    fn control_run(
        &self,
        _id: &str,
        run: &str,
        _control: RunControl,
    ) -> Result<RunControlOutcome, String> {
        self.asked.lock().unwrap().push(run.to_string());
        Ok(RunControlOutcome::Done(run.into()))
    }
}

fn post(addr: SocketAddr, path: &str, body: &[u8]) -> (String, String) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    let head = format!("POST {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer {TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", body.len());
    stream.write_all(head.as_bytes()).unwrap();
    let _ = stream.write_all(body);
    let mut bytes = Vec::new();
    let _ = stream.read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    (
        head.lines().next().unwrap_or("").to_string(),
        body.to_string(),
    )
}

fn start() -> (Server, Arc<Mutex<Vec<String>>>) {
    let state = Arc::new(ServerState {
        roots: support::setup_with_actions("action-body").roots,
        config: RemoteConfig {
            token: TOKEN.to_string(),
        },
        project_id: "p".into(),
        project_name: "p".into(),
    });
    let asked = Arc::new(Mutex::new(Vec::new()));
    let server = Server::start_with_projects(
        TcpListener::bind("127.0.0.1:0").unwrap(),
        state,
        Arc::new(Fake {
            asked: asked.clone(),
        }),
    )
    .unwrap();
    (server, asked)
}

/// Sends the head with `extra` headers and `sent`, keeps the connection open, and reads the status line.
fn send_partly(addr: SocketAddr, method: &str, extra: &str, sent: &[u8]) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(20)))
        .unwrap();
    let head = format!("{method} /api/projects/p-1/runs/r-1/stop HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer {TOKEN}\r\n{extra}\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(sent).unwrap();
    let mut bytes = [0u8; 64];
    let n = stream.read(&mut bytes).unwrap_or(0);
    String::from_utf8_lossy(&bytes[..n])
        .lines()
        .next()
        .unwrap_or("")
        .to_string()
}

#[test]
fn test_acceptance_a_long_request_reaches_each_action_that_takes_one() {
    let (server, asked) = start();
    // The longest answer or notes there may be, at the most bytes a character takes.
    let longest = "🦀".repeat(8000);
    let description = "d".repeat(6000);
    let cases = [
        (
            "/api/projects/p-1/runs/r-1/resume",
            serde_json::json!({ "answer": longest }),
            202,
        ),
        (
            "/api/projects/p-1/queue",
            serde_json::json!({ "action": "resume", "run": "r-1", "answer": longest }),
            200,
        ),
        (
            "/api/projects/p-1/features/f/draft-with-claude",
            serde_json::json!({ "notes": longest }),
            200,
        ),
        (
            "/api/projects/p-1/features",
            serde_json::json!({ "fields": { "name": "f", "description": description } }),
            200,
        ),
        (
            "/api/projects/p-1/features/f",
            serde_json::json!({ "fields": { "description": description }, "version": "v1" }),
            200,
        ),
    ];
    for (path, sent, expected) in &cases {
        let sent = serde_json::to_vec(sent).unwrap();
        assert!(sent.len() > MAX_ACTION_BODY, "{path}");
        let before = asked.lock().unwrap().len();
        let (status, body) = post(server.addr(), path, &sent);
        assert!(
            status.contains(&format!(" {expected} ")),
            "{path}: {status} {body}"
        );
        assert_eq!(asked.lock().unwrap().len(), before + 1, "{path}");
    }
}

#[test]
fn a_resume_is_read_up_to_its_own_cap_and_refused_over_it() {
    let (server, asked) = start();
    let resume = "/api/projects/p-1/runs/r-1/resume";
    let cap = action_body_cap(resume);
    assert!(cap > MAX_ACTION_BODY, "{cap}");
    let answer = br#"{"answer":"go on"}"#;

    let mut at_cap = vec![b' '; cap - answer.len()];
    at_cap.extend_from_slice(answer);
    let (status, body) = post(server.addr(), resume, &at_cap);
    assert!(status.contains(" 202 "), "{status} {body}");

    let mut over = vec![b' '];
    over.extend_from_slice(&at_cap);
    let (status, body) = post(server.addr(), resume, &over);
    assert!(status.contains(" 413 "), "{status}");
    assert!(body.contains("the request body is too large"), "{body}");
    assert_eq!(asked.lock().unwrap().len(), 1);
}

#[test]
fn test_acceptance_improve_draft_over_its_cap_is_refused_as_too_large() {
    let (server, asked) = start();
    let improve = "/api/projects/p-1/features/f/draft-with-claude";

    let over = vec![b' '; action_body_cap(improve) + 1];
    let (status, body) = post(server.addr(), improve, &over);
    assert!(status.contains(" 413 "), "{status} {body}");
    assert!(body.contains("the request body is too large"), "{body}");
    assert!(asked.lock().unwrap().is_empty());
}

#[test]
fn an_action_body_reaches_the_handler_and_a_large_one_is_refused() {
    let (server, asked) = start();
    let stop = "/api/projects/p-1/runs/r-1/stop";

    let (status, _) = post(server.addr(), stop, b"{}");
    assert!(status.contains(" 202 "), "{status}");
    let (status, body) = post(server.addr(), stop, b"{\"run\":\"other\"}");
    assert!(status.contains(" 400 "), "{status}");
    assert!(
        body.contains("the request body is not one this action takes"),
        "{body}"
    );

    // Valid JSON with the object only after the cap: refused whole, not read up to the cap and acted on.
    let mut large = vec![b' '; MAX_ACTION_BODY];
    large.extend_from_slice(b"{}");
    let (status, body) = post(server.addr(), stop, &large);
    assert!(status.contains(" 413 "), "{status}");
    assert!(body.contains("the request body is too large"), "{body}");
    assert_eq!(
        asked.lock().unwrap().len(),
        1,
        "only the empty object reached the provider"
    );
}

#[test]
fn a_body_that_never_finishes_arriving_is_refused_after_a_short_deadline() {
    let name =
        "action_body_transport::a_body_that_never_finishes_arriving_is_refused_after_a_short_deadline";
    let soon = [("ORQ_TEST_ACTION_BODY_DEADLINE_MS", "500".as_ref())];
    if orq_test_support::in_own_process_with_env(name, &soon) {
        return;
    }
    let (server, asked) = start();
    let begun = std::time::Instant::now();
    let status = send_partly(
        server.addr(),
        "POST",
        "Content-Type: application/json\r\nContent-Length: 100\r\n",
        b"{",
    );
    assert!(status.contains(" 400 "), "{status}");
    assert!(
        begun.elapsed() < std::time::Duration::from_secs(10),
        "answered after {:?}",
        begun.elapsed()
    );
    assert!(asked.lock().unwrap().is_empty());
}

#[test]
fn a_broken_body_is_refused_as_a_bad_request_not_as_too_large() {
    let (server, asked) = start();
    let status = send_partly(
        server.addr(),
        "POST",
        "Content-Type: application/json\r\nTransfer-Encoding: chunked\r\n",
        b"zz\r\n{}\r\n0\r\n\r\n",
    );
    assert!(status.contains(" 400 "), "{status}");
    assert!(asked.lock().unwrap().is_empty());
}

#[test]
fn only_a_post_has_its_body_read_so_other_methods_are_answered_without_waiting_for_one() {
    let (server, asked) = start();
    let begun = std::time::Instant::now();
    let status = send_partly(
        server.addr(),
        "DELETE",
        "Content-Type: application/json\r\nContent-Length: 100\r\n",
        b"{",
    );
    assert!(status.starts_with("HTTP/1.1 4"), "{status}");
    assert!(
        begun.elapsed() < std::time::Duration::from_secs(2),
        "answered after {:?}",
        begun.elapsed()
    );
    assert!(asked.lock().unwrap().is_empty());
}

#[test]
fn a_body_exactly_at_the_cap_is_read_whole_and_one_byte_over_or_chunked_over_is_too_large() {
    let (server, asked) = start();
    let stop = "/api/projects/p-1/runs/r-1/stop";

    let mut at_cap = vec![b' '; MAX_ACTION_BODY - 2];
    at_cap.extend_from_slice(b"{}");
    let (status, _) = post(server.addr(), stop, &at_cap);
    assert!(status.contains(" 202 "), "{status}");

    let mut over = vec![b' '; MAX_ACTION_BODY - 1];
    over.extend_from_slice(b"{}");
    let (status, _) = post(server.addr(), stop, &over);
    assert!(status.contains(" 413 "), "{status}");

    // Chunked carries no length up front: the cap still holds as the chunks arrive.
    let chunk = vec![b' '; MAX_ACTION_BODY / 2];
    let mut chunked = Vec::new();
    for _ in 0..3 {
        chunked.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        chunked.extend_from_slice(&chunk);
        chunked.extend_from_slice(b"\r\n");
    }
    chunked.extend_from_slice(b"2\r\n{}\r\n0\r\n\r\n");
    let status = send_partly(
        server.addr(),
        "POST",
        "Content-Type: application/json\r\nTransfer-Encoding: chunked\r\n",
        &chunked,
    );
    assert!(status.contains(" 413 "), "{status}");

    assert_eq!(
        asked.lock().unwrap().len(),
        1,
        "only the body at the cap reached the provider"
    );
}
