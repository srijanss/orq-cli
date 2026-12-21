//! A run's delivery review: once its work is ready to be delivered, the project's reviewer reads
//! the final diff (the merge base of the target branch .. the run's head). A review delivery runs
//! it after the review request is created and reports it with the request; a merge-local delivery
//! runs it before the base branch is fast-forwarded and lands whatever its verdict, saying a `hold`.
//! A review that cannot be had never fails the run, and a project can turn the stage off.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use orq_orchestrator::RunStore;
use orq_test_support::{write_ledger, FakeAgent, FakeProvider, GitFixture, LedgerEntry};
use serde_json::{json, Value};

const PR_URL: &str = "https://github.example/o/r/pull/7";

struct World {
    repo: GitFixture,
    remote: PathBuf,
    home: PathBuf,
    bin: PathBuf,
    ssh: PathBuf,
    path: std::ffi::OsString,
    _provider: FakeProvider,
    _agent: FakeAgent,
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
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn executable(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

fn world(tag: &str) -> World {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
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
    write_ledger(repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    let home = orq_test_support::process_temp_dir()
        .join(format!("orq-delivery-review-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("config/orq")).unwrap();
    let ssh = home.join("ssh");
    executable(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    );
    let provider = FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .reply(&["pr", "create"], &format!("{PR_URL}\n"))
        .reply(
            &["pr", "view"],
            &format!("{{\"number\":7,\"url\":\"{PR_URL}\"}}\n"),
        )
        .build();
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    executable(
        &bin.join("claude"),
        &format!(
            "#!/bin/sh\ncase \"$*\" in *'local gate failed'*) exit 0;; esac\nexec '{}' \"$@\"\n",
            agent.path().display()
        ),
    );
    let mut dirs = vec![bin.clone(), provider.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(dirs).unwrap();
    World {
        repo,
        remote,
        home,
        bin,
        ssh,
        path,
        _provider: provider,
        _agent: agent,
    }
}

/// The project's reviewer (pi, the built-in one) is a fake that records the head it was started
/// on, then gives `answer`.
fn reviewer_answers(w: &World, answer: &str) {
    std::fs::write(w.bin.join("answer.json"), format!("{answer}\n")).unwrap();
    executable(
        &w.bin.join("pi"),
        &format!(
            "#!/bin/sh\ngit rev-parse HEAD >> '{dir}/heads'\ncat '{dir}/answer.json'\n",
            dir = w.bin.display()
        ),
    );
}

const AREAS: [&str; 13] = [
    "specification_compliance",
    "architecture",
    "functional_correctness",
    "security",
    "testing",
    "regression",
    "maintainability",
    "complexity",
    "performance",
    "dependencies",
    "reliability",
    "deployment",
    "mr_hygiene",
];

fn answer(verdict: &str, findings: Value) -> String {
    let areas: Vec<Value> = AREAS
        .iter()
        .map(|area| {
            let flagged = findings
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["area"] == *area);
            json!({
                "area": area,
                "verdict": if flagged { "findings" } else { "ok" },
                "checked": format!("{area}: read feature.txt"),
            })
        })
        .collect();
    json!({
        "areas": areas,
        "findings": findings,
        "where_to_look": [{"file": "feature.txt", "line": 1, "why": "the run's only change"}],
        "verdict": verdict,
    })
    .to_string()
}

fn orq_command(w: &World, args: &[&str]) -> Command {
    let mut command = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"));
    command
        .args(args)
        .env("XDG_CONFIG_HOME", w.home.join("config"))
        .env("XDG_DATA_HOME", w.home.join("data"))
        .env("XDG_STATE_HOME", w.home.join("state"))
        .env("XDG_CACHE_HOME", w.home.join("cache"))
        .env("ORQ_FORGE", "gh")
        .env("GIT_SSH_COMMAND", &w.ssh)
        .env("PATH", &w.path);
    command
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn run(w: &World, extra: &[&str]) -> Output {
    run_command(w, extra).output().unwrap()
}

fn run_command(w: &World, extra: &[&str]) -> Command {
    let repo = w.repo.root().to_str().unwrap().to_string();
    let mut args = vec![
        "run",
        "--repo",
        &repo,
        "--feature",
        "COM-01",
        "--remote",
        "origin",
        "--target",
        "main",
        "--no-ci-check",
    ];
    args.extend_from_slice(extra);
    orq_command(w, &args)
}

fn store(w: &World) -> RunStore {
    RunStore::new(&w.home.join("state/orq"))
}

fn only_run(w: &World) -> String {
    let ids = store(w).run_ids().unwrap();
    assert_eq!(ids.len(), 1);
    ids[0].clone()
}

/// The run's events, each `stage:kind`.
fn events(w: &World, run_id: &str) -> Vec<String> {
    store(w)
        .events(run_id)
        .unwrap()
        .iter()
        .map(|e| format!("{}:{}", e.stage.as_deref().unwrap_or(""), e.kind))
        .collect()
}

fn position(events: &[String], wanted: &str) -> usize {
    events
        .iter()
        .position(|e| e == wanted)
        .unwrap_or_else(|| panic!("no {wanted} in {events:#?}"))
}

#[test]
fn a_review_delivery_reviews_the_final_diff_after_the_review_request_is_created_and_stores_it() {
    let w = world("review");
    reviewer_answers(&w, &answer("ready", json!([])));
    // The remote's main moved on past the checkout's: the run is delivered onto the remote's.
    std::fs::write(w.repo.root().join("upstream.txt"), "upstream\n").unwrap();
    git(w.repo.root(), &["add", "upstream.txt"]);
    git(
        w.repo.root(),
        &[
            "-c",
            "user.name=Upstream",
            "-c",
            "user.email=upstream@example.com",
            "commit",
            "--quiet",
            "-m",
            "upstream",
        ],
    );
    git(
        w.repo.root(),
        &["push", "--quiet", w.remote.to_str().unwrap(), "main"],
    );
    let upstream = git(w.repo.root(), &["rev-parse", "HEAD"]);
    git(
        w.repo.root(),
        &["update-ref", "refs/remotes/origin/main", &upstream],
    );
    git(w.repo.root(), &["reset", "--quiet", "--hard", "HEAD~1"]);

    let out = run(&w, &[]);

    assert_eq!(
        out.status.code(),
        Some(0),
        "{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let run_id = only_run(&w);
    let kinds = events(&w, &run_id);
    assert!(
        position(&kinds, "review:review.created")
            < position(&kinds, "delivery_review:stage.started"),
        "{kinds:#?}"
    );
    let stored = orq_orchestrator::stored_delivery_review(&store(&w), &run_id)
        .unwrap()
        .expect("the delivery review is stored with the run");
    assert_eq!(stored["status"], "reviewed", "{stored}");
    assert_eq!(stored["review"]["verdict"], "ready", "{stored}");
    assert_eq!(
        stored["base_sha"],
        upstream.as_str(),
        "the target's merge base"
    );
    let reviewed = std::fs::read_to_string(w.bin.join("heads")).unwrap();
    assert_eq!(stored["head_sha"], reviewed.trim(), "the run's head");
}

fn critical_finding() -> Value {
    json!([{
        "area": "security",
        "severity": "critical",
        "file": "feature.txt",
        "line": 1,
        "problem": "the file grants every user admin",
        "failure_scenario": "any user deletes the store",
        "check": "remove the grant from feature.txt",
    }])
}

#[test]
fn a_merge_local_run_its_delivery_review_holds_lands_with_the_hold_in_its_detail() {
    let w = world("hold");
    reviewer_answers(&w, &answer("hold", critical_finding()));

    let out = run(&w, &["--delivery", "merge-local"]);

    assert_eq!(
        out.status.code(),
        Some(0),
        "{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let reviewed = std::fs::read_to_string(w.bin.join("heads")).unwrap();
    assert_eq!(
        git(w.repo.root(), &["rev-parse", "main"]),
        reviewed.trim(),
        "the held head landed"
    );
    let run_id = only_run(&w);
    let ended = store(&w)
        .events(&run_id)
        .unwrap()
        .into_iter()
        .rfind(|e| e.kind == "run.completed")
        .expect("the run ended");
    assert_eq!(ended.payload["ending"], "merged", "{:?}", ended.payload);
    let reason = ended.payload["reason"].as_str().unwrap_or_default();
    assert!(
        reason.contains("delivery review: hold, 1 finding"),
        "the run's detail says the review held: {reason}"
    );
    let stored = orq_orchestrator::stored_delivery_review(&store(&w), &run_id)
        .unwrap()
        .expect("the delivery review is stored with the run");
    assert_eq!(stored["review"]["verdict"], "hold", "{stored}");
    assert_eq!(
        stored["review"]["findings"][0]["problem"], "the file grants every user admin",
        "{stored}"
    );
}

#[test]
fn a_merge_local_run_its_delivery_review_finds_ready_lands_on_the_base_branch() {
    let w = world("ready");
    reviewer_answers(&w, &answer("ready", json!([])));

    let out = run(&w, &["--delivery", "merge-local"]);

    assert_eq!(
        out.status.code(),
        Some(0),
        "{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let reviewed = std::fs::read_to_string(w.bin.join("heads")).unwrap();
    assert_eq!(
        git(w.repo.root(), &["rev-parse", "main"]),
        reviewed.trim(),
        "the reviewed head landed"
    );
}

#[test]
fn a_merge_local_run_merged_with_its_delivery_review_may_be_sent_back_from_its_findings() {
    let w = world("merged-send-back");
    reviewer_answers(&w, &answer("hold", critical_finding()));
    let out = run(&w, &["--delivery", "merge-local"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let run_id = only_run(&w);

    let task = orq_orchestrator::send_back_delivery_review(&store(&w), &run_id, &[0], "");

    let task = task.unwrap_or_else(|why| panic!("the send back is refused: {why}"));
    assert!(task.contains("the file grants every user admin"), "{task}");
}

#[test]
fn merging_a_run_anyway_answers_404() {
    let w = world("merge-anyway");
    reviewer_answers(&w, &answer("hold", critical_finding()));
    let out = run(&w, &["--delivery", "merge-local"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let run_id = only_run(&w);
    let base = w.home.clone();
    let roots = orq_core::storage::StorageRoots::resolve(&|name| match name {
        "XDG_DATA_HOME" => Some(base.join("data").display().to_string()),
        "XDG_CONFIG_HOME" => Some(base.join("config").display().to_string()),
        "XDG_STATE_HOME" => Some(base.join("state").display().to_string()),
        "XDG_CACHE_HOME" => Some(base.join("cache").display().to_string()),
        _ => None,
    })
    .unwrap();
    std::fs::write(roots.config_file(), "remote_actions = true\n").unwrap();
    let scan = w.repo.root().parent().unwrap().to_path_buf();
    let provider = orq_remote::projects::StoreProjects::new(roots.clone(), scan);
    let path = format!("/api/projects/repo/runs/{run_id}/merge-anyway");

    let answer = orq_core::remote_inbox::handle_with(
        &roots,
        &orq_core::remote_inbox::RemoteConfig {
            token: "tok".into(),
        },
        "server-project",
        "server",
        &orq_core::remote_inbox::Request {
            method: "POST",
            path: &path,
            peer: "127.0.0.1".parse().unwrap(),
            authorization: Some("Bearer tok"),
        },
        &provider,
    );

    assert_eq!(answer.status, 404, "{}", answer.body);
}

/// The project's reviewer fails: it says why and exits non-zero.
fn reviewer_fails(w: &World) {
    executable(
        &w.bin.join("pi"),
        "#!/bin/sh\necho 'the model is overloaded' >&2\nexit 3\n",
    );
}

#[test]
fn a_delivery_review_that_fails_never_fails_the_run_which_is_delivered_with_why() {
    for delivery in ["review", "merge-local"] {
        let w = world(&format!("unavailable-{delivery}"));
        reviewer_fails(&w);

        let out = run(&w, &["--delivery", delivery]);

        assert_eq!(
            out.status.code(),
            Some(0),
            "{delivery}: {}\n{}",
            text(&out.stdout),
            text(&out.stderr)
        );
        assert!(
            text(&out.stderr).contains("orq: delivery review unavailable: "),
            "{delivery}: {}",
            text(&out.stderr)
        );
        let stored = orq_orchestrator::stored_delivery_review(&store(&w), &only_run(&w))
            .unwrap()
            .expect("why the review is unavailable is stored with the run");
        assert_eq!(stored["status"], "unavailable", "{delivery}: {stored}");
    }
}

fn turn_delivery_review_off(w: &World) {
    let base = w.home.clone();
    let roots = orq_core::storage::StorageRoots::resolve(&|name| match name {
        "XDG_DATA_HOME" => Some(base.join("data").display().to_string()),
        "XDG_CONFIG_HOME" => Some(base.join("config").display().to_string()),
        "XDG_STATE_HOME" => Some(base.join("state").display().to_string()),
        "XDG_CACHE_HOME" => Some(base.join("cache").display().to_string()),
        _ => None,
    })
    .unwrap();
    roots.create_all().unwrap();
    let mut store = orq_core::store::Store::open(&roots.database()).unwrap();
    let root = std::fs::canonicalize(w.repo.root()).unwrap();
    let revision = store.project_settings(&root).unwrap().revision;
    let settings = orq_core::project_settings::ProjectSettings {
        delivery_review: false,
        ..Default::default()
    };
    assert!(matches!(
        store
            .save_project_settings(&root, revision, &settings)
            .unwrap(),
        orq_core::project_settings::SaveOutcome::Saved { .. }
    ));
}

#[test]
fn a_project_with_its_delivery_review_off_delivers_with_no_delivery_review_stage() {
    for delivery in ["review", "merge-local"] {
        let w = world(&format!("off-{delivery}"));
        reviewer_answers(&w, &answer("hold", critical_finding()));
        turn_delivery_review_off(&w);

        let out = run(&w, &["--delivery", delivery]);

        assert_eq!(
            out.status.code(),
            Some(0),
            "{delivery}: {}\n{}",
            text(&out.stdout),
            text(&out.stderr)
        );
        let run_id = only_run(&w);
        let kinds = events(&w, &run_id);
        assert!(
            !kinds.iter().any(|k| k.starts_with("delivery_review:")),
            "{delivery}: {kinds:#?}"
        );
        assert!(!w.bin.join("heads").exists(), "{delivery}: no reviewer ran");
    }
}

/// The run's gate makes the file `at-gate` in the world's home, then waits for the file `go` there
/// (a minute at most) and passes.
fn gate_waits_for_go(w: &World) {
    std::fs::write(
        w.repo.root().join(".git/orchestrate.env"),
        format!(
            "GATE_CMD='touch {dir}/at-gate; i=0; while [ ! -f {dir}/go ] && [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done'\n",
            dir = w.home.display()
        ),
    )
    .unwrap();
}

#[test]
fn a_run_goes_by_the_delivery_review_setting_it_started_with_when_it_is_turned_off_at_its_gate() {
    let w = world("frozen");
    reviewer_answers(&w, &answer("ready", json!([])));
    gate_waits_for_go(&w);
    let command = run_command(&w, &["--delivery", "merge-local"]);
    let running = std::thread::spawn(move || {
        let mut command = command;
        command.output().unwrap()
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while !w.home.join("at-gate").exists() {
        assert!(
            !running.is_finished() && std::time::Instant::now() < deadline,
            "the run never reached its gate"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    turn_delivery_review_off(&w);
    std::fs::write(w.home.join("go"), "").unwrap();
    let out = running.join().unwrap();

    assert_eq!(
        out.status.code(),
        Some(0),
        "{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let kinds = events(&w, &only_run(&w));
    assert!(
        kinds.iter().any(|k| k == "delivery_review:stage.started"),
        "the delivery review the run started with still ran: {kinds:#?}"
    );
    assert!(w.bin.join("heads").exists(), "the reviewer ran");
}

fn medium_finding() -> Value {
    json!([{
        "area": "maintainability",
        "severity": "medium",
        "file": "feature.txt",
        "line": 1,
        "problem": "the file names no owner",
        "failure_scenario": "a reader cannot tell who wrote it",
        "check": "add the owner to feature.txt",
    }])
}

/// The review report the run stored for `head`.
fn review_report(w: &World, run_id: &str, head: &str) -> Value {
    let path = w
        .home
        .join(format!("data/orq/runs/{run_id}/review/{head}/review.json"));
    serde_json::from_slice(
        &std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())),
    )
    .unwrap()
}

#[test]
fn a_review_delivery_reports_its_delivery_review_with_the_review_and_findings_never_block_it() {
    let w = world("report");
    reviewer_answers(&w, &answer("check findings", medium_finding()));

    let out = run(&w, &[]);

    assert_eq!(
        out.status.code(),
        Some(0),
        "{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    assert!(
        text(&out.stdout).contains("state: review_ready"),
        "{}",
        text(&out.stdout)
    );
    let run_id = only_run(&w);
    let head = std::fs::read_to_string(w.bin.join("heads")).unwrap();
    let report = review_report(&w, &run_id, head.trim());
    assert_eq!(
        report["delivery_review"]["review"]["verdict"], "check findings",
        "{report:#}"
    );
    let rounds = report["rounds"].as_array().unwrap();
    assert!(
        rounds.iter().any(|round| round["delivery"] == true),
        "kept with the run's review rounds, marked as the delivery review: {rounds:#?}"
    );
}

#[test]
fn a_review_delivery_whose_delivery_review_cannot_be_posted_is_delivered_with_why() {
    // The fake provider refuses every API call.
    let w = world("not-posted");
    reviewer_answers(&w, &answer("check findings", medium_finding()));

    let out = run(&w, &[]);

    assert_eq!(
        out.status.code(),
        Some(0),
        "{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    assert!(
        text(&out.stdout).contains("state: review_ready"),
        "{}",
        text(&out.stdout)
    );
    let said = format!("{}{}", text(&out.stdout), text(&out.stderr));
    assert!(
        said.contains("delivery review not posted to the MR: "),
        "{said}"
    );
    let stored = orq_orchestrator::stored_delivery_review(&store(&w), &only_run(&w))
        .unwrap()
        .unwrap();
    let reason = stored["not_posted"].as_str().unwrap_or_default();
    assert!(reason.contains("OrqReviews"), "{stored}");
}
