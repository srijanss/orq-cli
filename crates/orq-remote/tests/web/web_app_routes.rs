//! Application paths such as /projects/<id>/reviews are answered with the page, so a reload or a
//! shared address opens the right place; everything else keeps its old answer.

fn page() -> &'static str {
    std::str::from_utf8(
        orq_remote::page_asset("127.0.0.1".parse().unwrap(), "GET", "/")
            .unwrap()
            .body,
    )
    .unwrap()
}

fn served(peer: &str, method: &str, path: &str) -> Option<&'static str> {
    orq_remote::page_asset(peer.parse().unwrap(), method, path)
        .map(|asset| std::str::from_utf8(asset.body).unwrap())
}

/// The addresses listed beside the web router, with a value in place of each `{name}`.
fn router_addresses() -> Vec<String> {
    let router = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/web-src/src/router.js"
    ))
    .unwrap();
    let list = router
        .split_once("PAGE_PATHS = [")
        .and_then(|(_, rest)| rest.split_once("];"))
        .expect("router.js lists the page addresses in PAGE_PATHS")
        .0;
    list.split('"')
        .skip(1)
        .step_by(2)
        .map(|pattern| {
            pattern
                .split('/')
                .map(|part| if part.starts_with('{') { "x" } else { part })
                .collect::<Vec<_>>()
                .join("/")
        })
        .collect()
}

#[test]
fn every_address_the_web_router_knows_is_answered_with_the_page() {
    let addresses = router_addresses();
    assert!(
        addresses.len() > 20 && addresses.contains(&"/projects/x/settings".to_string()),
        "{addresses:?}"
    );
    for path in addresses {
        assert_eq!(served("127.0.0.1", "GET", &path), Some(page()), "{path}");
    }
}

#[test]
fn the_queue_a_projects_settings_and_archive_and_a_marked_log_line_open_from_a_link() {
    for path in [
        "/queue",
        "/projects/orq-cli/settings",
        "/projects/orq-cli/archived",
        "/projects/orq-cli/orchestrations/run-1/logs/implement.log/after/500/line/3",
    ] {
        for method in ["GET", "HEAD"] {
            assert_eq!(
                served("127.0.0.1", method, path),
                Some(page()),
                "{method} {path}"
            );
        }
    }
    for path in [
        "/projects/../settings",
        "/projects//queue",
        "/projects/app/orchestrations/run-1/logs/f.log/after/1/line",
        "/projects/app/orchestrations/run-1/logs/f.log/after/1/line/..",
        "/projects/app/orchestrations/run-1/logs/f.log/after/1/line/2/extra",
    ] {
        assert_eq!(served("127.0.0.1", "GET", path), None, "{path}");
    }
}

fn start() -> orq_remote::Server {
    let base = orq_test_support::process_temp_dir()
        .join(format!("orq-remote-app-routes-{}", std::process::id()));
    let roots = orq_core::storage::StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    let state = std::sync::Arc::new(orq_remote::ServerState {
        roots,
        config: orq_core::remote_inbox::RemoteConfig {
            token: "web-app-routes-test-token-0123456789".to_string(),
        },
        project_id: "p-0a1b2c3d".into(),
        project_name: "orq-cli".into(),
    });
    orq_remote::Server::start(std::net::TcpListener::bind("127.0.0.1:0").unwrap(), state).unwrap()
}

/// The status, lower-cased head and body of a request sent without a token.
fn anonymous(addr: std::net::SocketAddr, method: &str, path: &str) -> (u16, String, String) {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    )
    .unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, head.to_lowercase(), body.to_string())
}

#[test]
fn an_unknown_address_opens_the_app_as_not_found_from_a_link() {
    let server = start();
    for path in ["/no/such/page", "/nope", "/projects/app/unknown?tab=1"] {
        let (status, head, body) = anonymous(server.addr(), "GET", path);
        assert_eq!((status, body.as_str()), (404, page()), "{path}");
        for header in [
            "content-type: text/html",
            "content-security-policy: default-src 'none'",
            "cache-control: no-store",
        ] {
            assert!(head.contains(header), "{path}: {head}");
        }
        let (status, _, body) = anonymous(server.addr(), "HEAD", path);
        assert_eq!((status, body.as_str()), (404, ""), "{path}");
    }
    for path in [
        "/api",
        "/api/no-such",
        "/auth/no-such",
        "/projects/../settings",
        "/projects/./settings",
        "/projects//queue",
        "//dashboard",
        "/settings/",
    ] {
        let (_, head, body) = anonymous(server.addr(), "GET", path);
        assert!(
            head.contains("content-type: application/json") && body.starts_with('{'),
            "{path}: {head} {body}"
        );
    }
    for method in ["POST", "PUT", "DELETE"] {
        let (_, head, _) = anonymous(server.addr(), method, "/no/such/page");
        assert!(!head.contains("text/html"), "{method}: {head}");
    }
}

/// The texts the built page shows once signed in at `url`; None where node is not set up.
fn texts_at(url: &str) -> Option<Vec<String>> {
    if !crate::web_deps::ready() {
        return None;
    }
    let scenario = serde_json::json!({
        "url": url,
        "responses": [{"status": 200, "json": {"projects": [{"id": "app", "name": "app"}]}}],
        "steps": [{"submit": "token"}],
    });
    let output = crate::web_deps::react_harness(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("web/app.react.js"),
        scenario.to_string(),
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let out: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    Some(
        out["frames"][1]["settled"]["texts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|text| text.as_str().unwrap().to_string())
            .collect(),
    )
}

#[test]
fn an_unknown_address_shows_page_not_found() {
    for url in [
        "/no/such/page",
        "/nope",
        "/settings/nope",
        "/dashboard/",
        "/projects/app/nope",
        "/projects/app/reviews/run-1/extra",
        "/projects/app/timeline",
        "/projects/app/features/f1/more",
    ] {
        let Some(texts) = texts_at(url) else {
            return;
        };
        assert!(
            texts.iter().any(|text| text == "Page not found"),
            "{url}: {texts:?}"
        );
    }
}

#[test]
fn application_paths_are_answered_with_the_page() {
    for path in [
        "/dashboard",
        "/reviews",
        "/settings",
        "/projects",
        "/projects/app",
        "/projects/app/reviews",
        "/projects/my%20app/features",
        "/reviews/run-1",
        "/projects/app/reviews/run-1",
        "/features",
        "/orchestrations",
        "/projects/app/features/next-one",
    ] {
        for method in ["GET", "HEAD"] {
            assert_eq!(
                served("127.0.0.1", method, path),
                Some(page()),
                "{method} {path}"
            );
        }
    }
}

#[test]
fn the_api_and_unknown_or_odd_paths_are_not_answered_with_the_page() {
    for path in [
        "/api/projects",
        "/api/reviews",
        "/api/projects/app/reviews",
        "/nope",
        "/dashboardx",
        "/projects//x",
        "/projects/../api/projects",
        "/projects/a/../../api",
        "/reviews/run-1/extra",
        "/reviews/",
        "/projects/app/unknown",
        "/projects/app/reviews/run-1/extra",
        "/projects/app/reviews/..",
        "/projects/app/features/..",
        "/projects/app/features/x/extra",
        "/settings/",
        "//dashboard",
    ] {
        assert_eq!(served("127.0.0.1", "GET", path), None, "{path}");
    }
}

#[test]
fn application_paths_keep_the_same_gates_as_the_page() {
    assert_eq!(served("127.0.0.1", "POST", "/dashboard"), None);
    assert_eq!(served("127.0.0.1", "DELETE", "/projects/app"), None);
    assert_eq!(served("8.8.8.8", "GET", "/dashboard"), None);
    assert_eq!(served("192.168.1.5", "GET", "/projects/app/reviews"), None);
    assert_eq!(served("100.64.0.1", "GET", "/dashboard"), Some(page()));
}

#[test]
fn a_run_its_next_pages_and_its_logs_open_from_a_reload_or_a_shared_address() {
    for path in [
        "/projects/app/orchestrations/run-1",
        "/projects/app/orchestrations/run-1/after/e0",
        "/projects/app/orchestrations/run-1/logs",
        "/projects/app/orchestrations/run-1/logs/implement.log",
        "/projects/app/orchestrations/run-1/logs/my%20log.log/after/500",
    ] {
        for method in ["GET", "HEAD"] {
            assert_eq!(
                served("127.0.0.1", method, path),
                Some(page()),
                "{method} {path}"
            );
        }
    }
    for path in [
        "/projects/app/orchestrations/run-1/extra",
        "/projects/app/orchestrations/run-1/after",
        "/projects/app/orchestrations/run-1/after/e0/extra",
        "/projects/app/orchestrations/run-1/logs/",
        "/projects/app/orchestrations/run-1/logs/f.log/after",
        "/projects/app/orchestrations/run-1/logs/f.log/before/1",
        "/projects/app/orchestrations/run-1/logs/f.log/after/1/extra",
        "/projects/app/orchestrations/../logs",
        "/projects/app/orchestrations/run-1/logs/..",
        "/projects/app/orchestrations//logs",
    ] {
        assert_eq!(served("127.0.0.1", "GET", path), None, "{path}");
    }
}
