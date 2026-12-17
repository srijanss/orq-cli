//! `orq feature add|edit --quick-fix yes|no`: sets the entry's `quickFix`, printed with the entry, written to
//! the ledger only when yes, and shown in the usage line.

use std::path::Path;
use std::process::Output;

use orq_test_support::GitFixture;

fn feature(repo: &Path, verb: &str, args: &[&str]) -> Output {
    orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["feature", verb, "--repo"])
        .arg(repo)
        .args(args)
        .env_remove("HERDR_ACTIVE_PANE_CWD")
        .env_remove("TDD_FEATURES_PATH")
        .output()
        .unwrap()
}

fn ledger(repo: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(repo.join(".tdd-features.json")).unwrap())
        .unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn add_and_edit_set_and_clear_the_quick_fix_flag() {
    let repo = GitFixture::new();

    let plain = feature(repo.root(), "add", &["--name", "plain"]);
    assert!(plain.status.success(), "{}", stderr(&plain));
    let printed: serde_json::Value = serde_json::from_slice(&plain.stdout).unwrap();
    assert!(printed.get("quickFix").is_none(), "{printed}");

    let added = feature(
        repo.root(),
        "add",
        &["--name", "small", "--quick-fix", "yes"],
    );
    assert!(added.status.success(), "{}", stderr(&added));
    let printed: serde_json::Value = serde_json::from_slice(&added.stdout).unwrap();
    assert_eq!(printed["quickFix"], true);
    assert_eq!(ledger(repo.root())[1]["quickFix"], true);

    let cleared = feature(
        repo.root(),
        "edit",
        &["--name", "small", "--quick-fix", "no"],
    );
    assert!(cleared.status.success(), "{}", stderr(&cleared));
    let printed: serde_json::Value = serde_json::from_slice(&cleared.stdout).unwrap();
    assert!(printed.get("quickFix").is_none(), "{printed}");
    assert!(ledger(repo.root())[1].get("quickFix").is_none());

    let set = feature(
        repo.root(),
        "edit",
        &["--name", "plain", "--quick-fix", "yes"],
    );
    assert!(set.status.success(), "{}", stderr(&set));
    assert_eq!(ledger(repo.root())[0]["quickFix"], true);

    let bad = feature(
        repo.root(),
        "edit",
        &["--name", "plain", "--quick-fix", "maybe"],
    );
    assert!(!bad.status.success());
    assert!(
        stderr(&bad).contains("--quick-fix must be yes or no, not \"maybe\""),
        "{}",
        stderr(&bad)
    );
}

#[test]
fn a_started_feature_refuses_a_changed_quick_fix_flag() {
    let repo = GitFixture::new();
    orq_test_support::write_ledger(
        repo.root(),
        &[orq_test_support::LedgerEntry::new("busy", "in_progress")],
    );

    let out = feature(
        repo.root(),
        "edit",
        &["--name", "busy", "--quick-fix", "yes"],
    );

    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("the quick-fix flag of busy can be changed only while it is a draft or pending, not in_progress"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn the_usage_line_shows_the_flag() {
    let out = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .output()
        .unwrap();
    assert!(
        stderr(&out).contains("[--quick-fix yes|no]"),
        "{}",
        stderr(&out)
    );
}
