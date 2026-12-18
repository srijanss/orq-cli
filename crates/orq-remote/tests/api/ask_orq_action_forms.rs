//! Ask orq's action forms and suggested chips: a person starts a proposal tool straight from the web (a form in
//! the Tools menu's Actions group, or a chip the agent suggested under its reply). Either way the same proposal card
//! the agent would make is stored, with the same checks when it is made; nothing runs until the person confirms it
//! with the step-up.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use orq_core::remote_inbox::{handle_with_confirm, RemoteConfig, Request, StepUp};
use orq_core::storage::StorageRoots;
use orq_orchestrator::{Event, RunRecord, RunStore};
use orq_remote::projects::{LaunchError, ResumeRequest, RunLauncher, StoreProjects};
use serde_json::{json, Value};

use crate::web_deps;

/// The web page's source, every file of it.
fn web_source() -> String {
    // Without its exports: a function or constant a file exports is found, and ends, as a plain one,
    // and runs as one in node.
    orq_test_support::web_source_without_exports()
}

/// The source of the web source's top-level function `name`, whichever file holds it, up to the next one or
/// its file's end.
fn web_function(name: &str) -> String {
    let source = web_source();
    let start = source
        .find(&format!("\nfunction {name}("))
        .or_else(|| source.find(&format!("\nasync function {name}(")))
        .unwrap_or_else(|| panic!("the web source has no function {name}"));
    let rest = &source[start + 1..];
    let rest = &rest[..rest.find("\n// file: ").unwrap_or(rest.len())];
    let end = rest
        .find("\nfunction ")
        .into_iter()
        .chain(rest.find("\nasync function "))
        .chain(rest.find("\nconst "))
        .min()
        .unwrap_or(rest.len());
    rest[..end].to_string()
}

/// Runs `script` in node after the web source's plain functions `functions` (no JSX in them), and returns what the
/// script printed as JSON; None on a machine without node, as the other web tests skip.
fn run_web_functions(functions: &[&str], script: &str) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let mut program: String = functions
        .iter()
        .map(|name| web_function(name))
        .collect::<Vec<_>>()
        .join("\n");
    program.push('\n');
    program.push_str(script);
    let output = crate::web_deps::node()
        .arg("-e")
        .arg(&program)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(serde_json::from_slice(&output.stdout).unwrap())
}

/// The built bundle the server hands out.
fn bundle() -> String {
    std::fs::read_to_string(format!("{}/web/app.react.js", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

#[test]
fn the_actions_group_lists_the_proposal_tools_and_its_form_makes_their_arguments() {
    let menu = web_function("AskToolsMenu");
    assert!(
        menu.contains("askActionsShown(query)"),
        "the menu lists the actions after the read tools: {menu}"
    );
    assert!(
        menu.contains("onAction("),
        "picking an action opens its form: {menu}"
    );
    let composer = web_function("AskComposer");
    assert!(
        composer.contains("<AskActionForm"),
        "the form shows in the chat's composer: {composer}"
    );
    let form = web_function("AskActionForm");
    for needed in [
        "data-ask-action-form",
        "data-ask-action-field",
        "data-ask-action-refusal",
        "askActionArguments(",
        "<AskActionRun",
    ] {
        assert!(form.contains(needed), "{needed}: {form}");
    }
    assert!(
        web_function("postAskAction").contains("\"/actions/\""),
        "the form posts to the chat's actions route"
    );
    assert!(
        bundle().contains("data-ask-action-form"),
        "the bundle is rebuilt"
    );

    let Some(answer) = run_web_functions(
        &["askActions", "askActionsShown", "askActionArguments"],
        r#"
        const entry = (tool) => askActions().find((known) => known.tool === tool);
        console.log(JSON.stringify({
          tools: askActions().map((known) => known.tool),
          titles: askActions().map((known) => known.title),
          groups: [...new Set(askActions().map((known) => known.group))],
          resume: askActions().find((known) => known.tool === "propose_run_resume").fields.map((field) => [field.name, field.kind]),
          shown: askActionsShown("resume").map((known) => known.title),
          resumed: askActionArguments(entry("propose_run_resume"), { run: "r-1", answer: "  use the cache  " }),
          noAnswer: askActionArguments(entry("propose_run_resume"), { run: "r-1", answer: "  " }),
          draft: askActionArguments(entry("propose_draft"), { name: "fix-it", description: "Fix it.", dependsOn: "a, b,", targetFiles: "", testFile: "", parallelizable: true }),
          approve: askActionArguments(entry("propose_approve"), { features: "x\ny" }),
          pause: askActionArguments(entry("propose_queue_pause"), {}),
        }));
        "#,
    ) else {
        return;
    };
    assert_eq!(
        answer["tools"],
        json!(orq_core::ask_orq_tools::PROPOSAL_TOOLS),
        "every proposal tool, in the server's order: {answer}"
    );
    for title in [
        "Resume run",
        "Stop run",
        "Add to queue",
        "New draft",
        "Approve drafts",
        "Remove worktree",
        "Clean worktree",
        "Sync MCP",
    ] {
        assert!(
            answer["titles"].as_array().unwrap().contains(&json!(title)),
            "{title}: {answer}"
        );
    }
    assert_eq!(answer["groups"], json!(["Actions"]), "{answer}");
    assert_eq!(
        answer["resume"],
        json!([["run", "run"], ["answer", "long"]]),
        "a run picker and an answer box: {answer}"
    );
    assert_eq!(
        answer["shown"],
        json!(["Resume run", "Resume queue"]),
        "{answer}"
    );
    assert_eq!(
        answer["resumed"],
        json!({"arguments": {"run": "r-1", "answer": "use the cache"}, "missing": null}),
        "{answer}"
    );
    assert_eq!(
        answer["noAnswer"],
        json!({"arguments": null, "missing": "Answer"}),
        "{answer}"
    );
    assert_eq!(
        answer["draft"],
        json!({"arguments": {"name": "fix-it", "description": "Fix it.", "dependsOn": ["a", "b"], "parallelizable": true}, "missing": null}),
        "optional fields left empty are not sent: {answer}"
    );
    assert_eq!(
        answer["approve"],
        json!({"arguments": {"features": ["x", "y"]}, "missing": null}),
        "{answer}"
    );
    assert_eq!(
        answer["pause"],
        json!({"arguments": {}, "missing": null}),
        "{answer}"
    );
}

#[test]
fn chips_render_under_the_reply_and_are_greyed_once_a_newer_reply_exists() {
    let item = web_function("AskItem");
    assert!(
        item.contains("item.type === \"chips\"") && item.contains("<AskChips"),
        "a reply's chips show as chips: {item}"
    );
    let chips = web_function("AskChips");
    for needed in [
        "data-ask-chips",
        "data-ask-chip=",
        "data-ask-chip-refusal",
        "data-ask-chips-greyed",
        "actions.tapChip(",
    ] {
        assert!(chips.contains(needed), "{needed}: {chips}");
    }
    let chat = web_function("AskChat");
    assert!(
        chat.contains("askGreyedChips(items)"),
        "the chat greys the older replies' chips: {chat}"
    );
    assert!(
        chat.contains("\"/chips/\""),
        "a tap posts to the chip's route: {chat}"
    );
    assert!(bundle().contains("data-ask-chips"), "the bundle is rebuilt");

    let Some(answer) = run_web_functions(
        &["askGreyedChips"],
        r#"
        const chips = (current) => ({ type: "chips", current, chips: [] });
        console.log(JSON.stringify({
          two: askGreyedChips([{ type: "user" }, { type: "result" }, chips(true), { type: "user" }, { type: "result" }, chips(true)]),
          asked: askGreyedChips([{ type: "user" }, { type: "result" }, chips(true), { type: "user" }]),
          stale: askGreyedChips([{ type: "user" }, chips(false)]),
          holes: askGreyedChips([null, chips(true)]),
        }));
        "#,
    ) else {
        return;
    };
    assert_eq!(
        answer["two"],
        json!([false, false, true, false, false, false]),
        "the older reply's chips are greyed, the newest's are not: {answer}"
    );
    assert_eq!(
        answer["asked"],
        json!([false, false, true, false]),
        "a newer message greys them at once, before its reply: {answer}"
    );
    assert_eq!(
        answer["stale"],
        json!([false, true]),
        "the server's word that they are not current: {answer}"
    );
    assert_eq!(answer["holes"], json!([false, false]), "{answer}");
}

/// A launcher that records each resume it is asked for.
struct Launcher {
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

/// A setup with a git project `alpha`, whose chat agent is a fake `claude` that replies with nothing more than a
/// result, and whose launcher only records resumes.
fn setup(label: &str) -> Setup {
    use std::os::unix::fs::PermissionsExt;
    let base = orq_test_support::process_temp_dir().join(format!("ask-orq-action-forms-{label}"));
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
    let agent = base.join("fake-claude");
    std::fs::write(
        &agent,
        "#!/bin/sh\ncat > /dev/null\necho '{\"type\":\"result\",\"subtype\":\"success\",\"result\":\"ok\"}'\n",
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let launcher = Arc::new(Launcher {
        launched: Mutex::new(Vec::new()),
    });
    let options: Arc<orq_remote::projects::AgentOptionsSource> =
        Arc::new(|| vec![("claude".to_string(), vec!["opus".to_string()])]);
    let provider = StoreProjects::new(roots.clone(), scan.clone())
        .with_launcher(launcher.clone())
        .with_agent_options(options)
        .with_chat_agent(agent);
    let s = Setup {
        base,
        scan,
        roots,
        provider,
        launcher,
    };
    git_repo(&s.scan, "alpha");
    s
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

fn alpha_id(s: &Setup) -> String {
    orq_git::project_id(&orq_git::resolve_project(&s.scan.join("alpha")).unwrap())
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

fn create_chat(s: &Setup) -> String {
    let (status, created) = send(s, "POST", "/api/projects/alpha/chats", json!({}));
    assert_eq!(status, 200, "{created}");
    created["chat"]["id"].as_str().unwrap().to_string()
}

fn chat_path(chat: &str, tail: &str) -> String {
    format!("/api/projects/alpha/chats/{chat}{tail}")
}

/// The chat's items, as the web reads them.
fn items(s: &Setup, chat: &str) -> Vec<Value> {
    web(s, &chat_path(chat, ""))["items"]
        .as_array()
        .unwrap()
        .clone()
}

/// The chat's items of type `kind`.
fn items_of(s: &Setup, chat: &str, kind: &str) -> Vec<Value> {
    items(s, chat)
        .into_iter()
        .filter(|item| item["type"] == kind)
        .collect()
}

/// Records run `run` of project alpha with events `kinds`.
fn add_run(s: &Setup, run: &str, kinds: &[&str]) {
    let project = alpha_id(s);
    let store = RunStore::new(&s.roots.state);
    store
        .create(&RunRecord {
            run_id: run.into(),
            project_id: project.clone(),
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
        store
            .append_event(&Event {
                schema_version: 1,
                event_id: format!("{run}-{n}"),
                run_id: run.into(),
                project_id: project.clone(),
                feature_id: format!("f-{run}"),
                kind: (*kind).into(),
                stage: None,
                attempt: 1,
                occurred_at: format!("2026-11-01T10:00:0{n}Z"),
                payload: json!({}),
            })
            .unwrap();
    }
}

const ANSWER: &str = "Use the existing retry helper.";

/// Submits the Actions form of proposal tool `tool` with `arguments` on chat `chat`.
fn submit_form(s: &Setup, chat: &str, tool: &str, arguments: Value) -> (u16, Value) {
    send(
        s,
        "POST",
        &chat_path(chat, &format!("/actions/{tool}")),
        json!({ "arguments": arguments }),
    )
}

/// Sends `text` to chat `chat` and waits for the fake agent's reply to end.
fn say(s: &Setup, chat: &str, text: &str) {
    let (status, body) = send(
        s,
        "POST",
        &chat_path(chat, "/messages"),
        json!({ "text": text }),
    );
    assert_eq!(status, 202, "{body}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while web(s, &chat_path(chat, ""))["running"] == true {
        assert!(std::time::Instant::now() < deadline, "the turn never ended");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Runs `orq ask-tools --chat <chat>` with this setup's folders, sends it `initialize` and a call of each of
/// `calls` (a tool's name and arguments), and returns each call's result, in order.
fn session(s: &Setup, chat: &str, calls: &[(&str, Value)]) -> Vec<Value> {
    use std::io::Write;
    let mut requests = vec![
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    ];
    for (n, (tool, arguments)) in calls.iter().enumerate() {
        requests.push(json!({"jsonrpc": "2.0", "id": n + 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}));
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
    assert!(output.status.success(), "the MCP server failed");
    let answers: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(answers.len(), calls.len() + 1, "{answers:?}");
    answers[1..]
        .iter()
        .map(|answer| answer["result"].clone())
        .collect()
}

/// A suggestion of the agent: a chip labelled `label` that proposes `tool` with `arguments`.
fn suggestion(label: &str, tool: &str, arguments: Value) -> Value {
    json!({ "label": label, "tool": tool, "arguments": arguments })
}

/// The chips shown under the replies of chat `chat`, each reply's as one item.
fn chips(s: &Setup, chat: &str) -> Vec<Value> {
    items_of(s, chat, "chips")
}

#[test]
fn a_form_for_a_refused_proposal_shows_the_refusal_and_stores_nothing() {
    let s = setup("refused-form");
    add_run(&s, "r-running", &["run.started"]);
    let chat = create_chat(&s);

    let (status, body) = submit_form(
        &s,
        &chat,
        "propose_run_resume",
        json!({"run": "r-running", "answer": ANSWER}),
    );

    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body["error"],
        "r-running is running; only a failed or blocked run can be resumed"
    );
    assert_eq!(items_of(&s, &chat, "proposal"), Vec::<Value>::new());
    let (status, body) = submit_form(&s, &chat, "list_runs", json!({}));
    assert_eq!(status, 422, "a read tool is not an action: {body}");
    assert!(s.launcher.launched.lock().unwrap().is_empty());
}

#[test]
fn a_refusal_answered_to_a_form_or_a_chip_tap_has_its_secrets_redacted() {
    let s = setup("redacted-refusal");
    let token = format!("ghp_{}", "A1b2C3d4".repeat(4));
    let chat = create_chat(&s);

    // A form: the refusal names the feature it was given.
    let (status, body) = submit_form(
        &s,
        &chat,
        "propose_queue_remove",
        json!({ "feature": token }),
    );
    assert_eq!(status, 422, "{body}");
    let error = body["error"].as_str().unwrap();
    assert!(error.contains("is not in the queue"), "{body}");
    assert!(!error.contains("ghp_A1b2"), "redacted: {body}");

    // A chip the agent suggested with the same argument.
    say(&s, &chat, "what now?");
    let suggestions = json!({ "suggestions": [
        suggestion("Take it off the queue", "propose_queue_remove", json!({ "feature": token })),
    ] });
    let results = session(&s, &chat, &[("suggest_actions", suggestions)]);
    assert_eq!(results[0]["isError"], false, "{}", results[0]);
    let offered = chips(&s, &chat)[0]["chips"].clone();
    let (status, body) = tap(&s, &chat, &offered[0]);
    assert_eq!(status, 422, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("is not in the queue"),
        "{body}"
    );
    assert!(!body.to_string().contains("ghp_A1b2"), "redacted: {body}");
}

#[test]
fn suggest_actions_stores_up_to_three_chips_under_the_reply_and_refuses_a_fourth() {
    let s = setup("suggest");
    add_run(&s, "r-failed", &["run.started", "run.failed"]);
    let chat = create_chat(&s);
    say(&s, &chat, "why did r-failed fail?");
    let three = json!({ "suggestions": [
        suggestion("Resume with this answer", "propose_run_resume", json!({"run": "r-failed", "answer": ANSWER})),
        suggestion("Draft a fix", "propose_draft", json!({"name": "fix-retry", "description": "Retry the call."})),
        suggestion("Pause the queue", "propose_queue_pause", json!({})),
    ] });

    let results = session(
        &s,
        &chat,
        &[
            ("suggest_actions", three),
            (
                "suggest_actions",
                json!({ "suggestions": [suggestion("Stop it", "propose_run_stop", json!({"run": "r-failed"}))] }),
            ),
        ],
    );

    assert_eq!(results[0]["isError"], false, "{}", results[0]);
    assert_eq!(
        results[1]["isError"], true,
        "a fourth is refused: {}",
        results[1]
    );
    let shown = chips(&s, &chat);
    assert_eq!(shown.len(), 1, "one reply's chips: {shown:?}");
    assert_eq!(shown[0]["turn"], 1);
    let labels: Vec<&str> = shown[0]["chips"]
        .as_array()
        .unwrap()
        .iter()
        .map(|chip| chip["label"].as_str().unwrap())
        .collect();
    assert_eq!(
        labels,
        ["Resume with this answer", "Draft a fix", "Pause the queue"]
    );
    assert_eq!(shown[0]["chips"][1]["tool"], "propose_draft");
    assert_eq!(shown[0]["chips"][1]["arguments"]["name"], "fix-retry");
    assert!(
        shown[0]["chips"]
            .as_array()
            .unwrap()
            .iter()
            .all(|chip| chip["state"] == "offered"),
        "{shown:?}"
    );
    // The chips come right after the reply they end.
    let all = items(&s, &chat);
    let at = all.iter().position(|item| item["type"] == "chips").unwrap();
    assert_eq!(all[at - 1]["type"], "result", "{all:?}");
    assert_eq!(
        items_of(&s, &chat, "proposal"),
        Vec::<Value>::new(),
        "a suggestion proposes nothing"
    );
    assert!(s.launcher.launched.lock().unwrap().is_empty());

    // Four at once on another chat: none is stored.
    let other = create_chat(&s);
    say(&s, &other, "and now?");
    let four = json!({ "suggestions": [
        suggestion("a", "propose_queue_pause", json!({})),
        suggestion("b", "propose_queue_pause", json!({})),
        suggestion("c", "propose_queue_pause", json!({})),
        suggestion("d", "propose_queue_pause", json!({})),
    ] });
    let results = session(&s, &other, &[("suggest_actions", four)]);
    assert_eq!(results[0]["isError"], true, "{}", results[0]);
    assert_eq!(chips(&s, &other), Vec::<Value>::new());
}

/// Taps chip `chip` of chat `chat`.
fn tap(s: &Setup, chat: &str, chip: &Value) -> (u16, Value) {
    let id = chip["id"].as_str().unwrap();
    send(
        s,
        "POST",
        &chat_path(chat, &format!("/chips/{id}/tap")),
        json!({}),
    )
}

#[test]
fn tapping_a_chip_makes_its_proposal_card_and_nothing_runs_until_confirm() {
    let s = setup("tap");
    add_run(&s, "r-failed", &["run.started", "run.failed"]);
    add_run(&s, "r-running", &["run.started"]);
    let chat = create_chat(&s);
    say(&s, &chat, "what now?");
    let suggestions = json!({ "suggestions": [
        suggestion("Resume with this answer", "propose_run_resume", json!({"run": "r-failed", "answer": ANSWER})),
        suggestion("Resume the other", "propose_run_resume", json!({"run": "r-running", "answer": ANSWER})),
        suggestion("Pause the queue", "propose_queue_pause", json!({})),
    ] });
    let results = session(&s, &chat, &[("suggest_actions", suggestions)]);
    assert_eq!(results[0]["isError"], false, "{}", results[0]);
    let offered = chips(&s, &chat)[0]["chips"].clone();

    let (status, body) = tap(&s, &chat, &offered[0]);

    assert_eq!(status, 200, "{body}");
    let shown = items_of(&s, &chat, "proposal");
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(body["proposal"], shown[0]);
    assert_eq!(shown[0]["kind"], "run_resume");
    assert_eq!(shown[0]["state"], "waiting");
    assert_eq!(shown[0]["answer"], ANSWER);
    let now = chips(&s, &chat)[0]["chips"].clone();
    assert_eq!(now[0]["state"], "proposed");
    assert_eq!(now[0]["proposal"], shown[0]["id"]);
    assert!(
        s.launcher.launched.lock().unwrap().is_empty(),
        "a chip never confirms by itself"
    );
    // A second tap makes no second card.
    let (status, body) = tap(&s, &chat, &offered[0]);
    assert_eq!(status, 409, "{body}");
    assert_eq!(items_of(&s, &chat, "proposal").len(), 1);

    // A chip refused when proposed shows the refusal in place of the card.
    let (status, body) = tap(&s, &chat, &offered[1]);
    assert_eq!(status, 422, "{body}");
    let refusal = "r-running is running; only a failed or blocked run can be resumed";
    assert_eq!(body["error"], refusal);
    let now = chips(&s, &chat)[0]["chips"].clone();
    assert_eq!(now[1]["state"], "refused");
    assert_eq!(now[1]["refusal"], refusal);
    assert_eq!(body["chip"], now[1]);
    assert_eq!(items_of(&s, &chat, "proposal").len(), 1);

    // Confirm still needs the step-up.
    let id = shown[0]["id"].as_str().unwrap();
    let confirm = chat_path(&chat, &format!("/proposals/{id}/confirm"));
    assert_eq!(
        send_as(&s, false, "POST", &confirm, json!({})),
        (401, json!({"error": "step_up_required"})),
    );
    assert!(s.launcher.launched.lock().unwrap().is_empty());
    let (status, body) = send(&s, "POST", &confirm, json!({}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        *s.launcher.launched.lock().unwrap(),
        [("r-failed".to_string(), Some(ANSWER.to_string()))],
    );

    // Once a newer reply exists the chips stay, not current, and a tap of one is refused.
    assert_eq!(chips(&s, &chat)[0]["current"], true);
    say(&s, &chat, "thanks");
    let older = chips(&s, &chat);
    assert_eq!(older.len(), 1);
    assert_eq!(older[0]["current"], false);
    assert_eq!(older[0]["chips"].as_array().unwrap().len(), 3);
    let (status, body) = tap(&s, &chat, &offered[2]);
    assert_eq!(status, 409, "{body}");
    assert_eq!(items_of(&s, &chat, "proposal").len(), 1);
}

#[test]
fn taps_of_one_chip_at_once_make_one_card() {
    let s = setup("tap-race");
    let chat = create_chat(&s);
    say(&s, &chat, "what now?");
    let suggestions = json!({ "suggestions": [
        suggestion("Pause the queue", "propose_queue_pause", json!({})),
    ] });
    let results = session(&s, &chat, &[("suggest_actions", suggestions)]);
    assert_eq!(results[0]["isError"], false, "{}", results[0]);
    let chip = chips(&s, &chat)[0]["chips"][0].clone();

    let start = std::sync::Barrier::new(4);
    let statuses: Vec<u16> = std::thread::scope(|scope| {
        let taps: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    tap(&s, &chat, &chip).0
                })
            })
            .collect();
        taps.into_iter().map(|tap| tap.join().unwrap()).collect()
    });

    assert_eq!(
        statuses.iter().filter(|status| **status == 200).count(),
        1,
        "{statuses:?}"
    );
    assert!(
        statuses.iter().all(|status| matches!(status, 200 | 409)),
        "{statuses:?}"
    );
    let shown = items_of(&s, &chat, "proposal");
    assert_eq!(shown.len(), 1, "{shown:?}");
    let now = chips(&s, &chat)[0]["chips"][0].clone();
    assert_eq!(now["state"], "proposed");
    assert_eq!(now["proposal"], shown[0]["id"]);
}

#[test]
fn suggestions_made_at_once_keep_the_limit_and_each_is_stored_whole_or_not_at_all() {
    let s = setup("suggest-race");
    let chat = create_chat(&s);
    say(&s, &chat, "what now?");
    let two = |name: &str| {
        json!({ "suggestions": [
            suggestion(&format!("{name} 1"), "propose_queue_pause", json!({})),
            suggestion(&format!("{name} 2"), "propose_queue_resume", json!({})),
        ] })
    };

    let start = std::sync::Barrier::new(2);
    let results: Vec<Value> = std::thread::scope(|scope| {
        let calls: Vec<_> = ["a", "b"]
            .into_iter()
            .map(|name| {
                let (s, chat, start, batch) = (&s, &chat, &start, two(name));
                scope.spawn(move || {
                    start.wait();
                    session(s, chat, &[("suggest_actions", batch)]).remove(0)
                })
            })
            .collect();
        calls.into_iter().map(|call| call.join().unwrap()).collect()
    });

    let stored: Vec<&Value> = results
        .iter()
        .filter(|result| result["isError"] == false)
        .collect();
    assert_eq!(
        stored.len(),
        1,
        "one batch fits, the other is refused: {results:?}"
    );
    let shown = chips(&s, &chat);
    assert_eq!(shown.len(), 1, "{shown:?}");
    let labels: Vec<&str> = shown[0]["chips"]
        .as_array()
        .unwrap()
        .iter()
        .map(|chip| chip["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels.len(), 2, "{labels:?}");
    let batch = &labels[0][..1];
    assert_eq!(
        labels,
        [format!("{batch} 1"), format!("{batch} 2")],
        "the refused batch left nothing behind"
    );
}

/// Leaves chip `chip` as a tap that stopped part way (orq stopped) leaves it: proposing, naming `proposal`.
fn strand(s: &Setup, chip: &Value, proposal: &str) {
    let conn = rusqlite::Connection::open(s.roots.database()).unwrap();
    let changed = conn
        .execute(
            "UPDATE ask_orq_chips SET state = 'proposing', proposal = ?2 WHERE id = ?1",
            rusqlite::params![chip["id"].as_str().unwrap(), proposal],
        )
        .unwrap();
    assert_eq!(changed, 1);
}

#[test]
fn a_chip_left_proposing_by_a_stopped_tap_can_be_tapped_again_and_makes_one_card() {
    let s = setup("stranded");
    add_run(&s, "r-failed", &["run.started", "run.failed"]);
    let chat = create_chat(&s);
    say(&s, &chat, "what now?");
    let suggestions = json!({ "suggestions": [
        suggestion("Resume with this answer", "propose_run_resume", json!({"run": "r-failed", "answer": ANSWER})),
        suggestion("Pause the queue", "propose_queue_pause", json!({})),
    ] });
    let results = session(&s, &chat, &[("suggest_actions", suggestions)]);
    assert_eq!(results[0]["isError"], false, "{}", results[0]);
    let offered = chips(&s, &chat)[0]["chips"].clone();

    // Stopped before its card was made: a tap makes it.
    strand(&s, &offered[1], "prop-never-made");
    let (status, body) = tap(&s, &chat, &offered[1]);
    assert_eq!(status, 200, "{body}");
    let shown = items_of(&s, &chat, "proposal");
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0]["kind"], "queue_pause");
    let now = chips(&s, &chat)[0]["chips"].clone();
    assert_eq!(now[1]["state"], "proposed");
    assert_eq!(now[1]["proposal"], shown[0]["id"]);

    // Stopped after its card was made: a tap makes no second card, and the chip is proposed.
    let (status, body) = tap(&s, &chat, &offered[0]);
    assert_eq!(status, 200, "{body}");
    let made = body["proposal"]["id"].as_str().unwrap().to_string();
    strand(&s, &offered[0], &made);
    let (status, body) = tap(&s, &chat, &offered[0]);
    assert_eq!(status, 409, "{body}");
    assert_eq!(items_of(&s, &chat, "proposal").len(), 2);
    let now = chips(&s, &chat)[0]["chips"].clone();
    assert_eq!(now[0]["state"], "proposed");
    assert_eq!(now[0]["proposal"], made.as_str());

    // The page lets a chip still proposing be tapped; only a proposed one is done.
    let view = web_function("AskChips");
    assert!(
        !view.contains("chip.state === \"proposing\""),
        "a proposing chip may be one a stopped tap left: {view}"
    );
    assert!(view.contains("chip.state === \"proposed\""), "{view}");
    assert!(s.launcher.launched.lock().unwrap().is_empty());
}

#[test]
fn the_resume_run_form_stores_a_proposal_card_and_resumes_only_on_confirm_with_the_step_up() {
    let s = setup("resume-form");
    add_run(&s, "r-failed", &["run.started", "run.failed"]);
    let chat = create_chat(&s);

    let (status, body) = submit_form(
        &s,
        &chat,
        "propose_run_resume",
        json!({"run": "r-failed", "answer": ANSWER}),
    );

    assert_eq!(status, 200, "{body}");
    let shown = items_of(&s, &chat, "proposal");
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(
        body["proposal"], shown[0],
        "the answer is the card as stored"
    );
    assert_eq!(shown[0]["kind"], "run_resume");
    assert_eq!(shown[0]["state"], "waiting");
    assert_eq!(shown[0]["run"], "r-failed");
    assert_eq!(shown[0]["answer"], ANSWER);
    assert_eq!(shown[0]["summary"], "Resume run r-failed with this answer");
    assert!(
        s.launcher.launched.lock().unwrap().is_empty(),
        "a form never skips the card"
    );

    let id = shown[0]["id"].as_str().unwrap();
    let confirm = chat_path(&chat, &format!("/proposals/{id}/confirm"));
    assert_eq!(
        send_as(&s, false, "POST", &confirm, json!({})),
        (401, json!({"error": "step_up_required"})),
    );
    assert!(s.launcher.launched.lock().unwrap().is_empty());

    let (status, body) = send(&s, "POST", &confirm, json!({}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        *s.launcher.launched.lock().unwrap(),
        [("r-failed".to_string(), Some(ANSWER.to_string()))],
    );
}
