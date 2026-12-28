//! A delivery review reads exactly what a run delivers, the diff from the merge base of its target
//! branch to the run's head, once, before the run is delivered. It only reports: whatever its verdict, a
//! merge-local run lands, and a failure of the review itself never fails the run.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use orq_orchestrator::{
    delivery_review_files, fix_now_findings, land_on_target_reviewed, review_ready_message,
    run_delivery_review, AgentDeliveryReviewer, DeliveryReviewOutcome, DeliveryReviewRequest,
    DeliveryReviewer, Event, Landing, ReviewFailure, ReviewerAgent, ReviewerAnswer,
};
use serde_json::{json, Value};

use crate::support::{append_event, commit_file, git, repo_world, RepoWorld as World};

/// A repository on `main` with a linked worktree on `fix--COM-02` holding one commit of its own.
pub(crate) fn world(tag: &str) -> World {
    repo_world("orq-delivery-review", tag, Default::default())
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
    fn review(&mut self, prompt: &str) -> Result<ReviewerAnswer, ReviewFailure> {
        self.prompts.push(prompt.to_string());
        let answer = if self.answers.is_empty() {
            Err("the fake reviewer has no more answers".to_string())
        } else {
            self.answers.remove(0)
        };
        Ok(ReviewerAnswer {
            text: answer?,
            usage: None,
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

/// The review hook a merge-local landing runs before each fast-forward; it only reports.
fn land(w: &World, reviewer: &mut FakeReviewer) -> Landing<String> {
    land_run(w, "run-1", reviewer)
}

fn land_run(w: &World, run: &str, reviewer: &mut FakeReviewer) -> Landing<String> {
    land_on_target_reviewed(
        &w.store,
        run,
        false,
        true,
        &mut |reason| Ok(Some(reason)),
        &mut || Ok(None),
        &mut || {
            run_delivery_review(&w.store, run, &request(), reviewer)?;
            Ok(None)
        },
    )
    .unwrap()
}

pub(crate) fn stored(w: &World) -> Value {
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
        ["stage.started", "stage.completed"],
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
    assert_eq!(kinds(&w), ["stage.started", "stage.completed"]);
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
    // A reviewer that sees only the files it is given gets every file its prompt names.
    let given = delivery_review_files(&w.store, "run-1").unwrap();
    assert!(given.contains(&PathBuf::from(input)), "{given:?}");
    let diff = given
        .iter()
        .find(|file| file.ends_with("delivery-review.diff"))
        .unwrap();
    assert!(diff.is_file());
    assert!(reviewer.prompts[0].contains(diff.to_str().unwrap()));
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
            run_delivery_review(&w.store, "run-1", &request(), reviewer)?;
            reviews += 1;
            if reviews == 1 {
                fs::write(w.repo.join("other.txt"), "other\n").unwrap();
                git(&w.repo, &["add", "."]);
                git(&w.repo, &["commit", "-q", "-m", "someone else"]);
            }
            Ok(None)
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
fn a_catch_up_rebase_that_changed_the_diff_is_reviewed_again() {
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

    assert!(matches!(landed, Landing::Merged { .. }), "the run lands");
    assert_eq!(reviewer.prompts.len(), 2);
    assert!(reviewer.prompts[1].contains("+fixed"));
    assert_eq!(stored(&w)["review"]["verdict"], "hold");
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
fn the_projects_reviewer_agent_reviews_read_only() {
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
    assert!(
        w.store
            .events("run-1")
            .unwrap()
            .iter()
            .all(|e| e.kind != "session.usage"),
        "no usage is recorded"
    );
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
pub(crate) fn pi_reviewer(
    tag: &str,
    body: &str,
    timeout: Duration,
) -> (AgentDeliveryReviewer, PathBuf) {
    let dir = orq_test_support::process_temp_dir().join(format!("delivery-reviewer-{tag}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let program = dir.join("pi");
    orq_test_support::write_executable(&program, &format!("#!/bin/sh\n{body}"));
    let reviewer = AgentDeliveryReviewer {
        agent: ReviewerAgent {
            program,
            harness: "pi".to_string(),
            model: "the-reviewer-model".to_string(),
            thinking: Some("medium".to_string()),
        },
        cwd: dir.clone(),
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
        Err(failure) => failure.why,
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
fn an_answer_without_end_is_stopped_at_the_size_limit() {
    let line = "a".repeat(1000);
    for (tag, body) in [
        ("one-line", "exec tr '\\0' a < /dev/zero\n".to_string()),
        ("many-lines", format!("exec yes {line}\n")),
        // It does not end when its output is closed.
        ("lingers", format!("yes {line}\nexec sleep 300\n")),
    ] {
        let tag = format!("too-long-{tag}");
        let (mut reviewer, _dir) = pi_reviewer(&tag, &body, Duration::from_secs(20));

        let reason = review_error(&mut reviewer);

        assert!(reason.contains("bytes"), "{tag}: {reason}");
    }
}

/// A finding in `area` the reviewer judged `severity`, with what to do about it.
pub(crate) fn acted_finding(area: &str, severity: &str, action: &str, why: &str) -> Value {
    json!({
        "area": area,
        "severity": severity,
        "action": action,
        "why": why,
        "file": "mine.txt",
        "line": 1,
        "problem": format!("{action}: mine.txt is off"),
        "failure_scenario": "a reader of mine.txt sees the wrong owner",
        "check": "compare mine.txt with the spec",
    })
}

/// An answer in the summary-and-recommendation form, with no overall verdict of its own.
pub(crate) fn recommended_answer(recommendation: &str, findings: Value) -> String {
    let mut answer: Value = serde_json::from_str(&answer("ready", findings)).unwrap();
    let fields = answer.as_object_mut().unwrap();
    fields.remove("verdict");
    fields.insert(
        "summary".to_string(),
        json!("Adds mine.txt. Safe to keep; one wording point for later."),
    );
    fields.insert("recommendation".to_string(), json!(recommendation));
    fields.insert(
        "recommendation_reason".to_string(),
        json!("The only finding is worth a small follow-up."),
    );
    answer.to_string()
}

#[test]
fn an_answer_with_a_summary_a_recommendation_and_finding_actions_is_stored_with_them() {
    let w = world("recommended");
    let findings = json!([acted_finding(
        "functional_correctness",
        "low",
        "new feature",
        "only matters if mine.txt is read by a program later"
    )]);
    let mut reviewer =
        FakeReviewer::answering(vec![Ok(recommended_answer("keep, fix later", findings))]);

    run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

    let review = &stored(&w)["review"];
    assert_eq!(
        review["summary"],
        "Adds mine.txt. Safe to keep; one wording point for later."
    );
    assert_eq!(review["recommendation"], "keep, fix later");
    assert_eq!(
        review["recommendation_reason"],
        "The only finding is worth a small follow-up."
    );
    let finding = &review["findings"][0];
    assert_eq!(finding["action"], "new feature");
    assert_eq!(
        finding["why"],
        "only matters if mine.txt is read by a program later"
    );
    assert_eq!(
        finding["severity"], "low",
        "the reviewer's own judgement, not the critical area's severity"
    );
    assert_eq!(review["verdict"], "check findings");
}

#[test]
fn a_keep_recommendation_beside_a_fix_now_finding_is_stored_as_fix_now() {
    let w = world("contradicted");
    let findings = json!([
        acted_finding(
            "maintainability",
            "medium",
            "optional",
            "only if the file grows"
        ),
        acted_finding(
            "security",
            "high",
            "fix now",
            "real leak for any reader of mine.txt"
        ),
    ]);
    let mut reviewer = FakeReviewer::answering(vec![Ok(recommended_answer("keep", findings))]);

    run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

    let review = &stored(&w)["review"];
    assert_eq!(review["recommendation"], "fix now");
    assert_eq!(
        review["verdict"], "hold",
        "the derived verdict follows the recommendation"
    );
}

#[test]
fn the_runs_detail_says_the_recommendation_and_how_many_findings_drive_it() {
    let w = world("detail");
    let findings = json!([
        acted_finding("testing", "medium", "new feature", "a later caller"),
        acted_finding("complexity", "low", "optional", "tidier"),
        acted_finding("regression", "high", "new feature", "an old route"),
    ]);
    let mut reviewer =
        FakeReviewer::answering(vec![Ok(recommended_answer("keep, fix later", findings))]);

    let outcome = run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

    let DeliveryReviewOutcome::Reviewed(review) = outcome else {
        panic!("{outcome:?}");
    };
    let detail = review.detail().expect("a recommended review has a detail");
    assert!(detail.contains("keep, fix later"), "{detail}");
    assert!(detail.contains("2 new-feature findings"), "{detail}");
}

#[test]
fn the_review_ready_notification_says_the_delivery_reviews_recommendation() {
    let w = world("notified");
    let findings = json!([acted_finding(
        "testing",
        "medium",
        "new feature",
        "a later caller"
    )]);
    let mut reviewer =
        FakeReviewer::answering(vec![Ok(recommended_answer("keep, fix later", findings))]);
    let outcome = run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();
    let DeliveryReviewOutcome::Reviewed(review) = outcome else {
        panic!("{outcome:?}");
    };
    let url = "https://gitlab.example/o/r/-/merge_requests/7";

    let message = review_ready_message(
        "my-repo",
        "gitlab",
        true,
        url,
        "fix--COM-01",
        review.detail().as_deref(),
    );

    assert!(message.contains("keep, fix later"), "{message}");
    assert!(message.contains("1 new-feature finding"), "{message}");
    assert!(message.contains(url), "{message}");
}

#[test]
fn the_note_posted_to_the_request_starts_with_the_summary_and_lists_findings_under_their_action() {
    let w = world("posted");
    let remote = "https://github.example/o/r.git";
    git(&w.repo, &["remote", "add", "origin", remote]);
    let mut later = acted_finding("testing", "medium", "new feature", "a later caller");
    later["line"] = json!(40);
    let urgent = acted_finding("security", "high", "fix now", "a real 500");
    let mut reviewer = FakeReviewer::answering(vec![Ok(recommended_answer(
        "fix now",
        json!([later, urgent]),
    ))]);
    run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();
    w.store
        .append_event(&Event {
            schema_version: 1,
            event_id: "evt-review".to_string(),
            run_id: "run-1".to_string(),
            project_id: "repo-1".to_string(),
            feature_id: "COM-02".to_string(),
            kind: "review.created".to_string(),
            stage: Some("review".to_string()),
            attempt: 1,
            occurred_at: "2026-12-21T00:00:00Z".to_string(),
            payload: json!({"url": "https://example/3", "id": "3"}),
        })
        .unwrap();
    let reviews = "repos/o/r/pulls/3/reviews";
    let graphql = |operation: &'static str| {
        [
            "api",
            "--hostname",
            "github.example",
            "graphql",
            "-f",
            operation,
        ]
    };
    let page = |connection: &str| {
        json!({"data": {"repository": {"pullRequest": {connection: {"nodes": []}}}}}).to_string()
    };
    let provider = orq_test_support::FakeProvider::builder()
        .reply(&graphql("operationName=OrqReviews"), &page("reviews"))
        .reply(&graphql("operationName=OrqThreads"), &page("reviewThreads"))
        .reply(
            &[
                "api",
                "--hostname",
                "github.example",
                "--method",
                "POST",
                reviews,
            ],
            "{\"id\":1}",
        )
        .build();

    let not_posted = orq_orchestrator::post_delivery_review(
        &w.store,
        "run-1",
        &provider.gh(),
        Duration::from_secs(10),
    );

    assert_eq!(not_posted, None);
    let posted = provider
        .calls()
        .into_iter()
        .find(|c| c.args[4] == "POST" && c.args[5] == reviews)
        .expect("the review is posted");
    let input = posted.args.iter().position(|a| a == "--input").unwrap();
    let request: Value =
        serde_json::from_slice(&fs::read(&posted.args[input + 1]).unwrap()).unwrap();
    let body = request["body"].as_str().unwrap();
    let at = |text: &str| {
        body.find(text)
            .unwrap_or_else(|| panic!("{text:?} is not in {body}"))
    };
    let summary = at("Adds mine.txt. Safe to keep");
    let recommendation = at("fix now");
    let reason = at("The only finding is worth a small follow-up.");
    let fix_now = at("fix now: mine.txt is off");
    let new_feature = at("new feature: mine.txt is off");
    assert!(
        summary < recommendation && recommendation < reason,
        "{body}"
    );
    assert!(
        reason < fix_now,
        "the findings come after the recommendation: {body}"
    );
    assert!(
        fix_now < new_feature,
        "findings are listed by action, fix now first: {body}"
    );
    // The why is with the finding's details: in its line comment, or folded in the summary.
    let all = request.to_string();
    assert!(all.contains("a real 500"), "each finding says why: {all}");
}

#[test]
fn a_send_back_starts_with_the_fix_now_findings_chosen() {
    let w = world("preselected");
    let findings = json!([
        acted_finding("testing", "medium", "new feature", "a later caller"),
        acted_finding("security", "high", "fix now", "a real 500"),
        acted_finding("complexity", "low", "optional", "tidier"),
        acted_finding("regression", "critical", "fix now", "an old route breaks"),
    ]);
    let mut reviewer = FakeReviewer::answering(vec![
        Ok(recommended_answer("fix now", findings)),
        Ok(answer("hold", critical_finding())),
    ]);
    run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

    assert_eq!(fix_now_findings(&stored(&w)), vec![1, 3]);

    // A review from before actions has none chosen for it.
    fs::write(w.worktree.join("mine.txt"), "mine, again\n").unwrap();
    git(&w.worktree, &["commit", "-qam", "again"]);
    run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();
    assert_eq!(fix_now_findings(&stored(&w)), Vec::<usize>::new());
}

// ---------------------------------------------------------------- old problems and earlier send backs

/// `finding`, which the reviewer says was `origin`.
fn from_before(mut finding: Value, origin: &str) -> Value {
    finding["origin"] = json!(origin);
    finding
}

#[test]
fn an_old_problem_marked_fix_now_is_listed_but_not_to_fix_now() {
    let w = world("old-problem");
    let old = acted_finding("security", "critical", "fix now", "a real leak");
    let mut agents = FakeAgents {
        reviewer: FakeReviewer::answering(vec![Ok(recommended_answer(
            "fix now",
            json!([from_before(old, "already there")]),
        ))]),
        second: FakeReviewer::answering(vec![]),
    };

    reviewed_detail(&w, &mut agents);

    let stored = stored(&w);
    assert_eq!(stored["review"]["findings"][0]["action"], "new feature");
    assert_eq!(stored["review"]["findings"][0]["origin"], "already there");
    assert_eq!(stored["review"]["recommendation"], "keep, fix later");
    assert_eq!(fix_now_findings(&stored), Vec::<usize>::new());
    assert!(agents.second.prompts.is_empty(), "nothing to fix now");
    let asked = section(&agents.reviewer.prompts[0], "Answer");
    for origin in ["this run", "made worse", "already there", "cannot tell"] {
        assert!(asked.contains(&format!("\"{origin}\"")), "{asked}");
    }
}

/// `run-1`, reviewed as `fix_now_review` does, then sent back as the `sent` payloads say, each cancelled
/// but for the last, and carried on as `run-2`, reviewed the same way: the prompts of the second round's
/// review and second look.
fn second_round(w: &World, sent: &[Value]) -> [String; 2] {
    let nobody = || FakeReviewer::answering(vec![]);
    reviewed_detail(w, &mut fix_now_review(nobody()));
    for (n, payload) in sent.iter().enumerate() {
        if n > 0 {
            orq_orchestrator::cancel_send_back(&w.store, "run-1").unwrap();
        }
        append_event(
            &w.store,
            "run-1",
            "delivery_review.sent_back",
            payload.clone(),
        );
    }
    carried_on(w);
    let mut agents = fix_now_review(nobody());
    run_delivery_review(&w.store, "run-2", &request(), &mut agents).unwrap();
    [
        agents.reviewer.prompts.remove(0),
        agents.second.prompts.remove(0),
    ]
}

/// `run-1` is resumed as `run-2`, on its branch and worktree.
fn carried_on(w: &World) {
    carried_on_as(w, "run-1", "run-2");
}

/// The run `from` is resumed as `next`, on its branch and worktree.
fn carried_on_as(w: &World, from: &str, next: &str) {
    let mut record = w.store.load(from).unwrap();
    record.run_id = next.to_string();
    w.store.create(&record).unwrap();
    append_event(&w.store, from, "run.resumed", json!({"resumed_as": next}));
    append_event(
        &w.store,
        next,
        "run.sessions_carried",
        json!({"from": from, "sessions": []}),
    );
}

/// The changes of earlier rounds that the reviewers of `run` were given.
fn changes_before(w: &World, run: &str) -> String {
    let file = "delivery-review-before.diff";
    let diff = w.store.read_run_file(run, file, 1 << 20).unwrap();
    String::from_utf8(diff.expect("the earlier rounds are given")).unwrap()
}

/// The earlier send backs `prompt` gives, as its reader parses them.
fn earlier_send_backs(prompt: &str) -> Value {
    let given = section(prompt, "Earlier send backs of this work");
    let (start, end) = (given.find("\n[").unwrap(), given.rfind(']').unwrap());
    serde_json::from_str(&given[start..=end]).unwrap()
}

#[test]
fn the_second_rounds_review_and_second_look_get_the_owners_note_but_not_a_cancelled_ones() {
    let w = world("second-round");

    let prompts = second_round(
        &w,
        &[
            json!({"findings": [0], "note": "drop the orders table"}),
            json!({"findings": [1], "note": "a blank date stays today"}),
        ],
    );

    for prompt in prompts {
        assert!(!prompt.contains("drop the orders table"), "{prompt}");
        let given = earlier_send_backs(&prompt);
        assert_eq!(given.as_array().unwrap().len(), 1, "{given}");
        assert_eq!(given[0]["owner_note"], "a blank date stays today");
        let findings = given[0]["findings"].as_array().unwrap();
        let sent: Vec<&Value> = findings.iter().map(|f| &f["sent_back"]).collect();
        assert_eq!(sent, [false, true, false], "{given}");
        assert_eq!(findings[1]["problem"], "fix now: mine.txt is off");
    }
}

#[test]
fn a_send_back_orq_made_by_itself_is_not_given_as_the_owners_decision() {
    let w = world("automatic");

    let prompts = second_round(
        &w,
        &[json!({"findings": [1], "note": "sent back automatically", "by": "orq"})],
    );

    for prompt in prompts {
        let given = &earlier_send_backs(&prompt)[0];
        assert!(given.get("owner_note").is_none(), "{given}");
        assert_eq!(given["made_by"], "orq", "{given}");
        assert_eq!(given["findings"][1]["sent_back"], true, "{given}");
    }
}

#[test]
fn a_secret_in_an_earlier_send_back_is_hidden_also_where_a_long_note_is_cut() {
    let secret = "ghp_0123456789abcdefghij0123";
    // The history is cut to a size below this note's: the secret is at each place a cut could be.
    let long = format!("{secret} ").repeat(2_000);
    for (tag, note) in [("secret", format!("keep {secret} as it is")), ("cut", long)] {
        let w = world(tag);
        let prompts = second_round(&w, &[json!({"findings": [1], "note": note})]);

        for prompt in prompts {
            assert!(!prompt.contains("ghp_"), "{tag}: {prompt}");
            assert_eq!(earlier_send_backs(&prompt)[0]["made_by"], "the owner");
        }
    }
}

#[test]
fn before_the_run_is_before_its_first_round_also_when_that_round_is_merged() {
    let w = world("first-round");
    let mut first = FakeReviewer::answering(vec![Ok(answer("ready", json!([])))]);
    assert!(matches!(land(&w, &mut first), Landing::Merged { .. }));
    carried_on(&w);
    git(&w.worktree, &["rm", "-q", "a.txt"]);
    git(&w.worktree, &["commit", "-q", "-m", "delete a.txt"]);
    let mut agents = fix_now_review(FakeReviewer::answering(vec![]));

    run_delivery_review(&w.store, "run-2", &request(), &mut agents).unwrap();

    let file = "delivery-review-before.diff";
    for prompt in [&agents.reviewer.prompts[0], &agents.second.prompts[0]] {
        let given = section(prompt, "The code from before the run");
        assert!(given.contains(&w.base) && given.contains(file), "{given}");
    }
    let diff = changes_before(&w, "run-2");
    assert!(diff.contains("+mine"), "the merged round's change: {diff}");
}

#[test]
fn what_others_merged_after_an_earlier_round_is_not_given_as_that_rounds() {
    let w = world("others-merged");
    let mut first = FakeReviewer::answering(vec![Ok(answer("ready", json!([])))]);
    assert!(matches!(land(&w, &mut first), Landing::Merged { .. }));
    commit_file(&w.repo, "other.txt", "other\n", "someone else");
    git(&w.worktree, &["merge", "-q", "--ff-only", "main"]);
    carried_on(&w);
    commit_file(&w.worktree, "again.txt", "again\n", "the second round");
    let mut agents = fix_now_review(FakeReviewer::answering(vec![]));

    run_delivery_review(&w.store, "run-2", &request(), &mut agents).unwrap();

    let diff = changes_before(&w, "run-2");
    assert!(diff.contains("+mine"), "the merged round's change: {diff}");
    assert!(!diff.contains("other.txt"), "someone else's change: {diff}");
}

#[test]
fn an_earlier_round_that_was_merged_outside_orq_is_not_old() {
    for (tag, how) in [("merged", "--no-ff"), ("squashed", "--squash")] {
        let w = world(tag);
        reviewed_detail(&w, &mut fix_now_review(FakeReviewer::answering(vec![])));
        let delivered = git(&w.worktree, &["rev-parse", "HEAD"]);
        git(&w.repo, &["merge", "-q", "--no-commit", how, &delivered]);
        git(&w.repo, &["commit", "-q", "-m", "merge the first round"]);
        git(&w.worktree, &["reset", "-q", "--hard", "main"]);
        carried_on(&w);
        commit_file(&w.worktree, "again.txt", "again\n", "the second round");
        let mut agents = fix_now_review(FakeReviewer::answering(vec![]));

        run_delivery_review(&w.store, "run-2", &request(), &mut agents).unwrap();

        let diff = changes_before(&w, "run-2");
        assert!(diff.contains("+mine"), "{tag}: {diff}");
        // A squash leaves no trace of the round's own commits, so it is not said to be merged for sure.
        let unsure = diff.contains("may not have been merged");
        assert_eq!(unsure, tag == "squashed", "{diff}");
    }
}

#[test]
fn an_earlier_round_whose_commits_were_dropped_is_not_said_to_be_merged() {
    let w = world("dropped");
    reviewed_detail(&w, &mut fix_now_review(FakeReviewer::answering(vec![])));
    commit_file(&w.repo, "other.txt", "other\n", "someone else");
    git(&w.worktree, &["reset", "-q", "--hard", "main"]);
    carried_on(&w);
    commit_file(&w.worktree, "again.txt", "again\n", "the second round");
    let mut agents = fix_now_review(FakeReviewer::answering(vec![]));

    run_delivery_review(&w.store, "run-2", &request(), &mut agents).unwrap();

    let diff = changes_before(&w, "run-2");
    assert!(diff.contains("may not have been merged"), "{diff}");
    assert!(diff.contains("b/mine.txt"), "{diff}");
    for prompt in [&agents.reviewer.prompts[0], &agents.second.prompts[0]] {
        let given = section(prompt, "The code from before the run");
        assert!(given.contains("delivery-review-before.diff"), "{given}");
        assert!(given.contains("may not have been merged"), "{given}");
        // Where the merged rounds start, which the target branch holds: there is none.
        assert!(!given.contains(&w.base), "{given}");
    }
}

#[test]
fn text_a_later_round_removed_is_not_given_with_an_earlier_rounds_changes() {
    // Nothing the redaction knows: only what is still in the code is given.
    let secret = "door code: maple seven orchid";
    let numbers = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
    // What the first landed round writes, and what the second leaves of it.
    let cases = [
        ("line", format!("{secret}\nkept\n"), Some("kept\n".into())),
        ("file", format!("{secret}\nkept\n"), None),
        // An added line that starts with `++` looks like a file's header.
        (
            "header",
            format!("++ {secret}\nkept\n"),
            Some("kept\n".into()),
        ),
        // Git names the line above a hunk after its line numbers.
        (
            "above",
            format!("{secret}\n{numbers}kept\n"),
            Some(format!("{numbers}kept\nmore\n")),
        ),
    ];
    for (tag, first, second) in cases {
        let w = world(&format!("removed-{tag}"));
        let ready = || FakeReviewer::answering(vec![Ok(answer("ready", json!([])))]);
        commit_file(&w.worktree, "notes.txt", &first, "the first round");
        assert!(matches!(land(&w, &mut ready()), Landing::Merged { .. }));
        carried_on(&w);
        match &second {
            Some(left) => drop(commit_file(&w.worktree, "notes.txt", left, "the second")),
            None => {
                git(&w.worktree, &["rm", "-q", "notes.txt"]);
                git(&w.worktree, &["commit", "-q", "-m", "the second"]);
            }
        }
        let landed = land_run(&w, "run-2", &mut ready());
        assert!(matches!(landed, Landing::Merged { .. }), "{tag}");
        carried_on_as(&w, "run-2", "run-3");
        commit_file(&w.worktree, "again.txt", "again\n", "the third round");
        let mut agents = fix_now_review(FakeReviewer::answering(vec![]));

        run_delivery_review(&w.store, "run-3", &request(), &mut agents).unwrap();

        let diff = changes_before(&w, "run-3");
        assert!(diff.contains("+++ b/notes.txt"), "{tag}: {diff}");
        assert!(!diff.contains("maple"), "{tag}: {diff}");
        assert_eq!(
            diff.contains("\n+kept\n"),
            second.is_some(),
            "{tag}: {diff}"
        );
    }
}

#[test]
fn the_text_of_a_deleted_file_is_in_nothing_the_reviewers_are_given() {
    let w = world("deleted-secret");
    git(&w.worktree, &["rm", "-q", "a.txt"]);
    git(&w.worktree, &["commit", "-q", "-m", "delete a.txt"]);
    let old = git(&w.worktree, &["show", &format!("{}:a.txt", w.base)]);
    let removed = format!("\n-{}", old.lines().next().unwrap());

    let mut first = FakeReviewer::answering(vec![Ok(answer("ready", json!([])))]);
    assert!(matches!(land(&w, &mut first), Landing::Merged { .. }));
    let own = w
        .store
        .read_run_file("run-1", "delivery-review.diff", 1 << 20);
    let own = String::from_utf8(own.unwrap().unwrap()).unwrap();
    carried_on(&w);
    commit_file(&w.worktree, "again.txt", "again\n", "the second round");
    let mut agents = fix_now_review(FakeReviewer::answering(vec![]));
    run_delivery_review(&w.store, "run-2", &request(), &mut agents).unwrap();

    for diff in [own, changes_before(&w, "run-2")] {
        let header = "diff --git a/a.txt b/a.txt\ndeleted file";
        assert!(diff.contains(header), "{diff}");
        assert!(!diff.contains(&removed), "{diff}");
    }
}

// ---------------------------------------------------------------- the second look at "fix now"

/// A reviewer, and the second agent asked to judge its "fix now" findings.
struct FakeAgents<Second> {
    reviewer: FakeReviewer,
    second: Second,
}

impl<Second: DeliveryReviewer> DeliveryReviewer for FakeAgents<Second> {
    fn review(&mut self, prompt: &str) -> Result<ReviewerAnswer, ReviewFailure> {
        self.reviewer.review(prompt)
    }

    fn second_look(&mut self, prompt: &str) -> Result<ReviewerAnswer, ReviewFailure> {
        self.second.review(prompt)
    }
}

/// A review whose findings 1 and 2 are "fix now" and 0 is not, with `second` to judge them.
fn fix_now_review<Second>(second: Second) -> FakeAgents<Second> {
    let findings = json!([
        acted_finding("complexity", "low", "optional", "tidier"),
        acted_finding("security", "high", "fix now", "a real 500"),
        acted_finding("regression", "critical", "fix now", "an old route breaks"),
    ]);
    FakeAgents {
        reviewer: FakeReviewer::answering(vec![Ok(recommended_answer("fix now", findings))]),
        second,
    }
}

/// The run's detail after `agents` reviewed the run.
pub(crate) fn reviewed_detail(w: &World, agents: &mut dyn DeliveryReviewer) -> String {
    match run_delivery_review(&w.store, "run-1", &request(), agents).unwrap() {
        DeliveryReviewOutcome::Reviewed(review) => review.detail().unwrap(),
        outcome => panic!("{outcome:?}"),
    }
}

#[test]
fn a_fix_now_finding_the_second_look_skips_is_stored_with_why_and_not_ticked() {
    let w = world("second-look");
    let judged = json!({"answers": [
        {"finding": 1, "answer": "skip", "reason": "mine.txt is never served."},
        {"finding": 2, "answer": "worth fixing", "reason": "The old route reads mine.txt."},
    ]});
    let second = pi_events(
        "second-look",
        &[vec![pi_message(
            &judged.to_string(),
            pi_usage(10, 20, 3, 0.5),
        )]],
    );
    let mut agents = fix_now_review(second);

    let detail = reviewed_detail(&w, &mut agents);

    let first = stored(&w);
    assert_eq!(first["second_look"]["answers"], judged["answers"]);
    assert_eq!(
        first["second_look"]["usage"],
        json!({"input": 10, "cached_input": 20, "output": 3, "cost_usd": 0.5})
    );
    assert_eq!(first["review"]["recommendation"], "fix now");
    assert_eq!(first["review"]["findings"][1]["action"], "fix now");
    assert_eq!(fix_now_findings(&first), vec![2]);
    assert!(detail.contains("1 of 2 worth fixing"), "{detail}");

    // The same diff again: the review stands with its second look, and nobody is asked.
    reviewed_detail(&w, &mut agents);
    assert_eq!(stored(&w)["second_look"], first["second_look"]);
}

#[test]
fn the_second_look_can_say_that_a_finding_needs_the_owners_decision_and_which() {
    let w = world("second-look-decision");
    let judged = json!({"answers": [
        {"finding": 1, "answer": "needs decision", "reason": "The fix needs a new column.",
            "decision": "Add a migration for mine.txt?"},
        {"finding": 2, "answer": "worth fixing", "reason": "The old route reads mine.txt."},
    ]});
    let mut agents = fix_now_review(FakeReviewer::answering(vec![Ok(judged.to_string())]));

    let detail = reviewed_detail(&w, &mut agents);

    let stored = stored(&w);
    assert_eq!(stored["second_look"]["answers"], judged["answers"]);
    assert!(detail.contains("1 of 2 worth fixing"), "{detail}");
    assert!(detail.contains("1 needs your decision"), "{detail}");
    let shown = orq_orchestrator::DeliveryReview { stored }.judged_findings();
    let decision = &shown[1]["second_look"]["decision"];
    assert_eq!(decision, "Add a migration for mine.txt?");
}

#[test]
fn a_second_look_that_gives_no_answer_keeps_the_review_and_its_ticks() {
    let wait = Duration::from_secs(30);
    let unanswered = r#"{"answers": [{"finding": 0, "answer": "skip", "reason": "not asked"}]}"#;
    let cases = [
        ("failed", "exit 3\n".to_string(), wait),
        ("late", "sleep 60\n".to_string(), Duration::from_secs(1)),
        ("unreadable", "echo looks fine\n".to_string(), wait),
        ("other-findings", format!("echo '{unanswered}'\n"), wait),
    ];
    for (tag, body, timeout) in cases {
        let w = world(&format!("second-look-{tag}"));
        let (second, _dir) = pi_reviewer(&format!("second-look-{tag}"), &body, timeout);

        let detail = reviewed_detail(&w, &mut fix_now_review(second));

        let stored = stored(&w);
        assert_eq!(stored["status"], "reviewed", "{tag}: {stored}");
        assert_eq!(stored["second_look"]["status"], "missing", "{tag}");
        let reason = stored["second_look"]["reason"].as_str().unwrap();
        assert!(!reason.is_empty(), "{tag}");
        assert_eq!(fix_now_findings(&stored), vec![1, 2], "{tag}");
        assert!(!detail.contains("worth fixing"), "{tag}: {detail}");
    }
}

#[test]
fn a_finding_the_second_look_does_not_judge_clearly_stays_ticked_without_an_answer() {
    let skip = json!({"finding": 2, "answer": "skip", "reason": "No route changed."});
    let cases = [
        ("left-out", json!([])),
        (
            "other-word",
            json!([{"finding": 1, "answer": "maybe", "reason": "hm"}]),
        ),
        ("no-reason", json!([{"finding": 1, "answer": "skip"}])),
        (
            "no-decision",
            json!([{"finding": 1, "answer": "needs decision", "reason": "hm"}]),
        ),
        (
            "both",
            json!([
                {"finding": 1, "answer": "skip", "reason": "wrong"},
                {"finding": 1, "answer": "worth fixing", "reason": "right"},
            ]),
        ),
    ];
    for (tag, mut answers) in cases {
        let w = world(&format!("not-judged-{tag}"));
        answers.as_array_mut().unwrap().push(skip.clone());
        let said = json!({ "answers": answers }).to_string();
        let mut agents = fix_now_review(FakeReviewer::answering(vec![Ok(said)]));

        let detail = reviewed_detail(&w, &mut agents);

        let stored = stored(&w);
        assert_eq!(stored["second_look"]["answers"], json!([skip]), "{tag}");
        assert_eq!(fix_now_findings(&stored), vec![1], "{tag}");
        assert!(detail.contains("none worth fixing"), "{tag}: {detail}");
        assert!(detail.contains("1 not judged"), "{tag}: {detail}");
    }
}

#[test]
fn a_review_with_nothing_to_fix_now_asks_no_second_agent() {
    let w = world("no-second-look");
    let findings = json!([acted_finding("testing", "low", "optional", "tidier")]);
    let mut agents = FakeAgents {
        reviewer: FakeReviewer::answering(vec![Ok(recommended_answer("keep", findings))]),
        second: FakeReviewer::answering(vec![]),
    };

    reviewed_detail(&w, &mut agents);

    assert!(agents.second.prompts.is_empty());
    assert!(stored(&w).get("second_look").is_none());
}

#[test]
fn a_review_stored_before_second_looks_ticks_every_fix_now_finding() {
    let findings = json!([
        acted_finding("security", "high", "fix now", "a real 500"),
        acted_finding("complexity", "low", "optional", "tidier"),
        acted_finding("regression", "high", "fix now", "an old route"),
    ]);
    let old = json!({"status": "reviewed", "review": {"findings": findings}});

    assert_eq!(fix_now_findings(&old), vec![0, 2]);
}

#[test]
fn the_second_agent_is_given_the_fix_now_findings_the_features_and_the_diff() {
    let w = world("second-look-asked");
    let mut agents = fix_now_review(FakeReviewer::answering(vec![]));

    reviewed_detail(&w, &mut agents);

    let [asked] = &agents.second.prompts[..] else {
        panic!("asked once: {:?}", agents.second.prompts);
    };
    for given in [
        "a real 500",
        "an old route breaks",
        "COM-02: write mine.txt",
        "+mine",
    ] {
        assert!(asked.contains(given), "{given} is in {asked}");
    }
    assert!(!asked.contains("tidier"), "only the fix now ones: {asked}");
}

#[test]
fn a_secret_the_reviewer_quotes_is_not_given_to_the_second_agent() {
    let w = world("second-look-quoted-secret");
    let quoted = "mine.txt holds ghp_0123456789abcdefghij0123";
    let findings = json!([acted_finding("security", "high", "fix now", quoted)]);
    let mut agents = FakeAgents {
        reviewer: FakeReviewer::answering(vec![Ok(recommended_answer("fix now", findings))]),
        second: FakeReviewer::answering(vec![]),
    };

    reviewed_detail(&w, &mut agents);

    let asked = &agents.second.prompts[0];
    assert!(asked.contains("mine.txt holds"), "{asked}");
    assert!(!asked.contains("ghp_"), "{asked}");
}

#[test]
fn a_secret_cut_by_the_reasons_length_limit_is_not_stored() {
    let w = world("second-look-secret");
    let reason = format!("{} ghp_0123456789abcdefghij0123", "a".repeat(1005));
    let said = json!({"answers": [{"finding": 1, "answer": "skip", "reason": reason}]});
    let mut agents = fix_now_review(FakeReviewer::answering(vec![Ok(said.to_string())]));

    reviewed_detail(&w, &mut agents);

    let stored = stored(&w)["second_look"]["answers"][0]["reason"].clone();
    let stored = stored.as_str().unwrap();
    assert!(!stored.contains("ghp_"), "{stored}");
    assert!(stored.len() <= 1024, "{}", stored.len());
}

#[test]
fn the_second_agent_gets_no_tool_that_can_write_or_run_commands() {
    for (harness, tools) in [("pi", "read,grep,find,ls"), ("claude", "Read,Grep,Glob")] {
        let (mut agent, dir) = pi_reviewer(
            &format!("second-agent-{harness}"),
            "printf '%s\\n' \"$@\" > args\necho the-answer\n",
            Duration::from_secs(30),
        );
        agent.agent.harness = harness.to_string();

        let answer = agent.second_look("the prompt").unwrap();

        assert_eq!(answer.text.trim(), "the-answer", "{harness}");
        let args = fs::read_to_string(dir.join("args")).unwrap();
        let args: Vec<&str> = args.lines().collect();
        let at = args.iter().position(|a| *a == "--tools").expect("--tools");
        assert_eq!(args[at + 1], tools, "{args:?}");
    }
}

#[test]
fn the_reviewer_is_asked_for_a_summary_a_recommendation_and_an_action_per_finding() {
    let w = world("asked");
    let mut reviewer = FakeReviewer::answering(vec![Ok(recommended_answer("keep", json!([])))]);

    run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

    let schema = section(&reviewer.prompts[0], "Answer");
    for key in [
        "\"summary\"",
        "\"recommendation\"",
        "\"recommendation_reason\"",
        "\"action\"",
        "\"why\"",
        "\"ok\"",
        "\"not_applicable\"",
    ] {
        assert!(schema.contains(key), "the answer asks for {key}: {schema}");
    }
    assert!(
        !schema.contains("\"checked\""),
        "a clean area is only named: {schema}"
    );
    for value in [
        "\"keep\"",
        "\"keep, fix later\"",
        "\"fix now\"",
        "\"new feature\"",
        "\"optional\"",
        "\"no action\"",
        "\"low\"",
    ] {
        assert!(
            schema.contains(value),
            "the answer offers {value}: {schema}"
        );
    }
    assert!(
        !schema.contains("<the area's severity>"),
        "a finding's severity is the reviewer's own: {schema}"
    );
}

// ---------------------------------------------------------------- findings only, and the tokens used

/// An answer giving details only for `findings`, every other area named in one of two lists.
fn findings_only_answer(recommendation: &str, findings: Value) -> String {
    let found: Vec<&str> = findings
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["area"].as_str().unwrap())
        .collect();
    let clean: Vec<&str> = AREAS
        .into_iter()
        .filter(|area| *area != "deployment" && !found.contains(area))
        .collect();
    json!({
        "summary": "Adds mine.txt.",
        "recommendation": recommendation,
        "recommendation_reason": "One small point.",
        "ok": clean,
        "not_applicable": ["deployment"],
        "findings": findings,
        "where_to_look": [],
    })
    .to_string()
}

/// The event pi's JSON mode prints for a finished message of the assistant saying `text`.
fn pi_message(text: &str, usage: Value) -> String {
    json!({"type": "message_end", "message": {
        "role": "assistant",
        "content": [{"type": "thinking", "thinking": "hm"}, {"type": "text", "text": text}],
        "usage": usage,
        "stopReason": "stop",
    }})
    .to_string()
}

fn pi_usage(input: u64, cached: u64, output: u64, cost: f64) -> Value {
    json!({"input": input, "output": output, "cacheRead": cached, "cacheWrite": 0,
        "totalTokens": input + cached + output, "cost": {"total": cost}})
}

/// The start of a reviewer's script: `json` is set when the arguments before the prompt, which is
/// the last, hold the flag of `harness`'s own JSON mode and then `json`.
fn json_mode_of(harness: &str) -> String {
    let flag = match harness {
        "pi" => "--mode",
        "claude" => "--output-format",
        other => panic!("no JSON mode for {other}"),
    };
    format!(
        "json=\nwhile [ $# -gt 2 ]; do\n\
         if [ \"$1\" = '{flag}' ] && [ \"$2\" = json ]; then json=yes; fi\nshift\ndone\n"
    )
}

/// A pi reviewer that prints the events of `sessions`, as `json_session` does.
pub(crate) fn pi_events(tag: &str, sessions: &[Vec<String>]) -> AgentDeliveryReviewer {
    json_session("pi", tag, sessions)
}

/// A reviewer of `harness` that prints the lines of `sessions`, one session per time it is asked for
/// them in its own JSON mode; asked without it, it answers `the-answer` in plain text.
pub(crate) fn json_session(
    harness: &str,
    tag: &str,
    sessions: &[Vec<String>],
) -> AgentDeliveryReviewer {
    let (mut reviewer, dir) = pi_reviewer(
        tag,
        &format!(
            "{}[ -n \"$json\" ] || {{ echo the-answer; exit; }}\n\
             echo asked >> asked\ncat \"session-$(wc -l < asked | tr -d ' ')\"\n",
            json_mode_of(harness)
        ),
        Duration::from_secs(30),
    );
    reviewer.agent.harness = harness.to_string();
    for (n, events) in sessions.iter().enumerate() {
        let opening = json!({"type": "session", "version": 3});
        let lines = format!("{opening}\n{}\n", events.join("\n"));
        fs::write(dir.join(format!("session-{}", n + 1)), lines).unwrap();
    }
    reviewer
}

#[test]
fn a_pi_session_far_over_the_answer_limit_still_gives_its_answer() {
    let read = json!({"type": "message_end", "message": {
        "role": "toolResult", "content": [{"type": "text", "text": "x".repeat(5_000_000)}]}});
    let events = vec![read.to_string(), pi_message("the-answer", Value::Null)];
    let mut reviewer = pi_events("long-session", &[events]);

    let answer = reviewer.review("the prompt").unwrap();

    assert_eq!(answer.text, "the-answer");
}

#[test]
fn what_pi_said_earlier_is_not_the_answer_when_a_later_event_is_too_long_to_read() {
    let calling = json!({"type": "message_end", "message": {
        "role": "assistant", "stopReason": "toolUse", "usage": pi_usage(1, 1, 1, 0.1),
        "content": [{"type": "text", "text": "Let me read it."}, {"type": "toolCall", "name": "read"}]}});
    let finished = pi_message("an earlier answer", pi_usage(1, 1, 1, 0.1));
    for (tag, earlier) in [("calling", calling.to_string()), ("finished", finished)] {
        let last = pi_message(&"x".repeat(5_000_000), pi_usage(1, 1, 1, 0.1));
        let mut reviewer = pi_events(&format!("last-too-long-{tag}"), &[vec![earlier, last]]);

        let answer = reviewer.review("the prompt").unwrap();

        assert_eq!(answer.text.trim(), "the-answer", "{tag}: asked as text");
    }
}

#[test]
fn a_readable_answer_after_an_event_too_long_to_read_is_used_without_a_token_total() {
    let events = vec![
        pi_message("reading", pi_usage(1, 1, 1, 0.1)),
        pi_message(&"x".repeat(5_000_000), pi_usage(1, 1, 1, 0.1)),
        pi_message("the last answer", pi_usage(1, 1, 1, 0.1)),
    ];
    let mut reviewer = pi_events("too-long-between", &[events]);

    let answer = reviewer.review("the prompt").unwrap();

    assert_eq!(answer.text, "the last answer");
    assert_eq!(answer.usage, None);
}

#[test]
fn a_pi_whose_events_hold_no_answer_is_asked_again_for_plain_text() {
    let other = json!({"type": "other"}).to_string();
    let mut reviewer = pi_events("unknown-events", &[vec![other]]);

    let answer = reviewer.review("the prompt").unwrap();

    assert_eq!(answer.text.trim(), "the-answer");
    assert_eq!(answer.usage, None);
}

#[test]
fn a_plain_text_answer_without_end_is_stopped_at_the_size_limit_though_it_starts_like_an_event() {
    let body = format!(
        "{}[ -z \"$json\" ] || {{ echo '{{\"type\":\"other\"}}'; exit; }}\n\
         echo '{{\"type\":\"answer\"}}'\nexec yes {}\n",
        json_mode_of("pi"),
        "a".repeat(1000)
    );
    let (mut reviewer, _dir) = pi_reviewer("endless-text", &body, Duration::from_secs(20));

    let reason = review_error(&mut reviewer);

    assert!(reason.contains("bytes"), "{reason}");
}

#[test]
fn a_pi_whose_model_failed_gives_no_answer_and_only_the_status_of_its_error() {
    let cases = [
        ("status", "error", "429 slow down", "failed (status 429)"),
        ("no-status", "error", "4290 slow down", "failed"),
        ("aborted", "aborted", "", "failed"),
        ("length", "length", "", "stopped at its output limit"),
    ];
    for (tag, stop, error, expected) in cases {
        let failed = json!({"type": "message_end", "message": {
            "role": "assistant", "content": [{"type": "text", "text": "half an ans"}],
            "stopReason": stop, "errorMessage": error}});
        let events = vec![
            pi_message("reading", pi_usage(1, 1, 1, 0.1)),
            failed.to_string(),
        ];
        let mut reviewer = pi_events(&format!("model-{tag}"), &[events]);

        let reason = review_error(&mut reviewer);

        assert_eq!(
            reason,
            format!("the delivery reviewer's model {expected}"),
            "{tag}"
        );
    }
}

#[test]
fn the_text_of_the_models_error_is_never_stored() {
    let w = world("secret-error");
    let failed = json!({"type": "message_end", "message": {
        "role": "assistant", "content": [], "stopReason": "error",
        "errorMessage": "401 Invalid API key: opaque-credential"}});
    let mut reviewer = pi_events("secret-error", &[vec![failed.to_string()]]);

    run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

    let stored = stored(&w).to_string();
    let events = format!("{:?}", w.store.events("run-1").unwrap());
    for kept in [stored, events] {
        assert!(kept.contains("401"), "{kept}");
        assert!(!kept.contains("Invalid API key"), "{kept}");
        assert!(!kept.contains("opaque-credential"), "{kept}");
    }
}

#[test]
fn what_a_failing_reviewer_prints_as_its_error_is_written_to_no_file() {
    // The script holds the credential in two parts, so that only its output has the whole of it.
    let (mut reviewer, dir) = pi_reviewer(
        "secret-stderr",
        "printf '401 Invalid API key: %s%s\\n' opaque- credential >&2\nexit 1\n",
        Duration::from_secs(30),
    );

    let reason = review_error(&mut reviewer);

    assert!(!reason.contains("opaque-credential"), "{reason}");
    for file in fs::read_dir(&dir).unwrap() {
        let path = file.unwrap().path();
        let text = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
        assert!(!text.contains("opaque-credential"), "{path:?}: {text}");
    }
}

#[test]
fn a_good_answer_is_used_with_only_the_token_numbers_that_can_be_read() {
    let good = findings_only_answer("keep", json!([]));
    let pi = |usage: Value| ("pi", pi_message(&good, usage));
    let claude = |fields: Value| {
        let mut result = json!({"type": "result", "result": good});
        for (key, value) in fields.as_object().unwrap() {
            result[key] = value.clone();
        }
        ("claude", result.to_string())
    };
    let used = |input: u64, cached: u64, output: u64| json!({"input": input, "cached_input": cached, "output": output});
    let mut priced = used(107, 90, 3);
    priced["cost_usd"] = json!(0.5);
    let claude_usage = json!({"input_tokens": 7, "cache_creation_input_tokens": 100,
        "cache_read_input_tokens": 90, "output_tokens": 3});
    let cases = [
        ("pi-none", pi(Value::Null), Value::Null),
        (
            "pi-words",
            pi(json!({"input": "many", "output": 3})),
            Value::Null,
        ),
        ("pi-zeros", pi(pi_usage(0, 0, 0, 0.0)), Value::Null),
        ("pi-free", pi(pi_usage(5, 4, 3, 0.0)), used(5, 4, 3)),
        (
            "pi-no-cache",
            pi(json!({"input": 5, "output": 3})),
            used(5, 0, 3),
        ),
        ("claude-none", claude(json!({})), Value::Null),
        (
            "claude-negative",
            claude(json!({"usage": {"input_tokens": -1, "output_tokens": 3}})),
            Value::Null,
        ),
        (
            "claude-priced",
            claude(json!({"usage": claude_usage, "total_cost_usd": 0.5})),
            priced,
        ),
        (
            "claude-odd-cost",
            claude(json!({"usage": claude_usage, "total_cost_usd": "a lot"})),
            used(107, 90, 3),
        ),
    ];
    for (tag, (harness, printed), expected) in cases {
        let w = world(&format!("usage-{tag}"));
        let mut reviewer = json_session(harness, &format!("usage-{tag}"), &[vec![printed]]);

        run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

        let stored = stored(&w);
        assert_eq!(stored["status"], "reviewed", "{tag}: {stored}");
        assert_eq!(stored["usage"], expected, "{tag}");
    }
}

#[test]
fn a_findings_only_answer_is_stored_with_every_area_and_the_tokens_of_both_asks() {
    let w = world("findings-only");
    let findings = json!([acted_finding("testing", "low", "optional", "tidier")]);
    let mut reviewer = pi_events(
        "findings-only",
        &[
            vec![pi_message("looks fine", pi_usage(100, 1000, 10, 0.25))],
            vec![
                pi_message("reading", pi_usage(20, 200, 2, 0.5)),
                pi_message(
                    &findings_only_answer("keep", findings),
                    pi_usage(3, 30, 4, 0.25),
                ),
            ],
        ],
    );

    run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

    let stored = stored(&w);
    assert_eq!(stored["status"], "reviewed", "{stored}");
    let judged: Vec<(&str, &str)> = stored["review"]["areas"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["area"].as_str().unwrap(), a["verdict"].as_str().unwrap()))
        .collect();
    let named: Vec<&str> = judged.iter().map(|(area, _)| *area).collect();
    assert_eq!(named, AREAS);
    for (area, verdict) in judged {
        let expected = match area {
            "testing" => "findings",
            "deployment" => "not applicable",
            _ => "ok",
        };
        assert_eq!(verdict, expected, "{area}");
    }
    assert_eq!(
        stored["usage"],
        json!({"input": 123, "cached_input": 1230, "output": 16, "cost_usd": 1.0})
    );
}

/// A reviewer whose second agent is asked about the findings numbered `asked`, and says to skip those
/// numbered `skipped`.
struct Skipping {
    review: FakeReviewer,
    asked: Vec<u64>,
    skipped: Vec<u64>,
}

impl DeliveryReviewer for Skipping {
    fn review(&mut self, prompt: &str) -> Result<ReviewerAnswer, ReviewFailure> {
        self.review.review(prompt)
    }

    fn second_look(&mut self, _prompt: &str) -> Result<ReviewerAnswer, ReviewFailure> {
        let answers: Vec<Value> = self
            .asked
            .iter()
            .map(|finding| {
                let skip = self.skipped.contains(finding);
                let answer = if skip { "skip" } else { "worth fixing" };
                json!({"finding": finding, "answer": answer, "reason": "seen in the code"})
            })
            .collect();
        Ok(ReviewerAnswer {
            text: json!({"answers": answers}).to_string(),
            usage: None,
        })
    }
}

#[test]
fn test_acceptance_what_can_wait_is_folded_and_what_matters_never_is() {
    let w = world("folded");
    let told = |action: &str, plain: &str, risk: &str| {
        let mut finding = acted_finding("functional_correctness", "medium", action, "a reason");
        finding["plain"] = json!(plain);
        finding["risk"] = json!(risk);
        finding
    };
    let findings = json!([
        told("fix now", "The export page shows an error.", "none"),
        told("fix now", "A label may be cut off.", "none"),
        told("optional", "A list could load sooner.", "none"),
        told("fix now", "A saved cart may be lost.", "data"),
    ]);
    let mut reviewer = Skipping {
        review: FakeReviewer::answering(vec![Ok(recommended_answer("fix now", findings))]),
        asked: vec![0, 1, 3],
        skipped: vec![1, 3],
    };

    let outcome = run_delivery_review(&w.store, "run-1", &request(), &mut reviewer).unwrap();

    let DeliveryReviewOutcome::Reviewed(review) = outcome else {
        panic!("{outcome:?}");
    };
    let shown = review.judged_findings();
    assert_eq!(shown[0]["plain"], "The export page shows an error.");
    let folds: Vec<&Value> = (0..4).map(|at| &shown[at]["fold"]).collect();
    assert_eq!(
        folds,
        [
            &Value::Null,
            &json!("skipped"),
            &json!("optional"),
            &Value::Null
        ],
        "{shown}"
    );
    let asked = &reviewer.review.prompts[0];
    assert!(asked.contains("\"plain\""), "{asked}");
    assert!(asked.contains("\"risk\""), "{asked}");
}
