//! The run page of a quick fix that changed CI files: merging it locally proves nothing, so the page offers
//! Push and watch CI instead of Merge, pushes the run's branch (never the target), watches the pipeline and
//! offers the merge once it passed. A failing pipeline shows the failing job's log tail, and a CI file that does not
//! parse is caught before anything is pushed. The remote is a bare repository on disk and the provider CLI a fake.

use crate::quick_fix_run_page::{event, git, send, setup, Setup, READY};

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use orq_core::project_settings::Delivery;
use orq_orchestrator::{CiWaitConfig, RunRecord, RunStore};
use orq_remote::projects::StoreProjects;
use orq_test_support::FakeProvider;
use serde_json::{json, Value};

const RUN: &str = "qci";
const CI_FILE: &str = ".gitlab-ci.yml";
const OLD_CI: &str = "test:\n  script: [cargo test]\n";
const NEW_CI: &str = "test:\n  script: [cargo test, cargo clippy]\n";

/// A quick fix ready to merge that changed `ci_file` to `contents`, on a project whose origin is a bare repository
/// on disk that GitLab's address stands in for.
struct Ready {
    s: Setup,
    origin: PathBuf,
    base: String,
    head: String,
}

/// A local stand-in for ssh that runs the command git asks for, whatever the host: the `git@gitlab.example:` address
/// of the remote then reaches the bare repository of the test, and still resolves to a repository url for the CI watch.
#[cfg(unix)]
fn fake_ssh() {
    use std::os::unix::fs::PermissionsExt;
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let dir = orq_test_support::process_temp_dir().join("quick-fix-ci-ssh");
        std::fs::create_dir_all(&dir).unwrap();
        let ssh = dir.join("fake-ssh");
        std::fs::write(&ssh, "#!/bin/sh\nshift\nexec sh -c \"$1\"\n").unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("GIT_SSH_COMMAND", format!("'{}'", ssh.display()));
    });
}

fn ready_ci_fix(label: &str, contents: &str) -> Ready {
    ready_fix(label, |worktree| {
        std::fs::write(worktree.join(CI_FILE), contents).unwrap();
    })
}

/// A quick fix ready to merge whose one commit is whatever `change` leaves in its worktree.
fn ready_fix(label: &str, change: impl FnOnce(&Path)) -> Ready {
    let s = setup(label);
    let repo = s.scan.join("alpha");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join(".gitignore"), ".tdd-*.json\n.claude/\n").unwrap();
    std::fs::write(repo.join(CI_FILE), OLD_CI).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "start"]);
    let repo = std::fs::canonicalize(repo).unwrap();
    std::fs::write(
        repo.join(".tdd-features.json"),
        json!([{"featureName": format!("f-{RUN}"), "dependsOn": [], "status": "in_progress", "quickFix": true}])
            .to_string(),
    )
    .unwrap();
    let origin = s.scan.parent().unwrap().join("origin.git");
    git(
        s.scan.parent().unwrap(),
        &[
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            origin.to_str().unwrap(),
        ],
    );
    git(
        &repo,
        &[
            "push",
            "-q",
            &format!("file://{}", origin.display()),
            "main",
        ],
    );
    fake_ssh();
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            &format!("git@gitlab.example:{}", origin.display()),
        ],
    );
    let base = git(&repo, &["rev-parse", "HEAD"]);
    let worktree = repo.join(".claude").join("worktrees").join(RUN);
    let branch = format!("orq/{RUN}");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            &branch,
            worktree.to_str().unwrap(),
        ],
    );
    change(&worktree);
    git(&worktree, &["add", "-A"]);
    git(&worktree, &["commit", "-q", "-m", "the CI fix"]);
    let head = git(&worktree, &["rev-parse", "HEAD"]);
    let store = RunStore::new(&s.roots.state);
    let project = orq_git::project_id(&orq_git::resolve_project(&repo).unwrap());
    store
        .create(&RunRecord {
            run_id: RUN.into(),
            project_id: project.clone(),
            feature_id: format!("f-{RUN}"),
            remote: "origin".into(),
            provider: "gitlab".into(),
            target_branch: "main".into(),
            base_sha: base.clone(),
            branch,
            worktree,
            repository: String::new(),
            profiles: Default::default(),
            delivery: Delivery::MergeLocal,
        })
        .unwrap();
    for (n, (kind, stage, payload)) in [
        ("run.started", None, json!({})),
        (
            "stage.completed",
            Some("verify"),
            json!({"exit_code": 0, "log": "", "commands": [["true"]], "head_sha": head}),
        ),
        (
            "run.completed",
            None,
            json!({"ending": "needs_review", "reason": READY}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        store
            .append_event(&event(&project, RUN, n, kind, stage, payload))
            .unwrap();
    }
    Ready {
        s,
        origin,
        base,
        head,
    }
}

fn provider(r: &Ready, glab: &FakeProvider) -> StoreProjects {
    StoreProjects::new(r.s.roots.clone(), r.s.scan.clone())
        .with_glab(glab.glab())
        .with_ci_wait(CiWaitConfig {
            enabled: true,
            poll_interval: Duration::from_millis(20),
            timeout: Duration::from_secs(5),
            command_timeout: Duration::from_secs(10),
            no_ci_grace: Duration::from_secs(60),
        })
}

/// The pipelines of GitLab for the head: one, `status`.
fn pipelines(head: &str, status: &str) -> String {
    format!("[{{\"id\":4,\"sha\":\"{head}\",\"status\":\"{status}\"}}]\n")
}

fn page(r: &Ready, provider: &StoreProjects) -> Value {
    let (status, body) = send(
        &r.s,
        provider,
        "GET",
        &format!("/api/projects/alpha/runs/{RUN}"),
        Value::Null,
    );
    assert_eq!(status, 200, "{body}");
    body["run"]["quick_fix"].clone()
}

fn actions(fix: &Value) -> Vec<String> {
    fix["actions"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .filter_map(|a| a.as_str().map(str::to_string))
        .collect()
}

/// The page once the watch of CI is over (its state is none of `not_pushed` and `watching`), or after ten seconds.
fn page_once_watched(r: &Ready, provider: &StoreProjects) -> Value {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let fix = page(r, provider);
        let state = fix["ci"]["state"].as_str().unwrap_or_default().to_string();
        if !matches!(state.as_str(), "not_pushed" | "watching") || Instant::now() > until {
            return fix;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn origin_branches(origin: &Path) -> Vec<String> {
    git(
        origin,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/heads",
        ],
    )
    .lines()
    .map(str::to_string)
    .collect()
}

fn push_and_watch(r: &Ready, provider: &StoreProjects) -> (u16, Value) {
    send(
        &r.s,
        provider,
        "POST",
        &format!("/api/projects/alpha/runs/{RUN}/push-ci"),
        Value::Null,
    )
}

#[test]
fn test_acceptance_quick_fix_ci_change_pushes_and_watches() {
    let r = ready_ci_fix("quick-fix-ci-passes", NEW_CI);
    let glab = FakeProvider::builder()
        .reply(&["api"], &pipelines(&r.head, "success"))
        .build();
    let provider = provider(&r, &glab);

    // A CI file changed: the page offers to push and watch, and no merge.
    let fix = page(&r, &provider);
    assert_eq!(fix["ci"]["files"], json!([CI_FILE]), "{fix}");
    assert_eq!(fix["ci"]["state"], "not_pushed", "{fix}");
    assert_eq!(actions(&fix), ["push_and_watch_ci", "send_back", "drop"]);

    // It is not merged before its pipeline passed, whatever a client asks.
    let (status, body) = send(
        &r.s,
        &provider,
        "POST",
        &format!("/api/projects/alpha/runs/{RUN}/accept"),
        Value::Null,
    );
    assert_eq!(status, 409, "{body}");
    assert!(
        body["error"].as_str().unwrap_or_default().contains(CI_FILE),
        "{}",
        body["error"]
    );

    // The action pushes the run's branch and nothing else, then watches the pipeline.
    let (status, body) = push_and_watch(&r, &provider);
    assert_eq!(status, 202, "{body}");
    let fix = page_once_watched(&r, &provider);
    assert_eq!(fix["ci"]["state"], "passed", "{fix}");
    let branches = origin_branches(&r.origin);
    assert_eq!(
        branches,
        [
            format!("refs/heads/main {}", r.base),
            format!("refs/heads/orq/{RUN} {}", r.head),
        ],
        "only the run's branch is pushed"
    );
    let asked = glab.calls();
    assert!(
        asked.iter().any(|call| call
            .args
            .join(" ")
            .contains(&format!("pipelines?sha={}", r.head))),
        "the pipeline of the pushed head is asked about: {asked:?}"
    );

    // A passing pipeline offers the merge.
    assert_eq!(actions(&fix), ["merge", "send_back", "drop"], "{fix}");
}

/// The words of a GitLab API call for `endpoint` of the project the fake remote stands for.
fn gitlab_call(origin: &Path, endpoint: &str) -> Vec<String> {
    let path = origin.display().to_string();
    let project = path
        .trim_start_matches('/')
        .trim_end_matches(".git")
        .replace('/', "%2F");
    vec![
        "api".to_string(),
        "--hostname".to_string(),
        "gitlab.example".to_string(),
        endpoint.replace("{project}", &project),
    ]
}

#[test]
fn moving_a_ci_file_out_of_its_place_is_still_a_ci_change() {
    // Git reports a pure move as one rename, to the new name only: the old name is the CI file that went away.
    let r = ready_fix("quick-fix-ci-moved", |worktree| {
        std::fs::create_dir_all(worktree.join("ci")).unwrap();
        git(worktree, &["mv", CI_FILE, "ci/pipeline.yml"]);
    });
    let glab = FakeProvider::builder().build();
    let provider = provider(&r, &glab);

    let fix = page(&r, &provider);

    assert_eq!(fix["ci"]["files"], json!([CI_FILE]), "{fix}");
    assert_eq!(actions(&fix), ["push_and_watch_ci", "send_back", "drop"]);
}

#[test]
fn a_ci_file_that_does_not_parse_is_refused_before_anything_is_pushed() {
    let r = ready_ci_fix(
        "quick-fix-ci-broken",
        "test:\n  script: [cargo test\nbuild:\n  script: [a]\n",
    );
    let glab = FakeProvider::builder()
        .reply(&["api"], &pipelines(&r.head, "success"))
        .build();
    let provider = provider(&r, &glab);

    let (status, body) = push_and_watch(&r, &provider);

    assert_eq!(status, 409, "{body}");
    let why = body["error"].as_str().unwrap_or_default();
    assert!(why.contains(CI_FILE) && why.contains("line 2"), "{why}");
    assert!(why.contains("nothing was pushed"), "{why}");
    assert_eq!(
        origin_branches(&r.origin),
        [format!("refs/heads/main {}", r.base)],
        "the branch is not on the remote"
    );
    assert!(
        glab.calls().is_empty(),
        "no pipeline is looked for: {:?}",
        glab.calls()
    );
    let fix = page(&r, &provider);
    assert_eq!(fix["ci"]["state"], "not_pushed", "{fix}");
}

fn words(call: &[String]) -> Vec<&str> {
    call.iter().map(String::as_str).collect()
}

/// The page of a quick fix whose pipeline failed in job 912 after the push, once the watch is over.
fn failed_watch(label: &str) -> Value {
    let r = ready_ci_fix(label, NEW_CI);
    let call = |endpoint: &str| gitlab_call(&r.origin, endpoint);
    let early = "an early line of the log that is cut off\n";
    let trace = format!(
        "{}$ cargo clippy\nerror: this could be written as `if let`\nERROR: Job failed: exit code 1\n",
        early.repeat(200)
    );
    let listing = call(&format!(
        "projects/{{project}}/pipelines?sha={}&per_page=30",
        r.head
    ));
    let jobs = call("projects/{project}/pipelines/4/jobs?scope[]=failed&per_page=100");
    let job_trace = call("projects/{project}/jobs/912/trace");
    let glab = FakeProvider::builder()
        .reply(&words(&listing), &pipelines(&r.head, "failed"))
        .reply(
            &words(&jobs),
            "[{\"id\":912,\"name\":\"clippy\",\"status\":\"failed\"}]\n",
        )
        .reply(&words(&job_trace), &trace)
        .build();
    let provider = provider(&r, &glab);

    let (status, body) = push_and_watch(&r, &provider);
    assert_eq!(status, 202, "{body}");
    page_once_watched(&r, &provider)
}

#[test]
fn a_failing_pipeline_shows_the_failing_jobs_log_tail_and_offers_no_merge() {
    let fix = failed_watch("quick-fix-ci-fails");

    assert_eq!(fix["ci"]["state"], "failed", "{fix}");
    let tail = fix["ci"]["log_tail"].as_str().unwrap_or_default();
    assert!(
        tail.contains("error: this could be written as `if let`"),
        "{fix}"
    );
    assert!(tail.contains("Job failed: exit code 1"), "{fix}");
    assert!(
        tail.chars().count() <= 4000,
        "only the end of the log is kept: {}",
        tail.len()
    );
    assert_eq!(fix["ci"]["failing"], json!(["pipeline 4"]), "{fix}");
    // Nothing merges a failing pipeline: the note can be sent back and the run dropped.
    assert_eq!(actions(&fix), ["send_back", "drop"], "{fix}");
}

#[test]
fn a_failed_pipeline_comes_with_the_note_to_send_the_run_back_with() {
    let fix = failed_watch("quick-fix-ci-note");

    let note = fix["ci"]["send_back_note"].as_str().unwrap_or_default();
    assert!(note.contains("pipeline 4"), "{fix}");
    assert!(
        note.contains("error: this could be written as `if let`"),
        "{fix}"
    );
    assert!(note.contains("Job failed: exit code 1"), "{fix}");
    assert!(
        note.chars().count() <= 8000,
        "a note fits the send-back field: {}",
        note.len()
    );
    // A pipeline that did not fail has nothing to say.
    let ready = ready_ci_fix("quick-fix-ci-no-note", NEW_CI);
    let none = page(&ready, &provider(&ready, &FakeProvider::builder().build()));
    assert_eq!(none["ci"]["send_back_note"], "", "{none}");
}
