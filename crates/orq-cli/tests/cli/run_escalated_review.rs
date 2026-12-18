//! A run whose implement session stopped because its review loop escalated has not failed: it
//! waits for a human to review again, accept or discard, with its worktree and feature as they are.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use orq_test_support::{write_ledger, FakeAgent, FakeProvider, GitFixture, LedgerEntry};

struct World {
    repo: GitFixture,
    _remote: PathBuf,
    state: PathBuf,
    config: PathBuf,
    ssh: PathBuf,
    bin: PathBuf,
    prompts: PathBuf,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn status_of(repo: &Path, name: &str) -> String {
    let ledger: serde_json::Value =
        serde_json::from_slice(&std::fs::read(repo.join(".tdd-features.json")).unwrap()).unwrap();
    let entry = ledger
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["featureName"] == name)
        .unwrap();
    entry["status"].as_str().unwrap().to_string()
}

/// A repository with a pushed `main` and a pending COM-01, and a `claude` that runs `agent`, then
/// leaves a review ledger whose one review reached round `round` with a high finding open, and
/// reports a problem in its finish marker, as a session does when its review loop ends early.
fn world(tag: &str, agent: &FakeAgent, round: Option<u32>) -> World {
    world_marking(tag, agent, round, "the review escalated after 3 rounds")
}

/// `world`, with a session that writes `marker_text` into its finish marker.
fn world_marking(tag: &str, agent: &FakeAgent, round: Option<u32>, marker_text: &str) -> World {
    world_finding(tag, agent, round, "high", marker_text)
}

/// `world_marking`, with the one open finding at `severity`.
fn world_finding(
    tag: &str,
    agent: &FakeAgent,
    round: Option<u32>,
    severity: &str,
    marker_text: &str,
) -> World {
    world_findings(tag, agent, round, &[("leak", severity, None)], marker_text)
}

/// `world_marking`, with these open findings: each its id, severity and category, if any.
fn world_findings(
    tag: &str,
    agent: &FakeAgent,
    round: Option<u32>,
    findings: &[(&str, &str, Option<&str>)],
    marker_text: &str,
) -> World {
    let recorded: Vec<String> = findings
        .iter()
        .map(|(id, severity, category)| {
            let category = category.map(|c| format!(",\"category\":\"{c}\"")).unwrap_or_default();
            format!("{{\"id\":\"{id}\",\"severity\":\"{severity}\",\"status\":\"open\",\"claim\":\"the token reaches the log\"{category}}}")
        })
        .collect();
    let live: Vec<String> = findings
        .iter()
        .map(|(id, severity, _)| {
            format!("{{\"id\":\"{id}\",\"severity\":\"{severity}\",\"status\":\"open\"}}")
        })
        .collect();
    let root = orq_test_support::process_temp_dir()
        .join(format!("orq-run-escalated-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("config/orq")).unwrap();
    std::fs::create_dir_all(root.join("state")).unwrap();
    std::fs::create_dir_all(root.join("bin")).unwrap();
    let repo = GitFixture::new();
    let remote = repo.add_bare_remote();
    git(repo.root(), &["branch", "-M", "main"]);
    git(repo.root(), &["push", "--quiet", "origin", "main"]);
    git(
        repo.root(),
        &[
            "remote",
            "set-url",
            "origin",
            &format!("forge.example:{}", remote.display()),
        ],
    );
    std::fs::create_dir_all(repo.root().join(".orq")).unwrap();
    std::fs::write(
        repo.root().join(".orq/run.toml"),
        "explain_failures = false\n",
    )
    .unwrap();
    let ssh = root.join("ssh");
    std::fs::write(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    write_ledger(repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    let ledger = match round {
        Some(round) => format!(
            concat!(
                "base=$(git rev-parse HEAD~1); head=$(git rev-parse HEAD)\n",
                "printf '{{\"review:%s\":[{{\"start\":\"%s\",\"head\":\"%s\",\"reviewer\":\"pi\",\"model\":\"m\",\"round\":{round},",
                "\"recordedAt\":\"2026-11-07T12:00:00+00:00\",\"findings\":[{recorded}]}}]}}' \"$base\" \"$base\" \"$head\" > .tdd-review-rounds.json\n",
                "printf '{{\"review:%s\":[{live}]}}' \"$base\" > .tdd-review-findings.json\n",
            ),
            round = round,
            recorded = recorded.join(","),
            live = live.join(",")
        ),
        None => String::new(),
    };
    let claude = root.join("bin/claude");
    std::fs::write(
        &claude,
        format!(
            concat!(
                "#!/bin/sh\n",
                "for a; do last=$a; done\n",
                "printf '%s\\n--\\n' \"$last\" >> '{prompts}'\n",
                "sed -i 's/\"pending\"/\"in_progress\"/' '{features}'\n",
                "'{agent}' \"$@\" || exit $?\n",
                "for a; do last=$a; done\n",
                "marker=$(printf '%s' \"$last\" | grep -o '/[^ `]*implement\\.done' | head -n 1)\n",
                "{ledger}",
                "printf '{marker_text}' > \"$marker\"\n",
            ),
            features = repo.root().join(".tdd-features.json").display(),
            prompts = root.join("prompts.log").display(),
            agent = agent.path().display(),
            ledger = ledger,
            marker_text = marker_text,
        ),
    )
    .unwrap();
    std::fs::set_permissions(&claude, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    World {
        repo,
        _remote: remote,
        state: root.join("state"),
        config: root.join("config"),
        ssh,
        bin: root.join("bin"),
        prompts: root.join("prompts.log"),
    }
}

fn run(w: &World) -> Output {
    orq(
        w,
        &[
            "run",
            "--repo",
            w.repo.root().to_str().unwrap(),
            "--feature",
            "COM-01",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
        ],
    )
}

fn orq(w: &World, args: &[&str]) -> Output {
    let provider = FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .build();
    orq_with(w, &provider, args)
}

/// `orq` with `provider` answering the forge's calls.
fn orq_with(w: &World, provider: &FakeProvider, args: &[&str]) -> Output {
    let mut dirs = vec![w.bin.clone(), provider.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(args)
        .env("XDG_CONFIG_HOME", &w.config)
        .env("XDG_STATE_HOME", &w.state)
        .env("ORQ_FORGE", "gh")
        .env("GIT_SSH_COMMAND", &w.ssh)
        .env("PATH", std::env::join_paths(dirs).unwrap())
        .env_remove("HERDR_ACTIVE_PANE_CWD")
        .env_remove("TDD_FEATURES_PATH")
        .output()
        .unwrap()
}

fn worktrees(repo: &Path) -> usize {
    git(repo, &["worktree", "list", "--porcelain"])
        .lines()
        .filter(|l| l.starts_with("worktree "))
        .count()
}

#[test]
fn a_session_whose_review_escalated_leaves_the_run_waiting_for_a_review_decision() {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world("escalated", &agent, Some(3));

    let output = run(&w);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(stdout.contains("state: needs_review"), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("the review escalated after 3 rounds with 1 finding open"),
        "{stderr}"
    );
    assert_ne!(
        output.status.code(),
        Some(0),
        "a run waiting on a human is not a success"
    );
    assert_eq!(
        status_of(w.repo.root(), "COM-01"),
        "in_progress",
        "the feature stays with the run"
    );
    assert_eq!(
        worktrees(w.repo.root()),
        2,
        "the worktree is kept for the decision"
    );
}

/// The review ledgers a session leaves are ignored, as a project ignores them.
fn ignore_review_ledgers(w: &World) {
    std::fs::create_dir_all(w.repo.root().join(".git/info")).unwrap();
    std::fs::write(
        w.repo.root().join(".git/info/exclude"),
        ".tdd-review-rounds.json\n.tdd-review-findings.json\n",
    )
    .unwrap();
}

/// The follow-ups the run's report says it drafted.
fn drafted_followups(stderr: &str) -> Vec<String> {
    stderr
        .lines()
        .find_map(|l| l.split("Follow-ups drafted: ").nth(1))
        .map(|list| list.split(", ").map(str::to_string).collect())
        .unwrap_or_default()
}

#[test]
fn an_attended_run_whose_review_escalated_with_only_a_medium_finding_drafts_it_and_carries_on() {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world_finding(
        "attended-medium",
        &agent,
        Some(3),
        "medium",
        "PROBLEM\\nthe review escalated after 3 rounds\\n",
    );
    ignore_review_ledgers(&w);

    let output = run(&w);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(
        !stdout.contains("state: needs_review"),
        "a medium finding is left for later: {stdout}\n{stderr}"
    );
    let drafted = drafted_followups(&stderr);
    assert!(
        matches!(&drafted[..], [one] if one.starts_with("review-followup-COM-01-leak-")),
        "{drafted:?}\n{stderr}"
    );
    assert_eq!(status_of(w.repo.root(), &drafted[0]), "draft");
    assert!(
        stderr.contains("review request"),
        "the run went on past its session: {stdout}\n{stderr}"
    );
}

#[test]
fn the_merge_request_of_a_run_whose_review_escalated_lists_the_follow_ups_it_drafted() {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world_finding(
        "mr-followups",
        &agent,
        Some(3),
        "medium",
        "PROBLEM\\nthe review escalated after 3 rounds\\n",
    );
    ignore_review_ledgers(&w);
    let provider = FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .reply(&["pr", "create"], "https://github.example/o/r/pull/7\n")
        .build();

    let output = orq_with(
        &w,
        &provider,
        &[
            "run",
            "--repo",
            w.repo.root().to_str().unwrap(),
            "--feature",
            "COM-01",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
        ],
    );

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    let drafted = drafted_followups(&stderr);
    assert_eq!(drafted.len(), 1, "{stdout}\n{stderr}");
    let calls = provider.calls();
    let create = calls
        .iter()
        .find(|c| {
            c.args
                .starts_with(&["pr".to_string(), "create".to_string()])
        })
        .unwrap_or_else(|| panic!("no merge request\n{stdout}\n{stderr}"));
    let body = create
        .args
        .windows(2)
        .find(|a| a[0] == "--body")
        .map(|a| a[1].clone())
        .unwrap_or_else(|| panic!("{:?}", create.args));
    assert!(body.contains("## Follow-ups drafted"), "{body}");
    assert!(body.contains(&format!("- {}", drafted[0])), "{body}");
}

#[test]
fn an_attended_run_whose_review_escalated_drafts_its_low_findings_with_its_medium_ones() {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world_findings(
        "attended-low",
        &agent,
        Some(3),
        &[("leak", "medium", None), ("naming", "low", None)],
        "PROBLEM\\nthe review escalated after 3 rounds\\n",
    );
    ignore_review_ledgers(&w);

    let output = run(&w);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    let drafted = drafted_followups(&stderr);
    assert!(
        matches!(&drafted[..], [a, b] if a.starts_with("review-followup-COM-01-leak-") && b.starts_with("review-followup-COM-01-naming-")),
        "{drafted:?}\n{stdout}\n{stderr}"
    );
    assert_eq!(status_of(w.repo.root(), &drafted[1]), "draft");
}

#[test]
fn an_attended_run_whose_review_escalated_with_a_low_security_finding_waits_for_a_decision_and_drafts_nothing(
) {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world_findings(
        "attended-low-security",
        &agent,
        Some(3),
        &[
            ("leak", "medium", None),
            ("header", "low", Some("security")),
        ],
        "PROBLEM\\nthe review escalated after 3 rounds\\n",
    );
    ignore_review_ledgers(&w);

    let output = run(&w);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(stdout.contains("state: needs_review"), "{stdout}\n{stderr}");
    assert!(stderr.contains("header (low, security)"), "{stderr}");
    assert!(drafted_followups(&stderr).is_empty(), "{stderr}");
}

/// The page of the run's last run, as orq serve's API gives it.
fn run_page(w: &World) -> serde_json::Value {
    use orq_core::remote_inbox::{handle_with, RemoteConfig, Request};
    let root = w.state.parent().unwrap();
    let roots = orq_core::storage::StorageRoots {
        data: root.join("data"),
        config: w.config.join("orq"),
        state: w.state.join("orq"),
        cache: root.join("cache"),
    };
    let provider = orq_remote::projects::StoreProjects::new(
        roots.clone(),
        w.repo.root().parent().unwrap().to_path_buf(),
    );
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let ask = |path: &str| {
        let request = Request {
            method: "GET",
            path,
            peer: "127.0.0.1".parse().unwrap(),
            authorization: Some("Bearer tok"),
        };
        let response = handle_with(
            &roots,
            &config,
            "server-project",
            "server",
            &request,
            &provider,
        );
        assert_eq!(response.status, 200, "{path}: {}", response.body);
        response.body
    };
    let name = w.repo.root().file_name().unwrap().to_str().unwrap();
    let projects = ask("/api/projects");
    let id = projects["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == name)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let run = orq_orchestrator::RunStore::new(&w.state.join("orq"))
        .run_ids()
        .unwrap()
        .pop()
        .unwrap();
    ask(&format!("/api/projects/{id}/runs/{run}"))
}

#[test]
fn the_run_page_of_a_run_whose_review_escalated_lists_the_follow_ups_it_drafted() {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world_finding(
        "page-followups",
        &agent,
        Some(3),
        "medium",
        "PROBLEM\\nthe review escalated after 3 rounds\\n",
    );
    ignore_review_ledgers(&w);

    let output = run(&w);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    let drafted = drafted_followups(&stderr);
    assert_eq!(drafted.len(), 1, "{stdout}\n{stderr}");
    let page = run_page(&w);
    assert_eq!(
        page["run"]["followups_drafted"],
        serde_json::json!(drafted),
        "{page}"
    );
}

#[test]
fn an_attended_run_whose_review_escalated_with_a_high_finding_waits_for_a_decision_naming_it_and_drafts_nothing(
) {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    // A session that ended its loop and wrote OK is held as well: a high finding is never left for later.
    let w = world_finding(
        "attended-high-ok",
        &agent,
        Some(3),
        "high",
        "OK\\nthe review escalated after 3 rounds\\n",
    );
    ignore_review_ledgers(&w);

    let output = run(&w);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(stdout.contains("state: needs_review"), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("the review escalated after 3 rounds with 1 finding open"),
        "{stderr}"
    );
    assert!(
        stderr.contains("leak (high)"),
        "the finding that holds the run is named: {stderr}"
    );
    assert_eq!(drafted_followups(&stderr), Vec::<String>::new(), "{stderr}");
}

#[test]
fn a_review_escalates_at_the_round_limit_the_project_s_tdd_config_sets() {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world_marking(
        "limit-two",
        &agent,
        Some(2),
        "PROBLEM\\nthe review escalated after 2 rounds\\n",
    );
    ignore_review_ledgers(&w);
    std::fs::write(
        w.repo.root().join(".tdd-config.json"),
        "{\"reviewers\":{\"maxRounds\":2}}\n",
    )
    .unwrap();

    let output = run(&w);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(stdout.contains("state: needs_review"), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("the review escalated after 2 rounds with 1 finding open"),
        "{stderr}"
    );
}

#[test]
fn a_session_that_reported_a_problem_without_an_escalated_review_still_fails() {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world("not-escalated", &agent, Some(1));

    let output = run(&w);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(stdout.contains("state: failed"), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("the implement session reported a problem"),
        "{stderr}"
    );
}

/// The commit the run's worktree is at.
fn worktree_head(repo: &Path) -> String {
    let list = git(repo, &["worktree", "list", "--porcelain"]);
    let linked = list.split("\n\n").nth(1).expect("the run's worktree");
    linked
        .lines()
        .find_map(|l| l.strip_prefix("HEAD "))
        .unwrap()
        .to_string()
}

#[test]
fn resuming_a_run_waiting_for_a_review_decision_reviews_again_from_the_escalated_head() {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world("review-again", &agent, Some(3));
    let first = run(&w);
    assert!(
        text(&first.stdout).contains("state: needs_review"),
        "{}\n{}",
        text(&first.stdout),
        text(&first.stderr)
    );
    let reviewed = worktree_head(w.repo.root());
    let run_id = std::fs::read_dir(w.state.join("orq/runs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .into_string()
        .unwrap();

    let resumed = orq(
        &w,
        &[
            "run",
            "resume",
            &run_id,
            "--yes",
            "--no-ci-check",
            "--repo",
            w.repo.root().to_str().unwrap(),
        ],
    );

    let prompts = std::fs::read_to_string(&w.prompts).unwrap();
    let second = prompts
        .split("\n--\n")
        .filter(|p| !p.is_empty())
        .nth(1)
        .unwrap_or_else(|| {
            panic!(
                "no second session\n{}\n{}",
                text(&resumed.stdout),
                text(&resumed.stderr)
            )
        });
    assert!(
        second.starts_with(&format!("/review-and-fix {reviewed}..HEAD --reviewer ")),
        "{second}"
    );
    assert!(second.contains("leak"), "{second}");
    assert!(second.contains("the token reaches the log"), "{second}");
}

/// The run's worktree.
fn worktree_path(repo: &Path) -> PathBuf {
    let list = git(repo, &["worktree", "list", "--porcelain"]);
    let linked = list.split("\n\n").nth(1).expect("the run's worktree");
    PathBuf::from(
        linked
            .lines()
            .find_map(|l| l.strip_prefix("worktree "))
            .unwrap(),
    )
}

/// Bring a run to `needs_review`, let `spoil` change its review ledger, then resume it.
fn resume_after(tag: &str, spoil: impl Fn(&Path)) -> (World, Output) {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world(tag, &agent, Some(3));
    let first = run(&w);
    assert!(
        text(&first.stdout).contains("state: needs_review"),
        "{}\n{}",
        text(&first.stdout),
        text(&first.stderr)
    );
    spoil(&worktree_path(w.repo.root()));
    let run_id = std::fs::read_dir(w.state.join("orq/runs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .into_string()
        .unwrap();
    let resumed = orq(
        &w,
        &[
            "run",
            "resume",
            &run_id,
            "--yes",
            "--no-ci-check",
            "--repo",
            w.repo.root().to_str().unwrap(),
        ],
    );
    (w, resumed)
}

fn sessions(w: &World) -> usize {
    std::fs::read_to_string(&w.prompts)
        .unwrap()
        .split("\n--\n")
        .filter(|p| !p.is_empty())
        .count()
}

#[test]
fn a_run_waiting_for_a_review_decision_whose_ledger_is_unreadable_is_not_resumed_as_new_work() {
    let (w, resumed) = resume_after("ledger-malformed", |worktree| {
        std::fs::write(worktree.join(".tdd-review-rounds.json"), "not json").unwrap()
    });

    let stderr = text(&resumed.stderr);
    assert_eq!(
        sessions(&w),
        1,
        "no session starts after the escalated one\n{stderr}"
    );
    assert_ne!(
        resumed.status.code(),
        Some(0),
        "{}\n{stderr}",
        text(&resumed.stdout)
    );
    assert!(stderr.contains("review ledger"), "{stderr}");
}

#[test]
fn a_run_waiting_for_a_review_decision_whose_ledger_is_gone_is_not_resumed_as_new_work() {
    let (w, resumed) = resume_after("ledger-gone", |worktree| {
        std::fs::remove_file(worktree.join(".tdd-review-rounds.json")).unwrap()
    });

    let stderr = text(&resumed.stderr);
    assert_eq!(
        sessions(&w),
        1,
        "no session starts after the escalated one\n{stderr}"
    );
    assert_ne!(
        resumed.status.code(),
        Some(0),
        "{}\n{stderr}",
        text(&resumed.stdout)
    );
    assert!(stderr.contains("no escalated review"), "{stderr}");
}

#[test]
fn a_marker_saying_ok_with_notes_does_not_fail_the_run() {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world_marking(
        "ok-notes",
        &agent,
        None,
        "OK\\nthe review left one low finding open\\n",
    );

    let output = run(&w);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    // The run goes on past the implement stage; this world has no drafting session, so it ends there.
    // A session that writes no session log is told that nothing is credited to it; that is not a failure.
    assert!(
        !stderr.contains("the implement session failed"),
        "{stdout}\n{stderr}"
    );
    assert!(
        !stderr.contains("the implement session ended before"),
        "{stdout}\n{stderr}"
    );
    assert!(!stderr.contains("reported a problem"), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("review request"),
        "the run reached the review request: {stdout}\n{stderr}"
    );
}

#[test]
fn a_finished_session_whose_latest_round_is_its_first_with_a_medium_finding_open_drafts_it_and_carries_on(
) {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world_finding(
        "finished-round-one-medium",
        &agent,
        Some(1),
        "medium",
        "OK\\n",
    );
    ignore_review_ledgers(&w);

    let output = run(&w);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    let drafted = drafted_followups(&stderr);
    assert!(
        matches!(&drafted[..], [one] if one.starts_with("review-followup-COM-01-leak-")),
        "{drafted:?}\n{stdout}\n{stderr}"
    );
    assert_eq!(status_of(w.repo.root(), &drafted[0]), "draft");
    assert!(
        stderr.contains("review request"),
        "the run went on past its session: {stdout}\n{stderr}"
    );
}

#[test]
fn a_finished_session_whose_first_round_left_a_high_finding_open_waits_for_a_decision_and_drafts_nothing(
) {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world_finding("finished-round-one-high", &agent, Some(1), "high", "OK\\n");
    ignore_review_ledgers(&w);

    let output = run(&w);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(stdout.contains("state: needs_review"), "{stdout}\n{stderr}");
    assert!(stderr.contains("leak (high)"), "{stderr}");
    assert!(drafted_followups(&stderr).is_empty(), "{stderr}");
    assert!(
        !stderr.contains("review request"),
        "the run stopped at its session: {stdout}\n{stderr}"
    );
}

#[test]
fn an_unattended_run_whose_finished_session_left_a_high_finding_open_in_its_first_round_is_blocked()
{
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world_finding(
        "unattended-round-one-high",
        &agent,
        Some(1),
        "high",
        "OK\\n",
    );
    ignore_review_ledgers(&w);

    let output = orq(
        &w,
        &[
            "run",
            "--repo",
            w.repo.root().to_str().unwrap(),
            "--feature",
            "COM-01",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
            "--unattended",
        ],
    );

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(stdout.contains("state: blocked"), "{stdout}\n{stderr}");
    assert!(stderr.contains("leak (high)"), "{stderr}");
    assert!(drafted_followups(&stderr).is_empty(), "{stderr}");
}

#[test]
fn a_failed_session_whose_first_round_left_a_medium_finding_open_drafts_nothing_and_fails() {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world_finding(
        "failed-round-one-medium",
        &agent,
        Some(1),
        "medium",
        "PROBLEM\\nthe review is still running\\n",
    );
    ignore_review_ledgers(&w);

    let output = run(&w);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(stdout.contains("state: failed"), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("the implement session reported a problem"),
        "{stderr}"
    );
    assert!(drafted_followups(&stderr).is_empty(), "{stderr}");
}

#[test]
fn a_finished_session_whose_first_round_left_only_a_low_finding_open_drafts_nothing() {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world_finding("finished-round-one-low", &agent, Some(1), "low", "OK\\n");
    ignore_review_ledgers(&w);

    let output = run(&w);

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(drafted_followups(&stderr).is_empty(), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("review request"),
        "the run went on past its session: {stdout}\n{stderr}"
    );
}

/// Bring a run to `failed` after a review that did not escalate, let `then` work in its worktree, and
/// resume it with `extra` flags. Gives back the head the review last reviewed too.
fn resume_failed(tag: &str, then: impl Fn(&Path), extra: &[&str]) -> (World, String, Output) {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world(tag, &agent, Some(1));
    let first = run(&w);
    assert!(
        text(&first.stdout).contains("state: failed"),
        "{}\n{}",
        text(&first.stdout),
        text(&first.stderr)
    );
    let reviewed = worktree_head(w.repo.root());
    then(&worktree_path(w.repo.root()));
    let run_id = std::fs::read_dir(w.state.join("orq/runs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .into_string()
        .unwrap();
    let mut args = vec![
        "run",
        "resume",
        &run_id,
        "--yes",
        "--no-ci-check",
        "--repo",
        w.repo.root().to_str().unwrap(),
    ];
    args.extend_from_slice(extra);
    let resumed = orq(&w, &args);
    (w, reviewed, resumed)
}

/// The prompt of the second session, which the resume started.
fn second_prompt(w: &World, resumed: &Output) -> String {
    let prompts = std::fs::read_to_string(&w.prompts).unwrap();
    prompts
        .split("\n--\n")
        .filter(|p| !p.is_empty())
        .nth(1)
        .unwrap_or_else(|| {
            panic!(
                "no second session\n{}\n{}",
                text(&resumed.stdout),
                text(&resumed.stderr)
            )
        })
        .to_string()
}

/// Commits work on the run's branch that no review saw.
fn commit_unreviewed(worktree: &Path) {
    std::fs::write(worktree.join("later.txt"), "later\n").unwrap();
    git(worktree, &["add", "later.txt"]);
    git(
        worktree,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            "fix: after the review",
        ],
    );
}

#[test]
fn a_failed_run_with_commits_after_its_last_review_is_reviewed_again_when_asked() {
    let (w, reviewed, resumed) =
        resume_failed("failed-again", commit_unreviewed, &["--review-again"]);

    let second = second_prompt(&w, &resumed);
    assert!(
        second.starts_with(&format!("/review-and-fix {reviewed}..HEAD --reviewer ")),
        "{second}"
    );
    assert!(second.contains("The run failed after its review and a human asked for another review of the commits since the head it last reviewed."), "{second}");
    assert!(second.contains("the token reaches the log"), "{second}");
}

#[test]
fn a_failed_run_with_nothing_committed_after_its_last_review_is_not_reviewed_again() {
    let (w, _, resumed) = resume_failed("failed-nothing-new", |_| {}, &["--review-again"]);

    let stderr = text(&resumed.stderr);
    assert_eq!(sessions(&w), 1, "{stderr}");
    assert_ne!(resumed.status.code(), Some(0));
    assert!(
        stderr.contains("nothing was committed after its last review; resume it instead"),
        "{stderr}"
    );
}

#[test]
fn a_resume_with_an_answer_puts_the_answer_in_the_resumed_session_s_prompt() {
    let (w, _, resumed) = resume_failed("answer", |_| {}, &["--answer", "use the v2 endpoint"]);

    let second = second_prompt(&w, &resumed);
    assert!(
        second.contains("\n\nThe person who resumed this run answered:\nuse the v2 endpoint"),
        "{second}"
    );
}

/// Every event of `run`, in order.
fn events_of(w: &World, run: &str) -> Vec<serde_json::Value> {
    let text =
        std::fs::read_to_string(w.state.join("orq/runs").join(run).join("events.jsonl")).unwrap();
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The run that was resumed and the run that carries it on, after one resume.
fn resumed_and_next(w: &World) -> (String, String) {
    let runs: Vec<String> = std::fs::read_dir(w.state.join("orq/runs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(runs.len(), 2, "{runs:?}");
    let from = runs
        .iter()
        .find(|run| events_of(w, run).iter().any(|e| e["type"] == "run.resumed"))
        .expect("a run.resumed")
        .clone();
    let next = runs.into_iter().find(|run| *run != from).unwrap();
    (from, next)
}

#[test]
fn a_resume_records_whether_it_went_with_an_answer_and_keeps_the_answer_in_the_new_run_s_logs() {
    let (w, _, resumed) = resume_failed(
        "answer-recorded",
        |_| {},
        &["--answer", "  use the v2 endpoint\nnot v1 "],
    );
    let (from, next) = resumed_and_next(&w);
    let stderr = text(&resumed.stderr);
    let resumed_event = events_of(&w, &from)
        .into_iter()
        .find(|e| e["type"] == "run.resumed")
        .unwrap();
    assert_eq!(
        resumed_event["payload"]["answer"],
        serde_json::json!(true),
        "{resumed_event} {stderr}"
    );
    let first = events_of(&w, &next).into_iter().next().unwrap();
    assert_eq!(
        first["payload"]["answer"],
        serde_json::json!(true),
        "the new run's first event: {first}"
    );
    assert!(
        !first.to_string().contains("v2 endpoint")
            && !resumed_event.to_string().contains("v2 endpoint"),
        "never the text"
    );
    let kept = std::fs::read_to_string(
        w.state
            .join("orq/logs")
            .join(&next)
            .join("resume-answer.log"),
    )
    .unwrap();
    assert_eq!(kept, "use the v2 endpoint\nnot v1");

    let (w, _, _) = resume_failed("answer-none", |_| {}, &[]);
    let (from, next) = resumed_and_next(&w);
    let resumed_event = events_of(&w, &from)
        .into_iter()
        .find(|e| e["type"] == "run.resumed")
        .unwrap();
    assert_eq!(
        resumed_event["payload"]["answer"],
        serde_json::json!(false),
        "{resumed_event}"
    );
    assert_eq!(
        events_of(&w, &next)[0]["payload"]["answer"],
        serde_json::json!(false)
    );
    assert!(!w
        .state
        .join("orq/logs")
        .join(&next)
        .join("resume-answer.log")
        .exists());
}

#[test]
fn a_resume_answer_is_never_written_through_a_symlink_planted_in_the_logs_path() {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let w = world("answer-symlink", &agent, Some(1));
    let first = run(&w);
    assert!(
        text(&first.stdout).contains("state: failed"),
        "{}\n{}",
        text(&first.stdout),
        text(&first.stderr)
    );
    let logs = w.state.join("orq/logs");
    let outside = w.state.join("outside");
    std::fs::rename(&logs, &outside).unwrap();
    std::os::unix::fs::symlink(&outside, &logs).unwrap();
    let run_id = std::fs::read_dir(w.state.join("orq/runs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .into_string()
        .unwrap();

    let resumed = orq(
        &w,
        &[
            "run",
            "resume",
            &run_id,
            "--yes",
            "--no-ci-check",
            "--repo",
            w.repo.root().to_str().unwrap(),
            "--answer",
            "use the v2 endpoint",
        ],
    );

    let (_, next) = resumed_and_next(&w);
    assert_eq!(
        events_of(&w, &next)[0]["payload"]["answer"],
        serde_json::json!(true),
        "{}",
        text(&resumed.stderr)
    );
    assert!(
        !outside.join(&next).join("resume-answer.log").exists(),
        "the answer went through the planted symlink"
    );
}

#[test]
fn a_resume_with_an_answer_too_long_is_refused_before_the_run_is_resumed() {
    let long = "x".repeat(8001);
    let (w, _, resumed) = resume_failed("answer-long", |_| {}, &["--answer", &long]);

    let stderr = text(&resumed.stderr);
    assert_ne!(resumed.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains("the answer is longer than 8000 characters"),
        "{stderr}"
    );
    assert_eq!(sessions(&w), 1, "no session starts: {stderr}");
    assert_eq!(
        std::fs::read_dir(w.state.join("orq/runs")).unwrap().count(),
        1,
        "no run carries the failed one on: {stderr}"
    );
}
