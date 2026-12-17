//! Ask orq's proposal card for a draft shows "Quick fix" when the drafter judged the draft one, and the draft's
//! ledger kind, in headless Chromium; a draft that is not a quick fix shows neither "Quick fix" nor a flag.

use crate::web_ask_orq_tab::FAKE;
use crate::web_chromium;

use serde_json::{json, Value};

const CHAT: &str = "chat-aaaaaaaaaaaaaaaaaa";
const CHAT_PATH: &str = "/api/projects/alpha/chats/chat-aaaaaaaaaaaaaaaaaa";

fn reply(body: Value) -> Value {
    json!({"status": 200, "body": body})
}

fn route(method: &str, path: &str, replies: Vec<Value>) -> Value {
    json!({"method": method, "path": path, "replies": replies})
}

/// The routes the Ask orq panel needs, the chat answering with `items`.
fn routes(items: Vec<Value>) -> Vec<Value> {
    let project = json!({"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "max_active_runs": null, "start_blocked": null, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24});
    let settings = json!({"settings": {"implementer": null, "reviewer": null, "ask_orq_agent": {"harness": "claude", "model": "claude-opus-5-5", "effort": null}, "models": [], "remote_actions": true, "version": "v-1"}});
    let chat = json!({"id": CHAT, "title": "Draft a fix", "session_id": null, "model": "claude-opus-5-5", "effort": null, "context": {"kind": "project"}, "created_at": "2026-11-25T10:00:00Z", "last_message_at": "2026-11-25T10:05:00Z", "running": false});
    vec![
        route(
            "GET",
            "/api/projects",
            vec![reply(json!({"projects": [project]}))],
        ),
        route("GET", "/api/settings", vec![reply(settings)]),
        route(
            "GET",
            "/api/projects/alpha/chats",
            vec![reply(json!({"chats": [chat.clone()]}))],
        ),
        route(
            "GET",
            &format!("{CHAT_PATH}/stream"),
            vec![
                json!({"status": 200, "hold": true, "stream": [{"after": 0, "text": ": connected\n\n"}]}),
            ],
        ),
        route(
            "GET",
            CHAT_PATH,
            vec![reply(
                json!({"chat": chat, "items": items, "rules": [], "running": false}),
            )],
        ),
        route(
            "GET",
            "/api/projects/alpha/runs?limit=20",
            vec![reply(json!({"runs": []}))],
        ),
        route(
            "GET",
            "/api/projects/alpha/features",
            vec![reply(json!({"features": []}))],
        ),
    ]
}

/// The text of the chat's proposal card, with the chat holding a draft proposal given `extra` fields.
fn card_text(extra: Value) -> Option<String> {
    let chromium = web_chromium::binary()?;
    let mut proposal = json!({"type": "proposal", "id": "proposal-1", "kind": "draft", "tool": "propose_draft", "state": "waiting",
        "summary": "Add draft ci-cache-key to the ledger", "name": "ci-cache-key",
        "description": "## Problem\n\nThe cache key is wrong.", "outcome": null});
    proposal
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let init = FAKE.replace(
        "__API__",
        &json!({"routes": routes(vec![
            json!({"type": "user", "turn": 1, "text": "Draft the cache key fix", "state": "done", "reason": null}),
            json!({"type": "assistant", "text": "Here is the draft."}),
            proposal,
        ]), "session": true})
            .to_string()
            .replace("</", "<\\/"),
    );
    let steps = json!([
        {"wait": "[data-ask-item=assistant]", "text": "Here is the draft."},
        {"wait": "[data-ask-proposal]"},
        {"wait": "[data-ask-proposal-description]"},
        {"eval": "card", "js": "return document.querySelector('[data-ask-proposal]').textContent;"}
    ]);
    let result = web_chromium::measure_sized(
        &chromium,
        (1280, 800),
        &format!("/projects/alpha/reviews?ask={CHAT}"),
        &[],
        steps,
        &init,
        std::time::Duration::from_secs(60),
    )
    .result;
    assert!(result.get("error").is_none(), "{result}");
    Some(result["evals"]["card"].as_str().unwrap().to_string())
}

#[test]
fn a_draft_proposal_card_shows_quick_fix_when_the_drafter_judged_it_one() {
    let Some(shown) = card_text(json!({"quick_fix": true, "ledger_kind": "chore"})) else {
        return;
    };
    assert!(shown.contains("Quick fix"), "{shown}");
    assert!(shown.contains("Kind: chore"), "{shown}");

    let Some(plain) = card_text(json!({})) else {
        return;
    };
    assert!(!plain.contains("Quick fix"), "{plain}");
}
