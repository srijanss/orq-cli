//! A fix session that reports a gate or CI failure unrelated to the run is usually looking at a flaky
//! test. Before the run blocks on it, orq runs the gate (or retries the failed CI pipeline) once more,
//! with no change: a pass carries the run on, with the flake noted; a second failure blocks as before.

use std::process::Output;

use orq_test_support::{write_ledger, FakeAgent, FakeProvider, LedgerEntry};

use crate::support::{agent_script, committing_agent, github, stderr, text, ProviderWorld, World};

const EXIT_BLOCKED: i32 = 30;
const EXIT_FAILED: i32 = 31;
const SUMMARY: &str = "billing clock test is flaky";
const UNRELATED: &str = "the gate fails for a reason unrelated to this run";

const RED: &str = "{\"total_count\":1,\"check_runs\":[{\"name\":\"deploy\",\"status\":\"completed\",\"conclusion\":\"failure\"}]}\n";
const GREEN: &str = "{\"state\":\"success\",\"statuses\":[],\"total_count\":1,\"check_runs\":[{\"name\":\"deploy\",\"status\":\"completed\",\"conclusion\":\"success\"}]}\n";
/// Checks restarted by a re-run: still running, so neither the check-run nor the status call fails.
const RUNNING: &str = "{\"state\":\"pending\",\"statuses\":[],\"total_count\":1,\"check_runs\":[{\"name\":\"deploy\",\"status\":\"in_progress\",\"conclusion\":null}]}\n";
const FAILED_RUNS: &str = "[{\"databaseId\":42,\"conclusion\":\"failure\"},{\"databaseId\":41,\"conclusion\":\"success\"}]\n";

/// How the world's gate and fix sessions behave.
struct Script {
    /// The gate passes from this run of it on (counting from 1).
    gate_passes_at: u32,
    /// Whether a fix session reports the failure unrelated (else it leaves without doing anything).
    reports_unrelated: bool,
}

/// A repository with a pushed `main` and a pending COM-01, whose gate counts its runs in `gate-runs` and
/// whose fix sessions count themselves in `fix-sessions`.
fn world(tag: &str, script: Script, provider: FakeProvider) -> (ProviderWorld, FakeAgent) {
    let world = World::new("orq-unrelated-rerun", tag);
    write_ledger(world.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);

    let count = world.base.join("gate-runs");
    let gate = format!(
        "n=$(cat '{0}' 2>/dev/null || echo 0); n=$((n+1)); echo $n > '{0}'; [ $n -ge {1} ]",
        count.display(),
        script.gate_passes_at
    );
    world.run_settings(&format!(
        "gate = [\"sh\", \"-c\", {}]\nexplain_failures = false\nci_timeout_secs = 5\n",
        toml_string(&gate)
    ));

    let report = if script.reports_unrelated {
        format!("echo '{SUMMARY}' > \"$ORQ_UNRELATED_FAILURE_FILE\"")
    } else {
        String::new()
    };
    let fix_session = format!(
        "if [ -n \"$ORQ_UNRELATED_FAILURE_FILE\" ]; then echo x >> '{}'; {report}\nexit 0; fi",
        world.base.join("fix-sessions").display()
    );
    let agent = committing_agent();
    agent_script(&world.base.join("bin/claude"), &fix_session, &agent);
    (world.with_provider(provider), agent)
}

fn toml_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// `orq run` of COM-01 with `extra` arguments.
fn run(w: &ProviderWorld, extra: &[&str]) -> Output {
    w.run_feature(&w.path, "COM-01")
        .args(extra)
        .env_remove("TDD_FEATURES_PATH")
        .output()
        .unwrap()
}

/// How many lines the counter file `name` holds, or the number in it.
fn counted(w: &World, name: &str) -> u32 {
    let text = std::fs::read_to_string(w.base.join(name)).unwrap_or_default();
    match name {
        "gate-runs" => text.trim().parse().unwrap_or(0),
        _ => text.lines().count() as u32,
    }
}

/// Every `kind` event the run recorded.
fn events_of(w: &World, kind: &str) -> Vec<orq_orchestrator::Event> {
    let store = w.store();
    let mut found = Vec::new();
    for run in store.run_ids().unwrap() {
        found.extend(
            store
                .events(&run)
                .unwrap()
                .into_iter()
                .filter(|e| e.kind == kind),
        );
    }
    found
}

#[test]
fn a_gate_that_passes_on_its_re_run_after_an_unrelated_report_carries_the_run_on_to_merge() {
    let (w, _agent) = world(
        "gate-flaky",
        Script {
            gate_passes_at: 2,
            reports_unrelated: true,
        },
        github().build(),
    );

    let output = run(&w, &["--no-ci-check", "--delivery", "merge-local"]);

    let (stdout, stderr) = (text(&output.stdout), stderr(&output));
    assert_eq!(output.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(stdout.contains("state: merged"), "{stdout}\n{stderr}");
    assert_eq!(
        counted(&w, "fix-sessions"),
        1,
        "the re-run starts no fix session"
    );
    let flaky = events_of(&w, "gate.flaky");
    assert_eq!(flaky.len(), 1, "{flaky:?}");
    assert_eq!(flaky[0].stage.as_deref(), Some("verify"));
    assert_eq!(flaky[0].payload["summary"], SUMMARY);
    assert!(
        flaky[0].payload["step"].is_u64(),
        "the failing step is recorded: {:?}",
        flaky[0].payload
    );
    assert!(
        stderr.contains(&format!("Flaky: {SUMMARY}")),
        "the ending names the flake: {stderr}"
    );
    assert!(!stderr.contains(UNRELATED), "{stderr}");
}

/// The run's page as the web Timeline fetches it.
fn run_page(w: &World) -> serde_json::Value {
    use orq_core::remote_inbox::{handle_with, RemoteConfig, Request};
    let roots = orq_core::storage::StorageRoots {
        data: w.base.join("data"),
        config: w.config.join("orq"),
        state: w.state.join("orq"),
        cache: w.base.join("cache"),
    };
    let scan = w.repo.root().parent().unwrap().to_path_buf();
    let provider = orq_remote::projects::StoreProjects::new(roots.clone(), scan);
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
    let name = w
        .repo
        .root()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let projects = ask("/api/projects");
    let id = projects["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == name.as_str())
        .unwrap_or_else(|| panic!("{name} not listed: {projects}"))["id"]
        .as_str()
        .unwrap()
        .to_string();
    ask(&format!("/api/projects/{id}/runs/{}", w.only_run()))
}

#[test]
fn the_web_timeline_of_a_run_whose_gate_passed_on_its_re_run_carries_the_flaky_note() {
    let (w, _agent) = world(
        "gate-flaky-web",
        Script {
            gate_passes_at: 2,
            reports_unrelated: true,
        },
        github().build(),
    );

    let output = run(&w, &["--no-ci-check", "--delivery", "merge-local"]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let page = run_page(&w);
    let flaky: Vec<&serde_json::Value> = page["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "gate.flaky")
        .collect();
    assert_eq!(flaky.len(), 1, "{page}");
    assert_eq!(flaky[0]["stage"], "verify");
    assert_eq!(
        flaky[0]["flaky"],
        serde_json::json!({"summary": SUMMARY, "passed": true}),
        "{page}"
    );
}

#[test]
fn a_gate_that_fails_its_re_run_too_blocks_the_run_after_one_re_run() {
    let (w, _agent) = world(
        "gate-red",
        Script {
            gate_passes_at: 1000,
            reports_unrelated: true,
        },
        github().build(),
    );

    let output = run(&w, &["--no-ci-check"]);

    let (stdout, stderr) = (text(&output.stdout), stderr(&output));
    assert_eq!(
        output.status.code(),
        Some(EXIT_BLOCKED),
        "{stdout}\n{stderr}"
    );
    assert!(stdout.contains("state: blocked"), "{stdout}");
    assert!(
        stderr.contains(&format!("{UNRELATED}: {SUMMARY}")),
        "today's message: {stderr}"
    );
    assert!(stderr.contains("the re-run failed too"), "{stderr}");
    assert_eq!(counted(&w, "gate-runs"), 2, "the first run and one re-run");
    assert_eq!(
        counted(&w, "fix-sessions"),
        1,
        "the re-run starts no fix session"
    );
    assert_eq!(events_of(&w, "gate.rerun_failed").len(), 1);
    assert!(events_of(&w, "gate.flaky").is_empty());
    assert!(!stderr.contains("Flaky:"), "{stderr}");
}

#[test]
fn a_gate_that_fails_without_an_unrelated_report_is_never_re_run_blindly() {
    let (w, _agent) = world(
        "gate-plain",
        Script {
            gate_passes_at: 1000,
            reports_unrelated: false,
        },
        github().build(),
    );

    let output = run(&w, &["--no-ci-check"]);

    let (stdout, stderr) = (text(&output.stdout), stderr(&output));
    assert_eq!(
        output.status.code(),
        Some(EXIT_FAILED),
        "{stdout}\n{stderr}"
    );
    let fixes = counted(&w, "fix-sessions");
    assert!(fixes >= 1, "the fix sessions run as before");
    assert_eq!(
        counted(&w, "gate-runs"),
        fixes + 1,
        "one gate run per fix session, and no more"
    );
    assert!(
        events_of(&w, "gate.flaky").is_empty() && events_of(&w, "gate.rerun_failed").is_empty()
    );
    assert!(!stderr.contains("re-run"), "{stderr}");
}

/// The `gh run rerun` calls the run made.
fn reruns(w: &ProviderWorld) -> Vec<Vec<String>> {
    w.provider
        .calls()
        .into_iter()
        .filter(|call| {
            call.args
                .starts_with(&["run".to_string(), "rerun".to_string()])
        })
        .map(|call| call.args)
        .collect()
}

#[test]
fn a_ci_pipeline_reported_unrelated_is_retried_once_and_a_pass_carries_the_run_on() {
    let provider = github()
        .reply_once(&["api"], RED)
        .reply(&["api"], GREEN)
        .reply(&["run", "list"], FAILED_RUNS)
        .reply(&["run", "rerun"], "")
        .build();
    let (w, _agent) = world(
        "ci-flaky",
        Script {
            gate_passes_at: 1,
            reports_unrelated: true,
        },
        provider,
    );

    let output = run(&w, &[]);

    let (stdout, stderr) = (text(&output.stdout), stderr(&output));
    assert_eq!(output.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(stdout.contains("state: review_ready"), "{stdout}\n{stderr}");
    let reruns = reruns(&w);
    assert_eq!(
        reruns.len(),
        1,
        "only the failed workflow run is retried, once: {reruns:?}"
    );
    assert!(
        reruns[0].contains(&"42".to_string()) && reruns[0].contains(&"--failed".to_string()),
        "{reruns:?}"
    );
    assert_eq!(counted(&w, "fix-sessions"), 1);
    let flaky = events_of(&w, "ci.flaky");
    assert_eq!(flaky.len(), 1, "{flaky:?}");
    assert_eq!(flaky[0].stage.as_deref(), Some("ci"));
    assert_eq!(flaky[0].payload["summary"], SUMMARY);
    assert!(stderr.contains(&format!("Flaky: {SUMMARY}")), "{stderr}");
}

#[test]
fn a_ci_pipeline_that_fails_its_retry_too_blocks_the_run() {
    // CI fails; the re-run is seen running (one check-run and one status call), then fails too.
    let provider = github()
        .reply_once(&["api"], RED)
        .reply_once(&["api"], RUNNING)
        .reply_once(&["api"], RUNNING)
        .reply(&["api"], RED)
        .reply(&["run", "list"], FAILED_RUNS)
        .reply(&["run", "rerun"], "")
        .build();
    let (w, _agent) = world(
        "ci-red",
        Script {
            gate_passes_at: 1,
            reports_unrelated: true,
        },
        provider,
    );

    let output = run(&w, &[]);

    let (stdout, stderr) = (text(&output.stdout), stderr(&output));
    assert_eq!(
        output.status.code(),
        Some(EXIT_BLOCKED),
        "{stdout}\n{stderr}"
    );
    assert!(
        stderr.contains(&format!(
            "CI fails for a reason unrelated to this run: {SUMMARY}"
        )),
        "{stderr}"
    );
    assert!(stderr.contains("the re-run failed too"), "{stderr}");
    assert_eq!(reruns(&w).len(), 1);
    assert_eq!(
        counted(&w, "fix-sessions"),
        1,
        "the retry starts no fix session"
    );
    assert_eq!(events_of(&w, "ci.rerun_failed").len(), 1);
}
