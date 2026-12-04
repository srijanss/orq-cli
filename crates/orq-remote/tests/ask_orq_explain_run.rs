//! Ask orq's `explain_run` tool: why a run of the chat's project failed or is blocked, put together from what orq
//! recorded for it (its events, its sessions' `run_tests` calls, its review rounds and its gate log), redacted and
//! capped, read over stdio from `orq ask-tools --chat <id>`.

use std::path::{Path, PathBuf};
use std::process::Command;

use orq_core::remote_inbox::{handle_with_confirm, RemoteConfig, Request, StepUp};
use orq_core::storage::StorageRoots;
use orq_orchestrator::{Event, RunRecord, RunStore};
use orq_remote::projects::StoreProjects;
use serde_json::{json, Value};

struct Setup {
    base: PathBuf,
    scan: PathBuf,
    roots: StorageRoots,
    provider: StoreProjects,
}

fn setup(label: &str) -> Setup {
    let base = orq_test_support::process_temp_dir().join(format!("ask-orq-explain-run-{label}"));
    let _ = std::fs::remove_dir_all(&base);
    // Laid out as the XDG folders `orq ask-tools` resolves them from.
    let roots = StorageRoots {
        data: base.join("data").join("orq"),
        config: base.join("config").join("orq"),
        state: base.join("state").join("orq"),
        cache: base.join("cache").join("orq"),
    };
    roots.create_all().unwrap();
    std::fs::write(
        roots.config_file(),
        "remote_actions = true\n\n[ask_orq_agent]\nharness = \"claude\"\nmodel = \"opus\"\n",
    )
    .unwrap();
    let scan = base.join("code");
    let provider = StoreProjects::new(roots.clone(), scan.clone());
    Setup {
        base,
        scan,
        roots,
        provider,
    }
}

fn git_repo(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    std::fs::create_dir_all(&path).unwrap();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&path)
        .status()
        .unwrap()
        .success());
    path
}

fn project_id(repo: &Path) -> String {
    orq_git::project_id(&orq_git::resolve_project(repo).unwrap())
}

/// A request from a passkey session, as the web sends it.
fn send(s: &Setup, method: &str, path: &str, body: Value) -> (u16, Value) {
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let request = Request {
        method,
        path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let yes = |_: &Value| true;
    let confirm: Option<StepUp> = Some(&yes as StepUp);
    let body = if body.is_null() {
        Vec::new()
    } else {
        body.to_string().into_bytes()
    };
    let r = handle_with_confirm(
        &s.roots,
        &config,
        "server-project",
        "server",
        &request,
        &body,
        &s.provider,
        confirm,
    );
    (r.status, r.body)
}

fn create_chat(s: &Setup, project: &str) -> String {
    let (status, created) = send(
        s,
        "POST",
        &format!("/api/projects/{project}/chats"),
        json!({}),
    );
    assert_eq!(status, 200, "{created}");
    created["chat"]["id"].as_str().unwrap().to_string()
}

/// The folder Claude keeps its session files in, here: `CLAUDE_CONFIG_DIR` of the server.
fn claude_dir(s: &Setup) -> PathBuf {
    s.base.join("claude")
}

/// The worktree run `run` was given.
fn worktree(s: &Setup, run: &str) -> PathBuf {
    s.scan.join("alpha/.claude/worktrees").join(run)
}

/// The folder of run `run`'s logs.
fn logs(s: &Setup, run: &str) -> PathBuf {
    s.roots.state.join("logs").join(run)
}

/// Records run `run` of git project `project` with `events`: each its kind, stage and payload.
fn add_run(s: &Setup, run: &str, project: &str, events: &[(&str, Option<&str>, Value)]) {
    let store = RunStore::new(&s.roots.state);
    store
        .create(&RunRecord {
            run_id: run.into(),
            project_id: project.into(),
            feature_id: "login-page".into(),
            remote: String::new(),
            provider: String::new(),
            target_branch: "main".into(),
            base_sha: "a".repeat(40),
            branch: format!("orq/{run}"),
            worktree: worktree(s, run),
            repository: String::new(),
            profiles: Default::default(),
            delivery: Default::default(),
        })
        .unwrap();
    for (n, (kind, stage, payload)) in events.iter().enumerate() {
        store
            .append_event(&Event {
                schema_version: 1,
                event_id: format!("{run}-{n:03}"),
                run_id: run.into(),
                project_id: project.into(),
                feature_id: "login-page".into(),
                kind: (*kind).into(),
                stage: stage.map(str::to_string),
                attempt: 1,
                occurred_at: format!("2026-12-01T10:{:02}:{:02}Z", n / 60, n % 60),
                payload: payload.clone(),
            })
            .unwrap();
    }
}

/// A run whose gate failed: an implement session `sess-1`, a failed gate with its log, and its reason.
fn gate_failed_run(s: &Setup, run: &str, project: &str, gate_log: &str) {
    std::fs::create_dir_all(logs(s, run)).unwrap();
    let gate = logs(s, run).join("gate.log");
    std::fs::write(&gate, gate_log).unwrap();
    let gate = gate.display().to_string();
    add_run(
        s,
        run,
        project,
        &[
            ("run.launched", None, json!({})),
            (
                "mcp.setup",
                None,
                json!({"servers": [], "notes": ["context7 could not be set up: npx was not found"]}),
            ),
            (
                "stage.started",
                Some("implement_and_review"),
                json!({"session_id": "sess-1", "log": logs(s, run).join("implement.log").display().to_string()}),
            ),
            (
                "stage.completed",
                Some("implement_and_review"),
                json!({"session_id": "sess-1"}),
            ),
            (
                "stage.started",
                Some("verify"),
                json!({"log": gate, "steps": 1}),
            ),
            (
                "stage.failed",
                Some("verify"),
                json!({"exit_code": 101, "reason": "gate step 1 (cargo) exited with 101", "log": gate, "failed_tests": [{"name": "login::rejects_a_wrong_password", "output": "assertion failed"}], "failed_tests_more": 0}),
            ),
            (
                "run.completed",
                None,
                json!({"ending": "failed", "reason": "the gate failed: 1 test failed: login::rejects_a_wrong_password\nthe second line of the reason"}),
            ),
        ],
    );
}

/// A Claude session file, as Claude keeps it for a session `session` run in `worktree`.
fn claude_transcript(s: &Setup, worktree: &Path, session: &str, lines: &[Value]) {
    let folder: String = worktree
        .display()
        .to_string()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let dir = claude_dir(s).join("projects").join(folder);
    std::fs::create_dir_all(&dir).unwrap();
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    std::fs::write(dir.join(format!("{session}.jsonl")), text).unwrap();
}

/// A `run_tests` call `id` with `input`, and its reply `reply` (an error when `error`).
fn run_tests_call(id: &str, input: Value, reply: &str, error: bool) -> [Value; 2] {
    [
        json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": "mcp__outside-in-tdd__run_tests", "input": input}]}}),
        json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "is_error": error, "content": [{"type": "text", "text": reply}]}]}}),
    ]
}

/// The review ledger the run's session left in its worktree: one round with one finding.
fn review_round(s: &Setup, run: &str) {
    let dir = worktree(s, run);
    std::fs::create_dir_all(&dir).unwrap();
    let start = "1".repeat(40);
    let round = json!({
        "start": start, "head": "2".repeat(40), "reviewer": "pi", "model": "openai/gpt-6.1-sol",
        "round": 1, "recordedAt": "2026-12-01T10:30:00+00:00", "decision": "continue",
        "findings": [{"id": "missing-lockout", "severity": "medium", "status": "open", "category": "bugs",
            "file": "src/login.rs", "line": 7, "claim": "A wrong password never locks the account"}],
    });
    std::fs::write(
        dir.join(".tdd-review-rounds.json"),
        json!({ format!("review:{start}"): [round] }).to_string(),
    )
    .unwrap();
}

/// Runs `orq ask-tools --chat <chat>` with this setup's folders, calls `explain_run` with `arguments` and returns
/// the tool's result.
fn explain_run(s: &Setup, chat: &str, arguments: Value) -> Value {
    ask_tools(
        s,
        chat,
        "tools/call",
        json!({"name": "explain_run", "arguments": arguments}),
    )
}

/// Runs `orq ask-tools --chat <chat>` with this setup's folders, sends it one request `method` with `params` and
/// returns its result.
fn ask_tools(s: &Setup, chat: &str, method: &str, params: Value) -> Value {
    use std::io::Write;
    let requests = [
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}),
    ];
    let mut child = Command::new(orq_test_support::orq_binary())
        .args(["ask-tools", "--chat", chat])
        .env("XDG_DATA_HOME", s.base.join("data"))
        .env("XDG_CONFIG_HOME", s.base.join("config"))
        .env("XDG_STATE_HOME", s.base.join("state"))
        .env("XDG_CACHE_HOME", s.base.join("cache"))
        .env("ORQ_REMOTE_PROJECTS_ROOT", &s.scan)
        .env("CLAUDE_CONFIG_DIR", claude_dir(s))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the MCP server starts");
    {
        let mut stdin = child.stdin.take().unwrap();
        for request in &requests {
            writeln!(stdin, "{request}").unwrap();
        }
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "the MCP server failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let answers: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(answers.len(), 2, "{answers:?}");
    answers[1]["result"].clone()
}

/// The value of tool result `result`, which must not be an error.
fn value(result: &Value) -> Value {
    assert_eq!(result["isError"], false, "{result}");
    let text = result["content"][0]["text"].as_str().expect("a text item");
    serde_json::from_str(text).unwrap()
}

#[test]
fn the_server_lists_explain_run_with_its_one_run_argument() {
    let s = setup("listed");
    git_repo(&s.scan, "alpha");
    let chat = create_chat(&s, "alpha");

    let listed = ask_tools(&s, &chat, "tools/list", json!({}));

    let tool = listed["tools"]
        .as_array()
        .expect("the tools")
        .iter()
        .find(|tool| tool["name"] == "explain_run")
        .unwrap_or_else(|| panic!("explain_run is listed: {listed}"))
        .clone();
    assert!(
        tool["description"]
            .as_str()
            .is_some_and(|text| text.contains("run_tests")),
        "{tool}"
    );
    assert_eq!(tool["inputSchema"]["required"], json!(["run"]), "{tool}");
    assert_eq!(tool["inputSchema"]["additionalProperties"], false, "{tool}");
}

#[test]
fn explain_run_gives_the_reason_the_run_tests_calls_the_findings_and_the_failing_gate_test() {
    let s = setup("whole");
    let alpha = git_repo(&s.scan, "alpha");
    let gate_log = (1..=60)
        .map(|n| format!("gate line {n}\n"))
        .collect::<String>()
        + "test login::rejects_a_wrong_password ... FAILED\n";
    gate_failed_run(&s, "r1", &project_id(&alpha), &gate_log);
    let first = run_tests_call(
        "toolu_1",
        json!({}),
        &json!({"phase": "verify_red", "testResult": {"passed": 3, "failed": 1, "durationMs": 1200, "failures": [], "output": "..."}}).to_string(),
        false,
    );
    let second = run_tests_call(
        "toolu_2",
        json!({"regressionScope": "-p orq-remote --test login"}),
        &json!({"phase": "red", "testResult": {"passed": 4, "failed": 0, "durationMs": 2500, "failures": [], "output": "..."}}).to_string(),
        false,
    );
    let init = json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_0", "name": "mcp__outside-in-tdd__init_feature", "input": {"featureName": "login-page", "testFile": "crates/orq-remote/tests/login.rs", "targetFiles": []}}]}});
    let mut lines = vec![init];
    lines.extend(first);
    lines.extend(second);
    claude_transcript(&s, &worktree(&s, "r1"), "sess-1", &lines);
    review_round(&s, "r1");
    let chat = create_chat(&s, "alpha");

    let explained = value(&explain_run(&s, &chat, json!({"run": "r1"})));

    let run = &explained["run"];
    assert_eq!(run["state"], "failed", "{explained}");
    assert_eq!(
        run["reason"],
        "the gate failed: 1 test failed: login::rejects_a_wrong_password\nthe second line of the reason",
        "{explained}"
    );
    let steps = explained["steps"]["steps"].as_array().expect("the steps");
    let named: Vec<(&str, &str)> = steps
        .iter()
        .map(|step| {
            (
                step["step"].as_str().unwrap(),
                step["outcome"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        named,
        [("implement_and_review", "completed"), ("verify", "failed")],
        "{explained}"
    );
    assert!(
        explained["steps"]["setup_notes"]
            .to_string()
            .contains("context7 could not be set up"),
        "{explained}"
    );

    let calls = explained["run_tests"]["calls"]
        .as_array()
        .expect("the calls");
    assert_eq!(calls.len(), 2, "{explained}");
    assert_eq!(calls[0]["testFile"], "crates/orq-remote/tests/login.rs");
    assert_eq!(calls[0]["passed"], 3, "{explained}");
    assert_eq!(calls[0]["failed"], 1, "{explained}");
    assert_eq!(calls[0]["durationMs"], 1200, "{explained}");
    assert_eq!(calls[1]["regressionScope"], "-p orq-remote --test login");
    assert_eq!(calls[1]["passed"], 4, "{explained}");
    assert_eq!(calls[1]["failed"], 0, "{explained}");

    let rounds = explained["reviews"]["rounds"]
        .as_array()
        .expect("the rounds");
    assert_eq!(rounds.len(), 1, "{explained}");
    assert_eq!(rounds[0]["reviewer"], "pi");
    assert_eq!(rounds[0]["decision"], "continue");
    assert_eq!(
        rounds[0]["findings"][0],
        json!({"id": "missing-lockout", "severity": "medium", "state": "open", "title": "A wrong password never locks the account"}),
        "{explained}"
    );

    let gate = &explained["gate"];
    assert_eq!(
        gate["failing_tests"],
        json!(["login::rejects_a_wrong_password"]),
        "{explained}"
    );
    let tail = gate["log_tail"].as_array().expect("the gate log's end");
    assert_eq!(tail.len(), 40, "{explained}");
    assert_eq!(
        tail.last().unwrap(),
        "test login::rejects_a_wrong_password ... FAILED"
    );
    assert_eq!(tail[0], "gate line 22");
}

#[test]
fn explain_run_of_a_huge_gate_log_stays_within_the_size_cap_and_says_what_was_cut() {
    let s = setup("huge");
    let alpha = git_repo(&s.scan, "alpha");
    let gate_log: String = (1..=5000)
        .map(|n| format!("gate line {n} {}\n", "x".repeat(5000)))
        .collect::<String>()
        + "test login::rejects_a_wrong_password ... FAILED\n";
    gate_failed_run(&s, "r1", &project_id(&alpha), &gate_log);
    let chat = create_chat(&s, "alpha");

    let result = explain_run(&s, &chat, json!({"run": "r1"}));

    let text = result["content"][0]["text"].as_str().expect("a text item");
    assert!(
        text.len() <= orq_core::ask_orq_tools::EXPLAIN_RUN_MAX_BYTES,
        "{} bytes",
        text.len()
    );
    let explained = value(&result);
    let cut = explained["cut"].to_string();
    assert!(cut.contains("gate log lines were cut"), "{cut}");
    let tail = explained["gate"]["log_tail"]
        .as_array()
        .expect("the gate log's end");
    assert!(!tail.is_empty() && tail.len() < 40, "{explained}");
    assert_eq!(
        tail.last().unwrap(),
        "test login::rejects_a_wrong_password ... FAILED"
    );
    assert_eq!(
        explained["run"]["reason"],
        "the gate failed: 1 test failed: login::rejects_a_wrong_password\nthe second line of the reason"
    );
}

#[test]
fn explain_run_of_another_projects_run_is_not_found() {
    let s = setup("other-project");
    let alpha = git_repo(&s.scan, "alpha");
    let beta = git_repo(&s.scan, "beta");
    gate_failed_run(&s, "r1", &project_id(&alpha), "alpha's gate log\n");
    gate_failed_run(&s, "b1", &project_id(&beta), "beta's gate log\n");
    let chat = create_chat(&s, "alpha");

    let result = explain_run(&s, &chat, json!({"run": "b1"}));

    assert_eq!(result["isError"], true, "{result}");
    let (status, web) = send(&s, "GET", "/api/projects/alpha/runs/b1", Value::Null);
    assert_eq!(status, 404, "{web}");
    let text = result["content"][0]["text"].as_str().expect("a text item");
    assert_eq!(text, web["error"].as_str().unwrap_or("not found"));
    assert!(!result.to_string().contains("beta's gate log"), "{result}");
}

#[test]
fn explain_run_redacts_a_secret_in_the_gate_log() {
    let s = setup("secret");
    let alpha = git_repo(&s.scan, "alpha");
    let token = format!("ghp_{}", "A1b2C3d4".repeat(4));
    gate_failed_run(
        &s,
        "r1",
        &project_id(&alpha),
        &format!("pushing with token {token}\ntest login::rejects_a_wrong_password ... FAILED\n"),
    );
    let chat = create_chat(&s, "alpha");

    let explained = value(&explain_run(&s, &chat, json!({"run": "r1"})));

    assert!(!explained.to_string().contains(&token), "{explained}");
    assert_eq!(
        explained["gate"]["log_tail"][0], "pushing with token [REDACTED]",
        "{explained}"
    );
}

/// A pi session line: assistant tool call `id` of tool `name` with `arguments`.
fn pi_call(id: &str, name: &str, arguments: Value) -> Value {
    json!({"type": "message", "message": {"role": "assistant", "content": [{"type": "toolCall", "id": id, "name": name, "arguments": arguments}]}})
}

/// A pi session line: the reply `text` to tool call `id` (an error when `error`).
fn pi_result(id: &str, text: &str, error: bool) -> Value {
    json!({"type": "message", "message": {"role": "toolResult", "toolCallId": id, "content": [{"type": "text", "text": text}], "isError": error}})
}

#[test]
fn explain_run_reads_a_pi_session_log_when_there_is_no_claude_session_file() {
    let s = setup("pi-log");
    let alpha = git_repo(&s.scan, "alpha");
    gate_failed_run(&s, "r1", &project_id(&alpha), "gate\n");
    let reply = |passed: u64, failed: u64| {
        json!({"testResult": {"passed": passed, "failed": failed, "durationMs": 900}}).to_string()
    };
    let lines = [
        pi_call(
            "c0",
            "init_feature",
            json!({"testFile": "tests/outer.rs", "targetFiles": []}),
        ),
        pi_call(
            "c1",
            "drill_down",
            json!({"testFile": "tests/inner.rs", "targetFiles": ["src/a.rs"]}),
        ),
        pi_call("c2", "run_tests", json!({})),
        pi_result("c2", &reply(1, 1), false),
        pi_call("c3", "return_to_parent", json!({})),
        pi_call(
            "c4",
            "run_tests",
            json!({"regressionScope": "-p a --test outer"}),
        ),
        pi_result("c4", "Adapter timed out after 120s", true),
        json!("a line that is not an entry"),
        pi_call("c5", "run_tests", json!({})),
        pi_result("c5", "not json", false),
    ];
    let log: String = lines.iter().map(|line| format!("{line}\n")).collect();
    std::fs::write(logs(&s, "r1").join("implement.log"), log).unwrap();
    let chat = create_chat(&s, "alpha");

    let explained = value(&explain_run(&s, &chat, json!({"run": "r1"})));

    let part = &explained["run_tests"];
    assert_eq!(part["missing"], json!([]), "{explained}");
    let calls = part["calls"].as_array().expect("the calls");
    assert_eq!(calls.len(), 3, "{explained}");
    assert_eq!(calls[0]["testFile"], "tests/inner.rs", "{explained}");
    assert_eq!(calls[0]["passed"], 1, "{explained}");
    assert_eq!(calls[0]["failed"], 1, "{explained}");
    assert_eq!(calls[0]["durationMs"], 900, "{explained}");
    assert_eq!(calls[1]["testFile"], "tests/outer.rs", "{explained}");
    assert_eq!(calls[1]["regressionScope"], "-p a --test outer");
    assert_eq!(calls[1]["error"], "Adapter timed out after 120s");
    assert_eq!(calls[1]["passed"], Value::Null, "{explained}");
    // A reply that is not JSON gives no counts and is not an error.
    assert_eq!(calls[2]["passed"], Value::Null, "{explained}");
    assert_eq!(calls[2]["error"], Value::Null, "{explained}");
}

#[test]
fn explain_run_gives_the_newest_20_run_tests_calls_with_their_replies() {
    let s = setup("newest-20");
    let alpha = git_repo(&s.scan, "alpha");
    gate_failed_run(&s, "r1", &project_id(&alpha), "gate\n");
    let mut lines = Vec::new();
    for n in 1..=22u64 {
        let reply = json!({"testResult": {"passed": n, "failed": 0, "durationMs": n * 10}});
        lines.extend(run_tests_call(
            &format!("toolu_{n}"),
            json!({}),
            &reply.to_string(),
            false,
        ));
    }
    claude_transcript(&s, &worktree(&s, "r1"), "sess-1", &lines);
    let chat = create_chat(&s, "alpha");

    let explained = value(&explain_run(&s, &chat, json!({"run": "r1"})));

    let calls = explained["run_tests"]["calls"]
        .as_array()
        .expect("the calls");
    let passed: Vec<u64> = calls
        .iter()
        .map(|call| call["passed"].as_u64().unwrap())
        .collect();
    assert_eq!(passed, (3..=22).collect::<Vec<u64>>(), "{explained}");
    assert_eq!(calls[0]["durationMs"], 30, "{explained}");
    assert!(
        explained["cut"]
            .to_string()
            .contains("only the newest 20 run_tests calls"),
        "{explained}"
    );
}

#[test]
fn explain_run_gives_a_session_two_steps_ran_once() {
    let s = setup("one-session");
    let alpha = git_repo(&s.scan, "alpha");
    std::fs::create_dir_all(logs(&s, "r1")).unwrap();
    let session = json!({"session_id": "sess-1", "log": logs(&s, "r1").join("implement.log").display().to_string()});
    add_run(
        &s,
        "r1",
        &project_id(&alpha),
        &[
            (
                "stage.started",
                Some("implement_and_review"),
                session.clone(),
            ),
            ("stage.completed", Some("implement_and_review"), json!({})),
            ("stage.started", Some("gate_fix"), session),
            ("stage.failed", Some("gate_fix"), json!({})),
        ],
    );
    let reply = json!({"testResult": {"passed": 2, "failed": 0, "durationMs": 5}});
    let lines = run_tests_call("toolu_1", json!({}), &reply.to_string(), false);
    claude_transcript(&s, &worktree(&s, "r1"), "sess-1", &lines);
    let chat = create_chat(&s, "alpha");

    let explained = value(&explain_run(&s, &chat, json!({"run": "r1"})));

    let part = &explained["run_tests"];
    assert_eq!(part["missing"], json!([]), "{explained}");
    let calls = part["calls"].as_array().expect("the calls");
    assert_eq!(calls.len(), 1, "{explained}");
    assert_eq!(calls[0]["step"], "implement_and_review", "{explained}");
}

#[test]
fn explain_run_reads_a_later_sessions_own_transcript_when_an_earlier_one_read_their_shared_log() {
    let s = setup("shared-log");
    let alpha = git_repo(&s.scan, "alpha");
    std::fs::create_dir_all(logs(&s, "r1")).unwrap();
    let log = logs(&s, "r1").join("implement.log");
    add_run(
        &s,
        "r1",
        &project_id(&alpha),
        &[
            (
                "stage.started",
                Some("implement_and_review"),
                json!({"session_id": "sess-1", "log": log.display().to_string()}),
            ),
            ("stage.completed", Some("implement_and_review"), json!({})),
            (
                "stage.started",
                Some("gate_fix"),
                json!({"session_id": "sess-2", "log": log.display().to_string()}),
            ),
            ("stage.failed", Some("gate_fix"), json!({})),
        ],
    );
    // The first session has no Claude session file, so its calls come from the log both sessions name.
    let first = json!({"testResult": {"passed": 1, "failed": 0, "durationMs": 5}}).to_string();
    let lines = [
        pi_call("c1", "run_tests", json!({})),
        pi_result("c1", &first, false),
    ];
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    std::fs::write(&log, text).unwrap();
    // The second session has its own Claude session file.
    let second = json!({"testResult": {"passed": 2, "failed": 0, "durationMs": 5}}).to_string();
    let lines = run_tests_call("toolu_1", json!({}), &second, false);
    claude_transcript(&s, &worktree(&s, "r1"), "sess-2", &lines);
    let chat = create_chat(&s, "alpha");

    let explained = value(&explain_run(&s, &chat, json!({"run": "r1"})));

    let part = &explained["run_tests"];
    assert_eq!(part["missing"], json!([]), "{explained}");
    let calls = part["calls"].as_array().expect("the calls");
    assert_eq!(calls.len(), 2, "{explained}");
    assert_eq!(calls[0]["step"], "implement_and_review", "{explained}");
    assert_eq!(calls[0]["passed"], 1, "{explained}");
    assert_eq!(calls[1]["step"], "gate_fix", "{explained}");
    assert_eq!(calls[1]["passed"], 2, "{explained}");
}

#[test]
fn explain_run_gives_a_review_round_whose_commits_are_not_hashes() {
    let s = setup("odd-ledger");
    let alpha = git_repo(&s.scan, "alpha");
    gate_failed_run(&s, "r1", &project_id(&alpha), "gate\n");
    let dir = worktree(&s, "r1");
    std::fs::create_dir_all(&dir).unwrap();
    // A two-byte character across the twelfth byte.
    let start = "abcdefghijké-not-a-hash";
    let round = json!({"start": start, "head": "ééééééé", "reviewer": "pi", "round": 1,
        "recordedAt": "2026-12-01T10:30:00+00:00", "decision": "done", "findings": []});
    std::fs::write(
        dir.join(".tdd-review-rounds.json"),
        json!({ format!("review:{start}"): [round] }).to_string(),
    )
    .unwrap();
    let chat = create_chat(&s, "alpha");

    let explained = value(&explain_run(&s, &chat, json!({"run": "r1"})));

    let rounds = explained["reviews"]["rounds"]
        .as_array()
        .expect("the rounds");
    assert_eq!(rounds.len(), 1, "{explained}");
    assert_eq!(rounds[0]["reviewer"], "pi", "{explained}");
    assert_eq!(rounds[0]["decision"], "done", "{explained}");
}

#[test]
fn explain_run_redacts_a_secret_an_error_is_cut_across() {
    let s = setup("secret-cut");
    let alpha = git_repo(&s.scan, "alpha");
    gate_failed_run(&s, "r1", &project_id(&alpha), "gate\n");
    let token = format!("ghp_{}", "A1b2C3d4".repeat(4));
    // The token starts 14 characters before where the error is cut, and goes on past it.
    let error = format!("{} {token} was refused", "x".repeat(285));
    let lines = run_tests_call("toolu_1", json!({}), &error, true);
    claude_transcript(&s, &worktree(&s, "r1"), "sess-1", &lines);
    let chat = create_chat(&s, "alpha");

    let explained = value(&explain_run(&s, &chat, json!({"run": "r1"})));

    let shown = explained["run_tests"]["calls"][0]["error"]
        .as_str()
        .unwrap_or_else(|| panic!("the call's error: {explained}"));
    assert!(shown.contains("[REDACTED]"), "{shown}");
    assert!(!explained.to_string().contains("ghp_A1b2"), "{explained}");
}

#[test]
fn explain_run_names_a_transcript_it_cannot_read_as_missing_and_gives_the_rest() {
    let s = setup("no-transcript");
    let alpha = git_repo(&s.scan, "alpha");
    gate_failed_run(
        &s,
        "r1",
        &project_id(&alpha),
        "test login::rejects_a_wrong_password ... FAILED\n",
    );
    let chat = create_chat(&s, "alpha");

    let explained = value(&explain_run(&s, &chat, json!({"run": "r1"})));

    let part = &explained["run_tests"];
    assert_eq!(part["calls"], json!([]), "{explained}");
    let missing = part["missing"].as_array().expect("the missing transcripts");
    assert_eq!(missing.len(), 1, "{explained}");
    assert_eq!(missing[0]["session"], "sess-1", "{explained}");
    assert!(
        missing[0]["transcript"]
            .as_str()
            .is_some_and(|note| note.starts_with("missing")),
        "{explained}"
    );
    assert_eq!(explained["run"]["state"], "failed", "{explained}");
    assert_eq!(
        explained["gate"]["failing_tests"],
        json!(["login::rejects_a_wrong_password"]),
        "{explained}"
    );
    assert_eq!(explained["reviews"]["rounds"], json!([]), "{explained}");
}
