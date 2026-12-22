//! `orq serve --passkey-host <name> --no-loopback-token`: with passkey sign-in on, the token no
//! longer opens the API even on a direct local connection.

use std::fs;
use std::path::Path;

use crate::orq_serve::{announced, fresh_repo, get, plain_serve, Running, WAIT};
use crate::support::stderr;

const HOST: &str = "box.tail1234.ts.net";

fn start(root: &Path, repo: &Path, extra: &[&str]) -> Running {
    let mut command = plain_serve(root, repo);
    command.args(extra);
    let (running, lines) = announced(command);
    // The guidance lines follow the address; the token exists before the address is printed.
    for _ in 0..3 {
        let _ = lines.recv_timeout(WAIT);
    }
    running
}

fn api_status(addr: &str, token: &str) -> String {
    let reply = get(addr, "/api/reviews", Some(token));
    reply.lines().next().unwrap_or("").to_string()
}

fn token(root: &Path) -> String {
    fs::read_to_string(root.join("config/orq/remote-token"))
        .unwrap()
        .trim()
        .to_string()
}

#[test]
fn the_token_keeps_working_on_a_direct_local_connection_unless_the_flag_switches_it_off() {
    let (root, repo) = fresh_repo("orq-loopback-token", "flag");
    let on = start(&root, &repo, &["--passkey-host", HOST]);
    assert!(api_status(&on.addr, &token(&root)).contains("200"));
    drop(on);
    let off = start(
        &root,
        &repo,
        &["--passkey-host", HOST, "--no-loopback-token"],
    );
    assert!(api_status(&off.addr, &token(&root)).contains("401"));
}

#[test]
fn the_flag_means_nothing_without_a_passkey_host_and_is_refused() {
    let (root, repo) = fresh_repo("orq-loopback-token", "alone");
    let out = plain_serve(&root, &repo)
        .arg("--no-loopback-token")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = stderr(&out);
    assert!(stderr.contains("--passkey-host"), "{stderr}");
}
