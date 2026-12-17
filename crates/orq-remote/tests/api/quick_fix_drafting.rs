//! The drafters decide whether a draft is a quick fix: Draft with orq asks the model for `quick_fix` and stores
//! it (missing means false), its prompt carries the one rule text, and Ask orq's `propose_draft` takes
//! `quick_fix` and `kind`, which an accepted proposal stores.

use crate::web_deps;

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
    agent: PathBuf,
}

fn setup(label: &str) -> Setup {
    let base = web_deps::private_temp_dir(label);
    let roots = StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    std::fs::write(
        roots.config_file(),
        "remote_actions = true\n\n[ask_orq_agent]\nharness = \"claude\"\nmodel = \"opus\"\n",
    )
    .unwrap();
    Setup {
        scan: base.join("code"),
        agent: base.join("fake-claude"),
        base,
        roots,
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

fn provider(s: &Setup) -> StoreProjects {
    let options: std::sync::Arc<orq_remote::projects::AgentOptionsSource> =
        std::sync::Arc::new(|| {
            vec![(
                "claude".to_string(),
                vec![
                    "opus".to_string(),
                    "sonnet".to_string(),
                    "haiku".to_string(),
                ],
            )]
        });
    StoreProjects::new(s.roots.clone(), s.scan.clone())
        .with_plan_agent(s.agent.clone())
        .with_agent_options(options)
}

fn send(s: &Setup, method: &str, path: &str, body: Value) -> (u16, Value) {
    let provider = provider(s);
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let request = Request {
        method,
        path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let body = if body.is_null() {
        Vec::new()
    } else {
        body.to_string().into_bytes()
    };
    let check = |_: &Value| true;
    let confirm: Option<StepUp> = Some(&check as StepUp);
    let r = handle_with_confirm(
        &s.roots,
        &config,
        "server-project",
        "server",
        &request,
        &body,
        &provider,
        confirm,
    );
    (r.status, r.body)
}

/// Makes the fake agent record its arguments (NUL-separated) and print `answer`.
fn answer_with(s: &Setup, answer: &Value) {
    std::fs::write(s.base.join("answer"), answer.to_string()).unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\0' \"$@\" > '{args}'\ncat '{answer}'\n",
        args = s.base.join("args").display(),
        answer = s.base.join("answer").display()
    );
    std::fs::write(&s.agent, script).unwrap();
    std::fs::set_permissions(&s.agent, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// What the fake agent was last started with, as one text.
fn agent_prompt(s: &Setup) -> String {
    let bytes = std::fs::read(s.base.join("args")).unwrap();
    String::from_utf8_lossy(&bytes).replace('\0', "\n")
}

/// Drafts Todo idea `name` with orq, answered with `answer`, and waits for the run to end; the plan.
fn draft_idea(s: &Setup, name: &str, answer: Value) -> Value {
    answer_with(s, &answer);
    let (status, item) = send(
        s,
        "POST",
        "/api/todo",
        json!({"name": name, "description": "an idea"}),
    );
    assert_eq!(status, 200, "{item}");
    let item = &item["todo"];
    let (status, started) = send(
        s,
        "POST",
        &format!("/api/todo/{}/draft-with-claude", item["id"]),
        json!({"project": "alpha", "version": item["version"], "notes": ""}),
    );
    assert_eq!(status, 200, "{started}");
    let run = started["run"].as_str().unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let (status, body) = send(
            s,
            "GET",
            &format!("/api/projects/alpha/runs/{run}/plan"),
            Value::Null,
        );
        assert_eq!(status, 200, "{body}");
        if body["plan"]["state"] != "running" || Instant::now() > deadline {
            return body["plan"].clone();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The web's feature list of project alpha, as the feature named `name` shows in it.
fn listed(s: &Setup, name: &str) -> Value {
    let (status, body) = send(s, "GET", "/api/projects/alpha/features", Value::Null);
    assert_eq!(status, 200, "{body}");
    body["features"]
        .as_array()
        .unwrap()
        .iter()
        .find(|feature| feature["name"] == name)
        .unwrap_or_else(|| panic!("no feature {name}: {body}"))
        .clone()
}

/// One `orq` MCP server session of chat `chat`: the answer to each of `requests`, in order.
fn mcp(s: &Setup, chat: &str, requests: &[Value]) -> Vec<Value> {
    let provider = provider(s);
    let input: String = requests
        .iter()
        .map(|request| format!("{request}\n"))
        .collect();
    let mut output = Vec::new();
    orq_core::ask_orq_tools::serve(&s.roots, &provider, chat, input.as_bytes(), &mut output)
        .unwrap();
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn test_acceptance_drafters_mark_quick_fixes() {
    let s = setup("quick-fix-drafting");
    git_repo(&s.scan, "alpha");

    // Draft with orq: `quick_fix` true is stored as true, a marker without it as false.
    let plan = draft_idea(
        &s,
        "padding",
        json!({"name": "button-padding", "description": "## Problem\n\nToo tight.", "quick_fix": true}),
    );
    assert_eq!(plan["state"], "completed", "{plan}");
    let plan = draft_idea(
        &s,
        "model",
        json!({"name": "new-model", "description": "## Problem\n\nBig."}),
    );
    assert_eq!(plan["state"], "completed", "{plan}");
    assert_eq!(listed(&s, "button-padding")["quick_fix"], true);
    assert_eq!(listed(&s, "new-model")["quick_fix"], false);

    // The prompt carries the rule text and asks for the field.
    let prompt = agent_prompt(&s);
    assert!(
        prompt.contains(orq_core::ask_orq_tools::QUICK_FIX_RULE),
        "the draft prompt has the rule: {prompt}"
    );
    assert!(prompt.contains("\"quick_fix\""), "{prompt}");

    // Ask orq's propose_draft lists `quick_fix` and `kind`.
    let (status, created) = send(&s, "POST", "/api/projects/alpha/chats", json!({}));
    assert_eq!(status, 200, "{created}");
    let chat = created["chat"]["id"].as_str().unwrap().to_string();
    let answers = mcp(
        &s,
        &chat,
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "propose_draft", "arguments": {
                "name": "ci-cache-key", "description": "## Problem\n\nThe cache key is wrong.",
                "quick_fix": true, "kind": "chore"
            }}}),
        ],
    );
    let tools = answers[0]["result"]["tools"].as_array().unwrap();
    let propose = tools
        .iter()
        .find(|tool| tool["name"] == "propose_draft")
        .unwrap();
    let properties = &propose["inputSchema"]["properties"];
    assert_eq!(properties["quick_fix"]["type"], "boolean", "{properties}");
    assert!(
        properties["quick_fix"]["description"]
            .as_str()
            .unwrap()
            .contains(orq_core::ask_orq_tools::QUICK_FIX_RULE),
        "{properties}"
    );
    assert_eq!(
        properties["kind"]["enum"],
        json!(["tdd", "refactor", "chore", "investigate"]),
        "{properties}"
    );

    // An accepted proposal stores both.
    let text = answers[1]["result"]["content"][0]["text"].as_str().unwrap();
    let proposal = serde_json::from_str::<Value>(text).unwrap()["proposal"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = send(
        &s,
        "POST",
        &format!("/api/projects/alpha/chats/{chat}/proposals/{proposal}/confirm"),
        json!({}),
    );
    assert_eq!(status, 200, "{body}");
    let stored = listed(&s, "ci-cache-key");
    assert_eq!(stored["quick_fix"], true, "{stored}");
    assert_eq!(stored["ledger_kind"], "chore", "{stored}");
}

#[test]
fn replacing_a_draft_stores_the_markers_quick_fix_and_clears_it_when_the_marker_has_none() {
    let s = setup("quick-fix-replace");
    let alpha = git_repo(&s.scan, "alpha");
    std::fs::write(
        alpha.join(".tdd-features.json"),
        r#"[{"featureName":"dark-mode","description":"old text","status":"draft"}]"#,
    )
    .unwrap();
    let improve = |answer: Value| {
        answer_with(&s, &answer);
        let (status, started) = send(
            &s,
            "POST",
            "/api/projects/alpha/features/dark-mode/draft-with-claude",
            json!({"notes": ""}),
        );
        assert_eq!(status, 200, "{started}");
        let run = started["run"].as_str().unwrap().to_string();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let (_, body) = send(
                &s,
                "GET",
                &format!("/api/projects/alpha/runs/{run}/plan"),
                Value::Null,
            );
            if body["plan"]["state"] != "running" || Instant::now() > deadline {
                assert_eq!(body["plan"]["state"], "completed", "{body}");
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let (status, body) = send(
            &s,
            "POST",
            &format!("/api/projects/alpha/runs/{run}/plan-replace"),
            json!({}),
        );
        assert_eq!(status, 200, "{body}");
    };

    improve(json!({"name": "dark-mode", "description": "new text", "quick_fix": true}));
    assert_eq!(listed(&s, "dark-mode")["quick_fix"], true);

    improve(json!({"name": "dark-mode", "description": "newer text"}));
    assert_eq!(listed(&s, "dark-mode")["quick_fix"], false);
}

#[test]
fn replacing_a_draft_is_refused_when_only_its_quick_fix_changed_meanwhile() {
    let s = setup("quick-fix-replace-conflict");
    let alpha = git_repo(&s.scan, "alpha");
    std::fs::write(
        alpha.join(".tdd-features.json"),
        r#"[{"featureName":"dark-mode","description":"old text","status":"draft"}]"#,
    )
    .unwrap();
    answer_with(
        &s,
        &json!({"name": "dark-mode", "description": "new text", "quick_fix": false}),
    );
    let (status, started) = send(
        &s,
        "POST",
        "/api/projects/alpha/features/dark-mode/draft-with-claude",
        json!({"notes": ""}),
    );
    assert_eq!(status, 200, "{started}");
    let run = started["run"].as_str().unwrap().to_string();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let (_, body) = send(
            &s,
            "GET",
            &format!("/api/projects/alpha/runs/{run}/plan"),
            Value::Null,
        );
        if body["plan"]["state"] != "running" || Instant::now() > deadline {
            assert_eq!(body["plan"]["state"], "completed", "{body}");
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let changed = r#"[{"featureName":"dark-mode","description":"old text","status":"draft","quickFix":true}]"#;
    std::fs::write(alpha.join(".tdd-features.json"), changed).unwrap();

    let (status, body) = send(
        &s,
        "POST",
        &format!("/api/projects/alpha/runs/{run}/plan-replace"),
        json!({}),
    );

    assert_eq!(status, 409, "{body}");
    assert_eq!(
        std::fs::read_to_string(alpha.join(".tdd-features.json")).unwrap(),
        changed,
        "the newer quick-fix choice is kept"
    );
}

#[test]
fn a_plan_prompt_has_the_rule_and_the_field_whatever_the_guidance_and_the_marker_takes_quick_fix() {
    let idea = orq_orchestrator::PlanIdea {
        title: "padding",
        text: "tighten it",
        notes: "",
        current: None,
        design_package: None,
    };

    let prompt = orq_orchestrator::plan_prompt("My own guidance.", &idea);

    assert!(
        prompt.contains(orq_core::ask_orq_tools::QUICK_FIX_RULE),
        "{prompt}"
    );
    assert!(prompt.contains("\"quick_fix\": true or false"), "{prompt}");
    let marker: orq_orchestrator::PlanMarker =
        serde_json::from_value(json!({"name": "a", "description": "d", "quick_fix": true}))
            .unwrap();
    assert!(marker.quick_fix);
    let without: orq_orchestrator::PlanMarker =
        serde_json::from_value(json!({"name": "a", "description": "d"})).unwrap();
    assert!(!without.quick_fix, "missing means false");
}

#[test]
fn a_draft_proposal_card_carries_quick_fix_and_the_ledger_kind_beside_its_own_kind() {
    let s = setup("quick-fix-proposal-item");
    git_repo(&s.scan, "alpha");
    let (status, created) = send(&s, "POST", "/api/projects/alpha/chats", json!({}));
    assert_eq!(status, 200, "{created}");
    let chat = created["chat"]["id"].as_str().unwrap().to_string();
    mcp(
        &s,
        &chat,
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "propose_draft", "arguments": {
                "name": "ci-cache-key", "description": "## Problem\n\nWrong key.", "quick_fix": true, "kind": "chore"
            }}}),
        ],
    );

    let (status, shown) = send(
        &s,
        "GET",
        &format!("/api/projects/alpha/chats/{chat}"),
        Value::Null,
    );
    assert_eq!(status, 200, "{shown}");
    let card = shown["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "proposal")
        .unwrap_or_else(|| panic!("no proposal card: {shown}"));
    assert_eq!(card["kind"], "draft", "{card}");
    assert_eq!(card["quick_fix"], true, "{card}");
    assert_eq!(card["ledger_kind"], "chore", "{card}");
}

#[test]
fn propose_draft_schema_lists_quick_fix_with_the_rule_and_the_kinds() {
    let s = setup("quick-fix-propose-schema");
    let answers = mcp(
        &s,
        "no-chat",
        &[json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})],
    );
    let tools = answers[0]["result"]["tools"].as_array().unwrap();
    let propose = tools
        .iter()
        .find(|tool| tool["name"] == "propose_draft")
        .unwrap();
    let properties = &propose["inputSchema"]["properties"];
    assert_eq!(properties["quick_fix"]["type"], "boolean", "{properties}");
    assert!(
        properties["quick_fix"]["description"]
            .as_str()
            .unwrap()
            .contains(orq_core::ask_orq_tools::QUICK_FIX_RULE),
        "{properties}"
    );
    assert_eq!(
        properties["kind"]["enum"],
        json!(["tdd", "refactor", "chore", "investigate"]),
        "{properties}"
    );
}

#[test]
fn propose_draft_refuses_a_quick_fix_that_is_not_a_flag_and_a_kind_that_is_not_one() {
    let s = setup("quick-fix-propose-refused");
    git_repo(&s.scan, "alpha");
    let (status, created) = send(&s, "POST", "/api/projects/alpha/chats", json!({}));
    assert_eq!(status, 200, "{created}");
    let chat = created["chat"]["id"].as_str().unwrap().to_string();
    let call = |id: u64, extra: Value| {
        let mut arguments =
            json!({"name": "ci-cache-key", "description": "## Problem\n\nWrong key."});
        arguments
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "propose_draft", "arguments": arguments}})
    };

    let answers = mcp(
        &s,
        &chat,
        &[
            call(1, json!({"quick_fix": "yes"})),
            call(2, json!({"kind": "huge"})),
        ],
    );

    assert_eq!(answers[0]["result"]["isError"], true, "{}", answers[0]);
    assert!(
        answers[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("quick_fix must be true or false"),
        "{}",
        answers[0]
    );
    assert_eq!(answers[1]["result"]["isError"], true, "{}", answers[1]);
    assert!(
        answers[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("tdd, refactor, chore or investigate"),
        "{}",
        answers[1]
    );
}
