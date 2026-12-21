//! Routes that were removed answer like any unknown route: the Stats page's API is a 404, its
//! addresses get the app's not-found page, and the runs list no longer takes the `runs=` filter only
//! its figures used. Ask orq's chats, their stream and their page are gone the same way, and so are the
//! design workflow's web routes: the design image, the design package upload, a person's design issues
//! and the Frontend switch's kind action. The Audit page and its API are gone too; the action log is still
//! written. The quick-fix lane's push-and-watch-CI action is gone with the lane.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::Command;
use std::sync::Arc;

use orq_core::remote_inbox::RemoteConfig;
use orq_core::storage::StorageRoots;
use orq_remote::projects::StoreProjects;
use orq_remote::{Server, ServerState};

const TOKEN: &str = "removed-routes-token";

fn get(addr: SocketAddr, path: &str) -> (u16, String) {
    send(addr, "GET", path, "")
}

fn send(addr: SocketAddr, method: &str, path: &str, body: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer {TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    let raw = String::from_utf8_lossy(&raw).to_string();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|status| status.parse().ok())
        .unwrap_or(0);
    (status, body.to_string())
}

fn start(tag: &str) -> Server {
    let base = orq_test_support::process_temp_dir().join(format!(
        "orq-remote-removed-routes-{}-{tag}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    let roots = StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    let scan = base.join("code");
    let repo = scan.join("alpha");
    std::fs::create_dir_all(&repo).unwrap();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    let state = Arc::new(ServerState {
        roots: roots.clone(),
        config: RemoteConfig {
            token: TOKEN.to_string(),
        },
        project_id: "p-0a1b2c3d".into(),
        project_name: "orq-cli".into(),
    });
    Server::start_with_projects(
        TcpListener::bind("127.0.0.1:0").unwrap(),
        state,
        Arc::new(StoreProjects::new(roots, scan)),
    )
    .unwrap()
}

#[test]
fn the_stats_api_and_pages_and_the_runs_filter_answer_like_unknown_routes() {
    let server = start("stats");
    let addr = server.addr();

    for path in [
        "/api/stats",
        "/api/stats?days=7",
        "/api/stats?project=alpha&days=30",
    ] {
        assert_eq!(get(addr, path), get(addr, "/api/nowhere"), "{path}");
        assert_eq!(get(addr, path).0, 404, "{path}");
    }

    let (status, page) = get(addr, "/dashboard");
    assert_eq!(status, 200);
    for path in ["/stats", "/projects/alpha/stats"] {
        assert_eq!(get(addr, path), (404, page.clone()), "{path}");
    }

    assert_eq!(get(addr, "/api/projects/alpha/runs").0, 200);
    let (status, body) = get(addr, "/api/projects/alpha/runs?runs=a,b");
    assert_eq!(status, 400, "{body}");
    assert!(body.contains("unknown query parameter"), "{body}");
}

#[test]
fn ask_orqs_chat_api_its_stream_and_its_page_answer_like_unknown_routes() {
    let server = start("ask-orq");
    let addr = server.addr();

    for path in [
        "/api/projects/alpha/chats",
        "/api/projects/alpha/chats/c1",
        "/api/projects/alpha/chats/c1/stream",
    ] {
        assert_eq!(get(addr, path), get(addr, "/api/nowhere"), "{path}");
        assert_eq!(get(addr, path).0, 404, "{path}");
    }
    // A change sent to an address the server does not know is refused as read-only.
    let unknown = |method: &str| send(addr, method, "/api/projects/alpha/nowhere", "{}");
    assert_eq!(unknown("POST").0, 405);
    for (method, path) in [
        ("POST", "/api/projects/alpha/chats"),
        ("POST", "/api/projects/alpha/chats/c1/messages"),
        ("POST", "/api/projects/alpha/chats/c1/proposals/p1/confirm"),
        ("POST", "/api/projects/alpha/chats/c1/tools/list_runs"),
        ("DELETE", "/api/projects/alpha/chats/c1"),
    ] {
        let answer = send(addr, method, path, "{}");
        assert_eq!(answer, unknown(method), "{method} {path}");
    }

    let (status, page) = get(addr, "/dashboard");
    assert_eq!(status, 200);
    for path in ["/ask", "/projects/alpha/ask"] {
        assert_eq!(get(addr, path), (404, page.clone()), "{path}");
    }
}

#[test]
fn the_design_workflows_web_routes_answer_like_unknown_routes() {
    let server = start("design");
    let addr = server.addr();

    let path = "/api/projects/alpha/runs/r1/design/image?path=x.png";
    assert_eq!(get(addr, path), get(addr, "/api/nowhere"), "{path}");
    assert_eq!(get(addr, path).0, 404, "{path}");

    let unknown = send(addr, "POST", "/api/projects/alpha/nowhere", "{}");
    for path in [
        "/api/projects/alpha/design-packages?name=x",
        "/api/projects/alpha/runs/r1/design-issues",
        "/api/projects/alpha/features/f/kind",
    ] {
        assert_eq!(send(addr, "POST", path, "{}"), unknown, "POST {path}");
    }
}

#[test]
fn the_quick_fix_push_and_watch_ci_action_answers_404() {
    let server = start("push-ci");
    let addr = server.addr();

    let (status, body) = send(addr, "POST", "/api/projects/alpha/runs/r1/push-ci", "{}");
    assert_eq!(status, 404, "{body}");
}

#[test]
fn the_audit_api_and_its_page_answer_like_unknown_routes() {
    let server = start("audit");
    let addr = server.addr();

    for path in ["/api/audit", "/api/audit?source=web&action=run"] {
        assert_eq!(get(addr, path), get(addr, "/api/nowhere"), "{path}");
        assert_eq!(get(addr, path).0, 404, "{path}");
    }

    let (status, page) = get(addr, "/dashboard");
    assert_eq!(status, 200);
    assert_eq!(get(addr, "/settings/audit"), (404, page));
}
