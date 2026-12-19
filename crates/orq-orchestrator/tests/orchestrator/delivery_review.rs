//! A delivery review reads exactly what a run delivers, the diff from the merge base of its target
//! branch to the run's head, once, before the run is delivered. A `hold` verdict keeps a merge-local
//! run from fast-forwarding its base branch; a failure of the review itself never fails the run.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use orq_core::project_settings::Delivery;
use orq_orchestrator::{
    held_by_delivery_review, land_on_target_reviewed, run_delivery_review, AgentDeliveryReviewer,
    DeliveryReviewOutcome, DeliveryReviewRequest, DeliveryReviewer, Event, Landing, ReviewerAgent,
    ReviewerAnswer, RunRecord, RunStore, SessionUsage,
};
use serde_json::{json, Value};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct World {
    store: RunStore,
    repo: PathBuf,
    worktree: PathBuf,
    base: String,
}

/// A repository on `main` with a linked worktree on `fix--COM-02` holding one commit of its own.
fn world(tag: &str) -> World {
    let root = orq_test_support::process_temp_dir()
        .join(format!("orq-delivery-review-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    let base = git(&repo, &["rev-parse", "HEAD"]);
    let worktree = root.join("worktree");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "fix--COM-02",
            worktree.to_str().unwrap(),
        ],
    );
    fs::write(worktree.join("mine.txt"), "mine\n").unwrap();
    git(&worktree, &["add", "."]);
    git(&worktree, &["commit", "-q", "-m", "mine"]);

    let store = RunStore::new(&root.join("state"));
    store
        .create(&RunRecord {
            delivery: Default::default(),
            run_id: "run-1".to_string(),
            project_id: "repo-1".to_string(),
            feature_id: "COM-02".to_string(),
            remote: "origin".to_string(),
            provider: "github".to_string(),
            target_branch: "main".to_string(),
            base_sha: base.clone(),
            branch: "fix--COM-02".to_string(),
            worktree: worktree.clone(),
            repository: String::new(),
            profiles: BTreeMap::new(),
        })
        .unwrap();
    World {
        store,
        repo,
        worktree,
        base,
    }
}

/// A reviewer that gives its answers in turn and keeps each prompt it was given.
struct FakeReviewer {
    answers: Vec<Result<String, String>>,
    prompts: Vec<String>,
}

impl FakeReviewer {
    fn answering(answers: Vec<Result<String, String>>) -> Self {
        FakeReviewer {
            answers,
            prompts: Vec::new(),
        }
    }
}

impl DeliveryReviewer for FakeReviewer {
    fn review(&mut self, prompt: &str) -> Result<ReviewerAnswer, String> {
        self.prompts.push(prompt.to_string());
        let answer = if self.answers.is_empty() {
            Err("the fake reviewer has no more answers".to_string())
        } else {
            self.answers.remove(0)
        };
        answer.map(|text| ReviewerAnswer {
            text,
            usage: Some(SessionUsage {
                input_tokens: 100,
                output_tokens: 7,
                turns: 1,
                model: "fake".to_string(),
                ..SessionUsage::default()
            }),
        })
    }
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

/// A valid answer: every area checked, with `findings` and the overall `verdict`.
fn answer(verdict: &str, findings: Value) -> String {
    let flagged: Vec<String> = findings
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["area"].as_str().unwrap().to_string())
        .collect();
    let areas: Vec<Value> = AREAS
        .iter()
        .map(|area| {
            json!({
                "area": area,
                "verdict": if flagged.iter().any(|f| f == area) { "findings" } else { "ok" },
                "checked": format!("{area}: read mine.txt"),
            })
        })
        .collect();
    json!({
        "areas": areas,
        "findings": findings,
        "where_to_look": [{"file": "mine.txt", "line": 1, "why": "the run's only change"}],
        "verdict": verdict,
    })
    .to_string()
}

fn critical_finding() -> Value {
    json!([{
        "area": "functional_correctness",
        "severity": "critical",
        "file": "mine.txt",
        "line": 1,
        "problem": "the file says mine where the spec asks for yours",
        "failure_scenario": "a reader of mine.txt sees the wrong owner",
        "check": "compare mine.txt with the spec",
    }])
}

fn request() -> DeliveryReviewRequest {
    DeliveryReviewRequest {
        spec: "COM-02: write mine.txt".to_string(),
        feature_files: vec!["mine.txt".to_string()],
    }
}

/// The review hook a merge-local landing runs before each fast-forward: a `hold` stops it.
fn land(w: &World, reviewer: &mut FakeReviewer) -> Landing<String> {
    land_on_target_reviewed(
        &w.store,
        "run-1",
        false,
        true,
        &mut |reason| Ok(Some(reason)),
        &mut || Ok(None),
        &mut || {
            Ok(
                match run_delivery_review(&w.store, "run-1", &request(), reviewer)? {
                    DeliveryReviewOutcome::Reviewed(review) => review.hold_reason(),
                    DeliveryReviewOutcome::Unavailable { .. } => None,
                },
            )
        },
    )
    .unwrap()
}

#[test]
fn merge_local_hold_keeps_the_base_branch_unchanged_and_the_run_held() {
    let w = world("hold");
    let mut reviewer = FakeReviewer::answering(vec![Ok(answer("hold", critical_finding()))]);

    let landed = land(&w, &mut reviewer);

    match landed {
        Landing::Stopped(reason) => assert!(
            reason.starts_with("held by delivery review"),
            "the run is held: {reason}"
        ),
        _ => panic!("a hold must not land"),
    }
    assert_eq!(git(&w.repo, &["rev-parse", "main"]), w.base);
    assert!(w.worktree.is_dir(), "the worktree is kept");
    assert_eq!(reviewer.prompts.len(), 1);
    assert!(
        reviewer.prompts[0].contains("+mine"),
        "the reviewer reads the diff: {}",
        reviewer.prompts[0]
    );
}

fn stored(w: &World) -> Value {
    let bytes = w
        .store
        .read_run_file("run-1", "delivery-review.json", 1 << 20)
        .unwrap()
        .expect("the delivery review is stored with the run");
    serde_json::from_slice(&bytes).unwrap()
}

fn kinds(w: &World) -> Vec<String> {
    w.store
        .events("run-1")
        .unwrap()
        .into_iter()
        .filter(|e| e.stage.as_deref() == Some("delivery_review"))
        .map(|e| e.kind)
        .collect()
}

#[test]
fn merge_local_ready_lands_and_the_review_is_stored_with_the_run() {
    let w = world("ready");
    let head = git(&w.worktree, &["rev-parse", "HEAD"]);
    let mut reviewer = FakeReviewer::answering(vec![Ok(answer("ready", json!([])))]);

    let landed = land(&w, &mut reviewer);

    assert!(matches!(landed, Landing::Merged { .. }), "ready lands");
    assert_eq!(git(&w.repo, &["rev-parse", "main"]), head);
    let review = stored(&w);
    assert_eq!(review["status"], "reviewed");
    assert_eq!(review["review"]["verdict"], "ready");
    assert_eq!(review["base_sha"], w.base);
    assert_eq!(review["head_sha"], head);
    assert_eq!(
        kinds(&w),
        ["stage.started", "session.usage", "stage.completed"],
        "the stage is recorded like other sessions"
    );
}

#[test]
fn an_answer_invalid_twice_is_recorded_as_review_unavailable_and_the_run_still_lands() {
    let w = world("invalid");
    let head = git(&w.worktree, &["rev-parse", "HEAD"]);
    let mut reviewer = FakeReviewer::answering(vec![
        Ok("looks fine to me".to_string()),
        Ok(json!({"verdict": "ready"}).to_string()),
    ]);

    let landed = land(&w, &mut reviewer);

    assert!(
        matches!(landed, Landing::Merged { .. }),
        "the run is delivered"
    );
    assert_eq!(git(&w.repo, &["rev-parse", "main"]), head);
    assert_eq!(
        reviewer.prompts.len(),
        2,
        "an invalid answer is retried once"
    );
    assert!(
        reviewer.prompts[1].contains("not valid"),
        "the retry says what was wrong: {}",
        reviewer.prompts[1]
    );
    let review = stored(&w);
    assert_eq!(review["status"], "unavailable");
    assert!(
        review["reason"].as_str().unwrap().contains("invalid"),
        "{review}"
    );
    assert_eq!(
        kinds(&w),
        ["stage.started", "session.usage", "stage.completed"]
    );
}

/// Commit `file` in `dir` as made at `date` (RFC 3339), by author and committer.
fn commit_at(dir: &Path, file: &str, message: &str, date: &str) {
    fs::write(dir.join(file), format!("{message}\n")).unwrap();
    git(dir, &["add", "."]);
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .arg("-C")
        .arg(dir)
        .args(["commit", "-q", "-m", message])
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn event(w: &World, n: u32, stage: &str, kind: &str, at: &str, payload: Value) {
    w.store
        .append_event(&Event {
            schema_version: 1,
            event_id: format!("evt-test-{n}"),
            run_id: "run-1".to_string(),
            project_id: "repo-1".to_string(),
            feature_id: "COM-02".to_string(),
            kind: kind.to_string(),
            stage: Some(stage.to_string()),
            attempt: 1,
            occurred_at: at.to_string(),
            payload,
        })
        .unwrap();
}

/// An in-run review followed by a gate fix, with one commit made in each; the gate fix's commit.
fn gate_fixed(tag: &str) -> (World, String) {
    let w = world(tag);
    event(
        &w,
        1,
        "implement_and_review",
        "stage.started",
        "2020-01-01T00:00:00Z",
        json!({}),
    );
    commit_at(
        &w.worktree,
        "early.txt",
        "implement: early work",
        "2020-01-01T00:30:00Z",
    );
    event(
        &w,
        2,
        "implement_and_review",
        "stage.completed",
        "2020-01-01T01:00:00Z",
        json!({}),
    );
    event(
        &w,
        3,
        "gate_fix",
        "stage.started",
        "2020-01-01T02:00:00Z",
        json!({}),
    );
    commit_at(
        &w.worktree,
        "late.txt",
        "gate fix: add an untested path",
        "2020-01-01T02:30:00Z",
    );
    event(
        &w,
        4,
        "gate_fix",
        "stage.completed",
        "2020-01-01T03:00:00Z",
        json!({}),
    );
    let late = git(&w.worktree, &["rev-parse", "HEAD"]);
    (w, late)
}

#[test]
fn commits_from_fix_sessions_after_the_in_run_review_are_named_in_the_reviewer_input() {
    let (w, late) = gate_fixed("fix-commits");
    let mut reviewer = FakeReviewer::answering(vec![Ok(answer("ready", json!([])))]);

    run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

    let prompt = &reviewer.prompts[0];
    let section = prompt
        .split("# Commits from fix sessions after the in-run review")
        .nth(1)
        .expect("the prompt names the fix sessions' commits")
        .split("\n# ")
        .next()
        .unwrap();
    assert!(section.contains(&late[..12]), "{section}");
    assert!(
        section.contains("gate fix: add an untested path"),
        "{section}"
    );
    assert!(section.contains("gate_fix"), "{section}");
    assert!(!section.contains("implement: early work"), "{section}");
}

#[test]
fn the_stored_review_names_the_commits_made_after_the_in_run_review() {
    let (w, late) = gate_fixed("stored-fix-commits");
    let mut reviewer = FakeReviewer::answering(vec![Ok(answer("ready", json!([])))]);

    run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

    assert_eq!(
        stored(&w)["fix_commits"],
        json!([{"sha": late, "stage": "gate_fix", "subject": "gate fix: add an untested path"}])
    );
}

#[test]
fn a_review_that_stands_after_a_rewrite_names_the_rewritten_fix_commits() {
    let (w, late) = gate_fixed("rewritten-fix-commits");
    let mut reviewer = FakeReviewer::answering(vec![Ok(answer("ready", json!([])))]);
    run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();
    git(
        &w.worktree,
        &["commit", "-q", "--amend", "-m", "gate fix: reworded"],
    );
    let rewritten = git(&w.worktree, &["rev-parse", "HEAD"]);
    assert_ne!(rewritten, late);

    run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

    assert_eq!(reviewer.prompts.len(), 1, "the same diff is reviewed once");
    assert_eq!(
        stored(&w)["fix_commits"],
        json!([{"sha": rewritten, "stage": "gate_fix", "subject": "gate fix: reworded"}])
    );
}

/// The text of the prompt's section headed `# {title}`, up to the next heading.
fn section<'a>(prompt: &'a str, title: &str) -> &'a str {
    prompt
        .split(&format!("\n# {title}\n"))
        .nth(1)
        .unwrap_or_else(|| panic!("the prompt has a section {title}: {prompt}"))
        .split("\n# ")
        .next()
        .unwrap()
}

#[test]
fn the_reviewer_reads_the_notes_the_for_you_items_the_files_outside_the_features_and_the_areas() {
    let w = world("input");
    commit_at(
        &w.worktree,
        "Cargo.lock",
        "chore: lock",
        "2020-01-01T00:00:00Z",
    );
    event(
        &w,
        1,
        "implement_and_review",
        "session.notes",
        "2020-01-01T00:00:00Z",
        json!({"notes": "OK\nskipped the sweep"}),
    );
    event(
        &w,
        2,
        "implement_and_review",
        "session.tasks_for_you",
        "2020-01-01T00:00:00Z",
        json!({"tasks": ["check the login page"]}),
    );
    let mut reviewer = FakeReviewer::answering(vec![Ok(answer("ready", json!([])))]);

    run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

    let prompt = &reviewer.prompts[0];
    assert!(section(prompt, "Spec").contains("COM-02: write mine.txt"));
    assert!(section(prompt, "Run notes").contains("skipped the sweep"));
    assert!(section(prompt, "For you").contains("check the login page"));
    let outside = section(prompt, "Files changed outside the features' files");
    assert!(outside.contains("Cargo.lock"), "{outside}");
    assert!(!outside.contains("mine.txt"), "{outside}");
    let schema = section(prompt, "Answer");
    for area in AREAS {
        assert!(schema.contains(area), "the schema names {area}: {schema}");
    }
    assert!(schema.contains("where_to_look"), "{schema}");
}

#[test]
fn a_prompt_with_long_notes_and_spec_stays_one_argument_and_points_at_the_whole_input() {
    // Linux refuses a single command-line argument longer than this.
    const ARGUMENT_LIMIT: usize = 128 * 1024;
    let w = world("long-input");
    fs::write(w.worktree.join("big.txt"), "changed line\n".repeat(20_000)).unwrap();
    git(&w.worktree, &["add", "."]);
    git(&w.worktree, &["commit", "-q", "-m", "a big change"]);
    let notes: Vec<String> = (0..10_000)
        .map(|n| format!("note {n}: a long note"))
        .collect();
    event(
        &w,
        1,
        "implement_and_review",
        "session.notes",
        "2020-01-01T00:00:00Z",
        json!({"notes": notes}),
    );
    let request = DeliveryReviewRequest {
        spec: "the spec goes on. ".repeat(6_000),
        feature_files: vec!["mine.txt".to_string()],
    };
    // An invalid answer whose error quotes a huge finding: the retry is bounded too.
    let mut huge_finding: Value = serde_json::from_str(&answer("ready", json!([]))).unwrap();
    huge_finding["findings"] = json!(["x".repeat(200_000)]);
    let mut reviewer = FakeReviewer::answering(vec![
        Ok(huge_finding.to_string()),
        Ok(answer("ready", json!([]))),
    ]);

    run_delivery_review(&w.store, "run-1", &request, &mut reviewer).unwrap();

    assert_eq!(reviewer.prompts.len(), 2);
    for prompt in &reviewer.prompts {
        assert!(
            prompt.len() < ARGUMENT_LIMIT,
            "the prompt is {} bytes",
            prompt.len()
        );
        assert!(
            section(prompt, "Answer").contains("where_to_look"),
            "the answer schema is kept"
        );
    }
    let input = reviewer.prompts[0]
        .lines()
        .find_map(|line| line.split("the whole input is in ").nth(1))
        .expect("the prompt says where the whole input is")
        .trim_end_matches(']');
    let whole = fs::read_to_string(input).unwrap();
    assert!(
        whole.contains("note 9999: a long note"),
        "the file keeps every note"
    );
    assert!(
        whole.contains(&request.spec),
        "the file keeps the whole spec"
    );
}

/// Land the run, with `moved` run on the base checkout after the first review and `checked` run on the
/// worktree by the check after a catch-up rebase.
fn land_while_base_moves(
    w: &World,
    reviewer: &mut FakeReviewer,
    checked: &dyn Fn(&Path),
) -> Landing<String> {
    let mut reviews = 0;
    land_on_target_reviewed(
        &w.store,
        "run-1",
        false,
        true,
        &mut |reason| Ok(Some(reason)),
        &mut || {
            checked(&w.worktree);
            Ok(None)
        },
        &mut || {
            let outcome = run_delivery_review(&w.store, "run-1", &request(), reviewer)?;
            reviews += 1;
            if reviews == 1 {
                fs::write(w.repo.join("other.txt"), "other\n").unwrap();
                git(&w.repo, &["add", "."]);
                git(&w.repo, &["commit", "-q", "-m", "someone else"]);
            }
            Ok(match outcome {
                DeliveryReviewOutcome::Reviewed(review) => review.hold_reason(),
                DeliveryReviewOutcome::Unavailable { .. } => None,
            })
        },
    )
    .unwrap()
}

#[test]
fn a_catch_up_rebase_that_leaves_the_diff_unchanged_is_not_reviewed_again() {
    let w = world("rebase-same");
    let mut reviewer = FakeReviewer::answering(vec![Ok(answer("ready", json!([])))]);

    let landed = land_while_base_moves(&w, &mut reviewer, &|_| {});

    assert!(matches!(landed, Landing::Merged { .. }), "the run lands");
    assert_eq!(reviewer.prompts.len(), 1, "the same diff is reviewed once");
    assert_eq!(stored(&w)["status"], "reviewed");
    assert_eq!(
        kinds(&w)
            .iter()
            .filter(|k| k.as_str() == "stage.started")
            .count(),
        1
    );
}

#[test]
fn a_catch_up_rebase_that_changed_the_diff_is_reviewed_again_and_a_hold_stops_the_landing() {
    let w = world("rebase-changed");
    let mut reviewer = FakeReviewer::answering(vec![
        Ok(answer("ready", json!([]))),
        Ok(answer("hold", critical_finding())),
    ]);

    let landed = land_while_base_moves(&w, &mut reviewer, &|worktree| {
        fs::write(worktree.join("fixed.txt"), "fixed\n").unwrap();
        git(worktree, &["add", "."]);
        git(worktree, &["commit", "-q", "-m", "rebase fix"]);
    });

    assert!(
        matches!(landed, Landing::Stopped(_)),
        "the second review holds"
    );
    assert_eq!(reviewer.prompts.len(), 2);
    assert!(reviewer.prompts[1].contains("+fixed"));
    assert_ne!(
        git(&w.repo, &["rev-parse", "main"]),
        git(&w.worktree, &["rev-parse", "HEAD"]),
        "main is not fast-forwarded"
    );
}

#[test]
fn only_a_merge_local_run_the_hold_stopped_is_held_by_the_delivery_review() {
    let w = world("held-by");
    let mut record = w.store.load("run-1").unwrap();
    record.delivery = Delivery::MergeLocal;
    let hold = "held by delivery review: 1 critical finding; the branch and worktree are kept";
    let ended = |ending: &str, reason: &str| Event {
        schema_version: 1,
        event_id: format!("evt-{ending}"),
        run_id: "run-1".to_string(),
        project_id: "repo-1".to_string(),
        feature_id: "COM-02".to_string(),
        kind: "run.completed".to_string(),
        stage: None,
        attempt: 1,
        occurred_at: "2026-01-01T00:00:00Z".to_string(),
        payload: json!({"ending": ending, "reason": reason}),
    };

    assert!(held_by_delivery_review(&record, &[ended("blocked", hold)]));
    assert!(!held_by_delivery_review(
        &record,
        &[ended("blocked", "the gate failed")]
    ));
    assert!(!held_by_delivery_review(
        &record,
        &[ended("blocked", hold), ended("merged", "merged anyway")]
    ));
    record.delivery = Delivery::Review;
    assert!(!held_by_delivery_review(&record, &[ended("blocked", hold)]));
}

#[test]
fn a_final_diff_that_cannot_be_read_is_recorded_as_review_unavailable() {
    let w = world("no-target");
    git(&w.repo, &["branch", "-m", "main", "trunk"]);
    let mut reviewer = FakeReviewer::answering(vec![Ok(answer("ready", json!([])))]);

    let outcome = run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

    assert!(
        matches!(&outcome, DeliveryReviewOutcome::Unavailable { reason } if reason.contains("merge-base")),
        "{outcome:?}"
    );
    assert!(reviewer.prompts.is_empty());
    assert_eq!(stored(&w)["status"], "unavailable");
}

#[test]
fn the_projects_reviewer_agent_reviews_read_only_and_its_usage_is_recorded() {
    let w = world("agent");
    let bin = w.repo.parent().unwrap().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let result = json!({
        "type": "result",
        "result": answer("ready", json!([])),
        "usage": {"input_tokens": 5, "output_tokens": 3},
        "num_turns": 2,
    });
    fs::write(bin.join("result.json"), format!("{result}\n")).unwrap();
    let program = bin.join("claude");
    fs::write(
        &program,
        format!(
            "#!/bin/sh\npwd > '{dir}/cwd'\nprintf '%s\\n' \"$@\" > '{dir}/args'\ncat '{dir}/result.json'\n",
            dir = bin.display()
        ),
    )
    .unwrap();
    fs::set_permissions(
        &program,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let mut reviewer = AgentDeliveryReviewer {
        agent: ReviewerAgent {
            program,
            harness: "claude".to_string(),
            model: "the-reviewer-model".to_string(),
            thinking: None,
        },
        cwd: w.worktree.clone(),
        log: bin.join("reviewer.log"),
        timeout: Duration::from_secs(30),
    };

    let outcome = run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

    assert!(
        matches!(outcome, DeliveryReviewOutcome::Reviewed(_)),
        "{outcome:?}"
    );
    let args = fs::read_to_string(bin.join("args")).unwrap();
    assert!(args.contains("the-reviewer-model"), "{args}");
    assert!(args.contains("--output-format\njson"), "{args}");
    assert!(
        !args.contains("Edit") && !args.contains("Write"),
        "read-only: {args}"
    );
    assert_eq!(
        fs::canonicalize(fs::read_to_string(bin.join("cwd")).unwrap().trim()).unwrap(),
        fs::canonicalize(&w.worktree).unwrap()
    );
    let usage = w
        .store
        .events("run-1")
        .unwrap()
        .into_iter()
        .find(|e| e.kind == "session.usage")
        .expect("the reviewer's usage is recorded");
    assert_eq!(usage.payload["input_tokens"], 5);
    assert_eq!(usage.payload["turns"], 2);
}

#[test]
fn a_reviewer_that_fails_is_recorded_as_review_unavailable() {
    let w = world("agent-failed");
    let mut reviewer = FakeReviewer::answering(vec![Err("pi exited with 1".to_string())]);

    let outcome = run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

    assert_eq!(
        outcome,
        DeliveryReviewOutcome::Unavailable {
            reason: "pi exited with 1".to_string()
        }
    );
    assert_eq!(reviewer.prompts.len(), 1, "an agent failure is not retried");
    assert_eq!(stored(&w)["reason"], "pi exited with 1");
}

#[test]
fn a_review_that_was_unavailable_is_tried_again_on_the_same_diff() {
    let w = world("unavailable-again");
    let mut failing = FakeReviewer::answering(vec![Err("pi timed out".to_string())]);
    let first = run_delivery_review(&w.store, "run-1", &request(), &mut failing).unwrap();
    assert!(
        matches!(first, DeliveryReviewOutcome::Unavailable { .. }),
        "{first:?}"
    );
    let mut recovered = FakeReviewer::answering(vec![Ok(answer("ready", json!([])))]);

    let again = run_delivery_review(&w.store, "run-1", &request(), &mut recovered).unwrap();

    assert_eq!(recovered.prompts.len(), 1, "the reviewer is asked again");
    assert!(
        matches!(&again, DeliveryReviewOutcome::Reviewed(review) if review.verdict() == "ready"),
        "{again:?}"
    );
    assert_eq!(stored(&w)["status"], "reviewed");
}

#[test]
fn the_final_diff_runs_no_textconv_filter_and_shows_the_stored_changes() {
    let w = world("textconv");
    let root = w.repo.parent().unwrap();
    let marker = root.join("textconv-ran");
    let filter = root.join("shout.sh");
    fs::write(
        &filter,
        format!(
            "#!/bin/sh\ntouch '{}'\ntr a-z A-Z < \"$1\"\n",
            marker.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&filter, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    fs::write(w.repo.join(".git/info/attributes"), "*.txt diff=shout\n").unwrap();
    git(
        &w.repo,
        &["config", "diff.shout.textconv", filter.to_str().unwrap()],
    );
    let mut reviewer = FakeReviewer::answering(vec![Ok(answer("ready", json!([])))]);

    run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

    assert!(
        reviewer.prompts[0].contains("+mine") && !reviewer.prompts[0].contains("+MINE"),
        "the reviewer reads the stored changes: {}",
        reviewer.prompts[0]
    );
    assert!(!marker.exists(), "no textconv filter ran");
}

#[test]
fn the_final_diff_names_a_deleted_file_without_its_lines() {
    let w = world("deleted");
    git(&w.worktree, &["rm", "-q", "a.txt"]);
    fs::write(w.worktree.join("mine.txt"), "mine\nedited-line\n").unwrap();
    git(&w.worktree, &["commit", "-q", "-am", "delete and edit"]);
    let mut reviewer = FakeReviewer::answering(vec![Ok(answer("ready", json!([])))]);

    run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

    let file = w
        .store
        .read_run_file("run-1", "delivery-review.diff", 1 << 20)
        .unwrap()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    for text in [reviewer.prompts[0].as_str(), file.as_str()] {
        assert!(text.contains("a.txt"), "the deleted file is named: {text}");
        assert!(text.contains("+edited-line"), "the edit stays: {text}");
        assert!(
            !text.lines().any(|l| l == "-a"),
            "no line of the deleted file: {text}"
        );
    }
}

// ---------------------------------------------------------------- the reviewer agent's process

/// A pi delivery reviewer whose program is a script of `body`, in a scratch folder of its own.
fn pi_reviewer(tag: &str, body: &str, timeout: Duration) -> (AgentDeliveryReviewer, PathBuf) {
    let dir = orq_test_support::process_temp_dir().join(format!("delivery-reviewer-{tag}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let program = dir.join("pi");
    fs::write(&program, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(
        &program,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let reviewer = AgentDeliveryReviewer {
        agent: ReviewerAgent {
            program,
            harness: "pi".to_string(),
            model: "the-reviewer-model".to_string(),
            thinking: Some("medium".to_string()),
        },
        cwd: dir.clone(),
        log: dir.join("reviewer.log"),
        timeout,
    };
    (reviewer, dir)
}

/// Whether `pid` is a running process: a zombie, killed but not yet reaped by whoever adopted
/// it, is not running. Its state is the field after the `(comm)` of `/proc/<pid>/stat`.
fn process_is_alive(pid: &str) -> bool {
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let state = stat
        .rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().next());
    !matches!(state, None | Some("Z") | Some("X"))
}

fn review_error(reviewer: &mut AgentDeliveryReviewer) -> String {
    match reviewer.review("the prompt") {
        Ok(answer) => panic!("the review answered: {}", answer.text),
        Err(reason) => reason,
    }
}

#[test]
fn a_pi_reviewer_runs_read_only_without_the_checkouts_extensions_mcp_servers_or_context() {
    // The reviewer runs in its scratch folder, so the script's relative paths land there.
    let (mut reviewer, dir) = pi_reviewer(
        "pi-argv",
        "printf '%s\\n' \"$@\" > args\necho the-answer\n",
        Duration::from_secs(30),
    );

    let answer = reviewer.review("the prompt").unwrap();

    assert_eq!(answer.text.trim(), "the-answer");
    assert!(answer.usage.is_none(), "pi's usage is not known");
    let args: Vec<String> = fs::read_to_string(dir.join("args"))
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    for flag in [
        "-p",
        "--no-session",
        "--no-extensions",
        "--no-mcp",
        "--no-context-files",
    ] {
        assert!(args.iter().any(|a| a == flag), "{flag} in {args:?}");
    }
    let tools = args.iter().position(|a| a == "--tools").expect("--tools");
    assert_eq!(args[tools + 1], "read,grep,find,ls", "{args:?}");
    let thinking = args
        .iter()
        .position(|a| a == "--thinking")
        .expect("--thinking");
    assert_eq!(args[thinking + 1], "medium", "{args:?}");
    assert_eq!(
        args.last().map(String::as_str),
        Some("the prompt"),
        "{args:?}"
    );
}

#[test]
fn a_hanging_reviewer_is_stopped_with_what_it_started() {
    let (mut reviewer, dir) = pi_reviewer(
        "hangs",
        "sleep 300 &\necho $! > child.pid\nwait\n",
        Duration::from_secs(1),
    );
    let pid_file = dir.join("child.pid");

    let started = std::time::Instant::now();
    let reason = review_error(&mut reviewer);

    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    assert!(reason.contains("did not answer"), "{reason}");
    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_string();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while process_is_alive(&pid) && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !process_is_alive(&pid),
        "the reviewer's child {pid} is still running"
    );
}

#[test]
fn a_reviewer_that_exits_nonzero_gives_no_answer() {
    let (mut reviewer, _dir) =
        pi_reviewer("exits-3", "echo '{}'\nexit 3\n", Duration::from_secs(30));

    let reason = review_error(&mut reviewer);

    assert!(reason.contains("the delivery reviewer failed"), "{reason}");
}

#[test]
fn a_reviewer_that_cannot_start_gives_no_answer() {
    let (mut reviewer, dir) = pi_reviewer("missing", "", Duration::from_secs(30));
    fs::remove_file(dir.join("pi")).unwrap();

    let reason = review_error(&mut reviewer);

    assert!(reason.contains("could not start"), "{reason}");
}

#[test]
fn an_answer_over_the_size_limit_gives_no_answer() {
    let (mut reviewer, _dir) = pi_reviewer(
        "too-long",
        "head -c 5000000 /dev/zero | tr '\\0' a\n",
        Duration::from_secs(30),
    );

    let reason = review_error(&mut reviewer);

    assert!(reason.contains("bytes"), "{reason}");
}
