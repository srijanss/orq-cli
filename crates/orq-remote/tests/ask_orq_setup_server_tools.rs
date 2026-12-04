//! Ask orq's `run_setup` and `server_status` tools: the MCP servers a run of the chat's project locked, its setup
//! notes and its closing `run_tests` sweeps; and the server's builds, whether a restart waits for idle and the
//! runs it waits on. Read over stdio from `orq ask-tools --chat <id>`.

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
    let base =
        orq_test_support::process_temp_dir().join(format!("ask-orq-setup-server-tools-{label}"));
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

/// Records run `run` of git project `project`, started at minute `minute`, with `events`: each its kind, stage
/// and payload.
fn add_run(
    s: &Setup,
    run: &str,
    project: &str,
    minute: usize,
    events: &[(&str, Option<&str>, Value)],
) {
    let store = RunStore::new(&s.roots.state);
    store
        .create(&RunRecord {
            run_id: run.into(),
            project_id: project.into(),
            feature_id: format!("feature-{run}"),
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
                feature_id: format!("feature-{run}"),
                kind: (*kind).into(),
                stage: stage.map(str::to_string),
                attempt: 1,
                occurred_at: format!("2026-12-01T10:{minute:02}:{n:02}Z"),
                payload: payload.clone(),
            })
            .unwrap();
    }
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

/// A `run_tests` call `id` with `input`, and its reply `reply`.
fn run_tests_call(id: &str, input: Value, reply: Value) -> [Value; 2] {
    [
        json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": "mcp__outside-in-tdd__run_tests", "input": input}]}}),
        json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "is_error": false, "content": [{"type": "text", "text": reply.to_string()}]}]}}),
    ]
}

/// Runs `orq ask-tools --chat <chat>` with this setup's folders and `env`, sends it one request `method` with
/// `params` and returns its result.
fn ask_tools(s: &Setup, chat: &str, method: &str, params: Value, env: &[(&str, &Path)]) -> Value {
    use std::io::Write;
    let requests = [
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}),
    ];
    let mut command = Command::new(orq_test_support::orq_binary());
    command
        .args(["ask-tools", "--chat", chat])
        .env("XDG_DATA_HOME", s.base.join("data"))
        .env("XDG_CONFIG_HOME", s.base.join("config"))
        .env("XDG_STATE_HOME", s.base.join("state"))
        .env("XDG_CACHE_HOME", s.base.join("cache"))
        .env("ORQ_REMOTE_PROJECTS_ROOT", &s.scan)
        .env("CLAUDE_CONFIG_DIR", claude_dir(s))
        .env("ORQ_INSTALLED_BINARY", s.base.join("no-installed-orq"));
    for (name, value) in env {
        command.env(name, value);
    }
    let mut child = command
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

/// Calls tool `tool` with `arguments` for chat `chat`.
fn call(s: &Setup, chat: &str, tool: &str, arguments: Value) -> Value {
    ask_tools(
        s,
        chat,
        "tools/call",
        json!({"name": tool, "arguments": arguments}),
        &[],
    )
}

/// The value of tool result `result`, which must not be an error.
fn value(result: &Value) -> Value {
    assert_eq!(result["isError"], false, "{result}");
    let text = result["content"][0]["text"].as_str().expect("a text item");
    serde_json::from_str(text).unwrap()
}

#[test]
fn run_setup_gives_the_locked_mcp_versions_the_notes_and_the_closing_sweeps() {
    let s = setup("one-run");
    let alpha = git_repo(&s.scan, "alpha");
    let project = project_id(&alpha);
    add_run(
        &s,
        "r1",
        &project,
        1,
        &[
            ("run.launched", None, json!({})),
            (
                "mcp.setup",
                None,
                json!({"servers": [{"name": "outside-in-tdd", "version": "0.8.2", "source": "npm"}, {"name": "project-mcp", "version": "1.4.0", "source": "lock"}], "notes": ["context7 could not be set up: npx was not found"]}),
            ),
            (
                "stage.started",
                Some("implement_and_review"),
                json!({"session_id": "sess-1"}),
            ),
            (
                "stage.completed",
                Some("implement_and_review"),
                json!({"session_id": "sess-1"}),
            ),
        ],
    );
    let mut lines = Vec::new();
    lines.extend(run_tests_call(
        "toolu_1",
        json!({}),
        json!({"phase": "verify_red", "testResult": {"passed": 3, "failed": 1, "durationMs": 1200}}),
    ));
    lines.extend(run_tests_call(
        "toolu_2",
        json!({"regressionScope": "-p orq-remote --test login"}),
        json!({"phase": "red", "testResult": {"passed": 40, "failed": 0, "durationMs": 9500}}),
    ));
    claude_transcript(&s, &worktree(&s, "r1"), "sess-1", &lines);
    let chat = create_chat(&s, "alpha");

    let shown = value(&call(&s, &chat, "run_setup", json!({"run": "r1"})));

    let runs = shown["runs"].as_array().expect("the runs");
    assert_eq!(runs.len(), 1, "{shown}");
    let run = &runs[0];
    assert_eq!(run["run_id"], "r1", "{shown}");
    assert_eq!(
        run["mcp_servers"],
        json!([{"name": "outside-in-tdd", "source": "npm", "version": "0.8.2"}, {"name": "project-mcp", "source": "lock", "version": "1.4.0"}]),
        "{shown}"
    );
    assert_eq!(
        run["setup_notes"],
        json!(["context7 could not be set up: npx was not found"]),
        "{shown}"
    );
    let sweeps = run["closing_run_tests"].as_array().expect("the sweeps");
    assert_eq!(sweeps.len(), 1, "{shown}");
    assert_eq!(sweeps[0]["regressionScope"], "-p orq-remote --test login");
    assert_eq!(sweeps[0]["passed"], 40, "{shown}");
    assert_eq!(sweeps[0]["failed"], 0, "{shown}");
    assert_eq!(sweeps[0]["durationMs"], 9500, "{shown}");
}

#[test]
fn run_setup_recent_gives_the_projects_last_five_runs_newest_first() {
    let s = setup("recent");
    let alpha = git_repo(&s.scan, "alpha");
    let project = project_id(&alpha);
    for n in 1..=7 {
        add_run(
            &s,
            &format!("r{n}"),
            &project,
            n,
            &[
                ("run.launched", None, json!({})),
                (
                    "mcp.setup",
                    None,
                    json!({"servers": [{"name": "outside-in-tdd", "version": format!("0.8.{n}"), "source": "npm"}], "notes": []}),
                ),
            ],
        );
    }
    let chat = create_chat(&s, "alpha");

    let shown = value(&call(&s, &chat, "run_setup", json!({"recent": true})));

    let runs = shown["runs"].as_array().expect("the runs");
    let ids: Vec<&str> = runs
        .iter()
        .map(|run| run["run_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["r7", "r6", "r5", "r4", "r3"], "{shown}");
    assert_eq!(runs[0]["mcp_servers"][0]["version"], "0.8.7", "{shown}");
}

#[test]
fn run_setup_redacts_and_caps_its_answer_keeping_the_newest_sweeps() {
    let s = setup("capped");
    let alpha = git_repo(&s.scan, "alpha");
    let token = format!("ghp_{}", "A1b2C3d4".repeat(4));
    let servers: Vec<Value> = (0..300)
        .map(|n| json!({"name": format!("server-{n}-{}", "x".repeat(100)), "version": "1.0.0", "source": "npm"}))
        .collect();
    let mut notes: Vec<String> = (0..100)
        .map(|n| format!("note {n} {}", "y".repeat(500)))
        .collect();
    notes.push(format!("pulled with token {token}"));
    add_run(
        &s,
        "r1",
        &project_id(&alpha),
        1,
        &[
            ("run.launched", None, json!({})),
            (
                "mcp.setup",
                None,
                json!({"servers": servers, "notes": notes}),
            ),
            (
                "stage.started",
                Some("implement_and_review"),
                json!({"session_id": "sess-1"}),
            ),
        ],
    );
    let lines: Vec<Value> = (0..200)
        .flat_map(|n| {
            run_tests_call(
                &format!("toolu_{n}"),
                json!({"regressionScope": format!("-p orq-remote --test sweep_{n}")}),
                json!({"testResult": {"passed": n, "failed": 0, "durationMs": 10}}),
            )
        })
        .collect();
    claude_transcript(&s, &worktree(&s, "r1"), "sess-1", &lines);
    let chat = create_chat(&s, "alpha");

    let result = call(&s, &chat, "run_setup", json!({"run": "r1"}));

    let text = result["content"][0]["text"].as_str().expect("a text item");
    assert!(
        text.len() <= orq_core::ask_orq_tools::RUN_SETUP_MAX_BYTES,
        "{} bytes",
        text.len()
    );
    assert!(!text.contains("ghp_A1b2"), "{text}");
    let shown = value(&result);
    assert!(
        shown["cut"].as_array().is_some_and(|cut| !cut.is_empty()),
        "{shown}"
    );
    let sweeps = shown["runs"][0]["closing_run_tests"]
        .as_array()
        .expect("the sweeps");
    assert_eq!(
        sweeps.last().unwrap()["regressionScope"],
        "-p orq-remote --test sweep_199",
        "{shown}"
    );
}

/// The build the fake running server announces.
const RUNNING: &str = "orq 0.79.0 (aaaaaaa 2026-12-01T00:00:00Z)";
/// The build the fake installed orq prints.
const INSTALLED: &str = "orq 0.80.0 (bbbbbbb 2026-12-02T00:00:00Z)";

/// A running `orq serve` as the machine sees it: its file under the state folder, locked for as long as the
/// returned file is held, with a restart waiting for idle when `restart_waiting`.
fn running_server(s: &Setup, restart_waiting: bool) -> std::fs::File {
    use std::os::fd::AsRawFd;
    let dir = s.roots.state.join("serve");
    std::fs::create_dir_all(&dir).unwrap();
    let pid = std::process::id();
    let path = dir.join(format!("{pid}.json"));
    std::fs::write(
        &path,
        json!({"pid": pid, "exe": "/home/me/bin/orq", "listen": "127.0.0.1:1", "version": RUNNING})
            .to_string(),
    )
    .unwrap();
    let file = std::fs::File::open(&path).unwrap();
    // SAFETY: flock on a descriptor the test owns.
    assert_eq!(
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    if restart_waiting {
        std::fs::write(dir.join(format!("{pid}.restart-pending")), "").unwrap();
    }
    file
}

/// An installed orq whose `--version` prints [`INSTALLED`].
fn installed_orq(s: &Setup) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = s.base.join("bin").join("orq");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, format!("#!/bin/sh\necho '{INSTALLED}'\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// An active run `run` of `project`: launched by this live process and in its implement step.
fn active_run(s: &Setup, run: &str, project: &str) {
    add_run(
        s,
        run,
        project,
        1,
        &[
            ("run.launched", None, json!({"pid": std::process::id()})),
            (
                "stage.started",
                Some("implement_and_review"),
                json!({"session_id": "sess-1"}),
            ),
        ],
    );
}

/// `server_status` of chat `chat`, with the installed orq at `installed`.
fn server_status(s: &Setup, chat: &str, installed: &Path) -> Value {
    value(&ask_tools(
        s,
        chat,
        "tools/call",
        json!({"name": "server_status", "arguments": {}}),
        &[("ORQ_INSTALLED_BINARY", installed)],
    ))
}

#[test]
fn server_status_gives_the_builds_a_waiting_restart_and_the_active_runs_it_waits_on() {
    let s = setup("restart-waiting");
    let alpha = git_repo(&s.scan, "alpha");
    let project = project_id(&alpha);
    active_run(&s, "r1", &project);
    let installed = installed_orq(&s);
    let _server = running_server(&s, true);
    let chat = create_chat(&s, "alpha");

    let shown = server_status(&s, &chat, &installed);

    assert_eq!(shown["running"], RUNNING, "{shown}");
    assert_eq!(shown["installed"], INSTALLED, "{shown}");
    assert_eq!(shown["newer_installed"], true, "{shown}");
    assert_eq!(shown["restart_waiting"], true, "{shown}");
    assert_eq!(
        shown["active_runs"],
        json!([{"project": project, "run": "r1", "feature": "feature-r1", "step": "implement_and_review"}]),
        "{shown}"
    );
}

#[test]
fn server_status_says_no_restart_is_waiting_and_names_a_run_it_cannot_read() {
    let s = setup("no-restart");
    git_repo(&s.scan, "alpha");
    let installed = installed_orq(&s);
    let _server = running_server(&s, false);
    let chat = create_chat(&s, "alpha");
    std::fs::create_dir_all(s.roots.state.join("runs/run-bad")).unwrap();
    std::fs::write(s.roots.state.join("runs/run-bad/run.json"), "{ not json").unwrap();

    let shown = server_status(&s, &chat, &installed);

    assert_eq!(shown["restart_waiting"], false, "{shown}");
    assert_eq!(shown["restart"], "no restart is waiting", "{shown}");
    assert_eq!(shown["active_runs"], json!([]), "{shown}");
    assert!(
        shown["active_runs_unreadable"]
            .as_str()
            .is_some_and(|why| why.contains("run-bad")),
        "a run it cannot read may be active: {shown}"
    );
}

#[test]
fn server_status_with_a_waiting_restart_never_says_no_run_is_active_over_a_run_it_cannot_read() {
    let s = setup("restart-unreadable");
    git_repo(&s.scan, "alpha");
    let installed = installed_orq(&s);
    let _server = running_server(&s, true);
    let chat = create_chat(&s, "alpha");
    std::fs::create_dir_all(s.roots.state.join("runs/run-bad")).unwrap();
    std::fs::write(s.roots.state.join("runs/run-bad/run.json"), "{ not json").unwrap();

    let shown = server_status(&s, &chat, &installed);

    assert_eq!(shown["restart_waiting"], true, "{shown}");
    let restart = shown["restart"].as_str().unwrap_or_default();
    assert!(!restart.contains("no run is active"), "{shown}");
    assert!(
        restart.contains("cannot be read"),
        "the restart waits for a run it cannot read: {shown}"
    );
}

#[test]
fn run_setup_names_a_session_whose_transcript_cannot_be_read_instead_of_showing_no_closing_calls() {
    let s = setup("setup-gone-transcript");
    let alpha = git_repo(&s.scan, "alpha");
    let project = project_id(&alpha);
    add_run(
        &s,
        "r1",
        &project,
        1,
        &[(
            "stage.started",
            Some("implement_and_review"),
            json!({"session_id": "sess-gone"}),
        )],
    );
    let chat = create_chat(&s, "alpha");

    let shown = value(&call(&s, &chat, "run_setup", json!({"run": "r1"})));

    let run = &shown["runs"][0];
    assert_eq!(run["closing_run_tests"], json!([]), "{shown}");
    assert_eq!(
        run["missing_transcripts"][0]["session"], "sess-gone",
        "an unread session is not a session with no closing calls: {shown}"
    );
}

#[test]
fn run_setup_says_when_a_run_recorded_no_mcp_setup() {
    let s = setup("no-setup");
    let alpha = git_repo(&s.scan, "alpha");
    add_run(
        &s,
        "r1",
        &project_id(&alpha),
        1,
        &[("run.launched", None, json!({}))],
    );
    let chat = create_chat(&s, "alpha");

    let shown = value(&call(&s, &chat, "run_setup", json!({"run": "r1"})));

    let run = &shown["runs"][0];
    assert_eq!(run["run_id"], "r1", "{shown}");
    assert_eq!(run["mcp_servers"], Value::Null, "{shown}");
    assert!(
        run["mcp_setup"]
            .as_str()
            .is_some_and(|note| note.contains("no MCP setup")),
        "{shown}"
    );
}
