//! A review whose MR branch was pushed to after orq's review is stale, and still shows its MR link
//! with what changed since the review. When the refresher finds the review stale, it fetches the run
//! branch once into the project repository (fetch only, never a checkout) and works out how the
//! provider's head relates to the reviewed head; the comparison is kept for that head, so the page
//! runs no git. Each test drives the look's follow-up as `orq serve` does, against a temporary
//! project cloned from a bare origin, with a second clone standing for the person who pushed.

use std::path::{Path, PathBuf};
use std::process::Command;

use orq_core::remote_inbox::{handle, RemoteConfig, Request};
use orq_core::review_lifecycle::{Observation, ProviderState, ReviewLifecycle};
use orq_core::storage::StorageRoots;
use orq_core::store::Store;
use orq_orchestrator::{RunRecord, RunStore};
use orq_remote::projects::StoreProjects;
use serde_json::{json, Value};

const RUN: &str = "run-1";
const BRANCH: &str = "orq/run-1";
const URL: &str = "https://gitlab.example/o/r/-/merge_requests/972";

struct Setup {
    roots: StorageRoots,
    scan: PathBuf,
    /// The project's main checkout, where orq ran and reviewed the branch.
    repo: PathBuf,
    /// The bare repository the project pushes to.
    origin: PathBuf,
    /// Another clone of `origin`: the person who pushes to the MR branch after the review.
    person: PathBuf,
    /// The head orq reviewed.
    reviewed: String,
}

/// A project `alpha` with `models.py` on `main`, and the run branch with one reviewed commit that
/// changes its second line, pushed to origin. The person's clone has the branch checked out.
fn setup(label: &str) -> Setup {
    let base = orq_test_support::process_temp_dir()
        .join(format!("orq-stale-change-{}-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let roots = StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    let origin = base.join("origin.git");
    git(
        &base,
        &[
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            origin.to_str().unwrap(),
        ],
    );
    let scan = base.join("code");
    std::fs::create_dir_all(&scan).unwrap();
    git(&scan, &["clone", "-q", origin.to_str().unwrap(), "alpha"]);
    let repo = std::fs::canonicalize(scan.join("alpha")).unwrap();
    git(&repo, &["checkout", "-q", "-b", "main"]);
    std::fs::write(repo.join("models.py"), "a\nb\nc\n").unwrap();
    git(&repo, &["add", "models.py"]);
    git(&repo, &["commit", "-q", "-m", "start"]);
    git(&repo, &["push", "-q", "origin", "main"]);
    git(&repo, &["checkout", "-q", "-b", BRANCH]);
    std::fs::write(repo.join("models.py"), "a\nb-branch\nc\n").unwrap();
    git(&repo, &["commit", "-q", "-am", "the reviewed change"]);
    git(&repo, &["push", "-q", "origin", BRANCH]);
    let reviewed = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["checkout", "-q", "main"]);
    let person = base.join("person");
    git(
        &base,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            person.to_str().unwrap(),
        ],
    );
    git(&person, &["checkout", "-q", BRANCH]);
    let store = RunStore::new(&roots.state);
    store
        .create(&RunRecord {
            delivery: Default::default(),
            run_id: RUN.into(),
            project_id: orq_git::project_id(&orq_git::resolve_project(&repo).unwrap()),
            feature_id: "F".into(),
            remote: "origin".into(),
            provider: "gitlab".into(),
            target_branch: "main".into(),
            base_sha: git(&repo, &["rev-parse", "main"]),
            branch: BRANCH.into(),
            worktree: repo.join(".claude/worktrees").join(RUN),
            repository: String::new(),
            profiles: Default::default(),
        })
        .unwrap();
    let body = serde_json::to_vec(&json!({"status": "current", "summary": {"files_changed": 1, "added": 1, "deleted": 0}, "files": [], "tests": {"status": "passed", "commands": []}, "risks": [], "rounds": [], "gaps": []})).unwrap();
    Store::open(&roots.database())
        .unwrap()
        .save_review(&roots.data, RUN, "alpha", "F", &reviewed, &body)
        .unwrap();
    Setup {
        roots,
        scan,
        repo,
        origin,
        person,
        reviewed,
    }
}

/// `main` moves on in the project, changing `models.py`'s second line `to`, and is pushed.
fn main_moves(s: &Setup, line: &str, file: &str) {
    git(&s.repo, &["checkout", "-q", "main"]);
    let text = if file == "models.py" {
        format!("a\n{line}\nc\n")
    } else {
        format!("{line}\n")
    };
    std::fs::write(s.repo.join(file), text).unwrap();
    git(&s.repo, &["add", file]);
    git(&s.repo, &["commit", "-q", "-m", &format!("main: {line}")]);
    git(&s.repo, &["push", "-q", "origin", "main"]);
}

/// The person merges origin's `main` into the branch, resolving a conflict in `models.py` with
/// `resolution` as its second line when there is one, and pushes. The new head.
fn person_merges_main(s: &Setup, resolution: &str) -> String {
    git(&s.person, &["fetch", "-q", "origin"]);
    let merged = Command::new("git")
        .args([
            "-c",
            "user.name=p",
            "-c",
            "user.email=p@p",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(["merge", "-q", "--no-edit", "origin/main"])
        .current_dir(&s.person)
        .output()
        .unwrap();
    if !merged.status.success() {
        std::fs::write(s.person.join("models.py"), format!("a\n{resolution}\nc\n")).unwrap();
        git(&s.person, &["add", "models.py"]);
        git(&s.person, &["commit", "-q", "--no-edit"]);
    }
    git(&s.person, &["push", "-q", "origin", BRANCH]);
    git(&s.person, &["rev-parse", "HEAD"])
}

/// The person commits `file` with `subject` on the branch and pushes. The new head.
fn person_commits(s: &Setup, file: &str, subject: &str) -> String {
    std::fs::write(s.person.join(file), format!("{subject}\n")).unwrap();
    git(&s.person, &["add", file]);
    git(&s.person, &["commit", "-q", "-m", subject]);
    git(&s.person, &["push", "-q", "origin", BRANCH]);
    git(&s.person, &["rev-parse", "HEAD"])
}

/// What the store keeps as the review's last error.
fn last_error(s: &Setup) -> Option<String> {
    Store::open(&s.roots.database())
        .unwrap()
        .lifecycles_for_run(RUN)
        .unwrap()
        .pop()
        .unwrap()
        .last_error
}

/// Whether the project repository has `sha`.
fn has(s: &Setup, sha: &str) -> bool {
    Command::new("git")
        .args(["cat-file", "-e", &format!("{sha}^{{commit}}")])
        .current_dir(&s.repo)
        .status()
        .unwrap()
        .success()
}

/// The refresher's look found the provider showing `head`: the review is stale at it.
fn provider_shows(s: &Setup, head: &str) {
    let seen =
        ReviewLifecycle::associate("gitlab", "972", URL, &s.reviewed).apply(Ok(Observation {
            state: ProviderState::Open,
            head_sha: head.into(),
        }));
    assert!(seen.stale);
    Store::open(&s.roots.database())
        .unwrap()
        .save_lifecycle(RUN, &seen)
        .unwrap();
}

/// What `orq serve` does once a look at the run's review saved what it showed.
fn looked_at(s: &Setup) {
    StoreProjects::new(s.roots.clone(), s.scan.clone()).review_looked_at(RUN);
}

fn get(s: &Setup, path: &str) -> Value {
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let request = Request {
        method: "GET",
        path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let r = handle(&s.roots, &config, "alpha", "alpha", &request);
    assert_eq!(r.status, 200, "{}", r.body);
    r.body
}

/// The run's detail and its list row.
fn both(s: &Setup) -> (Value, Value) {
    let detail = get(s, &format!("/api/reviews/{RUN}"));
    let list = get(s, "/api/reviews");
    let row = list["reviews"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["run_id"] == RUN)
        .cloned()
        .unwrap_or_else(|| panic!("{list}"));
    (detail, row)
}

/// Runs git in `dir` and gives back what it printed, trimmed.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// The comparison the detail shows, which the list row shows too.
fn change(s: &Setup) -> Value {
    let (detail, row) = both(s);
    assert_eq!(
        detail["change_since_review"], row["change_since_review"],
        "{detail} {row}"
    );
    detail["change_since_review"].clone()
}

#[test]
fn a_clean_merge_of_the_target_has_no_conflict_changes() {
    let s = setup("clean-merge");
    main_moves(&s, "unrelated", "other.txt");
    let head = person_merges_main(&s, "unused");
    provider_shows(&s, &head);
    looked_at(&s);
    let change = change(&s);
    assert_eq!(change["kind"], "merge", "{change}");
    assert_eq!(change["summary"], "Updated with main (merge)", "{change}");
    assert_eq!(change["files"], json!([]), "{change}");
}

#[test]
fn a_merge_of_the_target_with_a_conflict_resolution_keeps_the_link_and_lists_the_resolved_file() {
    let s = setup("merge-conflict");
    main_moves(&s, "b-main", "models.py");
    let head = person_merges_main(&s, "b-both");
    provider_shows(&s, &head);
    looked_at(&s);
    let (detail, row) = both(&s);
    for body in [&detail, &row] {
        assert_eq!(
            (&body["freshness"], &body["link_allowed"], &body["link"]),
            (&json!("stale"), &json!(true), &json!(URL)),
            "{body}"
        );
        let change = &body["change_since_review"];
        assert_eq!(change["kind"], "merge", "{body}");
        assert_eq!(change["summary"], "Updated with main (merge)", "{body}");
        assert_eq!(
            change["files"],
            json!([{"path": "models.py", "added": 1, "removed": 5}]),
            "{body}"
        );
    }
}

#[test]
fn a_head_that_reaches_the_reviewed_commit_only_through_a_merges_second_parent_is_unknown_not_counted(
) {
    let s = setup("second-parent");
    main_moves(&s, "from main", "main-only.txt");
    // The person starts from main and merges the reviewed branch into it: the reviewed commit is the
    // merge's second parent, and main's own commit sits on the first-parent path.
    git(&s.person, &["fetch", "-q", "origin"]);
    git(&s.person, &["checkout", "-q", "-b", "other", "origin/main"]);
    git(
        &s.person,
        &["merge", "-q", "--no-edit", &format!("origin/{BRANCH}")],
    );
    git(
        &s.person,
        &["push", "-q", "origin", &format!("HEAD:{BRANCH}")],
    );
    let head = git(&s.person, &["rev-parse", "HEAD"]);
    provider_shows(&s, &head);
    looked_at(&s);
    let change = change(&s);
    assert_eq!(
        (&change["kind"], &change["summary"]),
        (&json!("unknown"), &json!("Changed since review")),
        "main's commit is not a new commit of the branch: {change}"
    );
}

#[test]
fn two_new_commits_on_top_of_a_merge_of_the_target_are_counted_without_the_targets() {
    let s = setup("new-commits");
    main_moves(&s, "from main", "main-only.txt");
    person_merges_main(&s, "unused");
    person_commits(&s, "one.txt", "first change after review");
    let head = person_commits(&s, "two.txt", "second change after review");
    provider_shows(&s, &head);
    looked_at(&s);
    let change = change(&s);
    assert_eq!(change["kind"], "commits", "{change}");
    assert_eq!(change["summary"], "2 new commits since review", "{change}");
    assert_eq!(
        change["commits"],
        json!(["second change after review", "first change after review"]),
        "{change}"
    );
    assert_eq!(
        change["files_changed"], 2,
        "main-only.txt came with the target: {change}"
    );
}

#[test]
fn a_force_push_is_a_rewritten_branch() {
    let s = setup("force-push");
    git(&s.person, &["reset", "-q", "--hard", "origin/main"]);
    std::fs::write(s.person.join("models.py"), "a\nb-again\nc\n").unwrap();
    git(&s.person, &["commit", "-q", "-am", "start over"]);
    git(&s.person, &["push", "-q", "--force", "origin", BRANCH]);
    let head = git(&s.person, &["rev-parse", "HEAD"]);
    provider_shows(&s, &head);
    looked_at(&s);
    let change = change(&s);
    assert_eq!(change["kind"], "rewritten", "{change}");
    assert_eq!(
        change["summary"], "Branch rewritten since review (force push)",
        "{change}"
    );
}

#[test]
fn a_head_missing_locally_is_fetched_once_without_a_checkout_and_not_again_for_the_same_head() {
    let s = setup("fetch-once");
    let head = person_commits(&s, "one.txt", "after review");
    assert!(
        !has(&s, &head),
        "the project repository has not seen it yet"
    );
    provider_shows(&s, &head);
    looked_at(&s);
    assert!(has(&s, &head), "the run branch was fetched");
    assert_eq!(change(&s)["summary"], "1 new commit since review");
    assert_eq!(git(&s.repo, &["branch", "--show-current"]), "main");
    assert_eq!(
        std::fs::read_to_string(s.repo.join("models.py")).unwrap(),
        "a\nb\nc\n",
        "nothing is checked out"
    );
    assert_eq!(last_error(&s), None);
    std::fs::rename(&s.origin, s.origin.with_extension("gone")).unwrap();
    looked_at(&s);
    assert_eq!(
        last_error(&s),
        None,
        "a second look at the same head fetches nothing"
    );
    assert_eq!(change(&s)["kind"], "commits");
}

#[test]
fn a_fetch_that_fails_leaves_it_unknown_notes_the_error_and_keeps_the_link() {
    let s = setup("fetch-fails");
    let head = person_commits(&s, "one.txt", "after review");
    std::fs::rename(&s.origin, s.origin.with_extension("gone")).unwrap();
    provider_shows(&s, &head);
    looked_at(&s);
    let (detail, row) = both(&s);
    for body in [&detail, &row] {
        assert_eq!(
            (&body["freshness"], &body["link_allowed"], &body["link"]),
            (&json!("stale"), &json!(true), &json!(URL)),
            "{body}"
        );
        let change = &body["change_since_review"];
        assert_eq!(change["kind"], "unknown", "{body}");
        assert_eq!(change["summary"], "Changed since review", "{body}");
        assert_eq!(
            (&change["reviewed"], &change["head"]),
            (&json!(&s.reviewed[..7]), &json!(&head[..7])),
            "{body}"
        );
    }
    let error = last_error(&s).expect("the failed fetch is noted");
    assert!(error.contains("fetch"), "{error}");
}

#[test]
fn a_commit_subject_holding_a_token_is_redacted_and_a_long_one_is_cut() {
    let s = setup("redacted");
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    person_commits(&s, "one.txt", &format!("use {token} for the api"));
    let head = person_commits(&s, "two.txt", &"long ".repeat(40));
    provider_shows(&s, &head);
    looked_at(&s);
    let change = change(&s);
    let text = change.to_string();
    assert!(!text.contains(token), "token leaked: {text}");
    let subjects = change["commits"].as_array().unwrap();
    assert_eq!(subjects.len(), 2, "{change}");
    assert!(
        subjects[0].as_str().unwrap().chars().count() <= 100,
        "{change}"
    );
    assert!(
        subjects[1].as_str().unwrap().starts_with("use "),
        "{change}"
    );
}
