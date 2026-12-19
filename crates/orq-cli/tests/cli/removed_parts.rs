//! Parts removed to keep orq minimal answer like anything orq does not know: a removed command
//! prints the usage, which no longer lists it.

fn orq(args: &[&str]) -> std::process::Output {
    let mut command = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"));
    command.args(args);
    command.output().unwrap()
}

#[test]
fn orq_review_backfill_prints_the_usage_like_an_unknown_command() {
    let unknown = orq(&["review", "no-such-command"]);
    let output = orq(&["review", "backfill"]);

    assert_eq!(output.status.code(), Some(2));
    assert!(
        output.stdout.is_empty(),
        "stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr,
        String::from_utf8_lossy(&unknown.stderr),
        "the same usage as an unknown command"
    );
    assert!(stderr.starts_with("usage: orq "), "{stderr}");
    assert!(!stderr.contains("orq review backfill"), "{stderr}");
}

/// `args` answer exactly as `like` does: exit 2, nothing on stdout, and the same usage on stderr.
fn assert_answers_like(args: &[&str], like: &[&str]) -> String {
    let expected = orq(like);
    let output = orq(args);

    assert_eq!(output.status.code(), Some(2), "{args:?}");
    assert!(
        output.stdout.is_empty(),
        "stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(
        stderr,
        String::from_utf8_lossy(&expected.stderr),
        "{args:?} answers as {like:?} does"
    );
    assert!(stderr.starts_with("usage: orq "), "{stderr}");
    stderr
}

#[test]
fn orq_doctor_herdr_prints_the_usage_like_an_unknown_command() {
    let stderr = assert_answers_like(&["doctor", "herdr"], &["no-such-command"]);

    assert!(!stderr.contains("doctor"), "{stderr}");
    assert!(!stderr.to_lowercase().contains("herdr"), "{stderr}");
}

#[test]
fn in_herdr_on_orq_run_and_orq_run_merge_is_a_usage_error_like_an_unknown_flag() {
    let run = [
        "run",
        "--repo",
        "/nowhere",
        "--feature",
        "F",
        "--remote",
        "origin",
        "--target",
        "main",
        "--detach",
    ];
    assert_answers_like(
        &[&run[..], &["--in-herdr"]].concat(),
        &[&run[..], &["--no-such-flag"]].concat(),
    );
    let merge = ["run", "merge", "r-1", "--set-aside", "--detach"];
    assert_answers_like(
        &[&merge[..], &["--in-herdr"]].concat(),
        &[&merge[..], &["--no-such-flag"]].concat(),
    );
}

/// Runs recorded while Herdr support was there hold `herdr.pane` events; they still load and list.
#[test]
fn a_run_record_holding_a_herdr_pane_event_still_lists() {
    let fixture = orq_test_support::GitFixture::new();
    let state = orq_test_support::process_temp_dir().join("removed-parts-herdr-pane");
    let _ = std::fs::remove_dir_all(&state);
    std::fs::create_dir_all(&state).unwrap();
    let inspect = orq(&[
        "project",
        "inspect",
        "--cwd",
        fixture.root().to_str().unwrap(),
    ]);
    assert!(
        inspect.status.success(),
        "{}",
        String::from_utf8_lossy(&inspect.stderr)
    );
    let project: serde_json::Value = serde_json::from_slice(&inspect.stdout).unwrap();
    let project = project["id"].as_str().unwrap();
    let store = orq_orchestrator::RunStore::new(&state.join("orq"));
    store
        .create(&orq_orchestrator::RunRecord {
            delivery: Default::default(),
            run_id: "run-pane".into(),
            project_id: project.into(),
            feature_id: "COM-01".into(),
            remote: "origin".into(),
            provider: "github".into(),
            target_branch: "main".into(),
            base_sha: "abc".into(),
            branch: "orq/run-pane".into(),
            worktree: state.join("w"),
            repository: String::new(),
            profiles: Default::default(),
        })
        .unwrap();
    for (index, (kind, stage, payload)) in [
        ("stage.started", Some("push"), serde_json::json!({})),
        (
            "herdr.pane",
            None,
            serde_json::json!({"workspace_id": "w1", "tab_id": "t1", "pane_id": "p1"}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        store
            .append_event(&orq_orchestrator::Event {
                schema_version: 1,
                event_id: format!("run-pane-{index}"),
                run_id: "run-pane".into(),
                project_id: project.into(),
                feature_id: "COM-01".into(),
                kind: kind.to_string(),
                stage: stage.map(str::to_string),
                attempt: 1,
                occurred_at: "2026-11-02T10:00:00Z".into(),
                payload,
            })
            .unwrap();
    }

    let output = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["runs", "--repo", fixture.root().to_str().unwrap()])
        .env("XDG_STATE_HOME", &state)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("run-pane") && text.contains("running") && text.contains("push"),
        "{text}"
    );
}
