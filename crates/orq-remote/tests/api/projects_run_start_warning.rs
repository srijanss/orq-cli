//! A start the launcher has a warning about, such as the local target branch having commits its remote does
//! not, still starts, and the reply carries the warning so the page can show it. A start without one says nothing more.

use crate::support::{git_repo, plain_provider, send, setup_with_actions, write_ledger};

use std::path::Path;
use std::sync::Arc;

use orq_remote::projects::{LaunchError, RunLauncher};
use serde_json::{json, Value};

const WARNING: &str = "main has 2 commits origin/main does not; the run starts from main with them, and its review carries them too";

struct Launcher {
    warning: Option<String>,
}

impl RunLauncher for Launcher {
    fn start(&self, _repo: &Path, _feature: &str) -> Result<String, LaunchError> {
        Ok("run-9".into())
    }

    fn start_warning(&self, _repo: &Path) -> Option<String> {
        self.warning.clone()
    }
}

fn start(label: &str, warning: Option<&str>) -> (u16, Value) {
    let s = setup_with_actions(label);
    write_ledger(&git_repo(&s.scan, "alpha"), &[("ready", "pending", &[])]);
    let launcher = Arc::new(Launcher {
        warning: warning.map(str::to_string),
    });
    let provider = plain_provider(&s).with_launcher(launcher);
    let path = "/api/projects/alpha/features/ready/runs";
    send(&s.roots, &provider, "POST", path, b"")
}

#[test]
fn a_start_with_a_warning_replies_with_the_run_and_the_warning() {
    assert_eq!(
        start("warn-start", Some(WARNING)),
        (202, json!({"run": "run-9", "warning": WARNING}))
    );
}

#[test]
fn a_start_without_a_warning_replies_with_the_run_alone() {
    assert_eq!(start("plain-start", None), (202, json!({"run": "run-9"})));
}

/// The warning is the launcher's own text, so a secret in it, such as a token in a remote's URL, is kept
/// from the web like any other; the branch names it is about stay readable.
#[test]
fn a_warning_never_shows_a_secret() {
    let (status, body) = start(
        "secret-warning",
        Some("origin/main is https://me:ghp_abcdefghijklmnopqrstuvwxyz0123@example.invalid/r"),
    );
    assert_eq!(status, 202);
    let shown = body["warning"].as_str().unwrap();
    assert!(!shown.contains("ghp_abc"), "{body}");
    assert!(shown.starts_with("origin/main is "), "{body}");
}
