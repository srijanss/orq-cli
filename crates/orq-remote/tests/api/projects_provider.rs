//! The projects the server lists: discovered under the scan root, each with counts read from the
//! same storage the CLI writes, and a project that cannot be read shown as unavailable.

use crate::support::{git_repo, project_id, roots_under, run_event, run_record};
use crate::web_deps;

use std::process::Command;

use orq_core::remote_inbox::ProjectsProvider;
use orq_core::store::Store;
use orq_orchestrator::{RunRecord, RunStore};
use orq_remote::projects::StoreProjects;

fn entry<'a>(list: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    list.as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {list}"))
}

#[test]
fn each_project_lists_its_id_name_and_counts_and_an_unreadable_one_is_unavailable() {
    let base = web_deps::private_temp_dir("projects-provider");
    let scan = base.join("code");
    let busy = git_repo(&scan, "busy");
    git_repo(&scan, "quiet");
    let broken = git_repo(&scan, "broken");
    std::fs::write(
        busy.join(".tdd-features.json"),
        r#"[{"featureName":"a","status":"pending"},{"featureName":"b","status":"pending"}]"#,
    )
    .unwrap();
    std::fs::write(broken.join(".tdd-features.json"), "{ not json").unwrap();
    let roots = roots_under(&base);
    let busy_id = project_id(&busy);

    let store = Store::open(&roots.database()).unwrap();
    store
        .save_review(&roots.data, "run-1", &busy_id, "a", &"a".repeat(40), b"{}")
        .unwrap();
    store
        .save_review(
            &roots.data,
            "run-2",
            "someone-else",
            "x",
            &"b".repeat(40),
            b"{}",
        )
        .unwrap();
    let runs = RunStore::new(&roots.state);
    let record = |run: &str, project: &str, feature: &str| RunRecord {
        feature_id: feature.into(),
        ..run_record(&base, project, run)
    };
    runs.create(&record("r1", &busy_id, "a")).unwrap();
    runs.create(&record("r2", "someone-else", "x")).unwrap();

    let list = StoreProjects::new(roots, scan).projects().unwrap();
    let busy = entry(&list, "busy");
    assert_eq!(busy["id"], "busy");
    assert_eq!(busy["available"], true);
    assert_eq!(
        (
            busy["features"].as_u64(),
            busy["active_runs"].as_u64(),
            busy["reviews_waiting"].as_u64()
        ),
        (Some(2), Some(1), Some(1))
    );
    let quiet = entry(&list, "quiet");
    assert_eq!(
        (
            quiet["features"].as_u64(),
            quiet["active_runs"].as_u64(),
            quiet["reviews_waiting"].as_u64()
        ),
        (Some(0), Some(0), Some(0))
    );
    let broken = entry(&list, "broken");
    assert_eq!(broken["available"], false);
    assert!(broken["features"].is_null(), "{broken}");
    assert_eq!(list.as_array().unwrap().len(), 3);
}

#[test]
fn a_run_record_that_cannot_be_read_makes_the_counts_untrustworthy_so_projects_are_unavailable() {
    let base = web_deps::private_temp_dir("projects-corrupt-run");
    let scan = base.join("code");
    git_repo(&scan, "one");
    let roots = roots_under(&base);
    let corrupt = roots.state.join("runs").join("bad-run");
    std::fs::create_dir_all(&corrupt).unwrap();
    std::fs::write(corrupt.join("run.json"), "{ not json").unwrap();
    let list = StoreProjects::new(roots, scan).projects().unwrap();
    assert_eq!(entry(&list, "one")["available"], false, "{list}");
}

#[test]
fn only_reviews_still_awaiting_a_human_count_as_waiting() {
    use orq_core::review_lifecycle::{Gate, ProviderState, ReviewLifecycle};
    let base = web_deps::private_temp_dir("projects-waiting");
    let scan = base.join("code");
    let repo = git_repo(&scan, "reviewed");
    let roots = roots_under(&base);
    let id = project_id(&repo);
    let store = Store::open(&roots.database()).unwrap();
    let lifecycle = |head: &str, state, gate| ReviewLifecycle {
        provider: "github".into(),
        review_id: "1".into(),
        url: "https://github.com/o/r/pull/1".into(),
        reported_head_sha: head.into(),
        observed_head_sha: None,
        state,
        gate,
        stale: false,
        last_error: None,
        observed: true,
    };
    for (run, head, lifecycle_to_save) in [
        ("waiting-none", 'a', None),
        (
            "waiting-open",
            'b',
            Some(lifecycle(
                &"b".repeat(40),
                ProviderState::Open,
                Gate::AwaitingHumanReview,
            )),
        ),
        (
            "done-merged",
            'c',
            Some(lifecycle(
                &"c".repeat(40),
                ProviderState::Merged,
                Gate::Resolved,
            )),
        ),
        (
            "done-closed",
            'd',
            Some(lifecycle(
                &"d".repeat(40),
                ProviderState::Closed,
                Gate::Resolved,
            )),
        ),
        (
            "done-resolved",
            'e',
            Some(lifecycle(
                &"e".repeat(40),
                ProviderState::Open,
                Gate::Resolved,
            )),
        ),
    ] {
        store
            .save_review(
                &roots.data,
                run,
                &id,
                "f",
                &head.to_string().repeat(40),
                b"{}",
            )
            .unwrap();
        if let Some(l) = lifecycle_to_save {
            store.save_lifecycle(run, &l).unwrap();
        }
    }
    // A second, newer report for a finished run is the one that counts, not the older one.
    store
        .save_review(&roots.data, "done-merged", &id, "f", &"f".repeat(40), b"{}")
        .unwrap();
    let list = StoreProjects::new(roots, scan).projects().unwrap();
    assert_eq!(entry(&list, "reviewed")["reviews_waiting"], 3, "{list}");
}

#[test]
fn every_project_gets_only_its_own_active_runs_when_several_projects_have_runs() {
    let base = web_deps::private_temp_dir("projects-own-runs");
    let scan = base.join("code");
    let (one, two) = (git_repo(&scan, "one"), git_repo(&scan, "two"));
    let roots = roots_under(&base);
    let runs = RunStore::new(&roots.state);
    let mut n = 0;
    for (project, count) in [(project_id(&one), 2), (project_id(&two), 3)] {
        for _ in 0..count {
            n += 1;
            let run = format!("run-{n}");
            runs.create(&RunRecord {
                feature_id: format!("f{n}"),
                ..run_record(&base, &project, &run)
            })
            .unwrap();
        }
    }
    let list = StoreProjects::new(roots, scan).projects().unwrap();
    assert_eq!(
        (
            entry(&list, "one")["active_runs"].as_u64(),
            entry(&list, "two")["active_runs"].as_u64()
        ),
        (Some(2), Some(3)),
        "{list}"
    );
}

#[test]
fn a_ledger_that_is_a_link_a_pipe_or_far_too_large_makes_its_project_unavailable_without_being_followed(
) {
    let base = web_deps::private_temp_dir("projects-ledger");
    let scan = base.join("code");
    let linked = git_repo(&scan, "linked");
    let piped = git_repo(&scan, "piped");
    let huge = git_repo(&scan, "huge");
    let plain = git_repo(&scan, "plain");
    let secret = base.join("outside.json");
    std::fs::write(&secret, r#"[{"featureName":"a","status":"pending"}]"#).unwrap();
    std::os::unix::fs::symlink(&secret, linked.join(".tdd-features.json")).unwrap();
    assert!(Command::new("mkfifo")
        .arg(piped.join(".tdd-features.json"))
        .status()
        .unwrap()
        .success());
    std::fs::write(huge.join(".tdd-features.json"), vec![b' '; 8 * 1024 * 1024]).unwrap();
    std::fs::write(
        plain.join(".tdd-features.json"),
        r#"[{"featureName":"a","status":"pending"}]"#,
    )
    .unwrap();
    // A read that blocks on the pipe must fail the test, not hang it.
    let (sender, receiver) = std::sync::mpsc::channel();
    let roots = roots_under(&base);
    std::thread::spawn(move || {
        let _ = sender.send(StoreProjects::new(roots, scan).projects());
    });
    let list = receiver
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("listing the projects blocked")
        .unwrap();
    for name in ["linked", "piped", "huge"] {
        assert_eq!(entry(&list, name)["available"], false, "{name}: {list}");
    }
    assert_eq!(entry(&list, "plain")["features"], 1, "{list}");
}

#[test]
fn only_runs_that_are_running_or_pausing_count_as_active_and_a_bad_event_log_makes_projects_unavailable(
) {
    let base = web_deps::private_temp_dir("projects-events");
    let scan = base.join("code");
    let repo = git_repo(&scan, "evented");
    let roots = roots_under(&base);
    let id = project_id(&repo);
    let runs = RunStore::new(&roots.state);
    let histories: [(&str, Vec<(&str, serde_json::Value)>); 4] = [
        ("r-running", vec![]),
        (
            "r-paused",
            vec![
                ("run.pause_requested", serde_json::json!({})),
                ("run.paused", serde_json::json!({})),
            ],
        ),
        (
            "r-done",
            vec![(
                "run.completed",
                serde_json::json!({"ending": "review_ready"}),
            )],
        ),
        (
            "r-failed",
            vec![("run.failed", serde_json::json!({"reason": "x"}))],
        ),
    ];
    for (run, history) in &histories {
        let record = run_record(&base, &id, run);
        runs.create(&record).unwrap();
        for (n, (kind, payload)) in history.iter().enumerate() {
            let at = "2026-11-08T00:00:00Z";
            runs.append_event(&run_event(&record, n, kind, None, at, payload.clone()))
                .unwrap();
        }
    }
    let list = StoreProjects::new(roots.clone(), scan.clone())
        .projects()
        .unwrap();
    assert_eq!(entry(&list, "evented")["active_runs"], 2, "{list}");

    std::fs::write(
        roots
            .state
            .join("runs")
            .join("r-running")
            .join("events.jsonl"),
        "not an event\n",
    )
    .unwrap();
    let list = StoreProjects::new(roots, scan).projects().unwrap();
    assert_eq!(entry(&list, "evented")["available"], false, "{list}");
    assert!(entry(&list, "evented")["active_runs"].is_null(), "{list}");
}

#[test]
fn the_agent_options_come_from_the_source_given_found_once_and_none_without_one() {
    let base = web_deps::private_temp_dir("projects-agent-options");
    let without = StoreProjects::new(roots_under(&base), base.join("code"));
    assert_eq!(without.setting_options().unwrap(), None);

    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = asked.clone();
    let source = move || {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        vec![
            (
                "claude".to_string(),
                vec!["opus".to_string(), "sonnet".to_string()],
            ),
            ("pi".to_string(), vec!["gpt-5".to_string()]),
        ]
    };
    let with = StoreProjects::new(roots_under(&base), base.join("code"))
        .with_agent_options(std::sync::Arc::new(source));
    let expected = leveled(
        serde_json::json!([{"harness": "claude", "models": ["opus", "sonnet"]}, {"harness": "pi", "models": ["gpt-5"]}]),
    );
    assert_eq!(with.setting_options().unwrap(), Some(expected.clone()));
    assert_eq!(with.setting_options().unwrap(), Some(expected));
    assert_eq!(
        asked.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "discovery can start a process, so it runs once"
    );
}

#[test]
fn a_plug_in_is_offered_as_the_implementer_only() {
    let base = web_deps::private_temp_dir("projects-agent-options-plug-in");
    let source = || vec![("orq-stand-in".to_string(), vec!["large".to_string()])];
    let provider = StoreProjects::new(roots_under(&base), base.join("code"))
        .with_agent_options(std::sync::Arc::new(source));

    let options = provider.setting_options().unwrap().unwrap();

    assert_eq!(
        options[0]["roles"],
        serde_json::json!(["implementer"]),
        "{options}"
    );
}

#[test]
fn a_harness_found_with_no_models_is_asked_again_after_a_while_until_its_models_are_found() {
    let name = "projects_provider::a_harness_found_with_no_models_is_asked_again_after_a_while_until_its_models_are_found";
    if orq_test_support::in_own_process_with_env(name, &[]) {
        return;
    }
    let base = web_deps::private_temp_dir("projects-agent-options-retry");
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = asked.clone();
    // The first time pi does not answer, so its list is empty; after that it lists its models.
    let source = move || {
        let models = if counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            vec![]
        } else {
            vec!["gpt-5".to_string()]
        };
        vec![
            ("claude".to_string(), vec!["opus".to_string()]),
            ("pi".to_string(), models),
        ]
    };
    let with = StoreProjects::new(roots_under(&base), base.join("code"))
        .with_agent_options(std::sync::Arc::new(source));
    let without = leveled(
        serde_json::json!([{"harness": "claude", "models": ["opus"]}, {"harness": "pi", "models": []}]),
    );
    for _ in 0..2 {
        assert_eq!(with.setting_options().unwrap(), Some(without.clone()));
    }
    assert_eq!(
        asked.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "asking can take long, so not again for each request"
    );
    std::env::set_var("ORQ_TEST_OPTIONS_RETRY_MS", "1");
    let wait = || std::thread::sleep(std::time::Duration::from_millis(5));
    wait();
    let found = leveled(
        serde_json::json!([{"harness": "claude", "models": ["opus"]}, {"harness": "pi", "models": ["gpt-5"]}]),
    );
    assert_eq!(
        with.setting_options().unwrap(),
        Some(found.clone()),
        "an empty list is not kept for good"
    );
    wait();
    assert_eq!(
        with.setting_options().unwrap(),
        Some(found),
        "a full list is kept"
    );
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[test]
fn each_harness_lists_the_effort_levels_it_takes_and_one_with_no_known_levels_lists_none() {
    let base = web_deps::private_temp_dir("projects-agent-efforts");
    let source = || {
        vec![
            ("claude".to_string(), vec!["opus".to_string()]),
            ("pi".to_string(), vec!["gpt-5".to_string()]),
            ("codex".to_string(), vec!["o4".to_string()]),
        ]
    };
    let with = StoreProjects::new(roots_under(&base), base.join("code"))
        .with_agent_options(std::sync::Arc::new(source));
    let listed = with.setting_options().unwrap().unwrap();
    assert_eq!(
        listed[0]["efforts"],
        serde_json::json!(["low", "medium", "high", "xhigh", "max"]),
        "claude's --effort: {listed}"
    );
    assert_eq!(
        listed[1]["efforts"],
        serde_json::json!(["off", "minimal", "low", "medium", "high", "xhigh", "max"]),
        "pi's --thinking: {listed}"
    );
    assert!(
        listed[2].get("efforts").is_none(),
        "an unknown harness's effort is left alone: {listed}"
    );
}

/// `options` with each harness's effort levels, as the provider lists them.
fn leveled(mut options: serde_json::Value) -> serde_json::Value {
    for option in options.as_array_mut().unwrap() {
        let levels = orq_agents::effort_levels(option["harness"].as_str().unwrap());
        option["efforts"] = serde_json::json!(levels);
    }
    options
}
