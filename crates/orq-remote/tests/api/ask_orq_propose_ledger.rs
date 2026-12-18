//! Ask orq's ledger proposals: the `orq` MCP server (`orq ask-tools --chat <id>`) proposes a new draft, approving
//! drafts (and queueing them) or removing a ledger entry, but changes nothing itself. Each proposal is checked
//! when made and shown on the chat as a card; the ledger changes only when the person confirms it.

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
    let base = orq_test_support::process_temp_dir().join(format!("ask-orq-propose-ledger-{label}"));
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

/// A request from a passkey session whose step-up check passes, as the web sends it.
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
    let check = |_: &Value| true;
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

/// The chat's proposal items.
fn proposals(s: &Setup, chat: &str) -> Vec<Value> {
    web(s, &format!("/api/projects/alpha/chats/{chat}"))["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["type"] == "proposal")
        .cloned()
        .collect()
}

/// Proposes `tool` with `arguments` from chat `chat`; the proposal's id.
fn propose(s: &Setup, chat: &str, tool: &str, arguments: Value) -> String {
    let answers = session(s, chat, &[call(tool, arguments)]);
    tool_value(&answers[0])["proposal"]
        .as_str()
        .expect("a proposal id")
        .to_string()
}

/// Confirms proposal `id` of chat `chat` as the person would; the web's answer.
fn confirm(s: &Setup, chat: &str, id: &str) -> (u16, Value) {
    send(
        s,
        "POST",
        &format!("/api/projects/alpha/chats/{chat}/proposals/{id}/confirm"),
        json!({}),
    )
}

/// Project `repo`'s ledger as it is on disk.
fn ledger(repo: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(repo.join(".tdd-features.json")).unwrap()).unwrap()
}

/// Writes project `repo`'s ledger: each feature's name and status.
fn write_ledger(repo: &Path, features: &[(&str, &str)]) {
    let ledger: Vec<Value> = features
        .iter()
        .map(|(name, status)| {
            json!({"featureName": name, "description": format!("{name} does a thing"), "dependsOn": [], "status": status})
        })
        .collect();
    std::fs::write(
        repo.join(".tdd-features.json"),
        serde_json::to_string_pretty(&Value::Array(ledger)).unwrap() + "\n",
    )
    .unwrap();
}

/// The ledger entry named `name`.
fn entry<'a>(ledger: &'a Value, name: &str) -> &'a Value {
    ledger
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["featureName"] == name)
        .unwrap_or_else(|| panic!("the ledger has no {name}: {ledger}"))
}

const DESCRIPTION: &str =
    "## Problem\nThe export is slow.\n\n## Behaviour\n1. Stream the rows.\n2. Keep the old header.";

#[test]
fn propose_draft_adds_nothing_until_confirmed_and_then_a_draft_with_the_given_fields() {
    let s = setup("draft");
    let alpha = git_repo(&s.scan, "alpha");
    write_ledger(&alpha, &[("base", "completed")]);
    let before = std::fs::read(alpha.join(".tdd-features.json")).unwrap();
    let chat = create_chat(&s);

    let id = propose(
        &s,
        &chat,
        "propose_draft",
        json!({
            "name": "stream-export",
            "description": DESCRIPTION,
            "dependsOn": ["base"],
            "targetFiles": ["src/export.rs"],
            "testFile": "tests/export.rs",
            "parallelizable": true,
        }),
    );

    assert_eq!(
        std::fs::read(alpha.join(".tdd-features.json")).unwrap(),
        before,
        "nothing is written until the person confirms"
    );
    let shown = proposals(&s, &chat);
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0]["kind"], "draft", "{shown:?}");
    assert_eq!(shown[0]["state"], "waiting");
    assert_eq!(
        shown[0]["description"], DESCRIPTION,
        "the card has the full description to read before confirming"
    );

    let (status, body) = confirm(&s, &chat, &id);
    assert_eq!(status, 200, "{body}");
    assert_eq!(proposals(&s, &chat)[0]["state"], "done");
    let ledger = ledger(&alpha);
    let draft = entry(&ledger, "stream-export");
    assert_eq!(draft["status"], "draft", "{draft}");
    assert_eq!(draft["description"], DESCRIPTION, "{draft}");
    assert_eq!(draft["dependsOn"], json!(["base"]), "{draft}");
    assert_eq!(draft["targetFiles"], json!(["src/export.rs"]), "{draft}");
    assert_eq!(draft["testFile"], "tests/export.rs", "{draft}");
    assert_eq!(draft["parallelizable"], true, "{draft}");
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
fn propose_draft_with_a_taken_or_malformed_name_is_refused_when_proposed() {
    let s = setup("draft-refused");
    let alpha = git_repo(&s.scan, "alpha");
    write_ledger(&alpha, &[("stream-export", "pending")]);
    let chat = create_chat(&s);

    let answers = session(
        &s,
        &chat,
        &[
            call(
                "propose_draft",
                json!({"name": "stream-export", "description": DESCRIPTION}),
            ),
            call(
                "propose_draft",
                json!({"name": "stream export", "description": DESCRIPTION}),
            ),
        ],
    );

    assert_eq!(
        tool_error(&answers[0]),
        "this project already has a feature named stream-export"
    );
    assert!(
        tool_error(&answers[1]).contains("position 7 is not allowed in a feature name"),
        "{:?}",
        answers[1]
    );
    assert!(
        proposals(&s, &chat).is_empty(),
        "nothing is stored for a refused proposal"
    );
}

/// Records run `run` of feature `feature` in project `repo`, started and not ended: an active run.
fn add_active_run(s: &Setup, repo: &Path, run: &str, feature: &str) {
    let project = orq_git::project_id(&orq_git::resolve_project(repo).unwrap());
    let store = RunStore::new(&s.roots.state);
    store
        .create(&RunRecord {
            run_id: run.into(),
            project_id: project.clone(),
            feature_id: feature.into(),
            remote: String::new(),
            provider: String::new(),
            target_branch: "main".into(),
            base_sha: "a".repeat(40),
            branch: format!("orq/{run}"),
            worktree: repo.join(".claude/worktrees").join(run),
            repository: String::new(),
            profiles: Default::default(),
            delivery: Default::default(),
        })
        .unwrap();
    store
        .append_event(&Event {
            schema_version: 1,
            event_id: format!("{run}-0"),
            run_id: run.into(),
            project_id: project,
            feature_id: feature.into(),
            kind: "run.started".into(),
            stage: None,
            attempt: 1,
            occurred_at: "2026-11-01T10:00:00Z".into(),
            payload: json!({}),
        })
        .unwrap();
}

#[test]
fn propose_ledger_remove_of_a_completed_entry_or_one_in_an_active_run_is_refused_when_proposed() {
    let s = setup("remove-refused");
    let alpha = git_repo(&s.scan, "alpha");
    write_ledger(&alpha, &[("shipped", "completed"), ("busy", "in_progress")]);
    add_active_run(&s, &alpha, "r-busy", "busy");
    let before = std::fs::read(alpha.join(".tdd-features.json")).unwrap();
    let chat = create_chat(&s);

    let answers = session(
        &s,
        &chat,
        &[
            call("propose_ledger_remove", json!({"feature": "shipped"})),
            call("propose_ledger_remove", json!({"feature": "busy"})),
        ],
    );

    assert_eq!(
        tool_error(&answers[0]),
        "shipped is completed; a completed entry is not removed"
    );
    assert_eq!(
        tool_error(&answers[1]),
        "busy is in active run r-busy; it is not removed while the run is on"
    );
    assert!(proposals(&s, &chat).is_empty());
    assert_eq!(
        std::fs::read(alpha.join(".tdd-features.json")).unwrap(),
        before
    );
}

#[test]
fn propose_ledger_remove_of_a_draft_removes_it_once_confirmed_after_saving_the_backup_the_card_names(
) {
    let s = setup("remove");
    let alpha = git_repo(&s.scan, "alpha");
    write_ledger(&alpha, &[("keep", "pending"), ("stale", "draft")]);
    let before = std::fs::read(alpha.join(".tdd-features.json")).unwrap();
    let chat = create_chat(&s);

    let id = propose(
        &s,
        &chat,
        "propose_ledger_remove",
        json!({"feature": "stale"}),
    );

    assert_eq!(
        std::fs::read(alpha.join(".tdd-features.json")).unwrap(),
        before,
        "nothing is removed until the person confirms"
    );
    let shown = &proposals(&s, &chat)[0];
    assert_eq!(shown["kind"], "ledger_remove", "{shown}");
    assert_eq!(shown["feature"], "stale", "{shown}");
    let backup = PathBuf::from(shown["backup"].as_str().expect("the card names the backup"));
    assert!(
        backup.starts_with(&s.roots.state),
        "under orq's state: {backup:?}"
    );
    assert!(!backup.exists(), "no backup is written before Confirm");

    let (status, body) = confirm(&s, &chat, &id);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["proposal"]["state"], "done", "{body}");
    let names: Vec<Value> = ledger(&alpha)
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["featureName"].clone())
        .collect();
    assert_eq!(names, [json!("keep")]);
    assert_eq!(
        std::fs::read(&backup).expect("the backup file exists"),
        before,
        "the backup is the ledger as it was"
    );
}

#[test]
fn a_run_that_takes_the_entry_after_the_proposal_keeps_it_when_the_removal_is_confirmed() {
    let s = setup("remove-race");
    let alpha = git_repo(&s.scan, "alpha");
    write_ledger(&alpha, &[("keep", "pending"), ("stale", "draft")]);
    let before = std::fs::read(alpha.join(".tdd-features.json")).unwrap();
    let chat = create_chat(&s);
    let id = propose(
        &s,
        &chat,
        "propose_ledger_remove",
        json!({"feature": "stale"}),
    );
    let backup = PathBuf::from(proposals(&s, &chat)[0]["backup"].as_str().unwrap());

    // A run starting on the entry: its feature lock is taken before its run record is written, and the ledger
    // is not touched.
    let project = orq_git::project_id(&orq_git::resolve_project(&alpha).unwrap());
    let store = RunStore::new(&s.roots.state);
    assert_eq!(
        store.claim_lock(&project, "stale", "r-starting").unwrap(),
        orq_orchestrator::Claim::Taken
    );

    let (status, body) = confirm(&s, &chat, &id);
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["proposal"]["state"], "refused", "{body}");
    assert_eq!(
        body["proposal"]["outcome"]["error"],
        "stale is in active run r-starting; it is not removed while the run is on",
        "{body}"
    );
    assert_eq!(
        std::fs::read(alpha.join(".tdd-features.json")).unwrap(),
        before,
        "the entry is kept"
    );
    assert!(
        !backup.exists(),
        "no backup is kept when nothing is removed"
    );
    assert_eq!(
        store.active_run(&project, "stale").unwrap().as_deref(),
        Some("r-starting"),
        "the run keeps its lock"
    );
}

#[test]
fn an_entry_whose_run_lock_cannot_be_read_is_not_removed() {
    let s = setup("remove-unreadable-lock");
    let alpha = git_repo(&s.scan, "alpha");
    write_ledger(&alpha, &[("stale", "draft")]);
    // A lock in its place that cannot be read as one: who holds the entry cannot be told.
    let project = orq_git::project_id(&orq_git::resolve_project(&alpha).unwrap());
    std::fs::create_dir_all(
        s.roots
            .state
            .join("locks")
            .join(&project)
            .join("stale.lock"),
    )
    .unwrap();
    let chat = create_chat(&s);

    let answers = session(
        &s,
        &chat,
        &[call("propose_ledger_remove", json!({"feature": "stale"}))],
    );

    assert_eq!(
        tool_error(&answers[0]),
        "whether stale is in an active run cannot be told; it is not removed"
    );
    assert!(proposals(&s, &chat).is_empty());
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
fn the_card_shows_a_drafts_full_description_and_fields_and_names_a_removals_backup() {
    let card = web_function("AskProposalCard");
    for wanted in [
        // The draft's spec in full, kept as written, to read before confirming.
        "item.description",
        "<pre",
        "data-ask-proposal-description",
        // Its other fields.
        "item.depends_on",
        "item.target_files",
        "item.test_file",
        "item.parallelizable",
        // Where the ledger as it was is kept when an entry is removed.
        "item.backup",
        "data-ask-proposal-backup",
    ] {
        assert!(card.contains(wanted), "the card has {wanted}: {card}");
    }
    let bundle =
        std::fs::read_to_string(format!("{}/web/app.react.js", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    for wanted in ["data-ask-proposal-description", "data-ask-proposal-backup"] {
        assert!(bundle.contains(wanted), "the built bundle has {wanted}");
    }
}

/// The features in the project's queue, in order.
fn queued(s: &Setup) -> Vec<Value> {
    web(s, "/api/projects/alpha/queue")["queue"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["feature"].clone())
        .collect()
}

#[test]
fn propose_approve_with_queue_makes_the_drafts_pending_and_queues_them_in_order_once_confirmed() {
    let s = setup("approve");
    let alpha = git_repo(&s.scan, "alpha");
    write_ledger(&alpha, &[("a-first", "draft"), ("b-second", "draft")]);
    let chat = create_chat(&s);

    let id = propose(
        &s,
        &chat,
        "propose_approve",
        json!({"features": ["b-second", "a-first"], "queue": true}),
    );

    assert_eq!(entry(&ledger(&alpha), "a-first")["status"], "draft");
    assert_eq!(entry(&ledger(&alpha), "b-second")["status"], "draft");
    assert!(queued(&s).is_empty(), "nothing is queued until confirmed");
    let shown = &proposals(&s, &chat)[0];
    assert_eq!(shown["kind"], "approval", "{shown}");
    assert_eq!(shown["features"], json!(["b-second", "a-first"]), "{shown}");
    assert_eq!(shown["queue"], true, "{shown}");

    let (status, body) = confirm(&s, &chat, &id);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["proposal"]["state"], "done", "{body}");
    assert_eq!(entry(&ledger(&alpha), "a-first")["status"], "pending");
    assert_eq!(entry(&ledger(&alpha), "b-second")["status"], "pending");
    assert_eq!(
        queued(&s),
        [json!("b-second"), json!("a-first")],
        "queued in the order given"
    );
}

#[test]
fn an_approval_stored_by_an_older_orq_as_kind_approve_is_still_taken_once_confirmed() {
    let s = setup("approve-legacy-kind");
    let alpha = git_repo(&s.scan, "alpha");
    write_ledger(&alpha, &[("a-first", "draft"), ("b-second", "draft")]);
    let chat = create_chat(&s);
    let id = propose(
        &s,
        &chat,
        "propose_approve",
        json!({"features": ["b-second", "a-first"], "queue": true}),
    );
    // An older orq stored an approval under the kind "approve" and kept no record of the chat tables' migrations;
    // the database is reopened by the next request.
    let conn = rusqlite::Connection::open(s.roots.database()).unwrap();
    let changed = conn
        .execute(
            "UPDATE ask_orq_proposals SET kind = 'approve' WHERE id = ?1",
            [&id],
        )
        .unwrap();
    assert_eq!(changed, 1);
    conn.execute_batch("DROP TABLE ask_orq_migrations").unwrap();
    drop(conn);

    let (status, body) = confirm(&s, &chat, &id);

    assert_eq!(status, 200, "{body}");
    assert_eq!(body["proposal"]["state"], "done", "{body}");
    assert_eq!(entry(&ledger(&alpha), "a-first")["status"], "pending");
    assert_eq!(entry(&ledger(&alpha), "b-second")["status"], "pending");
    assert_eq!(queued(&s), [json!("b-second"), json!("a-first")]);
}

/// Asserts that confirmed proposal `id`'s answer `(status, body)` refused it with an error ending `tail`, that
/// the chat shows it refused, and that it cannot be confirmed again.
fn assert_refused_once(s: &Setup, chat: &str, id: &str, (status, body): (u16, Value), tail: &str) {
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["proposal"]["state"], "refused", "{body}");
    let error = body["proposal"]["outcome"]["error"].as_str().unwrap();
    assert!(error.ends_with(tail), "{error}");
    let shown = proposals(s, chat);
    assert_eq!(shown[0]["state"], "refused", "{shown:?}");
    let (again, body) = confirm(s, chat, id);
    assert_eq!(again, 409, "{body}");
    assert_eq!(
        body["error"], "this proposal is refused; only a waiting one can be confirmed",
        "{body}"
    );
}

#[test]
fn an_approval_whose_later_draft_is_no_longer_one_keeps_the_earlier_and_says_how_far_it_got() {
    let s = setup("approve-partial");
    let alpha = git_repo(&s.scan, "alpha");
    write_ledger(&alpha, &[("a-first", "draft"), ("b-second", "draft")]);
    let chat = create_chat(&s);
    let id = propose(
        &s,
        &chat,
        "propose_approve",
        json!({"features": ["a-first", "b-second"]}),
    );
    // Approved some other way between the proposal and its confirming.
    write_ledger(&alpha, &[("a-first", "draft"), ("b-second", "pending")]);

    let answer = confirm(&s, &chat, &id);

    let error = answer.1["proposal"]["outcome"]["error"].to_string();
    assert!(error.contains("b-second"), "{error}");
    assert_refused_once(&s, &chat, &id, answer, "(after 1 of its 2 steps were done)");
    let after = ledger(&alpha);
    assert_eq!(
        entry(&after, "a-first")["status"],
        "pending",
        "the first stays approved"
    );
    assert_eq!(entry(&after, "b-second")["status"], "pending");
    assert!(queued(&s).is_empty());
}

#[test]
fn an_approval_whose_queueing_is_refused_keeps_the_drafts_approved_and_says_how_far_it_got() {
    let s = setup("approve-queue-refused");
    let alpha = git_repo(&s.scan, "alpha");
    write_ledger(&alpha, &[("a-first", "draft")]);
    let chat = create_chat(&s);
    let id = propose(
        &s,
        &chat,
        "propose_approve",
        json!({"features": ["a-first"], "queue": true}),
    );
    // Queued already, between the proposal and its confirming, while it was briefly approved.
    write_ledger(&alpha, &[("a-first", "pending")]);
    let (status, body) = send(
        &s,
        "POST",
        "/api/projects/alpha/queue",
        json!({"features": ["a-first"]}),
    );
    assert_eq!(status, 200, "{body}");
    write_ledger(&alpha, &[("a-first", "draft")]);

    let answer = confirm(&s, &chat, &id);

    assert_refused_once(
        &s,
        &chat,
        &id,
        answer,
        "those features are queued already (after 1 of its 2 steps were done)",
    );
    assert_eq!(entry(&ledger(&alpha), "a-first")["status"], "pending");
    assert_eq!(queued(&s), [json!("a-first")], "queued once");
}
