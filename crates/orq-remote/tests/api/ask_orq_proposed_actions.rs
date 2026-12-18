//! Ask orq's proposed actions: the `orq` MCP server (`orq ask-tools --chat <id>`) proposes queue and run actions
//! but never takes them. Each proposal is checked when made, stored on the chat and shown there as a card; the
//! person confirms it (with a passkey step-up) through the web's own endpoint for that action, or dismisses it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use orq_core::remote_inbox::{handle_with_confirm, RemoteConfig, Request, StepUp};
use orq_core::storage::StorageRoots;
use orq_orchestrator::{Event, RunRecord, RunStore};
use orq_remote::projects::{LaunchError, ResumeRequest, RunLauncher, StoreProjects};
use serde_json::{json, Value};

/// A launcher that resumes a run with an answer as the CLI does: a run already resumed is refused.
struct Launcher {
    state: PathBuf,
    launched: Mutex<Vec<(String, Option<String>)>>,
}

impl RunLauncher for Launcher {
    fn start(&self, _repo: &Path, _feature: &str) -> Result<String, LaunchError> {
        Err(LaunchError::Failed("not used".into()))
    }

    fn resume_with(
        &self,
        _repo: &Path,
        run: &str,
        request: &ResumeRequest,
    ) -> Result<String, LaunchError> {
        let events = RunStore::new(&self.state).events(run).unwrap_or_default();
        if events.iter().any(|event| event.kind == "run.resumed") {
            return Err(LaunchError::Refused(format!("{run} was already resumed")));
        }
        self.launched
            .lock()
            .unwrap()
            .push((run.to_string(), request.answer.map(str::to_string)));
        Ok(format!("{run}-next"))
    }
}

struct Setup {
    base: PathBuf,
    scan: PathBuf,
    roots: StorageRoots,
    provider: StoreProjects,
    launcher: Arc<Launcher>,
}

fn setup(label: &str) -> Setup {
    let base =
        orq_test_support::process_temp_dir().join(format!("ask-orq-proposed-actions-{label}"));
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
    let launcher = Arc::new(Launcher {
        state: roots.state.clone(),
        launched: Mutex::new(Vec::new()),
    });
    let provider = StoreProjects::new(roots.clone(), scan.clone()).with_launcher(launcher.clone());
    Setup {
        base,
        scan,
        roots,
        provider,
        launcher,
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

/// A request from a passkey session, as the web sends it; `step_up` says whether the session's step-up check
/// passes.
fn send_as(s: &Setup, step_up: bool, method: &str, path: &str, body: Value) -> (u16, Value) {
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let request = Request {
        method,
        path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let check = move |_: &Value| step_up;
    let confirm: Option<StepUp> = Some(&check as StepUp);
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

fn send(s: &Setup, method: &str, path: &str, body: Value) -> (u16, Value) {
    send_as(s, true, method, path, body)
}

/// The web's answer to GET `path`, which must be a success.
fn web(s: &Setup, path: &str) -> Value {
    let (status, body) = send(s, "GET", path, Value::Null);
    assert_eq!(status, 200, "{path}: {body}");
    body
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

/// Runs `orq ask-tools --chat <chat>` with this setup's folders, sends it `initialize` and each of `calls`, and
/// returns the answers to the calls, in order.
fn session(s: &Setup, chat: &str, calls: &[Value]) -> Vec<Value> {
    use std::io::Write;
    let mut requests = vec![
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    ];
    for (n, params) in calls.iter().enumerate() {
        requests
            .push(json!({"jsonrpc": "2.0", "id": n + 1, "method": "tools/call", "params": params}));
    }
    let mut child = Command::new(orq_test_support::orq_binary())
        .args(["ask-tools", "--chat", chat])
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
    assert_eq!(answers.len(), calls.len() + 1, "{answers:?}");
    answers[1..].to_vec()
}

fn call(tool: &str, arguments: Value) -> Value {
    json!({"name": tool, "arguments": arguments})
}

/// What tool call `answer` gave, which must not be an error.
fn tool_value(answer: &Value) -> Value {
    let result = &answer["result"];
    assert_eq!(result["isError"], false, "{answer}");
    let text = result["content"][0]["text"].as_str().expect("a text item");
    serde_json::from_str(text).unwrap()
}

fn add_run(s: &Setup, run: &str, project: &str, kinds: &[&str]) {
    let store = RunStore::new(&s.roots.state);
    store
        .create(&RunRecord {
            run_id: run.into(),
            project_id: project.into(),
            feature_id: format!("f-{run}"),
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
    for (n, kind) in kinds.iter().enumerate() {
        let payload = if *kind == "run.resumed" {
            json!({"resumed_as": format!("{run}-elsewhere")})
        } else {
            json!({})
        };
        let event = Event {
            schema_version: 1,
            event_id: format!("{run}-{n}"),
            run_id: run.into(),
            project_id: project.into(),
            feature_id: format!("f-{run}"),
            kind: (*kind).into(),
            stage: None,
            attempt: 1,
            occurred_at: format!("2026-11-01T10:00:0{n}Z"),
            payload,
        };
        store.append_event(&event).unwrap();
    }
}

/// The chat's proposal items.
fn proposals(s: &Setup, project: &str, chat: &str) -> Vec<Value> {
    web(s, &format!("/api/projects/{project}/chats/{chat}"))["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["type"] == "proposal")
        .cloned()
        .collect()
}

const ANSWER: &str = "Use the existing retry helper.\nKeep the old timeout.";

#[test]
fn propose_run_resume_on_a_failed_run_stores_a_waiting_proposal_and_resumes_nothing() {
    let s = setup("propose-resume");
    let alpha = git_repo(&s.scan, "alpha");
    add_run(
        &s,
        "r-failed",
        &project_id(&alpha),
        &["run.started", "run.failed"],
    );
    let chat = create_chat(&s, "alpha");

    let answers = session(
        &s,
        &chat,
        &[call(
            "propose_run_resume",
            json!({"run": "r-failed", "answer": ANSWER}),
        )],
    );

    let proposed = tool_value(&answers[0]);
    let id = proposed["proposal"].as_str().expect("a proposal id");
    assert_eq!(proposed["state"], "waiting", "{proposed}");
    assert_eq!(
        proposed["message"], "waiting for the person to confirm",
        "{proposed}"
    );
    let shown = proposals(&s, "alpha", &chat);
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0]["id"], id);
    assert_eq!(shown[0]["kind"], "run_resume");
    assert_eq!(shown[0]["state"], "waiting");
    assert_eq!(shown[0]["run"], "r-failed");
    assert_eq!(shown[0]["answer"], ANSWER, "the full answer is shown");
    assert_eq!(shown[0]["summary"], "Resume run r-failed with this answer");
    assert!(
        s.launcher.launched.lock().unwrap().is_empty(),
        "nothing is resumed until the person confirms"
    );
    let run = web(&s, "/api/projects/alpha/runs/r-failed");
    assert_eq!(run["run"]["state"], "failed", "{run}");
}

/// Proposes resuming `run` with [`ANSWER`] from a new chat of project alpha; the chat and the proposal's id.
fn proposed_resume(s: &Setup, run: &str) -> (String, String) {
    let chat = create_chat(s, "alpha");
    let answers = session(
        s,
        &chat,
        &[call(
            "propose_run_resume",
            json!({"run": run, "answer": ANSWER}),
        )],
    );
    let id = tool_value(&answers[0])["proposal"]
        .as_str()
        .unwrap()
        .to_string();
    (chat, id)
}

fn proposal_path(chat: &str, id: &str, action: &str) -> String {
    format!("/api/projects/alpha/chats/{chat}/proposals/{id}/{action}")
}

#[test]
fn confirm_needs_the_step_up_and_then_resumes_the_run_with_the_answer_and_shows_the_new_run() {
    let s = setup("confirm-resume");
    let alpha = git_repo(&s.scan, "alpha");
    add_run(
        &s,
        "r-failed",
        &project_id(&alpha),
        &["run.started", "run.failed"],
    );
    let (chat, id) = proposed_resume(&s, "r-failed");
    let confirm = proposal_path(&chat, &id, "confirm");

    assert_eq!(
        send_as(&s, false, "POST", &confirm, json!({})),
        (401, json!({"error": "step_up_required"})),
        "refused as a step-up endpoint refuses, so the page asks for the passkey"
    );
    assert!(s.launcher.launched.lock().unwrap().is_empty());
    assert_eq!(proposals(&s, "alpha", &chat)[0]["state"], "waiting");

    let (status, body) = send(&s, "POST", &confirm, json!({}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        *s.launcher.launched.lock().unwrap(),
        [("r-failed".to_string(), Some(ANSWER.to_string()))],
        "the run resumes with the proposal's answer"
    );
    let shown = &proposals(&s, "alpha", &chat)[0];
    assert_eq!(shown["state"], "done", "{shown}");
    assert_eq!(shown["outcome"], json!({"run": "r-failed-next"}), "{shown}");
    assert_eq!(
        body["proposal"], *shown,
        "the answer is the card as it now is"
    );
}

/// Writes project `repo`'s ledger: each feature's name and status.
fn write_ledger(repo: &Path, features: &[(&str, &str)]) {
    let ledger: Vec<Value> = features
        .iter()
        .map(|(name, status)| json!({"featureName": name, "dependsOn": [], "status": status}))
        .collect();
    std::fs::write(
        repo.join(".tdd-features.json"),
        Value::Array(ledger).to_string(),
    )
    .unwrap();
}

/// What tool call `answer` said, which must be an error.
fn tool_error(answer: &Value) -> String {
    let result = &answer["result"];
    assert_eq!(result["isError"], true, "{answer}");
    result["content"][0]["text"]
        .as_str()
        .expect("a text item")
        .to_string()
}

#[test]
fn a_resume_of_a_running_run_and_a_queue_add_of_a_draft_are_refused_when_proposed() {
    let s = setup("refused-when-proposed");
    let alpha = git_repo(&s.scan, "alpha");
    add_run(&s, "r-running", &project_id(&alpha), &["run.started"]);
    write_ledger(&alpha, &[("rough-idea", "draft"), ("ready", "pending")]);
    let chat = create_chat(&s, "alpha");

    let answers = session(
        &s,
        &chat,
        &[
            call(
                "propose_run_resume",
                json!({"run": "r-running", "answer": ANSWER}),
            ),
            call("propose_queue_add", json!({"features": ["rough-idea"]})),
        ],
    );

    assert_eq!(
        tool_error(&answers[0]),
        "r-running is running; only a failed or blocked run can be resumed"
    );
    assert_eq!(
        tool_error(&answers[1]),
        "rough-idea is draft: only an approved (pending) feature can be queued"
    );
    assert!(
        proposals(&s, "alpha", &chat).is_empty(),
        "nothing is stored for a refused proposal"
    );
}

#[test]
fn a_confirm_after_the_run_was_resumed_elsewhere_shows_the_endpoints_refusal_and_launches_nothing()
{
    let s = setup("resumed-elsewhere");
    let alpha = git_repo(&s.scan, "alpha");
    add_run(
        &s,
        "r-failed",
        &project_id(&alpha),
        &["run.started", "run.failed"],
    );
    let (chat, id) = proposed_resume(&s, "r-failed");
    // Resumed from the run's page meanwhile.
    add_event(&s, "r-failed", "run.resumed");

    let (status, body) = send(&s, "POST", &proposal_path(&chat, &id, "confirm"), json!({}));

    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"], "r-failed was already resumed");
    assert!(s.launcher.launched.lock().unwrap().is_empty());
    let shown = &proposals(&s, "alpha", &chat)[0];
    assert_eq!(shown["state"], "refused", "{shown}");
    assert_eq!(
        shown["outcome"],
        json!({"error": "r-failed was already resumed"}),
        "the card says why"
    );
    assert_eq!(
        send(&s, "POST", &proposal_path(&chat, &id, "confirm"), json!({})),
        (
            409,
            json!({"error": "this proposal is refused; only a waiting one can be confirmed"})
        ),
        "a refused card is not confirmed again"
    );
}

/// Appends event `kind` to run `run` of project alpha, as the run itself would.
fn add_event(s: &Setup, run: &str, kind: &str) {
    let alpha = s.scan.join("alpha");
    RunStore::new(&s.roots.state)
        .append_event(&Event {
            schema_version: 1,
            event_id: format!("{run}-{kind}"),
            run_id: run.into(),
            project_id: project_id(&alpha),
            feature_id: format!("f-{run}"),
            kind: kind.into(),
            stage: None,
            attempt: 1,
            occurred_at: "2026-11-01T10:00:09Z".into(),
            payload: json!({}),
        })
        .unwrap();
}

#[test]
fn propose_run_stop_needs_a_running_run_and_its_confirm_shows_the_stop_endpoints_refusal() {
    let s = setup("propose-stop");
    let alpha = git_repo(&s.scan, "alpha");
    add_run(&s, "r-running", &project_id(&alpha), &["run.started"]);
    add_run(
        &s,
        "r-failed",
        &project_id(&alpha),
        &["run.started", "run.failed"],
    );
    let chat = create_chat(&s, "alpha");

    let answers = session(
        &s,
        &chat,
        &[
            call("propose_run_stop", json!({"run": "r-failed"})),
            call("propose_run_stop", json!({"run": "r-running"})),
        ],
    );

    assert_eq!(
        tool_error(&answers[0]),
        "r-failed is failed; only a running run can be stopped"
    );
    let id = tool_value(&answers[1])["proposal"]
        .as_str()
        .unwrap()
        .to_string();
    let shown = proposals(&s, "alpha", &chat);
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0]["kind"], "run_stop");
    assert_eq!(shown[0]["run"], "r-running");
    assert_eq!(shown[0]["summary"], "Stop run r-running");
    assert_eq!(
        web(&s, "/api/projects/alpha/runs/r-running")["run"]["state"],
        "running"
    );

    // The run ended by itself before the person confirmed.
    add_event(&s, "r-running", "run.failed");
    let (status, body) = send(&s, "POST", &proposal_path(&chat, &id, "confirm"), json!({}));
    assert_eq!(status, 409, "{body}");
    assert_eq!(
        body["error"],
        "r-running is failed; only a running run can be stopped"
    );
    assert_eq!(proposals(&s, "alpha", &chat)[0]["state"], "refused");
}

/// Proposes `tool` with `arguments` from chat `chat` and confirms it; the proposal's card as it ends.
fn propose_and_confirm(s: &Setup, chat: &str, tool: &str, arguments: Value) -> Value {
    let answers = session(s, chat, &[call(tool, arguments)]);
    let id = tool_value(&answers[0])["proposal"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = send(s, "POST", &proposal_path(chat, &id, "confirm"), json!({}));
    assert_eq!(status, 200, "{tool}: {body}");
    body["proposal"].clone()
}

#[test]
fn the_queue_proposals_are_checked_when_made_and_take_the_queue_endpoints_when_confirmed() {
    let s = setup("queue");
    let alpha = git_repo(&s.scan, "alpha");
    write_ledger(&alpha, &[("ready", "pending")]);
    let chat = create_chat(&s, "alpha");
    let queue = |s: &Setup| web(s, "/api/projects/alpha/queue")["queue"].clone();

    let added = propose_and_confirm(
        &s,
        &chat,
        "propose_queue_add",
        json!({"features": ["ready"]}),
    );
    assert_eq!(added["summary"], "Add ready to the queue");
    assert_eq!(added["state"], "done", "{added}");
    let names: Vec<Value> = queue(&s)["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["feature"].clone())
        .collect();
    assert_eq!(names, [json!("ready")]);

    let refused = session(
        &s,
        &chat,
        &[
            call("propose_queue_remove", json!({"feature": "absent"})),
            call("propose_queue_resume", json!({})),
        ],
    );
    assert_eq!(tool_error(&refused[0]), "absent is not in the queue");
    assert_eq!(tool_error(&refused[1]), "the queue is not paused");

    let paused = propose_and_confirm(&s, &chat, "propose_queue_pause", json!({}));
    assert_eq!(paused["summary"], "Pause the queue");
    assert!(queue(&s)["paused"].is_string(), "{}", queue(&s));
    let again = session(&s, &chat, &[call("propose_queue_pause", json!({}))]);
    assert_eq!(tool_error(&again[0]), "the queue is already paused");

    let resumed = propose_and_confirm(&s, &chat, "propose_queue_resume", json!({}));
    assert_eq!(resumed["summary"], "Resume the queue");
    assert!(queue(&s)["paused"].is_null(), "{}", queue(&s));

    let removed = propose_and_confirm(
        &s,
        &chat,
        "propose_queue_remove",
        json!({"feature": "ready"}),
    );
    assert_eq!(removed["summary"], "Remove ready from the queue");
    assert_eq!(removed["feature"], "ready");
    assert_eq!(queue(&s)["entries"], json!([]));
}

/// Sends each of `requests` (a method and a path, with an empty body) at once from its own thread; the answers'
/// statuses, in the order given.
fn at_once(s: &Setup, requests: &[(&str, String)]) -> Vec<u16> {
    let start = std::sync::Barrier::new(requests.len());
    std::thread::scope(|scope| {
        let sent: Vec<_> = requests
            .iter()
            .map(|(method, path)| {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    send(s, method, path, json!({})).0
                })
            })
            .collect();
        sent.into_iter().map(|done| done.join().unwrap()).collect()
    })
}

#[test]
fn confirms_and_a_dismiss_sent_at_once_take_one_decision_and_launch_at_most_once() {
    let s = setup("at-once");
    let alpha = git_repo(&s.scan, "alpha");
    add_run(
        &s,
        "r-failed",
        &project_id(&alpha),
        &["run.started", "run.failed"],
    );
    add_run(
        &s,
        "r-other",
        &project_id(&alpha),
        &["run.started", "run.failed"],
    );

    // Eight confirms of one proposal: one takes it, the others are refused as it is no longer waiting.
    let (chat, id) = proposed_resume(&s, "r-failed");
    let confirm = proposal_path(&chat, &id, "confirm");
    let mut statuses = at_once(&s, &vec![("POST", confirm); 8]);
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 409, 409, 409, 409, 409, 409, 409]);
    assert_eq!(
        *s.launcher.launched.lock().unwrap(),
        [("r-failed".to_string(), Some(ANSWER.to_string()))],
        "the run is resumed once"
    );
    assert_eq!(proposals(&s, "alpha", &chat)[0]["state"], "done");

    // A confirm racing a dismiss: exactly one of them decides, and the card shows that one.
    let (chat, id) = proposed_resume(&s, "r-other");
    let statuses = at_once(
        &s,
        &[
            ("POST", proposal_path(&chat, &id, "confirm")),
            ("POST", proposal_path(&chat, &id, "dismiss")),
        ],
    );
    let state = proposals(&s, "alpha", &chat)[0]["state"].clone();
    let launched = s.launcher.launched.lock().unwrap().len();
    match statuses[..] {
        [200, 409] => {
            assert_eq!(state, "done");
            assert_eq!(launched, 2, "the confirm resumed r-other");
        }
        [409, 200] => {
            assert_eq!(state, "dismissed");
            assert_eq!(launched, 1, "nothing more was resumed");
        }
        _ => panic!("one decision, not {statuses:?}"),
    }
}

#[test]
fn a_card_redacts_secrets_in_its_feature_list_and_in_its_outcome() {
    let secret = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let s = setup("redact-card");
    let alpha = git_repo(&s.scan, "alpha");
    add_run(
        &s,
        "r-failed",
        &project_id(&alpha),
        &["run.started", "run.failed"],
    );
    let (chat, id) = proposed_resume(&s, "r-failed");
    // A stored proposal whose feature list holds a secret, refused by an endpoint that quoted one.
    let conn = rusqlite::Connection::open(s.roots.database()).unwrap();
    conn.execute(
        "UPDATE ask_orq_proposals SET kind = 'queue_add', args = ?2, state = 'refused', outcome = ?3 WHERE id = ?1",
        rusqlite::params![
            id,
            json!({"features": [format!("ship-{secret}")]}).to_string(),
            json!({"error": format!("bad token {secret}")}).to_string()
        ],
    )
    .unwrap();

    let shown = proposals(&s, "alpha", &chat);
    assert_eq!(shown.len(), 1, "{shown:?}");
    let card = &shown[0];
    assert!(
        !card.to_string().contains(secret),
        "the card shows no secret: {card}"
    );
    assert_eq!(card["features"].as_array().map(Vec::len), Some(1), "{card}");
    assert!(
        card["outcome"]["error"]
            .as_str()
            .is_some_and(|error| error.starts_with("bad token ")),
        "{card}"
    );
}

/// This setup with a fake `claude` chat agent that keeps each turn's input in `stdin.txt` and replies with
/// nothing more than a result.
fn with_agent(s: Setup) -> Setup {
    use std::os::unix::fs::PermissionsExt;
    let agent = s.base.join("fake-claude");
    let script = format!(
        "#!/bin/sh\ncat > '{stdin}'\necho '{{\"type\":\"result\",\"subtype\":\"success\",\"result\":\"ok\"}}'\n",
        stdin = s.base.join("stdin.txt").display(),
    );
    std::fs::write(&agent, script).unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let options: Arc<orq_remote::projects::AgentOptionsSource> =
        Arc::new(|| vec![("claude".to_string(), vec!["opus".to_string()])]);
    let provider = StoreProjects::new(s.roots.clone(), s.scan.clone())
        .with_launcher(s.launcher.clone())
        .with_agent_options(options)
        .with_chat_agent(agent);
    Setup { provider, ..s }
}

/// Sends `text` to chat `chat` of alpha, waits for its turn to end, and returns what the agent was given.
fn say(s: &Setup, chat: &str, text: &str) -> String {
    let (status, body) = send(
        s,
        "POST",
        &format!("/api/projects/alpha/chats/{chat}/messages"),
        json!({"text": text}),
    );
    assert_eq!(status, 202, "{body}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let read = web(s, &format!("/api/projects/alpha/chats/{chat}"));
        if read["chat"]["running"] == false || read["running"] == false {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the turn never ended: {read}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::fs::read_to_string(s.base.join("stdin.txt")).unwrap()
}

#[test]
fn the_agent_is_told_once_in_its_next_turn_what_became_of_its_proposals() {
    let s = with_agent(setup("told"));
    let alpha = git_repo(&s.scan, "alpha");
    add_run(
        &s,
        "r-failed",
        &project_id(&alpha),
        &["run.started", "run.failed"],
    );
    add_run(&s, "r-running", &project_id(&alpha), &["run.started"]);
    let chat = create_chat(&s, "alpha");
    say(&s, &chat, "the run failed, what now?");
    let answers = session(
        &s,
        &chat,
        &[
            call(
                "propose_run_resume",
                json!({"run": "r-failed", "answer": ANSWER}),
            ),
            call("propose_run_stop", json!({"run": "r-running"})),
        ],
    );
    let resume = tool_value(&answers[0])["proposal"]
        .as_str()
        .unwrap()
        .to_string();
    let stop = tool_value(&answers[1])["proposal"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = send(
        &s,
        "POST",
        &proposal_path(&chat, &resume, "confirm"),
        json!({}),
    );
    assert_eq!(status, 200, "{body}");
    let (status, body) = send(
        &s,
        "POST",
        &proposal_path(&chat, &stop, "dismiss"),
        json!({}),
    );
    assert_eq!(status, 200, "{body}");

    let given = say(&s, &chat, "done?");

    assert!(
        given.contains(&format!(
            "{resume}: Resume run r-failed with this answer: done, new run r-failed-next"
        )),
        "{given}"
    );
    assert!(
        given.contains(&format!("{stop}: Stop run r-running: dismissed")),
        "{given}"
    );
    assert!(given.ends_with("done?"), "the message comes last: {given}");

    let given = say(&s, &chat, "thanks");
    assert_eq!(given, "thanks", "the outcomes are told once");
}

#[test]
fn deleting_a_chat_deletes_its_proposals() {
    let s = setup("delete");
    let alpha = git_repo(&s.scan, "alpha");
    add_run(
        &s,
        "r-failed",
        &project_id(&alpha),
        &["run.started", "run.failed"],
    );
    let (chat, id) = proposed_resume(&s, "r-failed");

    let (status, body) = send(
        &s,
        "DELETE",
        &format!("/api/projects/alpha/chats/{chat}"),
        json!({}),
    );
    assert_eq!(status, 200, "{body}");

    let conn = rusqlite::Connection::open(s.roots.database()).unwrap();
    let left: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM ask_orq_proposals WHERE id = ?1",
            [&id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(left, 0, "the deleted chat's proposals go with it");
}

#[path = "../../../orq-core/tests/passkey_support/mod.rs"]
mod passkey_support;

/// One HTTP request to the server at `addr`; the status code, the head and the JSON body.
fn http(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &Value,
) -> (u16, String, Value) {
    use std::io::{Read, Write};
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    let extra: String = headers
        .iter()
        .map(|(k, v)| format!("{k}: {v}\r\n"))
        .collect();
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{extra}Content-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body.as_bytes()).unwrap();
    let mut bytes = Vec::new();
    let _ = stream.read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    (
        status,
        head.to_string(),
        serde_json::from_str(body).unwrap_or(Value::Null),
    )
}

#[test]
fn over_the_socket_a_confirm_asks_for_the_step_up_and_goes_through_after_it() {
    let s = setup("socket");
    let alpha = git_repo(&s.scan, "alpha");
    add_run(
        &s,
        "r-failed",
        &project_id(&alpha),
        &["run.started", "run.failed"],
    );
    let (chat, id) = proposed_resume(&s, "r-failed");
    let page = SignedIn::start(&s);
    let confirm = proposal_path(&chat, &id, "confirm");

    assert_eq!(
        page.post(&confirm, &json!({})),
        (401, json!({"error": "step_up_required"})),
        "the page is asked for the passkey"
    );
    assert!(s.launcher.launched.lock().unwrap().is_empty());

    // The page's step-up, then the same request again.
    let (status, body) = page.post(
        "/auth/step-up",
        &json!({"assertion": page.assertion("step_up", 2)}),
    );
    assert_eq!(status, 200, "{body}");
    let (status, body) = page.post(&confirm, &json!({}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        *s.launcher.launched.lock().unwrap(),
        [("r-failed".to_string(), Some(ANSWER.to_string()))]
    );
}

/// A passkey session on a real server over `s`'s stores, signed in but not stepped up, acting as the page.
struct SignedIn {
    _server: orq_remote::Server,
    addr: std::net::SocketAddr,
    phone: passkey_support::Device,
    cookie: String,
    csrf: String,
    origin: String,
}

impl SignedIn {
    fn start(s: &Setup) -> SignedIn {
        use orq_core::passkey_register::PasskeyHost;
        use orq_core::passkey_routes::PasskeyAuth;
        use orq_remote::{Server, ServerState};
        use passkey_support::{Answer, Device, RP};

        let token = "ask-orq-proposed-actions-socket-token-0123456789";
        let server = Server::start_with_auth(
            std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
            Arc::new(ServerState {
                roots: s.roots.clone(),
                config: RemoteConfig {
                    token: token.to_string(),
                },
                project_id: "server-project".into(),
                project_name: "server".into(),
            }),
            Arc::new(
                StoreProjects::new(s.roots.clone(), s.scan.clone())
                    .with_launcher(s.launcher.clone()),
            ),
            Arc::new(PasskeyAuth::new(PasskeyHost::from_setting(RP).unwrap())),
        )
        .unwrap();
        let addr = server.addr();

        // Enrol a passkey with the token, sign in with it, and act as the signed-in page.
        let bearer = format!("Bearer {token}");
        let phone = Device::new(42);
        let (_, _, options) = http(
            addr,
            "POST",
            "/auth/register/begin",
            &[("Authorization", &bearer)],
            &json!({}),
        );
        let registered: Value =
            serde_json::from_slice(&phone.register_body(&challenge(&options))).unwrap();
        let (status, _, body) = http(
            addr,
            "POST",
            "/auth/register/finish",
            &[("Authorization", &bearer)],
            &registered,
        );
        assert_eq!(status, 200, "{body}");
        let (_, _, options) = http(addr, "POST", "/auth/login/begin", &[], &json!({}));
        let (status, head, body) = http(
            addr,
            "POST",
            "/auth/login/finish",
            &[],
            &phone.assertion(&challenge(&options), &Answer::good(1)),
        );
        assert_eq!(status, 200, "{body}");
        let cookie = head
            .lines()
            .find(|line| line.to_lowercase().starts_with("set-cookie:"))
            .and_then(|line| line.split_once(':'))
            .map(|(_, value)| value.trim().split(';').next().unwrap().to_string())
            .expect("a session cookie");
        let (_, _, signed_in) = http(
            addr,
            "GET",
            "/auth/status",
            &[("Cookie", &cookie), PROXY],
            &Value::Null,
        );
        let csrf = signed_in["csrf"].as_str().unwrap().to_string();
        SignedIn {
            _server: server,
            addr,
            phone,
            cookie,
            csrf,
            origin: format!("https://{RP}"),
        }
    }

    /// A POST of `body` to `path` from the signed-in page.
    fn post(&self, path: &str, body: &Value) -> (u16, Value) {
        let page = [
            ("Cookie", self.cookie.as_str()),
            PROXY,
            ("Origin", self.origin.as_str()),
            ("X-CSRF-Token", self.csrf.as_str()),
        ];
        let (status, _, body) = http(self.addr, "POST", path, &page, body);
        (status, body)
    }

    /// The phone's answer (its `count`th use) to a fresh confirmation challenge for `purpose`.
    fn assertion(&self, purpose: &str, count: u32) -> Value {
        let (status, options) = self.post("/auth/confirm/begin", &json!({ "purpose": purpose }));
        assert_eq!(status, 200, "{purpose}: {options}");
        self.phone
            .assertion(&challenge(&options), &passkey_support::Answer::good(count))
    }
}

/// The page reaches the server through the tailnet proxy.
const PROXY: (&str, &str) = ("X-Forwarded-For", "100.64.0.9");

fn challenge(options: &Value) -> String {
    options["challenge"].as_str().unwrap().to_string()
}

#[test]
fn over_the_socket_a_fresh_proposal_assertion_confirms_without_a_step_up_and_no_other_does() {
    let s = setup("socket-assertion");
    let alpha = git_repo(&s.scan, "alpha");
    add_run(
        &s,
        "r-failed",
        &project_id(&alpha),
        &["run.started", "run.failed"],
    );
    let (chat, id) = proposed_resume(&s, "r-failed");
    let page = SignedIn::start(&s);
    let confirm = proposal_path(&chat, &id, "confirm");
    let refused = (401, json!({"error": "step_up_required"}));

    // An answer that is no passkey's, and a real one for another purpose, confirm nothing.
    assert_eq!(
        page.post(
            &confirm,
            &json!({"assertion": {"id": "not-a-passkey-answer"}})
        ),
        refused,
        "an invalid assertion is refused"
    );
    assert_eq!(
        page.post(
            &confirm,
            &json!({"assertion": page.assertion("remote_actions.on", 2)})
        ),
        refused,
        "an assertion for another purpose is refused"
    );
    assert!(s.launcher.launched.lock().unwrap().is_empty());
    assert_eq!(proposals(&s, "alpha", &chat)[0]["state"], "waiting");

    // A fresh answer to a proposal challenge confirms it, with no step-up of the session.
    let (status, body) = page.post(
        &confirm,
        &json!({"assertion": page.assertion("chat.proposal", 3)}),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        *s.launcher.launched.lock().unwrap(),
        [("r-failed".to_string(), Some(ANSWER.to_string()))]
    );
    assert_eq!(proposals(&s, "alpha", &chat)[0]["state"], "done");
}

#[test]
fn a_proposal_confirm_is_a_step_up_action_with_its_own_purpose_and_a_dismiss_is_not() {
    use orq_core::remote_inbox::{step_up_action, step_up_purpose};
    let confirm = "/api/projects/alpha/chats/chat-1/proposals/prop-1/confirm";
    let dismiss = "/api/projects/alpha/chats/chat-1/proposals/prop-1/dismiss";
    assert_eq!(
        step_up_action("POST", confirm, b"{}", None),
        Some("chat.proposal_confirm")
    );
    assert_eq!(step_up_purpose(confirm), "chat.proposal");
    assert_eq!(step_up_action("POST", dismiss, b"{}", None), None);
    // A confirm carrying its own purpose-bound assertion is let through: that assertion is checked where the
    // proposal is confirmed.
    assert_eq!(
        step_up_action("POST", confirm, br#"{"assertion": {}}"#, None),
        None
    );
}

#[test]
fn a_confirm_hands_its_assertion_to_the_step_up_check() {
    let s = setup("confirm-assertion");
    let alpha = git_repo(&s.scan, "alpha");
    add_run(
        &s,
        "r-failed",
        &project_id(&alpha),
        &["run.started", "run.failed"],
    );
    let (chat, id) = proposed_resume(&s, "r-failed");
    let confirm = proposal_path(&chat, &id, "confirm");
    let answer = json!({"id": "a-passkey-answer"});
    let seen = Mutex::new(Vec::new());
    let check = |assertion: &Value| {
        seen.lock().unwrap().push(assertion.clone());
        *assertion == answer
    };
    let request = Request {
        method: "POST",
        path: &confirm,
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let reply = handle_with_confirm(
        &s.roots,
        &RemoteConfig {
            token: "tok".into(),
        },
        "server-project",
        "server",
        &request,
        json!({ "assertion": answer }).to_string().as_bytes(),
        &s.provider,
        Some(&check as StepUp),
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(seen.lock().unwrap()[0], answer);
    assert_eq!(
        *s.launcher.launched.lock().unwrap(),
        [("r-failed".to_string(), Some(ANSWER.to_string()))]
    );
}

/// The source of function `name` in the web source, whichever file holds it: from its line to the next
/// top-level function, or to its file's end.
fn web_function(name: &str) -> String {
    // Read without its exports: a function a file exports is found, and ends, as a plain one.
    let source = orq_test_support::web_source_without_exports();
    let start = source
        .find(&format!("\nfunction {name}("))
        .unwrap_or_else(|| panic!("the web source has no function {name}"));
    let rest = &source[start + 1..];
    let rest = &rest[..rest.find("\n// file: ").unwrap_or(rest.len())];
    let end = rest.find("\nfunction ").unwrap_or(rest.len());
    rest[..end].to_string()
}

#[test]
fn the_chat_shows_a_proposal_as_a_card_with_its_answer_and_confirm_and_dismiss() {
    let item = web_function("AskItem");
    assert!(
        item.contains("item.type === \"proposal\"") && item.contains("<AskProposalCard"),
        "a proposal item is drawn as its card: {item}"
    );
    let card = web_function("AskProposalCard");
    for wanted in [
        "data-ask-proposal",
        "item.summary",
        // The full answer a resume gives the run.
        "item.answer",
        "<pre",
        "data-ask-proposal-confirm",
        ">Confirm<",
        "data-ask-proposal-dismiss",
        ">Dismiss<",
        "\"/proposals/\"",
        "\"/confirm\"",
        "\"/dismiss\"",
        // The outcome: the new run's link, or why it was refused.
        "runHref(",
        "outcome.error",
    ] {
        assert!(card.contains(wanted), "the card has {wanted}: {card}");
    }
    assert!(
        card.contains("item.state === \"waiting\""),
        "only a waiting card offers Confirm and Dismiss: {card}"
    );

    let api = std::fs::read_to_string(format!("{}/web-src/src/api.js", env!("CARGO_MANIFEST_DIR")))
        .unwrap();
    for route in ["confirm", "dismiss"] {
        let route =
            format!("\"/api/projects/{{project}}/chats/{{chat}}/proposals/{{proposal}}/{route}\"");
        assert!(api.contains(&route), "api.js lists {route}");
    }
    let bundle =
        std::fs::read_to_string(format!("{}/web/app.react.js", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    assert!(
        bundle.contains("data-ask-proposal-confirm"),
        "the built bundle has the card"
    );
}

#[test]
fn a_dismissed_proposal_cannot_be_confirmed() {
    let s = setup("dismiss");
    let alpha = git_repo(&s.scan, "alpha");
    add_run(
        &s,
        "r-failed",
        &project_id(&alpha),
        &["run.started", "run.failed"],
    );
    let (chat, id) = proposed_resume(&s, "r-failed");

    let (status, body) = send(&s, "POST", &proposal_path(&chat, &id, "dismiss"), json!({}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["proposal"]["state"], "dismissed", "{body}");

    assert_eq!(
        send(&s, "POST", &proposal_path(&chat, &id, "confirm"), json!({})),
        (
            409,
            json!({"error": "this proposal is dismissed; only a waiting one can be confirmed"})
        )
    );
    assert!(s.launcher.launched.lock().unwrap().is_empty());
    assert_eq!(proposals(&s, "alpha", &chat)[0]["state"], "dismissed");
    assert_eq!(
        send(&s, "POST", &proposal_path(&chat, &id, "dismiss"), json!({})),
        (
            409,
            json!({"error": "this proposal is dismissed; only a waiting one can be dismissed"})
        )
    );
}
