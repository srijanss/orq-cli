//! Ask orq's tools menu: the chat's read tools run straight from the web, not through the model. The tools
//! endpoint calls the same `orq` tool code as the MCP server and adds its answer to the chat as a card, which the
//! agent's next turn is given; the composer offers the tools from a Tools button and a `/` menu.

use std::path::{Path, PathBuf};
use std::process::Command;

use orq_core::remote_inbox::{handle_with_confirm, RemoteConfig, Request, StepUp};
use orq_core::storage::StorageRoots;
use orq_orchestrator::{Event, RunRecord, RunStore};
use orq_remote::projects::StoreProjects;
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
        .unwrap_or_else(|| panic!("the web source has no function {name}"));
    let rest = &source[start + 1..];
    let rest = &rest[..rest.find("\n// file: ").unwrap_or(rest.len())];
    let end = rest.find("\nfunction ").unwrap_or(rest.len());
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

/// Mounts the web source's functions and components `functions` with React in jsdom and runs `scenario`, a module body
/// after them that exports `async function run({ settle, listeners })`, and returns what `run` answered as JSON.
/// `settle()` waits for React's work; `listeners(type)` counts the document's live listeners of event `type`. None
/// on a machine without node, as the other web tests skip.
fn mount_web_functions(functions: &[&str], scenario: &str) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let mut program = String::from(
        "import { useEffect, useRef, useState } from \"react\";\nimport { createRoot } from \"react-dom/client\";\n",
    );
    for name in functions {
        program.push_str(&web_function(name));
        program.push('\n');
    }
    program.push_str(scenario);
    let dir = web_deps::private_temp_dir("ask-tools-menu-mount");
    let entry = dir.join("entry.jsx");
    std::fs::write(&entry, program).unwrap();
    let output = crate::web_deps::node()
        .arg(format!(
            "{}/tests/web_component_mount.mjs",
            env!("CARGO_MANIFEST_DIR")
        ))
        .arg(&entry)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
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

struct Setup {
    base: PathBuf,
    scan: PathBuf,
    roots: StorageRoots,
    provider: StoreProjects,
}

/// A setup whose chat agent is a fake `claude` that keeps each turn's input in `stdin.txt` and replies with
/// nothing more than a result.
fn setup(label: &str) -> Setup {
    use std::os::unix::fs::PermissionsExt;
    let base = orq_test_support::process_temp_dir().join(format!("ask-orq-tools-menu-{label}"));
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
    let script = format!(
        "#!/bin/sh\ncat > '{stdin}'\necho '{{\"type\":\"result\",\"subtype\":\"success\",\"result\":\"ok\"}}'\n",
        stdin = base.join("stdin.txt").display(),
    );
    std::fs::write(&agent, script).unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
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

/// A request as the web sends it: from a passkey session when `signed_in`, otherwise with no sign-in at all.
fn send_as(s: &Setup, signed_in: bool, method: &str, path: &str, body: Value) -> (u16, Value) {
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let request = Request {
        method,
        path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization: signed_in.then_some("Bearer tok"),
    };
    let yes = |_: &Value| true;
    let confirm: Option<StepUp> = signed_in.then_some(&yes as StepUp);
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

/// The chat's items, as the web reads them.
fn items(s: &Setup, project: &str, chat: &str) -> Vec<Value> {
    web(s, &format!("/api/projects/{project}/chats/{chat}"))["items"]
        .as_array()
        .unwrap()
        .clone()
}

/// The chat's tool cards.
fn cards(s: &Setup, project: &str, chat: &str) -> Vec<Value> {
    items(s, project, chat)
        .into_iter()
        .filter(|item| item["type"] == "tool_card")
        .collect()
}

/// Runs read tool `tool` with `arguments` on chat `chat` of `project` from the web.
fn run_tool(s: &Setup, project: &str, chat: &str, tool: &str, arguments: Value) -> (u16, Value) {
    send(
        s,
        "POST",
        &format!("/api/projects/{project}/chats/{chat}/tools/{tool}"),
        json!({ "arguments": arguments }),
    )
}

/// Runs `orq ask-tools --chat <chat>` with this setup's folders, sends it `initialize` and a call of `tool` with
/// `arguments`, and returns the value it answered with, which must not be an error.
fn mcp_value(s: &Setup, chat: &str, tool: &str, arguments: Value) -> Value {
    use std::io::Write;
    let requests = [
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}),
    ];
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
    let result = &answers[1]["result"];
    assert_eq!(result["isError"], false, "{result}");
    result["structuredContent"].clone()
}

fn write_ledger(repo: &Path, entries: &[(&str, &str)]) {
    orq_test_support::write_ledger(
        repo,
        &entries
            .iter()
            .map(|(name, status)| orq_test_support::LedgerEntry::new(name, status))
            .collect::<Vec<_>>(),
    );
}

fn project_id(repo: &Path) -> String {
    orq_git::project_id(&orq_git::resolve_project(repo).unwrap())
}

/// Records run `run` of the git project `project`, ended as `ending` with `reason`.
fn add_run(s: &Setup, run: &str, project: &str, ending: &str, reason: &str) {
    let store = RunStore::new(&s.roots.state);
    store
        .create(&RunRecord {
            run_id: run.into(),
            project_id: project.into(),
            feature_id: format!("{run}-feature"),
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
    let events = [
        ("run.started", json!({})),
        ("run.completed", json!({"ending": ending, "reason": reason})),
    ];
    for (n, (kind, payload)) in events.into_iter().enumerate() {
        store
            .append_event(&Event {
                schema_version: 1,
                event_id: format!("{run}-{n}"),
                run_id: run.into(),
                project_id: project.into(),
                feature_id: format!("{run}-feature"),
                kind: kind.into(),
                stage: None,
                attempt: 1,
                occurred_at: format!("2026-11-{day}T10:00:0{n}Z", day = 10 + run.len()),
                payload,
            })
            .unwrap();
    }
}

/// Sends `text` to chat `chat` of `project`, waits for the fake agent's turn to end and returns that turn's input.
fn say(s: &Setup, project: &str, chat: &str, text: &str) -> String {
    let (status, body) = send(
        s,
        "POST",
        &format!("/api/projects/{project}/chats/{chat}/messages"),
        json!({"text": text}),
    );
    assert_eq!(status, 202, "{body}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let read = web(s, &format!("/api/projects/{project}/chats/{chat}"));
        if read["running"] == false {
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
fn the_composer_renders_a_tools_button_on_desktop_and_phone() {
    let composer = web_function("AskComposer");
    let button = composer
        .lines()
        .find(|line| line.contains("data-ask-tools-button"))
        .unwrap_or_else(|| panic!("AskComposer has no Tools button: {composer}"));
    assert!(
        button.contains(">Tools<") || button.contains("Tools"),
        "{button}"
    );
    assert!(
        !button.contains("phone"),
        "the button is shown on desktop and phone alike: {button}"
    );
    assert!(
        composer.contains("<AskToolsMenu"),
        "the button opens the tools menu: {composer}"
    );
    let menu = web_function("AskToolsMenu");
    for group in ["Status", "Todos", "Runs", "Review", "Storage"] {
        assert!(
            web_function("askTools").contains(&format!("group: \"{group}\"")),
            "{group}"
        );
    }
    assert!(menu.contains("data-ask-tools-menu"), "{menu}");
    let bundle = bundle();
    assert!(
        bundle.contains("data-ask-tools-button"),
        "the bundle is rebuilt"
    );
    assert!(
        bundle.contains("data-ask-tools-menu"),
        "the bundle is rebuilt"
    );
}

#[test]
fn a_slash_at_the_start_opens_the_menu_filtered_and_a_slash_mid_text_does_not() {
    let composer = web_function("AskComposer");
    assert!(
        composer.contains("askToolsQuery(text)"),
        "the menu follows what is typed: {composer}"
    );
    assert!(
        composer.contains("query={"),
        "the typed query narrows the menu: {composer}"
    );
    let Some(answer) = run_web_functions(
        &["askTools", "askToolsShown", "askToolsQuery"],
        r#"
        const titles = (text) => {
          const query = askToolsQuery(text);
          return query === null ? null : askToolsShown(query).map((entry) => entry.title);
        };
        console.log(JSON.stringify({
          empty: titles(""),
          slash: titles("/"),
          expl: titles("/expl"),
          mid: titles("why did /expl fail"),
          late: titles("x/expl"),
          spaced: titles("/expl why"),
          upper: titles("/QUEUE"),
        }));
        "#,
    ) else {
        return;
    };
    assert_eq!(answer["empty"], Value::Null, "{answer}");
    assert_eq!(
        answer["slash"].as_array().map(Vec::len),
        Some(13),
        "a bare / shows every read tool: {answer}"
    );
    assert_eq!(answer["expl"], json!(["Explain run"]), "{answer}");
    assert_eq!(
        answer["mid"],
        Value::Null,
        "/ mid-text is plain text: {answer}"
    );
    assert_eq!(answer["late"], Value::Null, "{answer}");
    assert_eq!(
        answer["spaced"],
        Value::Null,
        "a message that goes on past the tool's name is a message: {answer}"
    );
    assert_eq!(answer["upper"], json!(["Queue"]), "{answer}");
    let keys = web_function("askMenuKey");
    for key in ["ArrowDown", "ArrowUp", "Enter", "Escape"] {
        assert!(keys.contains(&format!("\"{key}\"")), "{key}: {keys}");
    }
}

#[test]
fn a_tool_needing_a_run_shows_the_run_picker_with_failed_and_blocked_runs_first() {
    let menu = web_function("AskToolsMenu");
    assert!(
        menu.contains("<AskRunPicker"),
        "a tool that needs a run asks for it in the menu: {menu}"
    );
    assert!(
        menu.contains("<AskFeaturePicker"),
        "a tool that needs a feature asks for it in the menu: {menu}"
    );
    let picker = web_function("AskRunPicker");
    assert!(picker.contains("data-ask-run-picker"), "{picker}");
    assert!(
        picker.contains("/runs?limit="),
        "the project's recent runs: {picker}"
    );
    assert!(picker.contains("askRunRows"), "{picker}");
    assert!(
        web_function("askRunRows").contains("askRunsFirst("),
        "the runs are listed failed and blocked first"
    );
    assert!(
        bundle().contains("data-ask-run-picker"),
        "the bundle is rebuilt"
    );
    let Some(answer) = run_web_functions(
        &["askTools", "askRunsFirst"],
        r#"
        const runs = [
          { run_id: "r1", state: "completed" },
          { run_id: "r2", state: "blocked" },
          { run_id: "r3", state: "running" },
          { run_id: "r4", state: "failed" },
          { run_id: "r5", state: "merged" },
          { run_id: "r6", state: "failed" },
        ];
        console.log(JSON.stringify({
          order: askRunsFirst(runs).map((run) => run.run_id),
          needs: askTools().filter((entry) => entry.needs === "run").map((entry) => entry.tool),
        }));
        "#,
    ) else {
        return;
    };
    assert_eq!(
        answer["order"],
        json!(["r2", "r4", "r6", "r1", "r3", "r5"]),
        "failed and blocked first, the rest after, each in the order given: {answer}"
    );
    assert_eq!(
        answer["needs"],
        json!([
            "get_run",
            "explain_run",
            "run_setup",
            "list_review_findings"
        ]),
        "{answer}"
    );
}

#[test]
fn a_draft_makes_its_chat_once_however_many_actions_wait_on_it() {
    let draft = web_function("AskDraft");
    assert!(
        draft.contains("askChatOnce("),
        "Send and the tools menu share one making of the chat: {draft}"
    );
    assert!(
        !draft.contains("encodeURIComponent(made.current)"),
        "each action uses the chat id its own wait gave, not whatever is stored by then: {draft}"
    );
    let Some(answer) = run_web_functions(
        &["askChatOnce"],
        r#"
        (async () => {
          let started = 0;
          const slot = { current: null };
          const making = () => { started += 1; return new Promise((done) => setTimeout(() => done("chat-" + started), 5)); };
          const both = await Promise.all([askChatOnce(slot, making), askChatOnce(slot, making)]);
          const later = await askChatOnce(slot, making);
          let tried = 0;
          const failing = { current: null };
          const failOnce = () => { tried += 1; return Promise.resolve(tried === 1 ? null : "chat-made"); };
          const first = await askChatOnce(failing, failOnce);
          const retried = await askChatOnce(failing, failOnce);
          let thrown = 0;
          const broken = { current: null };
          const throwOnce = () => { thrown += 1; return thrown === 1 ? Promise.reject(new Error("unreachable")) : Promise.resolve("chat-after"); };
          let threw = false;
          try { await askChatOnce(broken, throwOnce); } catch (error) { threw = true; }
          const recovered = await askChatOnce(broken, throwOnce);
          console.log(JSON.stringify({ both, later, started, first, retried, tried, threw, recovered }));
        })();
        "#,
    ) else {
        return;
    };
    assert_eq!(answer["both"], json!(["chat-1", "chat-1"]), "{answer}");
    assert_eq!(answer["later"], "chat-1", "{answer}");
    assert_eq!(answer["started"], 1, "the chat is made once: {answer}");
    assert_eq!(answer["first"], Value::Null, "{answer}");
    assert_eq!(
        answer["retried"], "chat-made",
        "a making that failed is tried again: {answer}"
    );
    assert_eq!(answer["tried"], 2, "{answer}");
    assert_eq!(answer["threw"], true, "{answer}");
    assert_eq!(answer["recovered"], "chat-after", "{answer}");
}

#[test]
fn the_tools_menu_takes_only_keys_and_clicks_in_its_composer() {
    let menu = web_function("AskToolsMenu");
    assert!(
        menu.contains("askMenuKey("),
        "the menu's keys go through the check of where they were pressed: {menu}"
    );
    let composer = web_function("AskComposer");
    assert!(
        composer.contains("area={wrap}"),
        "the composer gives the menu its own area: {composer}"
    );
    let Some(answer) = run_web_functions(
        &["askMenuKey"],
        r#"
        const inside = { name: "inside" };
        const outside = { name: "outside" };
        const area = { contains: (node) => node === inside };
        const at = (key, target, more = {}) => askMenuKey({ key, target, shiftKey: false, isComposing: false, ...more }, [area]);
        console.log(JSON.stringify({
          escape: at("Escape", inside),
          down: at("ArrowDown", inside),
          up: at("ArrowUp", inside),
          enter: at("Enter", inside),
          shiftEnter: at("Enter", inside, { shiftKey: true }),
          composing: at("Enter", inside, { isComposing: true }),
          letter: at("a", inside),
          escapeOutside: at("Escape", outside),
          downOutside: at("ArrowDown", outside),
          enterOutside: at("Enter", outside),
          noArea: askMenuKey({ key: "Escape", target: inside, shiftKey: false, isComposing: false }, [null]),
        }));
        "#,
    ) else {
        return;
    };
    assert_eq!(answer["escape"], "close", "{answer}");
    assert_eq!(answer["down"], "down", "{answer}");
    assert_eq!(answer["up"], "up", "{answer}");
    assert_eq!(answer["enter"], "pick", "{answer}");
    assert_eq!(answer["shiftEnter"], Value::Null, "{answer}");
    assert_eq!(answer["composing"], Value::Null, "{answer}");
    assert_eq!(answer["letter"], Value::Null, "{answer}");
    assert_eq!(
        answer["escapeOutside"],
        Value::Null,
        "Escape in another dialog is that dialog's: {answer}"
    );
    assert_eq!(answer["downOutside"], Value::Null, "{answer}");
    assert_eq!(
        answer["enterOutside"],
        Value::Null,
        "Enter on another control is that control's: {answer}"
    );
    assert_eq!(answer["noArea"], Value::Null, "{answer}");
}

#[test]
fn the_mount_harness_renders_a_component_and_counts_the_documents_listeners() {
    let Some(answer) = mount_web_functions(
        &[],
        r#"
        function Listening({ label }) {
          useEffect(() => {
            const onKey = () => {};
            document.addEventListener("keydown", onKey, true);
            return () => document.removeEventListener("keydown", onKey, true);
          });
          return <p data-label>{label}</p>;
        }
        export async function run({ settle, listeners }) {
          const host = document.createElement("div");
          document.body.appendChild(host);
          const root = createRoot(host);
          root.render(<Listening label="first" />);
          await settle();
          const mounted = listeners("keydown");
          root.render(<Listening label="second" />);
          await settle();
          const rerendered = listeners("keydown");
          const text = host.querySelector("[data-label]").textContent;
          root.unmount();
          await settle();
          return { mounted, rerendered, text, unmounted: listeners("keydown"), other: listeners("pointerdown") };
        }
        "#,
    ) else {
        return;
    };
    assert_eq!(
        answer,
        json!({"mounted": 1, "rerendered": 1, "text": "second", "unmounted": 0, "other": 0})
    );
}

#[test]
fn a_press_outside_the_composer_closes_the_mounted_menu_and_a_press_inside_does_not() {
    let Some(answer) = mount_web_functions(
        &[
            "askTools",
            "askActions",
            "askActionsShown",
            "askToolsShown",
            "askMenuKey",
            "AskToolsMenu",
        ],
        r#"
        export async function run({ settle, listeners }) {
          const outside = document.createElement("button");
          document.body.appendChild(outside);
          const host = document.createElement("div");
          document.body.appendChild(host);
          const closes = [];
          function Composer() {
            const wrap = useRef(null);
            const box = useRef(null);
            return (
              <div ref={wrap} data-composer>
                <textarea ref={box} />
                <button type="button" data-send>Send</button>
                <AskToolsMenu token="t" projectId="p" query="" onRun={() => {}} onClose={(...given) => closes.push(given)} area={wrap} input={box} />
              </div>
            );
          }
          // A press as a browser sends it, then how many times the menu has asked to close so far.
          const press = async (node) => {
            const Press = window.PointerEvent || window.MouseEvent;
            node.dispatchEvent(new Press("pointerdown", { bubbles: true, cancelable: true }));
            await settle();
            return closes.length;
          };
          const root = createRoot(host);
          root.render(<Composer />);
          await settle();
          const mounted = listeners("pointerdown");
          const inBox = await press(host.querySelector("textarea"));
          const onSend = await press(host.querySelector("[data-send]"));
          const onOption = await press(host.querySelector("[data-ask-tool]"));
          const onMenu = await press(host.querySelector("[data-ask-tools-menu]"));
          const onOutside = await press(outside);
          const onBody = await press(document.body);
          const askedFocusBack = closes.some((given) => Boolean(given[0]));
          root.unmount();
          await settle();
          const unmounted = listeners("pointerdown");
          const afterUnmount = await press(outside);
          return { mounted, inBox, onSend, onOption, onMenu, onOutside, onBody, askedFocusBack, unmounted, afterUnmount };
        }
        "#,
    ) else {
        return;
    };
    assert_eq!(
        answer["mounted"], 1,
        "the open menu listens for presses: {answer}"
    );
    assert_eq!(
        answer["inBox"], 0,
        "a press in the message box keeps the menu: {answer}"
    );
    assert_eq!(
        answer["onSend"], 0,
        "a press on the composer's own button keeps the menu: {answer}"
    );
    assert_eq!(
        answer["onOption"], 0,
        "a press on an option keeps the menu: {answer}"
    );
    assert_eq!(answer["onMenu"], 0, "{answer}");
    assert_eq!(
        answer["onOutside"], 1,
        "a press outside the composer closes the menu: {answer}"
    );
    assert_eq!(answer["onBody"], 2, "{answer}");
    assert_eq!(
        answer["askedFocusBack"], false,
        "a press outside does not pull the focus back to Tools: {answer}"
    );
    assert_eq!(
        answer["unmounted"], 0,
        "a closed menu stops listening: {answer}"
    );
    assert_eq!(
        answer["afterUnmount"], 2,
        "a press after the menu is gone closes nothing: {answer}"
    );
}

#[test]
fn enter_on_the_focused_send_or_tools_button_stays_the_buttons_while_the_menu_is_open() {
    let menu = web_function("AskToolsMenu");
    assert!(
        menu.contains("askMenuKey(event, [input === null ? null : input.current, menu.current])"),
        "only the message box and the menu itself take the menu's keys: {menu}"
    );
    let composer = web_function("AskComposer");
    assert!(
        composer.contains("input={box}"),
        "the composer gives the menu its message box: {composer}"
    );
    let Some(answer) = run_web_functions(
        &["askMenuKey"],
        r#"
        const box = { name: "box", contains: (node) => node === box };
        const option = { name: "option" };
        const menu = { name: "menu", contains: (node) => node === menu || node === option };
        const send = { name: "send" };
        const tools = { name: "tools" };
        const owners = [box, menu];
        const at = (key, target) => askMenuKey({ key, target, shiftKey: false, isComposing: false }, owners);
        console.log(JSON.stringify({
          enterOnSend: at("Enter", send),
          enterOnTools: at("Enter", tools),
          downOnSend: at("ArrowDown", send),
          escapeOnTools: at("Escape", tools),
          enterInBox: at("Enter", box),
          downInBox: at("ArrowDown", box),
          enterOnOption: at("Enter", option),
          upInMenu: at("ArrowUp", menu),
          escapeInMenu: at("Escape", menu),
          noBox: askMenuKey({ key: "Enter", target: option, shiftKey: false, isComposing: false }, [null, menu]),
          nothing: askMenuKey({ key: "Enter", target: box, shiftKey: false, isComposing: false }, [null, null]),
        }));
        "#,
    ) else {
        return;
    };
    assert_eq!(
        answer["enterOnSend"],
        Value::Null,
        "Enter on the focused Send button sends: {answer}"
    );
    assert_eq!(
        answer["enterOnTools"],
        Value::Null,
        "Enter on the focused Tools button is the button's: {answer}"
    );
    assert_eq!(answer["downOnSend"], Value::Null, "{answer}");
    assert_eq!(answer["escapeOnTools"], Value::Null, "{answer}");
    assert_eq!(answer["enterInBox"], "pick", "{answer}");
    assert_eq!(answer["downInBox"], "down", "{answer}");
    assert_eq!(answer["enterOnOption"], "pick", "{answer}");
    assert_eq!(answer["upInMenu"], "up", "{answer}");
    assert_eq!(answer["escapeInMenu"], "close", "{answer}");
    assert_eq!(answer["noBox"], "pick", "{answer}");
    assert_eq!(answer["nothing"], Value::Null, "{answer}");
}

#[test]
fn a_tool_or_action_picked_in_the_focused_menu_gives_the_focus_back_to_the_tools_button() {
    let composer = web_function("AskComposer");
    let start = |name: &str| {
        let at = composer
            .find(&format!("const {name} = "))
            .unwrap_or_else(|| panic!("AskComposer has no {name}: {composer}"));
        composer[at..].split("\n  };").next().unwrap().to_string()
    };
    assert!(
        composer.contains(
            "if (own !== null && own.contains(document.activeElement) && tools.current !== null) tools.current.focus();"
        ),
        "the focus goes back to Tools only when the menu holds it: {composer}"
    );
    for name in ["runTool", "openAction"] {
        let body = start(name);
        assert!(
            body.contains("refocusFromMenu();"),
            "{name} gives the focus back before the menu closes: {body}"
        );
    }
}

#[test]
fn the_tools_button_moves_focus_into_the_menu_and_escape_there_gives_it_back() {
    let composer = web_function("AskComposer");
    assert!(
        composer.contains("focusMenu={typedQuery === null}"),
        "a menu the Tools button opened takes the focus; one a typed / opened leaves it in the box: {composer}"
    );
    assert!(
        composer.contains("ref={tools}") && composer.contains("tools.current.focus()"),
        "closing the menu from inside it gives the focus back to the Tools button: {composer}"
    );
    let menu = web_function("AskToolsMenu");
    assert!(
        menu.contains("data-ask-tools-menu tabIndex={-1}"),
        "the menu itself can hold the focus: {menu}"
    );
    assert!(
        menu.contains("if (focusMenu && menu.current !== null) menu.current.focus();"),
        "the menu takes the focus when asked: {menu}"
    );
    assert!(
        menu.contains("onClose(menu.current !== null && menu.current.contains(event.target))"),
        "Escape in the menu asks for the focus back: {menu}"
    );
}

#[test]
fn the_next_turns_input_includes_the_card_once() {
    let s = setup("next-turn");
    let alpha = git_repo(&s.scan, "alpha");
    write_ledger(&alpha, &[("ready", "pending")]);
    let (status, queued) = send(
        &s,
        "POST",
        "/api/projects/alpha/queue",
        json!({"features": ["ready"]}),
    );
    assert_eq!(status, 200, "{queued}");
    let chat = create_chat(&s, "alpha");
    let (status, body) = run_tool(&s, "alpha", &chat, "queue_list", json!({}));
    assert_eq!(status, 200, "{body}");

    let first = say(&s, "alpha", &chat, "why is it queued?");

    assert!(first.contains("Queue"), "the card's title: {first}");
    assert!(
        first.contains(&body["card"]["result"].to_string()),
        "the card's result: {first}"
    );
    assert!(first.ends_with("why is it queued?"), "{first}");
    let second = say(&s, "alpha", &chat, "thanks");
    assert!(
        !second.contains(&body["card"]["result"].to_string()),
        "a card is given once: {second}"
    );
}

#[test]
fn signed_out_the_tools_endpoint_answers_401_and_stores_nothing() {
    let s = setup("signed-out");
    git_repo(&s.scan, "alpha");
    let chat = create_chat(&s, "alpha");

    let (status, body) = send_as(
        &s,
        false,
        "POST",
        &format!("/api/projects/alpha/chats/{chat}/tools/queue_list"),
        json!({"arguments": {}}),
    );

    assert_eq!(status, 401, "{body}");
    assert_eq!(cards(&s, "alpha", &chat), Vec::<Value>::new());
}

#[test]
fn an_unknown_tool_a_proposal_tool_and_another_projects_run_are_refused_and_nothing_is_stored() {
    let s = setup("refused");
    let alpha = git_repo(&s.scan, "alpha");
    write_ledger(&alpha, &[("ready", "pending")]);
    let beta = git_repo(&s.scan, "beta");
    add_run(&s, "b1", &project_id(&beta), "failed", "beta's failure");
    let chat = create_chat(&s, "alpha");

    for (tool, arguments) in [
        ("no_such_tool", json!({})),
        ("propose_queue_add", json!({"features": ["ready"]})),
        ("create_todo", json!({"text": "a todo"})),
        ("explain_run", json!({"run": "b1"})),
        ("get_run", json!({"run": "b1"})),
        ("list_review_findings", json!({"run": "b1"})),
    ] {
        let (status, body) = run_tool(&s, "alpha", &chat, tool, arguments);
        assert!(
            (400..500).contains(&status),
            "{tool} is refused: {status} {body}"
        );
        assert!(
            !body.to_string().contains("beta's failure"),
            "{tool}: {body}"
        );
    }

    assert_eq!(cards(&s, "alpha", &chat), Vec::<Value>::new());
    let (_, queue) = send(&s, "GET", "/api/projects/alpha/queue", Value::Null);
    assert!(
        !queue.to_string().contains("ready"),
        "no proposal is made or run: {queue}"
    );
    let (_, todos) = send(&s, "GET", "/api/todo", Value::Null);
    assert!(!todos.to_string().contains("a todo"), "{todos}");
    let listed = items(&s, "alpha", &chat);
    assert!(
        listed.iter().all(|item| item["type"] != "proposal"),
        "{listed:?}"
    );
}

#[test]
fn the_queue_tool_answers_with_the_mcp_tools_data_and_adds_a_card_to_the_chat_without_starting_claude(
) {
    let s = setup("queue");
    let alpha = git_repo(&s.scan, "alpha");
    write_ledger(&alpha, &[("ready", "pending"), ("later", "pending")]);
    let (status, queued) = send(
        &s,
        "POST",
        "/api/projects/alpha/queue",
        json!({"features": ["ready", "later"]}),
    );
    assert_eq!(status, 200, "{queued}");
    let chat = create_chat(&s, "alpha");

    let (status, body) = run_tool(&s, "alpha", &chat, "queue_list", json!({}));

    assert_eq!(status, 200, "{body}");
    let mcp = mcp_value(&s, &chat, "queue_list", json!({}));
    assert_eq!(body["card"]["result"], mcp, "the same data as the MCP tool");
    assert_eq!(
        mcp["queue"]["entries"].as_array().map(Vec::len),
        Some(2),
        "{mcp}"
    );
    let cards = cards(&s, "alpha", &chat);
    assert_eq!(cards.len(), 1, "one card is stored: {cards:?}");
    let card = &cards[0];
    assert_eq!(card["tool"], "queue_list", "{card}");
    assert_eq!(card["title"], "Queue", "{card}");
    assert_eq!(card["arguments"], json!({}), "{card}");
    assert_eq!(card["result"], mcp, "{card}");
    assert_eq!(&body["card"], card, "the answer is the card the chat shows");
    assert!(
        !s.base.join("stdin.txt").exists(),
        "no claude process is started"
    );
}
