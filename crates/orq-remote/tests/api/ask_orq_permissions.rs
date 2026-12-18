//! What an Ask orq chat may do: only the `orq` server's typed tools, with the deny rules kept as a second guard.
//! There is no shell to allow commands in, so a chat has no rules of its own: the allow-rule endpoints are gone,
//! rules stored for an older chat are ignored and deleted on its next turn, and a refused call only says it was
//! refused. The agent here is a fake `claude` that records its argv and a copy of the settings file it was given,
//! and prints canned stream-json.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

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

const AGENT: &str =
    "remote_actions = true\n\n[ask_orq_agent]\nharness = \"claude\"\nmodel = \"opus\"\n";

/// A reply that only says something.
fn quiet_reply() -> String {
    [
        json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "ok"}]}}),
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "ok"}),
    ]
    .iter()
    .map(|line| format!("{line}\n"))
    .collect()
}

fn setup(label: &str) -> Setup {
    let base = orq_test_support::process_temp_dir().join(format!("ask-orq-permissions-{label}"));
    let _ = std::fs::remove_dir_all(&base);
    let roots = StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    std::fs::write(roots.config_file(), AGENT).unwrap();
    std::fs::write(base.join("reply.jsonl"), quiet_reply()).unwrap();
    let agent = base.join("fake-claude");
    // Each call records into a folder of its own, named so the calls sort in the order they started, with a copy
    // of the settings file as it was when the turn started.
    let script = format!(
        "#!/bin/sh\nd='{calls}'/$(date +%s%N)-$$\nmkdir -p \"$d\"\nprintf '%s\\0' \"$@\" > \"$d/args\"\nprev=''\nfor a in \"$@\"; do if [ \"$prev\" = '--settings' ]; then cp \"$a\" \"$d/settings.json\"; fi; prev=\"$a\"; done\ncat > /dev/null\ncat '{reply}'\n",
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

/// Sends a request as a passkey session whose confirmation passes only for the assertion `"yes"`.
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
    let check = |assertion: &Value| assertion == "yes";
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

fn create_chat(s: &Setup) -> String {
    let (status, created) = send(s, "POST", "/api/projects/alpha/chats", json!({}));
    assert_eq!(status, 200, "{created}");
    created["chat"]["id"].as_str().unwrap().to_string()
}

/// The rules stored for chat `chat` in orq.db, as (rule, scope).
fn stored_rules(s: &Setup, chat: &str) -> Vec<(String, String)> {
    let conn = rusqlite::Connection::open(s.roots.database()).unwrap();
    let mut statement = conn
        .prepare("SELECT rule, scope FROM ask_orq_rules WHERE chat_id = ?1 ORDER BY rowid")
        .unwrap();
    statement
        .query_map([chat], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
}

/// Audit lines of the chat's rule actions.
fn rule_audit_lines(s: &Setup) -> Vec<Value> {
    std::fs::read_to_string(s.roots.state.join("remote-actions.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|line| {
            matches!(
                line["action"].as_str(),
                Some("chat.allow" | "chat.disallow")
            )
        })
        .collect()
}

#[test]
fn the_allow_rule_and_remove_rule_endpoints_answer_404_and_store_nothing() {
    let s = setup("no-endpoints");
    git_repo(&s.scan, "alpha");
    let chat = create_chat(&s);
    let allow = format!("/api/projects/alpha/chats/{chat}/allow");

    for scope in ["once", "chat"] {
        let (status, body) = send(
            &s,
            "POST",
            &allow,
            json!({"rule": "Bash(orq queue add:*)", "scope": scope, "assertion": "yes"}),
        );
        assert_eq!(status, 404, "{scope}: {body}");
    }
    let (status, body) = send(
        &s,
        "DELETE",
        &allow,
        json!({"rule": "Bash(orq queue add:*)"}),
    );
    assert_eq!(status, 404, "{body}");

    assert_eq!(stored_rules(&s, &chat), []);
    assert_eq!(rule_audit_lines(&s), Vec::<Value>::new());
}

/// The tools a chat may use by itself: the `orq` server's read tools, its Todo writes and its proposals (which
/// change nothing until a person confirms them), its suggested chips (which propose nothing until tapped), and
/// nothing else.
const DEFAULTS: [&str; 29] = [
    "mcp__orq__list_runs",
    "mcp__orq__get_run",
    "mcp__orq__explain_run",
    "mcp__orq__run_setup",
    "mcp__orq__server_status",
    "mcp__orq__list_review_findings",
    "mcp__orq__storage_status",
    "mcp__orq__mcp_versions",
    "mcp__orq__queue_list",
    "mcp__orq__list_features",
    "mcp__orq__get_feature",
    "mcp__orq__reviews_waiting",
    "mcp__orq__list_todos",
    "mcp__orq__create_todo",
    "mcp__orq__edit_todo",
    "mcp__orq__draft_from_todo",
    "mcp__orq__propose_run_resume",
    "mcp__orq__propose_queue_add",
    "mcp__orq__propose_run_stop",
    "mcp__orq__propose_queue_remove",
    "mcp__orq__propose_queue_pause",
    "mcp__orq__propose_queue_resume",
    "mcp__orq__propose_draft",
    "mcp__orq__propose_approve",
    "mcp__orq__propose_ledger_remove",
    "mcp__orq__propose_worktree_remove",
    "mcp__orq__propose_worktree_clean",
    "mcp__orq__propose_mcp_sync",
    "mcp__orq__suggest_actions",
];

/// The rules always denied, a second guard behind the tools a chat has at all.
fn denies(s: &Setup) -> Vec<String> {
    let token = RemoteConfig::token_path(&s.roots);
    let passkeys = orq_core::passkey_store::PasskeyStore::path(&s.roots);
    vec![
        "Bash(git push:*)".to_string(),
        "Bash(cargo publish:*)".to_string(),
        "Bash(npm publish:*)".to_string(),
        "Bash(rm -rf:*)".to_string(),
        "Bash(orq serve:*)".to_string(),
        "Bash(sudo:*)".to_string(),
        format!("Read(/{})", token.display()),
        format!("Read(/{})", passkeys.display()),
        "Read(~/.claude/.credentials.json)".to_string(),
        "Read(**/.env)".to_string(),
        "Read(**/.env.*)".to_string(),
    ]
}

fn wait_for(what: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !what() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn read_chat(s: &Setup, chat: &str) -> Value {
    let (status, body) = send(
        s,
        "GET",
        &format!("/api/projects/alpha/chats/{chat}"),
        Value::Null,
    );
    assert_eq!(status, 200, "{body}");
    body
}

/// Sends `text` and waits for its turn to end.
fn say(s: &Setup, chat: &str, text: &str) {
    let (status, body) = send(
        s,
        "POST",
        &format!("/api/projects/alpha/chats/{chat}/messages"),
        json!({"text": text}),
    );
    assert_eq!(status, 202, "{body}");
    wait_for(|| read_chat(s, chat)["running"] == false);
}

/// Each call of the fake agent so far, oldest first: its argv and the settings file it was given.
fn calls(s: &Setup) -> Vec<(Vec<String>, Value)> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(s.base.join("calls"))
        .map(|entries| entries.map(|entry| entry.unwrap().path()).collect())
        .unwrap_or_default();
    dirs.sort();
    dirs.iter()
        .map(|dir| {
            let args = std::fs::read(dir.join("args")).unwrap_or_default();
            let args = args
                .split(|b| *b == 0)
                .filter(|part| !part.is_empty())
                .map(|part| String::from_utf8_lossy(part).into_owned())
                .collect();
            let settings = std::fs::read_to_string(dir.join("settings.json"))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or(Value::Null);
            (args, settings)
        })
        .collect()
}

/// The settings file each call of the fake agent so far was given, oldest first.
fn settings_per_turn(s: &Setup) -> Vec<Value> {
    calls(s).into_iter().map(|(_, settings)| settings).collect()
}

fn value_after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter()
        .position(|arg| arg == flag)
        .and_then(|at| args.get(at + 1))
        .map(String::as_str)
}

#[test]
fn the_settings_file_holds_exactly_the_defaults_and_denies_in_dont_ask_mode_and_is_passed_with_settings(
) {
    let s = setup("defaults");
    let alpha = git_repo(&s.scan, "alpha");
    let chat = create_chat(&s);

    say(&s, &chat, "what is in the queue?");

    let calls = calls(&s);
    let (args, settings) = &calls[0];
    assert_eq!(
        value_after(args, "--settings").map(PathBuf::from),
        Some(
            s.roots
                .state
                .join("chats")
                .join(&chat)
                .join("settings.json")
        ),
        "{args:?}"
    );
    assert_eq!(value_after(args, "--permission-mode"), Some("dontAsk"));
    assert_eq!(
        settings["permissions"]["defaultMode"], "dontAsk",
        "{settings}"
    );
    assert_eq!(strings(&settings["permissions"]["allow"]), DEFAULTS);
    assert_eq!(strings(&settings["permissions"]["deny"]), denies(&s));
    // The tools a chat has at all: the `orq` server's, each only as its rules allow.
    assert_eq!(
        value_after(args, "--tools").map(str::to_string),
        Some(DEFAULTS.join(",")),
        "{args:?}"
    );
    // The project's own settings are not changed.
    assert!(!alpha.join(".claude").exists());
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap_or_else(|| panic!("a list: {value}"))
        .iter()
        .map(|rule| rule.as_str().unwrap().to_string())
        .collect()
}

/// Stores rules for chat `chat` the way an older orq allowed them.
fn store_old_rules(s: &Setup, chat: &str, rules: &[(&str, &str)]) {
    let conn = rusqlite::Connection::open(s.roots.database()).unwrap();
    for (rule, scope) in rules {
        conn.execute(
            "INSERT INTO ask_orq_rules (chat_id, rule, scope, created_at) VALUES (?1, ?2, ?3, 1)",
            rusqlite::params![chat, rule, scope],
        )
        .unwrap();
    }
}

#[test]
fn rules_stored_for_an_old_chat_are_ignored_and_deleted_on_its_next_turn() {
    let s = setup("old-rules");
    let alpha = git_repo(&s.scan, "alpha");
    let chat = create_chat(&s);
    say(&s, &chat, "what is in the queue?");
    let ledger = format!("Edit(/{})", alpha.join(".tdd-features.json").display());
    store_old_rules(
        &s,
        &chat,
        &[
            ("Bash(orq queue add:*)", "chat"),
            ("Bash(cargo test:*)", "once"),
            (ledger.as_str(), "chat"),
        ],
    );
    let other = create_chat(&s);
    store_old_rules(&s, &other, &[("Bash(orq queue add:*)", "chat")]);

    say(&s, &chat, "and now?");

    let settings = settings_per_turn(&s);
    assert_eq!(settings.len(), 2, "{settings:?}");
    let last = &settings[1];
    assert_eq!(strings(&last["permissions"]["allow"]), DEFAULTS, "{last}");
    assert_eq!(strings(&last["permissions"]["deny"]), denies(&s), "{last}");
    assert_eq!(stored_rules(&s, &chat), []);
    // Another chat's rules wait for that chat's own next turn.
    assert_eq!(
        stored_rules(&s, &other),
        [("Bash(orq queue add:*)".to_string(), "chat".to_string())]
    );
}

/// An older orq also wrote a chat's allowed rules into its settings file: the next turn passes the agent a file
/// rewritten to the defaults and denies alone, whatever the old file allowed or left out.
#[test]
fn an_old_chats_settings_file_with_allowed_rules_is_rewritten_to_the_defaults_on_its_next_turn() {
    let s = setup("old-settings");
    let alpha = git_repo(&s.scan, "alpha");
    let chat = create_chat(&s);
    let ledger = format!("Edit(/{})", alpha.join(".tdd-features.json").display());
    store_old_rules(
        &s,
        &chat,
        &[("Bash(orq queue add:*)", "chat"), (ledger.as_str(), "chat")],
    );
    let mut allow: Vec<String> = DEFAULTS.iter().map(|tool| tool.to_string()).collect();
    allow.extend(["Bash(orq queue add:*)".to_string(), ledger.clone()]);
    let old = json!({
        "permissions": {
            "defaultMode": "acceptEdits",
            "allow": allow,
            "deny": ["Bash(git push:*)"],
        }
    });
    let file = s
        .roots
        .state
        .join("chats")
        .join(&chat)
        .join("settings.json");
    std::fs::write(&file, old.to_string()).unwrap();

    say(&s, &chat, "add it to the queue");

    let settings = settings_per_turn(&s);
    assert_eq!(settings.len(), 1, "{settings:?}");
    let given = &settings[0];
    assert_eq!(given["permissions"]["defaultMode"], "dontAsk", "{given}");
    assert_eq!(strings(&given["permissions"]["allow"]), DEFAULTS, "{given}");
    assert_eq!(
        strings(&given["permissions"]["deny"]),
        denies(&s),
        "{given}"
    );
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(&kept, given, "the file on disk is the one the agent got");
    assert_eq!(stored_rules(&s, &chat), []);
}

fn web_file(relative: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|why| panic!("{}: {why}", path.display()))
}

#[test]
fn a_refused_call_in_the_web_shows_its_refusal_text_and_no_allow_buttons() {
    // The page's source, whichever of its files holds AskRefused: it runs to the next function or its file's end.
    // Read without its exports, so the function before the next one ends there whether or not that one is exported.
    let source = orq_test_support::web_source_without_exports();
    let start = source
        .find("function AskRefused(")
        .expect("AskRefused in the web source");
    let end = ["\nfunction ", "\n// file: "]
        .iter()
        .filter_map(|stop| source[start + 1..].find(stop))
        .min()
        .map_or(source.len(), |at| start + 1 + at);
    let refused = &source[start..end];
    assert!(refused.contains("data-ask-refused"), "{refused}");
    assert!(
        refused.contains("item.result"),
        "it shows the refusal text: {refused}"
    );
    for gone in [
        "data-ask-allow",
        "data-ask-retry",
        "Allow once",
        "Allow for this chat",
        "actions.allow",
    ] {
        assert!(!refused.contains(gone), "AskRefused still has {gone}");
    }
    // Nothing in the page or its built bundle allows or removes a chat's rule any more.
    let bundle = web_file("web/app.react.js");
    for (name, text) in [("the web source", &source), ("app.react.js", &bundle)] {
        for gone in [
            "data-ask-allow",
            "data-ask-remove-rule",
            "data-ask-rules",
            "Allow for this chat",
            "\"chat.allow\"",
            "\"/allow\"",
        ] {
            assert!(!text.contains(gone), "{name} still has {gone}");
        }
    }
}

const REFUSAL: &str =
    "Permission to use Bash has been denied because Claude Code is running in don't ask mode.";

/// A reply whose one call, `orq queue add feat-x`, was refused.
fn refused_reply() -> String {
    [
        json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "orq queue add feat-x"}}]}}),
        json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t1", "content": REFUSAL, "is_error": true}]}}),
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "I was not allowed", "permission_denials": [{"tool_name": "Bash", "tool_use_id": "t1", "tool_input": {"command": "orq queue add feat-x"}}]}),
    ]
    .iter()
    .map(|line| format!("{line}\n"))
    .collect()
}

#[test]
fn an_old_chat_with_stored_rules_still_opens_and_reads_back_its_items_and_lists_no_rules() {
    let s = setup("old-read");
    git_repo(&s.scan, "alpha");
    let chat = create_chat(&s);
    std::fs::write(s.base.join("reply.jsonl"), refused_reply()).unwrap();
    say(&s, &chat, "queue feat-x");
    store_old_rules(&s, &chat, &[("Bash(orq queue add:*)", "chat")]);

    let read = read_chat(&s, &chat);

    let items = read["items"].as_array().unwrap();
    assert_eq!(items[0]["type"], "user", "{read}");
    assert_eq!(items[0]["text"], "queue feat-x", "{read}");
    let refused: Vec<&Value> = items
        .iter()
        .filter(|item| item["type"] == "tool" && item["status"] == "refused")
        .collect();
    assert_eq!(refused.len(), 1, "{read}");
    assert_eq!(refused[0]["input"], "orq queue add feat-x");
    assert_eq!(refused[0]["result"], REFUSAL);
    assert!(
        read.get("rules").is_none(),
        "a chat lists no rules of its own: {read}"
    );
    assert_eq!(read["chat"]["id"], chat.as_str());
}
