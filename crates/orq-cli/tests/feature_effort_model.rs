//! A feature's own `effort` and `model` for the implementer: set with `orq feature add/edit`, checked
//! against the implementer harness, and used by the run unless the run names its own.

use std::path::{Path, PathBuf};
use std::process::Output;

use orq_test_support::{write_ledger, GitFixture, LedgerEntry};

/// A config home whose implementer profile is claude's opus at thinking medium.
fn config_home(tag: &str) -> PathBuf {
    let home = orq_test_support::process_temp_dir()
        .join(format!("orq-effort-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("orq")).unwrap();
    std::fs::write(
        home.join("orq/config.toml"),
        "[models.opus]\nharness = \"claude\"\nmodel = \"opus\"\nthinking = \"medium\"\n\n[roles]\nimplementer = \"opus\"\n",
    )
    .unwrap();
    home
}

fn feature(repo: &Path, home: &Path, verb: &str, args: &[&str]) -> Output {
    orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["feature", verb, "--repo"])
        .arg(repo)
        .args(args)
        .env("XDG_CONFIG_HOME", home)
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
fn add_writes_the_effort_and_model_given() {
    let repo = GitFixture::new();
    let home = config_home("add");

    let out = feature(
        repo.root(),
        &home,
        "add",
        &["--name", "hard", "--effort", "high", "--model", "sonnet"],
    );

    assert!(out.status.success(), "{}", stderr(&out));
    let entry = &ledger(repo.root())[0];
    assert_eq!(entry["effort"], "high");
    assert_eq!(entry["model"], "sonnet");
    let printed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(printed["effort"], "high");
    assert_eq!(printed["model"], "sonnet");
}
