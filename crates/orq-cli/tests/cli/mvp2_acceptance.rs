//! MVP2 acceptance: `orq run` end to end against a fixture repository, a bare remote, a fake
//! agent and a fake `gh`/`glab`. A run never merges, whatever the forge, the target or the ending.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use orq_test_support::{git, write_executable, write_ledger, FakeAgent, FakeProvider, LedgerEntry};

use crate::support::{
    commit, committing_agent, github, gitlab, path_with, printed, stderr, text, World, MR_URL,
    PR_URL,
};

const EXIT_BLOCKED: i32 = 30;
const EXIT_FAILED: i32 = 31;

const RUN_BRANCH: &str = "fix--COM-01";

/// A repository with `main` and `release` pushed, a pending COM-01, and a remote the review
/// stage can name.
fn world(tag: &str) -> World {
    let w = World::new("orq-accept", tag);
    let repo = w.repo.root();
    // `release` has a commit `main` lacks, so a run cut from the wrong branch can be told apart.
    git(repo, &["checkout", "--quiet", "-b", "release"]);
    commit(repo, "release only");
    git(repo, &["checkout", "--quiet", "main"]);
    push(&w, "release");
    std::fs::create_dir(w.base.join("bin")).unwrap();
    write_ledger(repo, &[LedgerEntry::new("COM-01", "pending")]);
    w
}

fn push(w: &World, branch: &str) {
    let remote = w.remote.display().to_string();
    git(w.repo.root(), &["push", "--quiet", &remote, branch]);
}

/// `path` for use between single quotes in a script, with any apostrophe in it closed, escaped and
/// reopened.
fn quoted(path: &Path) -> String {
    path.display().to_string().replace('\'', "'\\''")
}

/// `orq run` for COM-01 with `claude` standing for the fake agent and the provider's CLIs first
/// on PATH; `extra_bin` holds any further fake programs (a failing `cargo`, say).
fn run(
    w: &World,
    agent: &FakeAgent,
    provider: &FakeProvider,
    forge: &str,
    target: &str,
    extra: &[&str],
) -> Output {
    let bin = w.base.join("bin");
    // The session's environment is not the test's, so the path is written into the script.
    let script = format!("#!/bin/sh\nexec '{}' \"$@\"\n", quoted(agent.path()));
    write_executable(&bin.join("claude"), &script);
    w.orq(&path_with(&[bin, provider.bin_dir()]))
        .args(["run", "--repo"])
        .arg(w.repo.root())
        .args([
            "--feature",
            "COM-01",
            "--remote",
            "origin",
            "--target",
            target,
        ])
        .args(extra)
        .env("ORQ_FORGE", forge)
        .output()
        .unwrap()
}

/// The remote's branches, so a test can see what a run left there.
fn remote_branches(w: &World) -> Vec<String> {
    git(
        &w.remote,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    )
    .lines()
    .map(str::to_string)
    .collect()
}

fn remote_sha(w: &World, branch: &str) -> String {
    git(&w.remote, &["rev-parse", branch]).trim().to_string()
}

/// A run never merges: no provider call is a merge, and the target branches on the remote are
/// exactly where they were.
fn assert_nothing_merged(provider: &FakeProvider, w: &World, before: &(String, String)) {
    for call in provider.calls() {
        assert!(
            !call
                .args
                .iter()
                .any(|a| a == "merge" || a == "--auto" || a.contains("merge_when")),
            "a merge was invoked: {call:?}"
        );
    }
    assert_eq!(&remote_sha(w, "main"), &before.0, "main moved");
    assert_eq!(&remote_sha(w, "release"), &before.1, "release moved");
}

/// The pushed run branch was cut from `target`: it carries the `release`-only commit exactly
/// when the target is `release`.
fn assert_cut_from(w: &World, before: &(String, String), target: &str) {
    let on_branch = Command::new("git")
        .arg("-C")
        .arg(&w.remote)
        .args(["merge-base", "--is-ancestor", &before.1, RUN_BRANCH])
        .status()
        .unwrap()
        .success();
    assert_eq!(
        on_branch,
        target == "release",
        "the run branch was cut from the wrong base for {target}"
    );
}

/// The CI stage really ran: some `api` call asked about the commit the run pushed.
fn assert_ci_asked_about_the_pushed_commit(provider: &FakeProvider, w: &World) {
    let head = remote_sha(w, RUN_BRANCH);
    assert!(
        provider
            .calls()
            .iter()
            .any(|c| c.args.first().is_some_and(|a| a == "api")
                && c.args.iter().any(|a| a.contains(&head))),
        "no CI request named {head}: {:?}",
        provider.calls()
    );
}

fn targets(w: &World) -> (String, String) {
    (remote_sha(w, "main"), remote_sha(w, "release"))
}

/// The value following `flag` in the one provider call whose first two words are `verb`.
fn flag_of(provider: &FakeProvider, verb: [&str; 2], flag: &str) -> String {
    let call = provider
        .calls()
        .into_iter()
        .find(|c| c.args.len() > 1 && c.args[0] == verb[0] && c.args[1] == verb[1])
        .unwrap_or_else(|| panic!("no {verb:?} call"));
    let at = call
        .args
        .iter()
        .position(|a| a == flag)
        .unwrap_or_else(|| panic!("no {flag} in {call:?}"));
    call.args[at + 1].clone()
}

#[test]
fn a_github_run_against_main_and_against_another_branch_opens_a_pull_request_into_that_branch() {
    for target in ["main", "release"] {
        let w = world(&format!("gh-{target}"));
        let before = targets(&w);
        let provider = github().build();

        let output = run(
            &w,
            &committing_agent(),
            &provider,
            "gh",
            target,
            &["--no-ci-check"],
        );

        assert_eq!(output.status.code(), Some(0), "{}", printed(&output));
        assert!(
            text(&output.stdout).contains("state: review_ready"),
            "{}",
            text(&output.stdout)
        );
        assert!(
            text(&output.stdout).contains(&format!("review: {PR_URL}")),
            "{}",
            text(&output.stdout)
        );
        assert_eq!(flag_of(&provider, ["pr", "create"], "--base"), target);
        assert_eq!(flag_of(&provider, ["pr", "create"], "--head"), RUN_BRANCH);
        assert!(
            remote_branches(&w).contains(&RUN_BRANCH.to_string()),
            "the run branch was pushed"
        );
        assert_cut_from(&w, &before, target);
        assert_nothing_merged(&provider, &w, &before);
    }
}

#[test]
fn a_gitlab_run_against_main_and_against_another_branch_opens_a_merge_request_into_that_branch() {
    for target in ["main", "release"] {
        let w = world(&format!("gl-{target}"));
        let before = targets(&w);
        let provider = gitlab().build();

        let output = run(
            &w,
            &committing_agent(),
            &provider,
            "glab",
            target,
            &["--no-ci-check"],
        );

        assert_eq!(output.status.code(), Some(0), "{}", printed(&output));
        assert!(
            text(&output.stdout).contains("state: review_ready"),
            "{}",
            text(&output.stdout)
        );
        assert!(
            text(&output.stdout).contains(&format!("review: {MR_URL}")),
            "{}",
            text(&output.stdout)
        );
        assert_eq!(
            flag_of(&provider, ["mr", "create"], "--target-branch"),
            target
        );
        assert_eq!(
            flag_of(&provider, ["mr", "create"], "--source-branch"),
            RUN_BRANCH
        );
        assert!(
            remote_branches(&w).contains(&RUN_BRANCH.to_string()),
            "the run branch was pushed"
        );
        assert_cut_from(&w, &before, target);
        assert_nothing_merged(&provider, &w, &before);
    }
}

#[test]
fn a_green_ci_on_github_still_ends_at_review_ready_without_a_merge() {
    let w = world("gh-green");
    let before = targets(&w);
    let green = "{\"total_count\":1,\"check_runs\":[{\"name\":\"test\",\"status\":\"completed\",\"conclusion\":\"success\"}]}\n";
    let provider = github()
        .reply_once(&["api"], green)
        .reply(
            &["api"],
            "{\"state\":\"success\",\"total_count\":0,\"statuses\":[]}\n",
        )
        .build();

    let output = run(&w, &committing_agent(), &provider, "gh", "main", &[]);

    assert_eq!(output.status.code(), Some(0), "{}", printed(&output));
    assert!(
        text(&output.stdout).contains("state: review_ready"),
        "{}",
        text(&output.stdout)
    );
    assert_ci_asked_about_the_pushed_commit(&provider, &w);
    assert_nothing_merged(&provider, &w, &before);
}

/// A `glab` ahead of the fake on PATH that answers a pipeline query for whatever commit the run
/// pushed (the test cannot know that sha beforehand) and logs the query; every other call goes
/// to the fake provider.
fn gitlab_with_pipeline(w: &World, provider: &FakeProvider, status: &str) -> PathBuf {
    let log = w.base.join("ci.log");
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\n  api)\n    echo \"$*\" >> '{log}'\n    sha=$(git -C '{remote}' rev-parse {RUN_BRANCH})\n    printf '[{{\"id\":4,\"sha\":\"%s\",\"status\":\"{status}\"}}]\\n' \"$sha\" ;;\n  *) exec '{fake}' \"$@\" ;;\nesac\n",
        log = quoted(&log),
        remote = quoted(&w.remote),
        fake = quoted(&provider.glab()),
    );
    write_executable(&w.base.join("bin/glab"), &script);
    log
}

#[test]
fn a_green_pipeline_on_gitlab_ends_at_review_ready_and_a_red_one_fails_the_run() {
    for (status, code, state) in [
        ("success", 0, "review_ready"),
        ("failed", EXIT_FAILED, "failed"),
    ] {
        let w = world(&format!("gl-ci-{status}"));
        let before = targets(&w);
        let provider = gitlab().build();
        let log = gitlab_with_pipeline(&w, &provider, status);

        let output = run(&w, &committing_agent(), &provider, "glab", "main", &[]);

        assert_eq!(output.status.code(), Some(code), "{}", printed(&output));
        assert!(
            text(&output.stdout).contains(&format!("state: {state}")),
            "{}",
            text(&output.stdout)
        );
        assert!(
            text(&output.stdout).contains(&format!("review: {MR_URL}")),
            "{}",
            text(&output.stdout)
        );
        let asked = std::fs::read_to_string(log).unwrap_or_default();
        assert!(
            asked.contains(&format!("pipelines?sha={}", remote_sha(&w, RUN_BRANCH))),
            "no pipeline query for the pushed commit: {asked}"
        );
        assert_nothing_merged(&provider, &w, &before);
    }
}

/// A stopped run leaves a review nowhere: nothing but the base is on the remote, no pull request
/// was asked for, and nothing merged.
fn assert_stopped_before_any_review(provider: &FakeProvider, w: &World, before: &(String, String)) {
    assert!(
        !remote_branches(w).contains(&RUN_BRANCH.to_string()),
        "nothing was pushed"
    );
    assert!(
        !provider
            .calls()
            .iter()
            .any(|c| c.args.first().is_some_and(|a| a == "pr" || a == "mr")),
        "no review was requested: {:?}",
        provider.calls()
    );
    assert_nothing_merged(provider, w, before);
}

#[test]
fn an_agent_that_commits_nothing_stops_the_run_for_both_forges() {
    for (forge, provider) in [("gh", github().build()), ("glab", gitlab().build())] {
        let w = world(&format!("nocommit-{forge}"));
        let before = targets(&w);
        let agent = FakeAgent::builder()
            .write_file("notes.txt", "wip\n")
            .build();

        let output = run(&w, &agent, &provider, forge, "main", &["--no-ci-check"]);

        assert_eq!(
            output.status.code(),
            Some(EXIT_BLOCKED),
            "{}",
            printed(&output)
        );
        assert!(
            text(&output.stdout).contains("state: blocked"),
            "{}",
            text(&output.stdout)
        );
        assert_stopped_before_any_review(&provider, &w, &before);
    }
}

#[test]
fn an_agent_that_leaves_the_worktree_dirty_stops_the_run_for_both_forges() {
    for (forge, provider) in [("gh", github().build()), ("glab", gitlab().build())] {
        let w = world(&format!("dirty-{forge}"));
        let before = targets(&w);
        let agent = FakeAgent::builder()
            .write_file("feature.txt", "done\n")
            .commit("feat: add the feature")
            .write_file("scratch.txt", "left behind\n")
            .build();

        let output = run(&w, &agent, &provider, forge, "main", &["--no-ci-check"]);

        assert_eq!(
            output.status.code(),
            Some(EXIT_BLOCKED),
            "{}",
            printed(&output)
        );
        assert!(
            text(&output.stdout).contains("state: blocked"),
            "{}",
            text(&output.stdout)
        );
        assert_stopped_before_any_review(&provider, &w, &before);
        assert_eq!(
            git(w.repo.root(), &["worktree", "list"]).lines().count(),
            2,
            "the worktree is kept"
        );
    }
}

#[test]
fn a_red_gate_stops_the_run_before_anything_is_pushed_for_both_forges() {
    for (forge, provider) in [("gh", github().build()), ("glab", gitlab().build())] {
        let w = world(&format!("redgate-{forge}"));
        // A Rust project is gated by `cargo test`, and this `cargo` fails.
        std::fs::write(
            w.repo.root().join("Cargo.toml"),
            "[workspace]\nmembers = []\n",
        )
        .unwrap();
        git(w.repo.root(), &["add", "Cargo.toml"]);
        commit(w.repo.root(), "add a manifest");
        push(&w, "main");
        let before = targets(&w);
        write_executable(
            &w.base.join("bin/cargo"),
            "#!/bin/sh\necho 'test result: FAILED' >&2\nexit 101\n",
        );

        let output = run(
            &w,
            &committing_agent(),
            &provider,
            forge,
            "main",
            &["--no-ci-check"],
        );

        assert_eq!(
            output.status.code(),
            Some(EXIT_FAILED),
            "{}",
            printed(&output)
        );
        assert!(
            text(&output.stdout).contains("state: failed"),
            "{}",
            text(&output.stdout)
        );
        assert!(stderr(&output).contains("gate"), "{}", stderr(&output));
        assert_stopped_before_any_review(&provider, &w, &before);
    }
}

#[test]
fn a_red_ci_fails_the_run_but_reports_the_review_and_merges_nothing_on_github() {
    let w = world("redci");
    let before = targets(&w);
    let red = "{\"total_count\":1,\"check_runs\":[{\"name\":\"test\",\"status\":\"completed\",\"conclusion\":\"failure\"}]}\n";
    let provider = github().reply(&["api"], red).build();

    let output = run(&w, &committing_agent(), &provider, "gh", "main", &[]);

    assert_eq!(
        output.status.code(),
        Some(EXIT_FAILED),
        "{}",
        printed(&output)
    );
    assert!(
        text(&output.stdout).contains("state: failed"),
        "{}",
        text(&output.stdout)
    );
    assert!(
        text(&output.stdout).contains(&format!("review: {PR_URL}")),
        "{}",
        text(&output.stdout)
    );
    assert_ci_asked_about_the_pushed_commit(&provider, &w);
    assert_nothing_merged(&provider, &w, &before);
}
