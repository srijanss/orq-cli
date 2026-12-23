//! A run's delivery review: once its work is ready to be delivered, the project's reviewer reads
//! the final diff (the merge base of the target branch .. the run's head). A review delivery runs
//! it after the review request is created and reports it with the request; a merge-local delivery
//! runs it before the base branch is fast-forwarded and lands whatever its verdict, saying a `hold`.
//! A review that cannot be had never fails the run, and a project can turn the stage off.

use std::process::{Command, Output};

use orq_test_support::{git, write_executable, write_ledger, FakeAgent, LedgerEntry};
use serde_json::{json, Value};

use crate::support::{
    agent_script, committing_agent, github, head_of, printed, stderr, text, ProviderWorld, World,
    SKIP_GATE_FIX,
};

fn world(tag: &str) -> (ProviderWorld, FakeAgent) {
    let agent = committing_agent();
    let w = World::new("orq-delivery-review", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    agent_script(&w.base.join("bin/claude"), SKIP_GATE_FIX, &agent);
    (w.with_provider(github().build()), agent)
}

/// The project's reviewer (pi, the built-in one) is a fake that records the head it was started
/// on, then gives `answer`.
pub(crate) fn reviewer_answers(w: &World, answer: &str) {
    let bin = w.base.join("bin");
    std::fs::write(bin.join("answer.json"), format!("{answer}\n")).unwrap();
    write_executable(
        &bin.join("pi"),
        &format!(
            "#!/bin/sh\ngit rev-parse HEAD >> '{dir}/heads'\ncat '{dir}/answer.json'\n",
            dir = bin.display()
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

pub(crate) fn answer(verdict: &str, findings: Value) -> String {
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

fn run(w: &ProviderWorld, extra: &[&str]) -> Output {
    run_command(w, extra).output().unwrap()
}

fn run_command(w: &ProviderWorld, extra: &[&str]) -> Command {
    let mut command = w.run_feature(&w.path, "COM-01");
    command.arg("--no-ci-check").args(extra);
    command
}

pub(crate) fn position(events: &[String], wanted: &str) -> usize {
    events
        .iter()
        .position(|e| e == wanted)
        .unwrap_or_else(|| panic!("no {wanted} in {events:#?}"))
}

#[test]
fn a_review_delivery_reviews_the_final_diff_after_the_review_request_is_created_and_stores_it() {
    let (w, _agent) = world("review");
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
    let upstream = head_of(w.repo.root());
    git(
        w.repo.root(),
        &["update-ref", "refs/remotes/origin/main", &upstream],
    );
    git(w.repo.root(), &["reset", "--quiet", "--hard", "HEAD~1"]);

    let out = run(&w, &[]);

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let run_id = w.only_run();
    let kinds = w.stage_events(&run_id);
    assert!(
        position(&kinds, "review:review.created")
            < position(&kinds, "delivery_review:stage.started"),
        "{kinds:#?}"
    );
    let stored = orq_orchestrator::stored_delivery_review(&w.store(), &run_id)
        .unwrap()
        .expect("the delivery review is stored with the run");
    assert_eq!(stored["status"], "reviewed", "{stored}");
    assert_eq!(stored["review"]["verdict"], "ready", "{stored}");
    assert_eq!(
        stored["base_sha"],
        upstream.as_str(),
        "the target's merge base"
    );
    let reviewed = std::fs::read_to_string(w.base.join("bin/heads")).unwrap();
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
    let (w, _agent) = world("hold");
    reviewer_answers(&w, &answer("hold", critical_finding()));

    let out = run(&w, &["--delivery", "merge-local"]);

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let reviewed = std::fs::read_to_string(w.base.join("bin/heads")).unwrap();
    assert_eq!(
        git(w.repo.root(), &["rev-parse", "main"]),
        reviewed,
        "the held head landed"
    );
    let run_id = w.only_run();
    let ended = w
        .store()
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
    let stored = orq_orchestrator::stored_delivery_review(&w.store(), &run_id)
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
    let (w, _agent) = world("ready");
    reviewer_answers(&w, &answer("ready", json!([])));

    let out = run(&w, &["--delivery", "merge-local"]);

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let reviewed = std::fs::read_to_string(w.base.join("bin/heads")).unwrap();
    assert_eq!(
        git(w.repo.root(), &["rev-parse", "main"]),
        reviewed,
        "the reviewed head landed"
    );
}

#[test]
fn a_merge_local_run_merged_with_its_delivery_review_may_be_sent_back_from_its_findings() {
    let (w, _agent) = world("merged-send-back");
    reviewer_answers(&w, &answer("hold", critical_finding()));
    let out = run(&w, &["--delivery", "merge-local"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let run_id = w.only_run();

    let task = orq_orchestrator::send_back_delivery_review(&w.store(), &run_id, &[0], "");

    let task = task.unwrap_or_else(|why| panic!("the send back is refused: {why}"));
    assert!(task.contains("the file grants every user admin"), "{task}");
}

#[test]
fn merging_a_run_anyway_answers_404() {
    let (w, _agent) = world("merge-anyway");
    reviewer_answers(&w, &answer("hold", critical_finding()));
    let out = run(&w, &["--delivery", "merge-local"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let run_id = w.only_run();
    let roots = w.roots();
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

/// The run's implementer (claude), asked with the reviewer's read-only tools, records the arguments
/// it was started with and answers with `judged`; asked otherwise, it does the run's work.
fn implementer_judges(w: &World, agent: &FakeAgent, judged: Value) {
    let bin = w.base.join("bin");
    let result = json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "result": json!({"answers": judged}).to_string(),
        "usage": {"input_tokens": 900, "output_tokens": 40},
    });
    std::fs::write(bin.join("judged.json"), format!("{result}\n")).unwrap();
    let second_look = format!(
        "case \"$*\" in *'--tools Read,Grep,Glob'*) printf '%s\\n' \"$*\" >> '{dir}/second-looks'; cat '{dir}/judged.json'; exit 0;; esac\n{SKIP_GATE_FIX}",
        dir = bin.display()
    );
    agent_script(&bin.join("claude"), &second_look, agent);
}

#[test]
fn a_fix_now_finding_is_judged_by_the_runs_implementer_in_a_read_only_session() {
    let (w, agent) = world("second-look");
    let mut findings = critical_finding();
    findings[0]["action"] = json!("fix now");
    findings[0]["why"] = json!("any user is an admin");
    reviewer_answers(&w, &answer("hold", findings));
    implementer_judges(
        &w,
        &agent,
        json!([{"finding": 0, "answer": "skip", "reason": "feature.txt grants nothing."}]),
    );

    let out = run(&w, &["--delivery", "merge-local", "--model", "run-model"]);

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let stored = orq_orchestrator::stored_delivery_review(&w.store(), &w.only_run())
        .unwrap()
        .expect("the delivery review is stored with the run");
    assert_eq!(
        stored["second_look"]["answers"],
        json!([{"finding": 0, "answer": "skip", "reason": "feature.txt grants nothing."}]),
        "{stored}"
    );
    let started = std::fs::read_to_string(w.base.join("bin/second-looks")).unwrap();
    assert!(started.contains("--model run-model"), "{started}");
}

/// The project's reviewer fails: it says why and exits non-zero.
fn reviewer_fails(w: &World) {
    write_executable(
        &w.base.join("bin/pi"),
        "#!/bin/sh\necho 'the model is overloaded' >&2\nexit 3\n",
    );
}

#[test]
fn a_delivery_review_that_fails_never_fails_the_run_which_is_delivered_with_why() {
    for delivery in ["review", "merge-local"] {
        let (w, _agent) = world(&format!("unavailable-{delivery}"));
        reviewer_fails(&w);

        let out = run(&w, &["--delivery", delivery]);

        assert_eq!(out.status.code(), Some(0), "{delivery}: {}", printed(&out));
        assert!(
            stderr(&out).contains("orq: delivery review unavailable: "),
            "{delivery}: {}",
            stderr(&out)
        );
        let stored = orq_orchestrator::stored_delivery_review(&w.store(), &w.only_run())
            .unwrap()
            .expect("why the review is unavailable is stored with the run");
        assert_eq!(stored["status"], "unavailable", "{delivery}: {stored}");
    }
}

fn turn_delivery_review_off(w: &World) {
    let mut store = orq_core::store::Store::open(&w.roots().database()).unwrap();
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
        let (w, _agent) = world(&format!("off-{delivery}"));
        reviewer_answers(&w, &answer("hold", critical_finding()));
        turn_delivery_review_off(&w);

        let out = run(&w, &["--delivery", delivery]);

        assert_eq!(out.status.code(), Some(0), "{delivery}: {}", printed(&out));
        let run_id = w.only_run();
        let kinds = w.stage_events(&run_id);
        assert!(
            !kinds.iter().any(|k| k.starts_with("delivery_review:")),
            "{delivery}: {kinds:#?}"
        );
        assert!(
            !w.base.join("bin/heads").exists(),
            "{delivery}: no reviewer ran"
        );
    }
}

/// The run's gate makes the file `at-gate` in the world's home, then waits for the file `go` there
/// (a minute at most) and passes.
fn gate_waits_for_go(w: &World) {
    std::fs::write(
        w.repo.root().join(".git/orchestrate.env"),
        format!(
            "GATE_CMD='touch {dir}/at-gate; i=0; while [ ! -f {dir}/go ] && [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done'\n",
            dir = w.base.display()
        ),
    )
    .unwrap();
}

#[test]
fn a_run_goes_by_the_delivery_review_setting_it_started_with_when_it_is_turned_off_at_its_gate() {
    let (w, _agent) = world("frozen");
    reviewer_answers(&w, &answer("ready", json!([])));
    gate_waits_for_go(&w);
    let command = run_command(&w, &["--delivery", "merge-local"]);
    let running = std::thread::spawn(move || {
        let mut command = command;
        command.output().unwrap()
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while !w.base.join("at-gate").exists() {
        assert!(
            !running.is_finished() && std::time::Instant::now() < deadline,
            "the run never reached its gate"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    turn_delivery_review_off(&w);
    std::fs::write(w.base.join("go"), "").unwrap();
    let out = running.join().unwrap();

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let kinds = w.stage_events(&w.only_run());
    assert!(
        kinds.iter().any(|k| k == "delivery_review:stage.started"),
        "the delivery review the run started with still ran: {kinds:#?}"
    );
    assert!(w.base.join("bin/heads").exists(), "the reviewer ran");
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
        .base
        .join(format!("data/orq/runs/{run_id}/review/{head}/review.json"));
    serde_json::from_slice(
        &std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())),
    )
    .unwrap()
}

#[test]
fn a_review_delivery_reports_its_delivery_review_with_the_review_and_findings_never_block_it() {
    let (w, _agent) = world("report");
    reviewer_answers(&w, &answer("check findings", medium_finding()));

    let out = run(&w, &[]);

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    assert!(
        text(&out.stdout).contains("state: review_ready"),
        "{}",
        text(&out.stdout)
    );
    let run_id = w.only_run();
    let head = std::fs::read_to_string(w.base.join("bin/heads")).unwrap();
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
    let (w, _agent) = world("not-posted");
    reviewer_answers(&w, &answer("check findings", medium_finding()));

    let out = run(&w, &[]);

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    assert!(
        text(&out.stdout).contains("state: review_ready"),
        "{}",
        text(&out.stdout)
    );
    let said = printed(&out);
    assert!(
        said.contains("delivery review not posted to the MR: "),
        "{said}"
    );
    let stored = orq_orchestrator::stored_delivery_review(&w.store(), &w.only_run())
        .unwrap()
        .unwrap();
    let reason = stored["not_posted"].as_str().unwrap_or_default();
    assert!(reason.contains("OrqReviews"), "{stored}");
}
