//! Ask orq's Todo tools: the `orq` MCP server (`orq ask-tools --chat <id>`) creates and edits Todo items and moves
//! one into the chat's project as a draft, with the web's own limits, versions and remote-actions switch, and an
//! audit line naming the chat for each write.

use std::path::{Path, PathBuf};
use std::process::Command;

use orq_core::remote_inbox::{handle_with_confirm, RemoteConfig, Request, StepUp};
use orq_core::storage::StorageRoots;
use orq_remote::projects::StoreProjects;
use serde_json::{json, Value};

struct Setup {
    base: PathBuf,
    scan: PathBuf,
    roots: StorageRoots,
    provider: StoreProjects,
}

fn settings(remote_actions: bool) -> String {
    format!("remote_actions = {remote_actions}\n\n[ask_orq_agent]\nharness = \"claude\"\nmodel = \"opus\"\n")
}

fn setup(label: &str) -> Setup {
    let base = orq_test_support::process_temp_dir().join(format!("ask-orq-todo-tools-{label}"));
    let _ = std::fs::remove_dir_all(&base);
    // Laid out as the XDG folders `orq ask-tools` resolves them from.
    let roots = StorageRoots {
        data: base.join("data").join("orq"),
        config: base.join("config").join("orq"),
        state: base.join("state").join("orq"),
        cache: base.join("cache").join("orq"),
    };
    roots.create_all().unwrap();
    std::fs::write(roots.config_file(), settings(true)).unwrap();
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
    let value: Value = serde_json::from_str(text).unwrap();
    assert_eq!(result["structuredContent"], value, "{answer}");
    value
}

/// The message of tool call `answer`, which must be an error.
fn tool_error(answer: &Value) -> String {
    let result = &answer["result"];
    assert_eq!(result["isError"], true, "{answer}");
    let text = result["content"][0]["text"].as_str().expect("a text item");
    assert!(!text.is_empty(), "{answer}");
    text.to_string()
}

fn todos(s: &Setup) -> Vec<Value> {
    web(s, "/api/todo")["todos"].as_array().unwrap().clone()
}

#[test]
fn create_todo_adds_an_item_the_web_lists_and_a_too_long_name_is_refused_with_the_webs_message() {
    let s = setup("create");
    git_repo(&s.scan, "alpha");
    let chat = create_chat(&s, "alpha");
    let long = "n".repeat(201);

    let answers = session(
        &s,
        &chat,
        &[
            call(
                "create_todo",
                json!({"name": "fix the login page", "description": "It loops after sign-in."}),
            ),
            call("create_todo", json!({"name": long, "description": ""})),
        ],
    );

    let created = tool_value(&answers[0]);
    let listed = todos(&s);
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(created["todo"], listed[0], "{created}");
    assert_eq!(listed[0]["name"], "fix the login page");
    assert_eq!(listed[0]["description"], "It loops after sign-in.");

    let (status, web_refusal) = send(&s, "POST", "/api/todo", json!({"name": "n".repeat(201)}));
    assert_eq!(status, 400, "{web_refusal}");
    assert_eq!(
        tool_error(&answers[1]),
        web_refusal["error"].as_str().unwrap()
    );
    assert_eq!(todos(&s).len(), 1, "the long name was not added");
}

/// Adds a Todo item from the web and returns it.
fn web_todo(s: &Setup, name: &str, description: &str) -> Value {
    let (status, added) = send(
        s,
        "POST",
        "/api/todo",
        json!({"name": name, "description": description}),
    );
    assert_eq!(status, 200, "{added}");
    added["todo"].clone()
}

#[test]
fn edit_todo_at_the_read_version_changes_the_item_and_at_a_stale_one_is_refused_with_the_current_item(
) {
    let s = setup("edit");
    git_repo(&s.scan, "alpha");
    let chat = create_chat(&s, "alpha");
    let item = web_todo(&s, "fix the login page", "It loops.");
    let id = item["id"].as_i64().unwrap();
    // Somebody edits it on the web after the agent read it.
    let (status, edited) = send(
        &s,
        "POST",
        &format!("/api/todo/{id}"),
        json!({"name": "fix the login loop", "description": "It loops after sign-in.", "version": 1}),
    );
    assert_eq!(status, 200, "{edited}");
    let current = edited["todo"].clone();

    let answers = session(
        &s,
        &chat,
        &[
            call(
                "edit_todo",
                json!({"id": id, "version": 1, "name": "the agent's name"}),
            ),
            call(
                "edit_todo",
                json!({"id": id, "version": 2, "description": "Seen on Safari too."}),
            ),
        ],
    );

    let refused: Value = serde_json::from_str(&tool_error(&answers[0])).unwrap();
    assert_eq!(refused["todo"], current, "{refused}");
    assert!(
        refused["error"]
            .as_str()
            .is_some_and(|why| why.contains("changed")),
        "{refused}"
    );
    let changed = tool_value(&answers[1]);
    let listed = todos(&s);
    assert_eq!(changed["todo"], listed[0], "{changed}");
    assert_eq!(listed[0]["name"], "fix the login loop", "the name is kept");
    assert_eq!(listed[0]["description"], "Seen on Safari too.");
    assert_eq!(listed[0]["version"], 3);
}

#[test]
fn draft_from_todo_moves_the_item_into_the_chats_project_as_a_draft_and_queues_nothing() {
    let s = setup("draft");
    let alpha = git_repo(&s.scan, "alpha");
    let chat = create_chat(&s, "alpha");
    let item = web_todo(&s, "Fix the login page!", "It loops after sign-in.");
    let id = item["id"].as_i64().unwrap();

    let answers = session(
        &s,
        &chat,
        &[
            call("draft_from_todo", json!({"id": id, "version": 7})),
            call("draft_from_todo", json!({"id": id, "version": 1})),
        ],
    );

    tool_error(&answers[0]);
    let drafted = tool_value(&answers[1]);
    let name = drafted["feature"].as_str().expect("the draft's name");
    assert_eq!(name, "fix-the-login-page", "{drafted}");
    let features = web(&s, "/api/projects/alpha/features");
    let entry = features["features"]
        .as_array()
        .unwrap()
        .iter()
        .find(|feature| feature["name"] == name)
        .unwrap_or_else(|| panic!("no draft {name}: {features}"))
        .clone();
    assert_eq!(entry["status"], "draft", "{entry}");
    assert!(
        entry["description"]
            .as_str()
            .is_some_and(|text| text.contains("It loops after sign-in.")),
        "{entry}"
    );
    assert!(todos(&s).is_empty(), "the item moved out of the list");
    let queue = web(&s, "/api/projects/alpha/queue");
    assert!(
        queue["queue"]["entries"]
            .as_array()
            .is_none_or(|entries| entries.is_empty()),
        "{queue}"
    );
    let store = orq_core::store::Store::open(&s.roots.database()).unwrap();
    assert!(!store.queue_wish(&alpha, name).unwrap(), "no wish to queue");
}

#[test]
fn each_write_leaves_an_audit_line_naming_the_chat() {
    let s = setup("audit");
    git_repo(&s.scan, "alpha");
    let chat = create_chat(&s, "alpha");

    let answers = session(
        &s,
        &chat,
        &[
            call("create_todo", json!({"name": "fix the login page"})),
            call("create_todo", json!({"name": "n".repeat(201)})),
            call(
                "edit_todo",
                json!({"id": 1, "version": 1, "name": "fix the login loop"}),
            ),
            call("draft_from_todo", json!({"id": 1, "version": 2})),
        ],
    );
    tool_value(&answers[0]);
    tool_error(&answers[1]);
    tool_value(&answers[2]);
    let drafted = tool_value(&answers[3]);

    let audit = web(&s, "/api/audit");
    let lines: Vec<&Value> = audit["audit"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|line| line["run"] == chat.as_str())
        .collect();
    let line = |action: &str, outcome: &str| {
        lines
            .iter()
            .find(|line| line["action"] == action && line["outcome"] == outcome)
            .unwrap_or_else(|| panic!("no {outcome} {action} line naming {chat}: {audit}"))
    };
    assert_eq!(line("todo.add", "allowed")["reason"], "fix the login page");
    assert!(line("todo.add", "refused")["reason"]
        .as_str()
        .is_some_and(|why| why.contains("longer than")));
    assert_eq!(line("todo.edit", "allowed")["reason"], "fix the login loop");
    let moved = line("todo.move", "allowed");
    assert_eq!(moved["project"], "alpha", "{moved}");
    assert!(
        moved["reason"]
            .as_str()
            .is_some_and(|why| why.contains(drafted["feature"].as_str().unwrap())),
        "{moved}"
    );
}

#[test]
fn a_secret_in_a_todo_is_redacted_in_every_answer_and_kept_in_the_list() {
    let s = setup("redacted");
    git_repo(&s.scan, "alpha");
    let chat = create_chat(&s, "alpha");
    let secret = "abcdefghijklmnop12345";
    let name = format!("rotate Authorization: Bearer {secret}");
    let description = format!("the old one was Authorization: Bearer {secret}");
    let item = web_todo(&s, &name, &description);
    let id = item["id"].as_i64().unwrap();

    let answers = session(
        &s,
        &chat,
        &[
            call("list_todos", json!({})),
            call("edit_todo", json!({"id": id, "version": 7, "name": "x"})),
            call(
                "edit_todo",
                json!({"id": id, "version": 1, "description": format!("still Authorization: Bearer {secret}")}),
            ),
        ],
    );

    for answer in &answers {
        let shown = answer.to_string();
        assert!(!shown.contains(secret), "{shown}");
        assert!(shown.contains("[REDACTED]"), "{shown}");
    }
    let refused: Value = serde_json::from_str(&tool_error(&answers[1])).unwrap();
    assert_eq!(refused["todo"]["id"], id, "{refused}");
    tool_value(&answers[2]);
    let listed = todos(&s);
    assert_eq!(listed[0]["name"], name, "the stored name is kept as it was");
    assert_eq!(
        listed[0]["description"],
        format!("still Authorization: Bearer {secret}")
    );
}

/// A provider whose feature save is `save`, for the draft's failure paths; it knows no projects otherwise.
struct Saving<F: Fn() -> Result<orq_core::remote_inbox::FeatureSave, String>>(F);

impl<F: Fn() -> Result<orq_core::remote_inbox::FeatureSave, String>>
    orq_core::remote_inbox::ProjectsProvider for Saving<F>
{
    fn projects(&self) -> Result<Value, String> {
        Ok(json!({"projects": []}))
    }

    fn save_feature(
        &self,
        _id: &str,
        _feature: Option<&str>,
        _fields: &orq_core::remote_inbox::FeatureInput,
        _version: Option<&str>,
    ) -> Result<orq_core::remote_inbox::FeatureSave, String> {
        (self.0)()
    }
}

/// `draft_from_todo` of item `id` at `version`, answered in-process by the `orq` server with `provider`.
fn draft_with(
    s: &Setup,
    provider: &dyn orq_core::remote_inbox::ProjectsProvider,
    chat: &str,
    id: i64,
    version: i64,
) -> Value {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": call("draft_from_todo", json!({"id": id, "version": version}))});
    let mut output = Vec::new();
    orq_core::ask_orq_tools::serve(
        &s.roots,
        provider,
        chat,
        format!("{request}\n").as_bytes(),
        &mut output,
    )
    .unwrap();
    serde_json::from_slice(&output).unwrap()
}

#[test]
fn a_draft_whose_save_is_refused_or_fails_keeps_the_todo_and_says_why() {
    use orq_core::remote_inbox::FeatureSave;
    let s = setup("draft-save-fails");
    git_repo(&s.scan, "alpha");
    let chat = create_chat(&s, "alpha");
    let item = web_todo(&s, "fix the login page", "It loops.");
    let id = item["id"].as_i64().unwrap();

    let refused = draft_with(
        &s,
        &Saving(|| {
            Ok(FeatureSave::Invalid(
                "a feature named fix-the-login-page already exists".into(),
            ))
        }),
        &chat,
        id,
        1,
    );
    let conflict = draft_with(
        &s,
        &Saving(|| Ok(FeatureSave::Conflict("the ledger changed".into()))),
        &chat,
        id,
        1,
    );
    let failed = draft_with(
        &s,
        &Saving(|| Err("cannot write /home/someone/alpha/.tdd-features.json".into())),
        &chat,
        id,
        1,
    );

    assert_eq!(
        tool_error(&refused),
        "a feature named fix-the-login-page already exists"
    );
    assert_eq!(tool_error(&conflict), "the ledger changed");
    let why = tool_error(&failed);
    assert_eq!(
        why, "the feature could not be saved",
        "the path is not shown"
    );
    assert_eq!(todos(&s), [item], "the item stays on the list as it was");
}

#[test]
fn a_todo_edited_while_its_draft_is_saved_is_kept_with_the_edit_and_the_move_says_so() {
    use orq_core::remote_inbox::FeatureSave;
    let s = setup("draft-edited-meanwhile");
    git_repo(&s.scan, "alpha");
    let chat = create_chat(&s, "alpha");
    let item = web_todo(&s, "fix the login page", "It loops.");
    let id = item["id"].as_i64().unwrap();
    let database = s.roots.database();
    // Somebody edits the item on the web while the draft is being saved.
    let edits_meanwhile = Saving(|| {
        let store = orq_core::store::Store::open(&database).unwrap();
        store
            .todo_edit(id, "fix the login loop", "It loops.", 1, 2)
            .unwrap();
        Ok(FeatureSave::Saved)
    });

    let answer = draft_with(&s, &edits_meanwhile, &chat, id, 1);

    let why = tool_error(&answer);
    assert!(
        why.contains("draft was saved") && why.contains("kept"),
        "{why}"
    );
    let listed = todos(&s);
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0]["name"], "fix the login loop", "the edit survives");
    assert_eq!(listed[0]["version"], 2);
}

/// This setup with a fake `claude` chat agent that answers every turn with `reply` (stream-json lines).
fn with_reply(s: Setup, reply: &[Value]) -> Setup {
    use std::os::unix::fs::PermissionsExt;
    let lines: String = reply.iter().map(|line| format!("{line}\n")).collect();
    std::fs::write(s.base.join("reply.jsonl"), lines).unwrap();
    let agent = s.base.join("fake-claude");
    let script = format!(
        "#!/bin/sh\ncat > /dev/null\ncat '{reply}'\n",
        reply = s.base.join("reply.jsonl").display(),
    );
    std::fs::write(&agent, script).unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let options: std::sync::Arc<orq_remote::projects::AgentOptionsSource> =
        std::sync::Arc::new(|| vec![("claude".to_string(), vec!["opus".to_string()])]);
    let provider = StoreProjects::new(s.roots.clone(), s.scan.clone())
        .with_agent_options(options)
        .with_chat_agent(agent);
    Setup { provider, ..s }
}

/// Sends `text` and returns the chat once its turn has ended.
fn say(s: &Setup, project: &str, chat: &str, text: &str) -> Value {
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
        if read["chat"]["running"] == false || read["running"] == false {
            return read;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the turn never ended: {read}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// A tool call of the turn and its result, as claude's stream-json has them.
fn tool_turn(id: &str, tool: &str, input: Value, result: &str, is_error: bool) -> [Value; 2] {
    [
        json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": id, "name": format!("mcp__orq__{tool}"), "input": input}]}}),
        json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": [{"type": "text", "text": result}], "is_error": is_error}]}}),
    ]
}

#[test]
fn a_created_or_edited_todo_shows_in_the_chats_items_as_a_card_naming_the_item() {
    let long = "d".repeat(6000);
    let created = json!({"todo": {"id": 4, "name": "fix the login page", "description": "", "created_at": 1, "updated_at": 1, "version": 1}});
    let edited = json!({"todo": {"id": 4, "name": "fix the login loop", "description": long, "created_at": 1, "updated_at": 2, "version": 2}});
    let listed = json!({"todos": [created["todo"]]});
    let mut reply = Vec::new();
    reply.extend(tool_turn(
        "t1",
        "create_todo",
        json!({"name": "fix the login page"}),
        &created.to_string(),
        false,
    ));
    reply.extend(tool_turn(
        "t2",
        "edit_todo",
        json!({"id": 4, "version": 1, "name": "fix the login loop"}),
        &edited.to_string(),
        false,
    ));
    reply.extend(tool_turn(
        "t3",
        "list_todos",
        json!({}),
        &listed.to_string(),
        false,
    ));
    reply.extend(tool_turn(
        "t4",
        "create_todo",
        json!({"name": "n"}),
        "the name is longer than 200 characters",
        true,
    ));
    reply
        .push(json!({"type": "result", "subtype": "success", "is_error": false, "result": "done"}));
    let s = with_reply(setup("card"), &reply);
    git_repo(&s.scan, "alpha");
    let chat = create_chat(&s, "alpha");

    let read = say(&s, "alpha", &chat, "note the login bug");

    let tools: Vec<&Value> = read["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["type"] == "tool")
        .collect();
    assert_eq!(tools.len(), 4, "{read}");
    assert_eq!(
        tools[0]["todo"],
        json!({"id": 4, "name": "fix the login page"}),
        "{}",
        tools[0]
    );
    assert_eq!(
        tools[1]["todo"],
        json!({"id": 4, "name": "fix the login loop"}),
        "the long result is cut but its item is still named: {}",
        tools[1]
    );
    assert!(tools[2].get("todo").is_none(), "{}", tools[2]);
    assert!(tools[3].get("todo").is_none(), "{}", tools[3]);
}

#[test]
fn with_remote_actions_off_all_three_writes_are_refused_and_nothing_changes() {
    let s = setup("actions-off");
    git_repo(&s.scan, "alpha");
    let chat = create_chat(&s, "alpha");
    let item = web_todo(&s, "fix the login page", "It loops.");
    let id = item["id"].as_i64().unwrap();
    std::fs::write(s.roots.config_file(), settings(false)).unwrap();
    let before = todos(&s);

    let answers = session(
        &s,
        &chat,
        &[
            call("create_todo", json!({"name": "another idea"})),
            call(
                "edit_todo",
                json!({"id": id, "version": 1, "name": "renamed"}),
            ),
            call("draft_from_todo", json!({"id": id, "version": 1})),
        ],
    );

    for answer in &answers {
        let why = tool_error(answer);
        assert!(why.contains("Remote actions are off"), "{why}");
    }
    assert_eq!(todos(&s), before, "the list is as it was");
    let features = web(&s, "/api/projects/alpha/features");
    assert!(
        features["features"]
            .as_array()
            .is_none_or(|features| features.is_empty()),
        "{features}"
    );
}
