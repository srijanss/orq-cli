//! Ask orq's own tools: a chat turn has only the `orq` MCP server (`orq ask-tools --chat <id>`) and its read
//! tools, which answer about the chat's project with the same JSON the web's matching endpoints return. The agent
//! here is a fake `claude` that records its argv and prints a short reply.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use orq_core::remote_inbox::{handle_with_confirm, RemoteConfig, Request, StepUp};
use orq_core::storage::StorageRoots;
use orq_orchestrator::{Event, RunRecord, RunStore};
use orq_remote::projects::StoreProjects;
use serde_json::{json, Value};

/// The tools of the `orq` server: its reads, its Todo writes, its proposals, then its suggested chips.
const TOOLS: [&str; 29] = [
    "list_runs",
    "get_run",
    "explain_run",
    "run_setup",
    "server_status",
    "list_review_findings",
    "storage_status",
    "mcp_versions",
    "queue_list",
    "list_features",
    "get_feature",
    "reviews_waiting",
    "list_todos",
    "create_todo",
    "edit_todo",
    "draft_from_todo",
    "propose_run_resume",
    "propose_queue_add",
    "propose_run_stop",
    "propose_queue_remove",
    "propose_queue_pause",
    "propose_queue_resume",
    "propose_draft",
    "propose_approve",
    "propose_ledger_remove",
    "propose_worktree_remove",
    "propose_worktree_clean",
    "propose_mcp_sync",
    "suggest_actions",
];

const AGENT: &str =
    "remote_actions = true\n\n[ask_orq_agent]\nharness = \"claude\"\nmodel = \"opus\"\n";

struct Setup {
    base: PathBuf,
    scan: PathBuf,
    roots: StorageRoots,
    provider: StoreProjects,
}

fn setup(label: &str) -> Setup {
    let base = orq_test_support::process_temp_dir().join(format!("ask-orq-tools-{label}"));
    let _ = std::fs::remove_dir_all(&base);
    // Laid out as the XDG folders `orq ask-tools` resolves them from.
    let roots = StorageRoots {
        data: base.join("data").join("orq"),
        config: base.join("config").join("orq"),
        state: base.join("state").join("orq"),
        cache: base.join("cache").join("orq"),
    };
    roots.create_all().unwrap();
    std::fs::write(roots.config_file(), AGENT).unwrap();
    let reply = [
        json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "ok"}]}}),
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "ok"}),
    ]
    .iter()
    .map(|line| format!("{line}\n"))
    .collect::<String>();
    std::fs::write(base.join("reply.jsonl"), reply).unwrap();
    let agent = base.join("fake-claude");
    let script = format!(
        "#!/bin/sh\nd='{calls}'/$(date +%s%N)-$$\nmkdir -p \"$d\"\nprintf '%s\\0' \"$@\" > \"$d/args\"\ncat > /dev/null\ncat '{reply}'\n",
        calls = base.join("calls").display(),
        reply = base.join("reply.jsonl").display(),
    );
    std::fs::write(&agent, script).unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let scan = base.join("code");
    let options: std::sync::Arc<orq_remote::projects::AgentOptionsSource> =
        std::sync::Arc::new(|| vec![("claude".to_string(), vec!["opus".to_string()])]);
    let provider = StoreProjects::new(roots.clone(), scan.clone())
        .with_agent_options(options)
        .with_chat_agent(agent);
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

/// Sends `text` and waits for its turn to end.
fn say(s: &Setup, project: &str, chat: &str, text: &str) {
    let (status, body) = send(
        s,
        "POST",
        &format!("/api/projects/{project}/chats/{chat}/messages"),
        json!({"text": text}),
    );
    assert_eq!(status, 202, "{body}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let (_, read) = send(
            s,
            "GET",
            &format!("/api/projects/{project}/chats/{chat}"),
            Value::Null,
        );
        if read["chat"]["running"] == false || read["running"] == false {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The argv of each call of the fake agent so far, oldest first.
fn calls(s: &Setup) -> Vec<Vec<String>> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(s.base.join("calls"))
        .map(|entries| entries.map(|entry| entry.unwrap().path()).collect())
        .unwrap_or_default();
    dirs.sort();
    dirs.iter()
        .map(|dir| {
            std::fs::read(dir.join("args"))
                .unwrap_or_default()
                .split(|b| *b == 0)
                .filter(|part| !part.is_empty())
                .map(|part| String::from_utf8_lossy(part).into_owned())
                .collect()
        })
        .collect()
}

fn value_after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter()
        .position(|arg| arg == flag)
        .and_then(|at| args.get(at + 1))
        .map(String::as_str)
}

#[test]
fn a_turn_has_only_the_orq_tools_and_only_the_orq_server_for_its_chat() {
    let s = setup("turn-args");
    git_repo(&s.scan, "alpha");
    let chat = create_chat(&s, "alpha");

    say(&s, "alpha", &chat, "what is in the queue?");

    let calls = calls(&s);
    let args = calls.first().expect("the turn started");
    let tools: Vec<&str> = value_after(args, "--tools")
        .expect("the turn names its tools")
        .split(',')
        .collect();
    let wanted: Vec<String> = TOOLS
        .iter()
        .map(|tool| format!("mcp__orq__{tool}"))
        .collect();
    assert_eq!(tools, wanted, "{args:?}");
    for gone in ["Bash", "Read", "Grep", "Glob", "WebFetch", "project-mcp"] {
        assert!(
            !args.iter().any(|arg| arg.contains(gone)),
            "{gone} is still offered: {args:?}"
        );
    }
    assert!(
        args.contains(&"--strict-mcp-config".to_string()),
        "{args:?}"
    );
    let config: Value = serde_json::from_str(
        value_after(args, "--mcp-config").expect("the turn names its MCP servers"),
    )
    .unwrap();
    let servers = config["mcpServers"].as_object().unwrap();
    assert_eq!(servers.keys().collect::<Vec<_>>(), ["orq"], "{config}");
    assert_eq!(
        servers["orq"]["args"],
        json!(["ask-tools", "--chat", chat]),
        "{config}"
    );
    assert!(servers["orq"]["command"]
        .as_str()
        .is_some_and(|command| !command.is_empty()));

    // The settings allow the orq tools and no reading or command of their own.
    let settings: Value = serde_json::from_str(
        &std::fs::read_to_string(
            s.roots
                .state
                .join("chats")
                .join(&chat)
                .join("settings.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let allow: Vec<&str> = settings["permissions"]["allow"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        allow.iter().all(|rule| rule.starts_with("mcp__orq__")),
        "{settings}"
    );
    assert!(!settings["permissions"]["deny"]
        .as_array()
        .unwrap()
        .is_empty());
}

/// Runs `orq ask-tools --chat <chat>` with this setup's folders, sends it `requests` (one JSON-RPC message per
/// line) and returns what it answered, one message per line, once its input ended.
fn ask_tools(s: &Setup, chat: &str, requests: &[Value]) -> Vec<Value> {
    let mut command = Command::new(orq_test_support::orq_binary());
    command.args(["ask-tools", "--chat", chat]);
    exchange(s, &mut command, requests)
}

/// Runs the MCP server `command` in the environment `orq serve` has here (this setup's folders and projects
/// root), sends it `requests` and returns its answers.
fn exchange(s: &Setup, command: &mut Command, requests: &[Value]) -> Vec<Value> {
    use std::io::Write;
    let mut child = command
        .env("XDG_DATA_HOME", s.base.join("data"))
        .env("XDG_CONFIG_HOME", s.base.join("config"))
        .env("XDG_STATE_HOME", s.base.join("state"))
        .env("XDG_CACHE_HOME", s.base.join("cache"))
        .env("ORQ_REMOTE_PROJECTS_ROOT", &s.scan)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the MCP server starts");
    {
        let mut stdin = child.stdin.take().unwrap();
        for request in requests {
            writeln!(stdin, "{request}").unwrap();
        }
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "the MCP server failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The answers to `initialize` and to each of `calls` (method and params), in order.
fn session(s: &Setup, chat: &str, calls: &[(&str, Value)]) -> Vec<Value> {
    let mut requests = vec![
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    ];
    for (n, (method, params)) in calls.iter().enumerate() {
        requests.push(json!({"jsonrpc": "2.0", "id": n + 1, "method": method, "params": params}));
    }
    let answers = ask_tools(s, chat, &requests);
    assert_eq!(answers.len(), calls.len() + 1, "{answers:?}");
    assert_eq!(answers[0]["id"], 0);
    assert_eq!(
        answers[0]["result"]["serverInfo"]["name"], "orq",
        "{}",
        answers[0]
    );
    answers[1..].to_vec()
}

#[test]
fn ask_tools_over_stdio_lists_exactly_its_tools() {
    let s = setup("tools-list");
    git_repo(&s.scan, "alpha");
    let chat = create_chat(&s, "alpha");

    let answers = session(&s, &chat, &[("tools/list", json!({}))]);

    let tools = answers[0]["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, TOOLS, "{}", answers[0]);
    for tool in tools {
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        assert!(tool["description"]
            .as_str()
            .is_some_and(|text| !text.is_empty()));
    }
}

fn project_id(repo: &Path) -> String {
    orq_git::project_id(&orq_git::resolve_project(repo).unwrap())
}

/// Records run `run` of the git project `project` with events of `kinds` (each with its payload).
fn add_run(s: &Setup, run: &str, project: &str, feature: &str, events: &[(&str, Value)]) {
    let store = RunStore::new(&s.roots.state);
    store
        .create(&RunRecord {
            run_id: run.into(),
            project_id: project.into(),
            feature_id: feature.into(),
            remote: String::new(),
            provider: String::new(),
            target_branch: "main".into(),
            base_sha: "a".repeat(40),
            branch: format!("orq/{run}"),
            worktree: s.scan.join("alpha/.claude/worktrees").join(run),
            repository: String::new(),
            profiles: Default::default(),
            delivery: Default::default(),
        })
        .unwrap();
    for (n, (kind, payload)) in events.iter().enumerate() {
        let stage = kind.starts_with("stage.").then(|| "gate".to_string());
        let event = Event {
            schema_version: 1,
            event_id: format!("{run}-{n}"),
            run_id: run.into(),
            project_id: project.into(),
            feature_id: feature.into(),
            kind: (*kind).into(),
            stage,
            attempt: 1,
            occurred_at: format!("2026-11-{day}T10:00:0{n}Z", day = 10 + run.len()),
            payload: payload.clone(),
        };
        store.append_event(&event).unwrap();
    }
}

/// A failed run, with `reason`.
fn failed_run(s: &Setup, run: &str, project: &str, feature: &str, reason: &str) {
    add_run(
        s,
        run,
        project,
        feature,
        &[
            ("run.started", json!({})),
            ("stage.started", json!({})),
            (
                "run.completed",
                json!({"ending": "failed", "reason": reason}),
            ),
        ],
    );
}

/// The web's answer to GET `path`, which must be a success.
fn web(s: &Setup, path: &str) -> Value {
    let (status, body) = send(s, "GET", path, Value::Null);
    assert_eq!(status, 200, "{path}: {body}");
    body
}

/// What tool call `answer` gave, which must not be an error.
fn tool_value(answer: &Value) -> Value {
    let result = &answer["result"];
    assert_eq!(result["isError"], false, "{answer}");
    let text = result["content"][0]["text"].as_str().expect("a text item");
    let value: Value = serde_json::from_str(text).unwrap();
    assert_eq!(result["structuredContent"], value, "{answer}");
    value
}

fn call(tool: &str, arguments: Value) -> (&'static str, Value) {
    ("tools/call", json!({"name": tool, "arguments": arguments}))
}

#[test]
fn each_tool_answers_with_the_values_of_its_web_endpoint() {
    let s = setup("same-values");
    let alpha = git_repo(&s.scan, "alpha");
    let project = project_id(&alpha);
    failed_run(
        &s,
        "r1",
        &project,
        "login-page",
        "the gate failed: 3 tests\nmore lines",
    );
    add_run(
        &s,
        "r22",
        &project,
        "signup-page",
        &[("run.started", json!({})), ("stage.started", json!({}))],
    );
    orq_test_support::write_ledger(
        &alpha,
        &[
            orq_test_support::LedgerEntry::new("login-page", "completed")
                .description("The login page.\nWith a second line."),
            orq_test_support::LedgerEntry::new("signup-page", "pending")
                .description("The signup page.")
                .depends_on(&["login-page"]),
        ],
    );
    let (status, added) = send(
        &s,
        "POST",
        "/api/todo",
        json!({"name": "fix the login page"}),
    );
    assert_eq!(status, 200, "{added}");
    let chat = create_chat(&s, "alpha");

    let answers = session(
        &s,
        &chat,
        &[
            call("list_runs", json!({})),
            call("get_run", json!({"run": "r1"})),
            call("queue_list", json!({})),
            call("list_features", json!({})),
            call("list_features", json!({"status": "pending"})),
            call("list_todos", json!({})),
        ],
    );

    let runs = tool_value(&answers[0]);
    let web_runs = web(&s, "/api/projects/alpha/runs?limit=10");
    let listed = runs["runs"].as_array().unwrap();
    let rows = web_runs["runs"].as_array().unwrap();
    assert_eq!(listed.len(), 2, "{runs}");
    assert_eq!(listed.len(), rows.len());
    for (run, row) in listed.iter().zip(rows) {
        for key in ["run_id", "feature", "state", "stage"] {
            assert_eq!(run[key], row[key], "{key}: {run} / {row}");
        }
    }
    assert_eq!(listed[1]["run_id"], "r1", "newest first: {runs}");
    assert_eq!(listed[1]["reason"], "the gate failed: 3 tests", "{runs}");

    let run = tool_value(&answers[1]);
    assert_eq!(run["run"], web(&s, "/api/projects/alpha/runs/r1")["run"]);
    assert_eq!(
        run["run"]["ending_reason"],
        "the gate failed: 3 tests\nmore lines"
    );

    let queue = tool_value(&answers[2]);
    assert_eq!(
        queue["queue"],
        web(&s, "/api/projects/alpha/queue")["queue"]
    );

    let features = tool_value(&answers[3]);
    let web_features = web(&s, "/api/projects/alpha/features");
    let rows = web_features["features"].as_array().unwrap();
    let listed = features["features"].as_array().unwrap();
    assert_eq!(listed.len(), 2, "{features}");
    for (feature, row) in listed.iter().zip(rows) {
        for key in ["name", "status", "depends_on"] {
            assert_eq!(feature[key], row[key], "{key}: {feature} / {row}");
        }
    }
    assert_eq!(listed[0]["description"], "The login page.");
    let pending = tool_value(&answers[4]);
    assert_eq!(
        pending["features"]
            .as_array()
            .unwrap()
            .iter()
            .map(|feature| feature["name"].clone())
            .collect::<Vec<_>>(),
        [json!("signup-page")],
        "{pending}"
    );

    let todos = tool_value(&answers[5]);
    assert_eq!(todos["todos"], web(&s, "/api/todo")["todos"]);
    assert_eq!(todos["todos"].as_array().unwrap().len(), 1, "{todos}");
}

/// The message of tool call `answer`, which must be an error.
fn tool_error(answer: &Value) -> String {
    let result = &answer["result"];
    assert_eq!(result["isError"], true, "{answer}");
    assert!(result.get("structuredContent").is_none(), "{answer}");
    let text = result["content"][0]["text"].as_str().expect("a text item");
    assert!(!text.is_empty(), "{answer}");
    text.to_string()
}

#[test]
fn get_run_of_another_projects_run_is_not_found_and_the_server_carries_on() {
    let s = setup("not-found");
    let alpha = git_repo(&s.scan, "alpha");
    let beta = git_repo(&s.scan, "beta");
    failed_run(&s, "r1", &project_id(&alpha), "login-page", "it failed");
    failed_run(&s, "b1", &project_id(&beta), "beta-page", "beta's failure");
    let chat = create_chat(&s, "alpha");

    let answers = session(
        &s,
        &chat,
        &[
            call("get_run", json!({"run": "b1"})),
            call("get_run", json!({"run": "no-such-run"})),
            call("get_run", json!({"run": "../queue"})),
            call("get_run", json!({})),
            call("get_feature", json!({"name": "no-such-feature"})),
            call("no_such_tool", json!({})),
            call("get_run", json!({"run": "r1"})),
        ],
    );

    assert_eq!(answers.len(), 7, "every call has an answer: {answers:?}");
    let (status, beta_run) = send(&s, "GET", "/api/projects/alpha/runs/b1", Value::Null);
    assert_eq!(status, 404, "{beta_run}");
    let other = tool_error(&answers[0]);
    assert!(!other.contains("beta's failure"), "{other}");
    assert_eq!(other, beta_run["error"].as_str().unwrap_or("not found"));
    for answer in &answers[1..6] {
        tool_error(answer);
    }
    assert_eq!(tool_value(&answers[6])["run"]["run_id"], "r1");

    let gone = session(&s, "no-such-chat", &[call("list_runs", json!({}))]);
    assert!(tool_error(&gone[0]).contains("chat"), "{gone:?}");
}

#[test]
fn a_secret_in_a_run_reason_is_redacted_as_on_the_web() {
    let s = setup("redacted");
    let alpha = git_repo(&s.scan, "alpha");
    let secret = "abcdefghijklmnop12345";
    failed_run(
        &s,
        "r1",
        &project_id(&alpha),
        "login-page",
        &format!("failed with Authorization: Bearer {secret}"),
    );
    let chat = create_chat(&s, "alpha");

    let answers = session(
        &s,
        &chat,
        &[
            call("get_run", json!({"run": "r1"})),
            call("list_runs", json!({})),
        ],
    );

    let run = tool_value(&answers[0]);
    assert_eq!(run["run"], web(&s, "/api/projects/alpha/runs/r1")["run"]);
    for answer in &answers {
        let shown = answer.to_string();
        assert!(!shown.contains(secret), "{shown}");
        assert!(shown.contains("[REDACTED]"), "{shown}");
    }
}

#[test]
fn the_server_a_turn_is_configured_with_runs_and_answers_for_its_chat() {
    let s = setup("configured-server");
    let alpha = git_repo(&s.scan, "alpha");
    failed_run(&s, "r1", &project_id(&alpha), "login-page", "it failed");
    let chat = create_chat(&s, "alpha");
    say(&s, "alpha", &chat, "how did r1 go?");
    let args = calls(&s).into_iter().next().expect("the turn started");
    let config: Value = serde_json::from_str(value_after(&args, "--mcp-config").unwrap()).unwrap();
    let server = &config["mcpServers"]["orq"];

    // The turn's claude runs the server as configured, in the environment it inherits from `orq serve`: the
    // installed orq on the PATH.
    let program = server["command"].as_str().unwrap();
    let mut command = Command::new(program);
    command
        .args(
            server["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|arg| arg.as_str().unwrap()),
        )
        .env(
            "PATH",
            format!(
                "{}:{}",
                orq_test_support::orq_binary().parent().unwrap().display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        );
    let answers = exchange(
        &s,
        &mut command,
        &[
            json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "claude", "version": "1"}}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "list_runs", "arguments": {}}}),
        ],
    );

    assert_eq!(answers.len(), 2, "{program}: {answers:?}");
    assert_eq!(answers[0]["result"]["serverInfo"]["name"], "orq");
    let runs = tool_value(&answers[1]);
    assert_eq!(runs["runs"][0]["run_id"], "r1", "{runs}");
}

/// Writes a current review report of run `run` of git project `project`; its index record.
fn report_file(s: &Setup, run: &str, project: &str) -> orq_core::store::ReviewRecord {
    let head = "b".repeat(40);
    let report_path = format!("runs/{run}/review/{head}/review.json");
    let file = s.roots.data.join(&report_path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, json!({"status": "current"}).to_string()).unwrap();
    orq_core::store::ReviewRecord {
        run_id: run.into(),
        project: project.into(),
        feature: format!("feature-{run}"),
        head_sha: head,
        report_path,
    }
}

/// Records a current review report of run `run` of git project `project`.
fn add_review(s: &Setup, run: &str, project: &str) {
    orq_core::store::Store::open(&s.roots.database())
        .unwrap()
        .record_review(&report_file(s, run, project))
        .unwrap();
}

/// [`add_review`] for many runs, indexed in one transaction: one durable commit
/// each is most of a test's time.
fn add_reviews(s: &Setup, runs: &[String], project: &str) {
    let mut db = rusqlite::Connection::open(s.roots.database()).unwrap();
    let transaction = db.transaction().unwrap();
    for run in runs {
        let record = report_file(s, run, project);
        transaction
            .execute(
                "INSERT INTO reviews (run_id, project, feature, head_sha, report_path, recorded_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, strftime('%s', 'now'))",
                rusqlite::params![
                    record.run_id,
                    record.project,
                    record.feature,
                    record.head_sha,
                    record.report_path
                ],
            )
            .unwrap();
    }
    transaction.commit().unwrap();
}

#[test]
fn reviews_waiting_lists_every_waiting_review_however_many_and_no_finished_one() {
    let s = setup("reviews-waiting");
    let alpha = git_repo(&s.scan, "alpha");
    let project = project_id(&alpha);
    let chat = create_chat(&s, "alpha");
    add_review(&s, "merged-run", &project);
    let store = orq_core::store::Store::open(&s.roots.database()).unwrap();
    orq_core::review_inbox::record_local_merge(&store, "merged-run", &"c".repeat(40)).unwrap();
    let waiting: Vec<String> = (0..201).map(|n| format!("w{n:03}")).collect();
    add_reviews(&s, &waiting, &project);

    let answers = session(&s, &chat, &[call("reviews_waiting", json!({}))]);

    let reviews = tool_value(&answers[0]);
    let listed = reviews["reviews"].as_array().unwrap();
    let mut ids: Vec<&str> = listed
        .iter()
        .map(|review| review["run_id"].as_str().unwrap())
        .collect();
    ids.sort();
    assert_eq!(ids, waiting, "every waiting review, and not the merged one");
    let web_reviews = web(&s, "/api/projects/alpha/reviews");
    let shown: Vec<&Value> = web_reviews["reviews"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|review| review["run_id"] != "merged-run")
        .collect();
    assert_eq!(listed.iter().collect::<Vec<_>>(), shown);
    assert!(
        web_reviews["reviews"]
            .as_array()
            .unwrap()
            .iter()
            .any(|review| review["run_id"] == "merged-run" && review["status"] == "merged"),
        "{web_reviews}"
    );
}
