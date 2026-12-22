use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use orq_test_support::{git, GitFixture};

use crate::support::{head_of, orq_in, stderr, text};

/// A home folder of its own for `orq`, without the user's settings or tokens.
pub(crate) struct Sandbox {
    pub(crate) home: PathBuf,
}

impl Sandbox {
    pub(crate) fn new(name: &str, tag: &str) -> Sandbox {
        let home = orq_test_support::process_temp_dir()
            .join(format!("{name}-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        Sandbox { home }
    }

    /// Writes orq's own `config.toml`.
    pub(crate) fn config(&self, text: &str) {
        let dir = self.home.join("config/orq");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.toml"), text).unwrap();
    }

    pub(crate) fn data(&self) -> PathBuf {
        self.home.join("data").join("orq")
    }

    pub(crate) fn report_dir(&self, run: &str, head: &str) -> PathBuf {
        self.data().join("runs").join(run).join("review").join(head)
    }

    pub(crate) fn command(&self, args: &[&str]) -> Command {
        let mut command = orq_in(&self.home);
        command
            .args(args)
            .env("HOME", &self.home)
            .env_remove("GITHUB_TOKEN");
        command
    }

    pub(crate) fn orq(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    pub(crate) fn build_command(
        &self,
        run: &str,
        repo: &Path,
        feature: &str,
        base: &str,
    ) -> Command {
        let mut command = self.command(&["review", "build", run, "--repo"]);
        command
            .arg(repo)
            .args(["--feature", feature, "--base", base]);
        command
    }

    pub(crate) fn build(
        &self,
        run: &str,
        repo: &Path,
        feature: &str,
        base: &str,
        extra: &[&str],
    ) -> Output {
        let mut command = self.build_command(run, repo, feature, base);
        command.args(extra).output().unwrap()
    }

    pub(crate) fn write_run_file(&self, run: &str, name: &str, body: &str) -> PathBuf {
        let dir = self.data().join("runs").join(run);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        path
    }
}

/// Commits everything in the repo and returns the new head.
pub(crate) fn commit(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    let identity = ["-c", "user.name=T", "-c", "user.email=t@example.invalid"];
    git(
        repo,
        &[&identity[..], &["commit", "--quiet", "-m", message]].concat(),
    );
    head_of(repo)
}

fn show(sandbox: &Sandbox, run: &str, extra: &[&str]) -> (bool, String, String) {
    let mut args = vec!["review", "show", run];
    args.extend_from_slice(extra);
    let output = sandbox.orq(&args);
    (
        output.status.success(),
        text(&output.stdout),
        stderr(&output),
    )
}

pub(crate) fn passing(head: &str) -> String {
    format!(
        r#"{{"schema_version":1,"head_sha":"{head}","commands":[{{"command":"cargo test","exit_code":0}}]}}"#
    )
}

#[test]
fn a_built_report_shows_the_final_commit_and_test_status_without_findings() {
    let sandbox = Sandbox::new("orq-review-cli", "full");
    let fixture = GitFixture::new();
    let base = head_of(fixture.root());
    std::fs::write(fixture.root().join("a.txt"), "one\ntwo\n").unwrap();
    let head = commit(fixture.root(), "add a");
    sandbox.write_run_file("run-1", "tests.json", &passing(&head));
    let review = sandbox.write_run_file("run-1", "review-input.json", &format!(r#"{{"schema_version":1,"head_sha":"{head}","rounds":[{{}},{{}}],"outcome":"approved"}}"#));

    let built = sandbox.build(
        "run-1",
        fixture.root(),
        "feat",
        &base,
        &["--review-input", review.to_str().unwrap()],
    );
    assert!(built.status.success(), "{}", stderr(&built));

    let (ok, text, err) = show(&sandbox, "run-1", &[]);
    assert!(ok, "{err}");
    assert!(text.contains(&head), "{text}");
    assert!(text.contains("Status: passed"), "{text}");
    assert!(text.contains("a.txt"), "{text}");
    assert!(text.contains("No findings are recorded"), "{text}");

    let (ok, json, _) = show(&sandbox, "run-1", &["--json"]);
    assert!(ok);
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value["head_sha"], head.as_str());
    assert_eq!(value["status"], "current");
    assert_eq!(value["risks"], serde_json::json!([]));
    assert!(sandbox
        .report_dir("run-1", &head)
        .join("review.md")
        .is_file());
}

#[test]
fn a_range_with_no_changes_reports_zero_files() {
    let sandbox = Sandbox::new("orq-review-cli", "empty");
    let fixture = GitFixture::new();
    let head = head_of(fixture.root());
    sandbox.write_run_file("run-2", "tests.json", &passing(&head));
    assert!(sandbox
        .build("run-2", fixture.root(), "feat", &head, &[])
        .status
        .success());
    let (_, json, _) = show(&sandbox, "run-2", &["--json"]);
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value["summary"]["files_changed"], 0);
}

#[test]
fn binary_and_renamed_files_are_reported_as_such() {
    let sandbox = Sandbox::new("orq-review-cli", "binren");
    let fixture = GitFixture::new();
    std::fs::write(
        fixture.root().join("old name.txt"),
        "line1\nline2\nline3\nline4\n",
    )
    .unwrap();
    let base = commit(fixture.root(), "seed");
    git(fixture.root(), &["mv", "old name.txt", "new name.txt"]);
    std::fs::write(
        fixture.root().join("blob.bin"),
        [0u8, 159, 146, 150, 0, 1, 2],
    )
    .unwrap();
    let head = commit(fixture.root(), "rename and binary");
    sandbox.write_run_file("run-3", "tests.json", &passing(&head));
    assert!(sandbox
        .build("run-3", fixture.root(), "feat", &base, &[])
        .status
        .success());
    let (_, text, _) = show(&sandbox, "run-3", &[]);
    assert!(
        text.contains("new name.txt (renamed from old name.txt)"),
        "{text}"
    );
    assert!(text.contains("blob.bin binary"), "{text}");
}

#[test]
fn missing_tests_and_malformed_review_output_make_an_incomplete_report() {
    let sandbox = Sandbox::new("orq-review-cli", "gaps");
    let fixture = GitFixture::new();
    let base = head_of(fixture.root());
    std::fs::write(fixture.root().join("a.txt"), "x\n").unwrap();
    commit(fixture.root(), "change");
    let review = sandbox.write_run_file("run-4", "review-input.json", "this is not json");
    let built = sandbox.build(
        "run-4",
        fixture.root(),
        "feat",
        &base,
        &["--review-input", review.to_str().unwrap()],
    );
    assert!(built.status.success(), "{}", stderr(&built));
    let (_, text, _) = show(&sandbox, "run-4", &[]);
    assert!(text.contains("State: incomplete"), "{text}");
    assert!(text.contains("Status: unknown"), "{text}");
    assert!(text.contains("Status: unavailable"), "{text}");
    assert!(text.contains("malformed"), "{text}");
}

#[test]
fn an_unknown_run_is_a_clear_error() {
    let sandbox = Sandbox::new("orq-review-cli", "unknown");
    let (ok, _, err) = show(&sandbox, "no-such-run", &[]);
    assert!(!ok);
    assert!(
        err.contains("no review report") && err.contains("no-such-run"),
        "{err}"
    );
}

#[test]
fn building_needs_no_provider_credentials_or_network() {
    let sandbox = Sandbox::new("orq-review-cli", "offline");
    let fixture = GitFixture::new();
    let head = head_of(fixture.root());
    let built = sandbox.build("run-5", fixture.root(), "feat", &head, &[]);
    assert!(built.status.success(), "{}", stderr(&built));
}
