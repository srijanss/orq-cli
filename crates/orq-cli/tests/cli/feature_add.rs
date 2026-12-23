use std::path::Path;
use std::process::Output;

use orq_test_support::{write_ledger, write_ledger_bytes, GitFixture, LedgerEntry};

use crate::support::{ledger, ledger_text, stderr};

fn add(repo: &Path, args: &[&str]) -> Output {
    orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["feature", "add", "--repo"])
        .arg(repo)
        .args(args)
        .env_remove("TDD_FEATURES_PATH")
        .output()
        .unwrap()
}

#[test]
fn a_name_alone_creates_a_minimal_draft_and_prints_it() {
    let repo = GitFixture::new();

    let out = add(repo.root(), &["--name", "alpha"]);

    assert!(out.status.success(), "{}", stderr(&out));
    let entry: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(entry["name"], "alpha");
    assert_eq!(entry["status"], "draft");
    let file = ledger(repo.root());
    assert_eq!(
        file,
        serde_json::json!([{"featureName": "alpha", "status": "draft"}])
    );
}

#[test]
fn every_flag_is_written_and_unset_flags_stay_omitted() {
    let repo = GitFixture::new();
    write_ledger(repo.root(), &[LedgerEntry::new("base", "completed")]);

    let out = add(
        repo.root(),
        &[
            "--name",
            "beta",
            "--description",
            "does things",
            "--depends-on",
            "base",
            "--parallelizable",
            "yes",
            "--test-file",
            "tests/beta.rs",
            "--target-file",
            "src/a.rs",
            "--target-file",
            "src/b.rs",
        ],
    );

    assert!(out.status.success(), "{}", stderr(&out));
    let file = ledger(repo.root());
    let beta = &file[1];
    assert_eq!(beta["featureName"], "beta");
    assert_eq!(beta["description"], "does things");
    assert_eq!(beta["dependsOn"], serde_json::json!(["base"]));
    assert_eq!(beta["parallelizable"], true);
    assert_eq!(beta["testFile"], "tests/beta.rs");
    assert_eq!(
        beta["targetFiles"],
        serde_json::json!(["src/a.rs", "src/b.rs"])
    );
    assert_eq!(beta["status"], "draft");

    let out = add(repo.root(), &["--name", "gamma", "--parallelizable", "no"]);
    assert!(out.status.success());
    let file = ledger(repo.root());
    assert_eq!(
        file[2],
        serde_json::json!({"featureName": "gamma", "status": "draft", "parallelizable": false})
    );
}

#[test]
fn validation_errors_exit_non_zero_and_leave_the_file_unchanged() {
    let repo = GitFixture::new();
    write_ledger(repo.root(), &[LedgerEntry::new("a", "draft")]);
    let before = ledger_text(repo.root());

    for (args, needle) in [
        (vec!["--name", "a"], "repeated"),
        (vec!["--name", "b", "--depends-on", "ghost"], "ghost"),
        (vec!["--name", "b", "--depends-on", "b"], "itself"),
        (vec!["--name", "  "], "a space at position 1"),
        (
            vec!["--name", "b", "--parallelizable", "maybe"],
            "parallelizable",
        ),
        (vec!["--description", "no name"], "--name"),
    ] {
        let out = add(repo.root(), &args);
        assert!(!out.status.success(), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        let stderr = stderr(&out);
        assert!(stderr.contains(needle), "{args:?}: {stderr}");
        assert_eq!(ledger_text(repo.root()), before, "{args:?}");
    }
}

#[test]
fn a_malformed_ledger_is_never_written() {
    let repo = GitFixture::new();
    write_ledger_bytes(repo.root(), b"{\"not\":\"an array\"}");

    let out = add(repo.root(), &["--name", "x"]);

    assert!(!out.status.success());
    assert_eq!(ledger_text(repo.root()), "{\"not\":\"an array\"}");
}

#[test]
fn a_refused_name_says_which_character_and_where_as_the_web_does() {
    let repo = GitFixture::new();
    write_ledger(repo.root(), &[LedgerEntry::new("a", "draft")]);
    let before = ledger_text(repo.root());

    for name in ["a\u{2014}b", "my feature", "a\u{200b}b", ".x", ""] {
        let out = add(repo.root(), &["--name", name]);
        assert!(!out.status.success(), "{name:?}");
        let stderr = stderr(&out);
        let problem = orq_features::feature_name_problem(name).unwrap();
        assert!(stderr.contains(&problem), "{name:?}: {stderr}");
        assert_eq!(ledger_text(repo.root()), before, "{name:?}");
    }
}
