//! An Ask orq read tool's card reads like a short page: a one-line summary, then headings, lists and small
//! tables, with sizes in MB or GB, run and feature names linking to their pages, and every value taken from the
//! result shown as text. A "Show raw" toggle shows the JSON; an answer no formatter knows shows as a generic
//! view (keys as labels, nested lists as lists). Run in headless Chromium against a fake API scripted in the page.

use crate::web_ask_orq_tab::FAKE;
use crate::web_chromium;

use serde_json::{json, Value};

const CHAT: &str = "chat-aaaaaaaaaaaaaaaaaa";
const CHAT_PATH: &str = "/api/projects/alpha/chats/chat-aaaaaaaaaaaaaaaaaa";
const RUN: &str = "run-1795000000-1-1";
const OTHER_RUN: &str = "run-1795000000-2-1";

fn reply(body: Value) -> Value {
    json!({"status": 200, "body": body})
}

fn route(method: &str, path: &str, replies: Vec<Value>) -> Value {
    json!({"method": method, "path": path, "replies": replies})
}

fn chat() -> Value {
    json!({"id": CHAT, "title": "Tools", "session_id": null, "model": "claude-opus-5-5", "effort": null, "context": {"kind": "project"}, "created_at": "2026-11-25T10:00:00Z", "last_message_at": "2026-11-25T10:05:00Z", "running": false})
}

/// The card read tool `tool` (shown as `title`) leaves with `result`.
fn card(tool: &str, title: &str, arguments: Value, result: Value) -> Value {
    json!({"type": "tool_card", "tool": tool, "title": title, "arguments": arguments, "result": result})
}

/// A fixture result for each read tool, shaped as orq's tool server gives it.
fn every_read_tool() -> Vec<Value> {
    vec![
        card(
            "list_runs",
            "Runs",
            json!({}),
            json!({"runs": [
                {"run_id": RUN, "feature": "fix-login", "state": "failed", "stage": "gate", "reason": "2 tests failed"},
                {"run_id": OTHER_RUN, "feature": "add-search", "state": "running", "stage": "implement", "reason": null}
            ]}),
        ),
        card(
            "get_run",
            "Run",
            json!({"run": RUN}),
            json!({"run": {"run_id": RUN, "feature": "fix-login", "target_branch": "main", "state": "failed", "stage": "gate", "started_at": "2026-12-01T10:00:00Z", "updated_at": "2026-12-01T11:00:00Z", "delivery": "merge_request", "ending": null, "ending_reason": "2 tests failed"}}),
        ),
        card(
            "explain_run",
            "Explain run",
            json!({"run": RUN}),
            json!({
                "run": {"run_id": RUN, "feature": "fix-login", "state": "failed", "step": "gate", "reason": "the gate's tests failed", "chain": [{"run_id": RUN, "state": "failed", "this_run": true}]},
                "steps": {"steps": [
                    {"step": "implement", "attempt": 1, "outcome": "done", "at": "2026-12-01T10:00:00Z"},
                    {"step": "gate", "attempt": 1, "outcome": "failed", "reason": "2 tests failed", "at": "2026-12-01T10:40:00Z"}
                ], "setup_notes": []},
                "run_tests": {"calls": [{"step": "implement", "attempt": 1, "session": "s-1", "testFile": "-p orq-remote --test web", "regressionScope": null, "passed": 10, "failed": 0, "durationMs": 5000}], "missing": []},
                "reviews": {"rounds": []},
                "gate": {"reason": "2 tests failed", "failing_tests": ["web::login_works"], "failing_tests_more": 0, "log_tail": []}
            }),
        ),
        card(
            "run_setup",
            "Run setup",
            json!({"run": RUN}),
            json!({"runs": [{"run_id": RUN, "mcp_servers": [{"name": "outside-in-tdd", "source": "git", "version": "0.8.1"}], "setup_notes": ["pi was not found"], "closing_run_tests": [{"step": "implement", "regressionScope": "-p orq-remote", "passed": 300, "failed": 0, "durationMs": 60000}], "missing_transcripts": []}], "cut": []}),
        ),
        card(
            "server_status",
            "Server status",
            json!({}),
            json!({"running": "0.86.8", "installed": "0.86.9", "newer_installed": true, "restart_waiting": true, "restart": "a restart is waiting for idle: for the 1 active run below to end", "active_runs": [{"project": "alpha", "run": RUN, "feature": "fix-login", "step": "implement"}]}),
        ),
        card(
            "list_review_findings",
            "Review findings",
            json!({"run": RUN}),
            json!({"run_id": RUN, "rounds": [{"round": 1, "reviewer": "pi", "model": "gpt", "range": "aaa..bbb", "decision": "continue", "recorded_at": "2026-12-01T10:30:00Z", "findings": [
                {"id": "F1", "severity": "high", "category": "bugs", "state": "open", "file": "src/a.rs", "line": 12, "title": "Off by one", "text": "the loop stops early", "suggestion": null, "reason": null},
                {"id": "F2", "severity": "low", "category": "performance", "state": "fixed", "file": "src/b.rs", "line": 3, "title": "Slow loop", "text": "it reads twice", "suggestion": null, "reason": null}
            ]}]}),
        ),
        card(
            "storage_status",
            "Storage",
            json!({}),
            json!({"free_disk_gb": 38.0, "machine_min_free_disk_gb": 20, "projects": [{"id": "alpha", "name": "alpha", "min_free_disk_gb": null}], "worktrees": [
                {"branch": "fix--login", "run": RUN, "ending": "merged", "target": "main", "size": "1.5 GiB", "bytes": 1_610_612_736u64, "merged": true, "commits": 3, "uncommitted": false},
                {"branch": "fix--search", "run": OTHER_RUN, "ending": "failed", "target": "main", "size": "340.0 MiB", "bytes": 356_515_840u64, "merged": false, "commits": 1, "uncommitted": true}
            ], "cut": []}),
        ),
        card(
            "mcp_versions",
            "MCP versions",
            json!({}),
            json!({"projects": [{"project": "alpha", "mcps": [{"name": "outside-in-tdd", "pin": "^0.8", "locked": "0.8.0", "newest": "0.8.2", "pin_accepts_newest": true}], "worktrees": [{"branch": "fix--login", "mcps": [{"name": "outside-in-tdd", "locked": "0.7.9"}]}]}]}),
        ),
        card(
            "queue_list",
            "Queue",
            json!({}),
            json!({"queue": {"paused": null, "entries": [
                {"feature": "fix-login", "state": "running", "run": RUN},
                {"feature": "add-search", "state": "waiting", "run": null}
            ]}}),
        ),
        card(
            "list_features",
            "Features",
            json!({}),
            json!({"features": [
                {"name": "fix-login", "status": "in_progress", "depends_on": [], "description": "Fix the login page"},
                {"name": "add-search", "status": "draft", "depends_on": ["fix-login"], "description": "Add a search box"}
            ]}),
        ),
        card(
            "get_feature",
            "Feature",
            json!({"name": "fix-login"}),
            json!({"feature": {"name": "fix-login", "status": "in_progress", "kind": "tdd", "depends_on": [], "description": "## Problem\nThe **login** page fails.", "testFile": "-p orq-remote --test web", "targetFiles": ["crates/orq-remote/src/login.rs"]}}),
        ),
        card(
            "reviews_waiting",
            "Reviews waiting",
            json!({}),
            json!({"reviews": [{"run_id": RUN, "feature": "fix-login", "status": "open", "url": "https://example.test/mr/1"}]}),
        ),
        card(
            "list_todos",
            "Todos",
            json!({}),
            json!({"todos": [{"id": 1, "name": "Look at the login bug", "description": "", "created_at": "2026-12-01T10:00:00Z", "updated_at": "2026-12-01T10:00:00Z", "version": 1}]}),
        ),
    ]
}

/// What every page needs: the project, the settings, the chat (holding `items`), its stream held open.
fn routes(items: Vec<Value>) -> Vec<Value> {
    let project = json!({"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "max_active_runs": null, "start_blocked": null, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24});
    let settings = json!({"settings": {"implementer": null, "reviewer": null, "ask_orq_agent": {"harness": "claude", "model": "claude-opus-5-5", "effort": null}, "models": [], "remote_actions": true, "version": "v-1"}});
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
            vec![reply(json!({"chats": [chat()]}))],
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
                json!({"chat": chat(), "items": items, "rules": [], "running": false}),
            )],
        ),
    ]
}

/// The chat holding `items` open in the panel at 1280 px, after its first card shows and then `steps`.
fn open(items: Vec<Value>, steps: Vec<Value>) -> Option<Value> {
    let chromium = web_chromium::binary()?;
    let init = FAKE.replace(
        "__API__",
        &json!({"routes": routes(items), "session": true})
            .to_string()
            .replace("</", "<\\/"),
    );
    let mut all = vec![json!({"wait": "[data-ask-tool-card]"})];
    all.extend(steps);
    all.push(json!({"eval": "address", "js": "return location.pathname;"}));
    let result = web_chromium::measure_sized(
        &chromium,
        (1280, 800),
        &format!("/projects/alpha/reviews?ask={CHAT}"),
        &[],
        Value::Array(all),
        &init,
        std::time::Duration::from_secs(60),
    )
    .result;
    assert!(result.get("error").is_none(), "{result}");
    Some(result)
}

fn eval<'a>(result: &'a Value, name: &str) -> &'a Value {
    &result["evals"][name]
}

/// Each card's tool, whether its page is shown, its summary line, how many headings, tables and lists it has,
/// and its text.
const CARDS: &str = "return Array.from(document.querySelectorAll('[data-ask-tool-card]')).map(function (c) { var b = c.querySelector('[data-ask-tool-card-body]'); var s = b && b.querySelector('[data-ask-tool-summary]'); return {tool: c.getAttribute('data-ask-tool-card'), open: b !== null, summary: s ? s.textContent.trim() : null, headings: b ? b.querySelectorAll('h3, h4').length : 0, tables: b ? b.querySelectorAll('table').length : 0, lists: b ? b.querySelectorAll('ul, ol').length : 0, text: b ? b.textContent : ''}; });";

fn cards(result: &Value) -> Vec<Value> {
    eval(result, "cards")
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn card_of<'a>(cards: &'a [Value], tool: &str) -> &'a Value {
    cards
        .iter()
        .find(|card| card["tool"] == tool)
        .unwrap_or_else(|| panic!("no card for {tool}: {cards:?}"))
}

/// The card of `tool` in `every_read_tool`, alone.
fn only(tool: &str) -> Vec<Value> {
    every_read_tool()
        .into_iter()
        .filter(|card| card["tool"] == tool)
        .collect()
}

/// Each row of the tables in the card of `tool`, as its cells' text.
fn table_rows(tool: &str) -> String {
    format!("var c = document.querySelector('[data-ask-tool-card={tool}]'); return Array.from(c.querySelectorAll('table tr')).map(function (r) {{ return Array.from(r.children).map(function (d) {{ return d.textContent.trim(); }}); }});")
}

#[test]
fn card_storage_shows_free_space_then_a_table_of_kept_worktrees_and_the_total_that_could_be_freed()
{
    let Some(result) = open(
        only("storage_status"),
        vec![
            json!({"eval": "cards", "js": CARDS}),
            json!({"eval": "rows", "js": table_rows("storage_status")}),
        ],
    ) else {
        return;
    };
    let shown = cards(&result);
    let storage = card_of(&shown, "storage_status");
    assert_eq!(
        storage["summary"], "38 GB free (machine minimum 20 GB)",
        "{storage}"
    );
    let rows = eval(&result, "rows");
    assert_eq!(
        rows,
        &json!([
            [
                "Branch",
                "Run",
                "Size",
                "Merged",
                "Uncommitted changes",
                "Ended"
            ],
            ["fix--login", RUN, "1.6 GB", "merged", "none", "merged"],
            [
                "fix--search",
                OTHER_RUN,
                "357 MB",
                "not merged",
                "yes",
                "failed"
            ]
        ]),
        "{result}"
    );
    let text = storage["text"].as_str().unwrap();
    assert!(
        text.contains("2.0 GB could be freed by removing all 2 kept worktrees."),
        "{storage}"
    );
}

/// Where each link in the card of `tool` goes, by kind.
fn links(tool: &str) -> String {
    format!("var c = document.querySelector('[data-ask-tool-card={tool}]'); return Array.from(c.querySelectorAll('a')).map(function (a) {{ return {{text: a.textContent, href: a.getAttribute('href'), run: a.getAttribute('data-ask-tool-run'), feature: a.getAttribute('data-ask-tool-feature')}}; }});")
}

#[test]
fn card_runs_lists_each_run_as_a_table_row_whose_run_and_feature_link_to_their_pages_in_the_app() {
    let Some(result) = open(
        only("list_runs"),
        vec![
            json!({"eval": "cards", "js": CARDS}),
            json!({"eval": "rows", "js": table_rows("list_runs")}),
            json!({"eval": "links", "js": links("list_runs")}),
        ],
    ) else {
        return;
    };
    let shown = cards(&result);
    let runs = card_of(&shown, "list_runs");
    assert_eq!(runs["summary"], "2 runs, 1 running.", "{runs}");
    let rows = eval(&result, "rows").as_array().unwrap();
    assert_eq!(
        rows[0],
        json!(["Run", "Feature", "State", "Step", "Why it ended"]),
        "{result}"
    );
    assert_eq!(
        (&rows[1][0], &rows[1][1], &rows[1][3], &rows[1][4]),
        (
            &json!(RUN),
            &json!("fix-login"),
            &json!("gate"),
            &json!("2 tests failed")
        ),
        "{result}"
    );
    let links = eval(&result, "links");
    let run = format!("/projects/alpha/orchestrations/{RUN}");
    assert!(
        links
            .as_array()
            .unwrap()
            .iter()
            .any(|link| link["run"] == RUN && link["href"] == run.as_str()),
        "the run links to its page: {links}"
    );
    assert!(
        links
            .as_array()
            .unwrap()
            .iter()
            .any(|link| link["feature"] == "fix-login"
                && link["href"] == "/projects/alpha/features/fix-login"),
        "the feature links to its page: {links}"
    );
    // A plain click opens the run's page in the app: the page is not reloaded, so the probe still answers.
    let Some(clicked) = open(
        only("list_runs"),
        vec![
            json!({"click": format!("[data-ask-tool-card=list_runs] a[data-ask-tool-run=\"{RUN}\"]")}),
        ],
    ) else {
        return;
    };
    assert_eq!(eval(&clicked, "address"), &json!(run), "{clicked}");
}

/// Each card's tool, the text of its headings and list items, how many times show their exact time on hover,
/// and whether its Markdown made emphasis.
const DETAILS: &str = "return Array.from(document.querySelectorAll('[data-ask-tool-card]')).map(function (c) { var b = c.querySelector('[data-ask-tool-card-body]'); var all = function (q) { return b ? Array.from(b.querySelectorAll(q)).map(function (e) { return e.textContent.trim(); }) : []; }; return {tool: c.getAttribute('data-ask-tool-card'), headings: all('h3, h4'), items: all('li'), strong: all('strong'), times: b ? Array.from(b.querySelectorAll('time')).filter(function (t) { return (t.getAttribute('title') || '') !== '' && / ago$|^just now$/.test(t.textContent); }).length : 0}; });";

#[test]
fn card_each_other_read_tool_shows_a_summary_of_its_own_answer_then_its_details() {
    let Some(result) = open(
        every_read_tool(),
        vec![
            json!({"eval": "cards", "js": CARDS}),
            json!({"eval": "details", "js": DETAILS}),
        ],
    ) else {
        return;
    };
    let shown = cards(&result);
    let details = eval(&result, "details").as_array().cloned().unwrap();
    let summary = |tool: &str| card_of(&shown, tool)["summary"].clone();
    let detail = |tool: &str| card_of(&details, tool).clone();
    let items = |tool: &str| -> Vec<String> {
        detail(tool)["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item.as_str().unwrap().to_string())
            .collect()
    };
    let has = |tool: &str, wanted: &str| items(tool).iter().any(|item| item.contains(wanted));

    assert_eq!(
        summary("get_run"),
        "Run of fix-login, failed at gate: 2 tests failed.",
        "{result}"
    );
    assert!(has("get_run", "Target branch: main"), "{result}");
    assert!(
        detail("get_run")["times"].as_i64().unwrap() >= 2,
        "times show their age with the exact time on hover: {result}"
    );

    assert_eq!(
        summary("explain_run"),
        "fix-login failed at gate: the gate's tests failed.",
        "{result}"
    );
    assert_eq!(
        detail("explain_run")["headings"],
        json!(["Steps", "Test runs", "Gate"]),
        "{result}"
    );
    assert!(
        has("explain_run", "gate (attempt 1): failed — 2 tests failed"),
        "{result}"
    );
    assert!(has("explain_run", "10 passed, 0 failed in 5 s"), "{result}");
    assert!(has("explain_run", "web::login_works"), "{result}");

    assert_eq!(summary("run_setup"), "1 run, 1 setup note.", "{result}");
    let setup = items("run_setup");
    assert!(
        setup[0].contains("pi was not found"),
        "problems come first: {setup:?}"
    );
    assert!(has("run_setup", "outside-in-tdd 0.8.1 (git)"), "{result}");
    assert!(
        has("run_setup", "300 passed, 0 failed in 1 min"),
        "{result}"
    );

    assert_eq!(
        summary("server_status"),
        "Running 0.86.8; 0.86.9 is installed and waits for a restart.",
        "{result}"
    );
    let server = items("server_status");
    assert!(
        server[0].contains("a restart is waiting for idle"),
        "problems come first: {server:?}"
    );
    assert!(has("server_status", "fix-login"), "{result}");

    assert_eq!(
        summary("list_review_findings"),
        "2 findings in 1 round, 1 open.",
        "{result}"
    );
    assert_eq!(
        detail("list_review_findings")["headings"],
        json!(["High", "Low"]),
        "{result}"
    );
    assert_eq!(
        items("list_review_findings"),
        vec![
            "Off by one — src/a.rs:12 — open",
            "Slow loop — src/b.rs:3 — fixed"
        ],
        "{result}"
    );

    assert_eq!(
        summary("mcp_versions"),
        "1 project; 1 MCP is not on its newest version.",
        "{result}"
    );
    assert!(
        has("mcp_versions", "outside-in-tdd: locked 0.8.0, newest 0.8.2"),
        "{result}"
    );
    assert!(
        has("mcp_versions", "fix--login: outside-in-tdd 0.7.9"),
        "{result}"
    );

    assert_eq!(
        summary("queue_list"),
        "2 features in the queue, 1 running.",
        "{result}"
    );
    assert_eq!(
        summary("list_features"),
        "2 features: 1 in progress, 1 draft.",
        "{result}"
    );
    assert!(
        has("list_features", "add-search · draft (after fix-login)"),
        "{result}"
    );

    assert_eq!(
        summary("get_feature"),
        "fix-login — in progress, tdd",
        "{result}"
    );
    assert_eq!(
        detail("get_feature")["headings"],
        json!(["Description", "Problem"]),
        "the description is Markdown: {result}"
    );
    assert_eq!(
        detail("get_feature")["strong"],
        json!(["login"]),
        "{result}"
    );
    assert!(
        has(
            "get_feature",
            "Target files: crates/orq-remote/src/login.rs"
        ),
        "{result}"
    );

    assert_eq!(summary("reviews_waiting"), "1 review waiting.", "{result}");
    assert_eq!(summary("list_todos"), "1 todo.", "{result}");
    assert!(has("list_todos", "Look at the login bug"), "{result}");
}

/// Each card's tool, the text of its labels, and the links, bold, emphasis and headings any value could have made.
const LABELS: &str = "return Array.from(document.querySelectorAll('[data-ask-tool-card]')).map(function (c) { var b = c.querySelector('[data-ask-tool-card-body]'); var all = function (q) { return b ? Array.from(b.querySelectorAll(q)).map(function (e) { return e.textContent.trim(); }) : []; }; return {tool: c.getAttribute('data-ask-tool-card'), labels: all('.ask-tool-label'), outside: b ? Array.from(b.querySelectorAll('a')).map(function (a) { return a.getAttribute('href') || ''; }).filter(function (h) { return !h.startsWith('/'); }) : [], marked: all('b, strong, em, h1, h2, h3, img')}; });";

/// An answer of a tool no page knows, with values that are Markdown and HTML.
fn unknown_tool() -> Value {
    card(
        "future_tool",
        "Future",
        json!({}),
        json!({"title": "[x](http://evil)", "html": "<b>bold</b>", "worktrees": [{"branch": "fix--a", "size": "1 GB"}], "nested": {"deep": "value"}, "count": 3}),
    )
}

#[test]
fn card_an_unknown_tool_or_an_unexpected_shape_shows_the_generic_view_with_keys_as_labels_and_lists_as_lists(
) {
    let Some(result) = open(
        vec![
            unknown_tool(),
            card(
                "list_runs",
                "Runs",
                json!({}),
                json!({"runs": "not a list"}),
            ),
            card("storage_status", "Storage", json!({}), json!("plain words")),
        ],
        vec![
            json!({"eval": "cards", "js": CARDS}),
            json!({"eval": "labels", "js": LABELS}),
        ],
    ) else {
        return;
    };
    let shown = cards(&result);
    let labels = eval(&result, "labels").as_array().cloned().unwrap();
    assert_eq!(shown.len(), 3, "{result}");
    for card in &shown {
        assert_eq!(card["open"], true, "never a blank card: {card}");
        assert!(
            card["summary"].as_str().is_some_and(|s| !s.is_empty()),
            "{card}"
        );
        let text = card["text"].as_str().unwrap();
        assert!(
            !text.contains('{') && !text.contains('}') && !text.contains("\":"),
            "no JSON: {card}"
        );
    }
    let future = card_of(&shown, "future_tool");
    assert!(
        future["lists"].as_i64().unwrap() >= 2,
        "nested lists show as lists: {future}"
    );
    let future_labels = &card_of(&labels, "future_tool")["labels"];
    for key in ["title", "worktrees", "branch", "nested", "deep", "count"] {
        assert!(
            future_labels.as_array().unwrap().iter().any(|label| label
                .as_str()
                .unwrap()
                .trim_end_matches(':')
                == key),
            "{key} is a label: {future_labels}"
        );
    }
    let text = future["text"].as_str().unwrap();
    for value in ["fix--a", "1 GB", "value", "3"] {
        assert!(text.contains(value), "{value}: {future}");
    }
    let runs = card_of(&shown, "list_runs");
    assert!(
        runs["text"].as_str().unwrap().contains("not a list"),
        "{runs}"
    );
    assert!(
        !card_of(&labels, "list_runs")["labels"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{result}"
    );
    assert_eq!(
        card_of(&shown, "storage_status")["summary"],
        "plain words",
        "{result}"
    );
}

#[test]
fn card_a_value_holding_markdown_or_html_shows_as_its_literal_text_with_no_link_or_bold() {
    let mut items = vec![
        card(
            "list_runs",
            "Runs",
            json!({}),
            json!({"runs": [{"run_id": RUN, "feature": "[x](http://evil)", "state": "failed", "stage": "gate", "reason": "<b>bold</b> **strong**"}]}),
        ),
        card(
            "storage_status",
            "Storage",
            json!({}),
            json!({"free_disk_gb": 38.0, "machine_min_free_disk_gb": 20, "projects": [], "worktrees": [
                {"branch": "<b>", "run": RUN, "ending": "_merged_", "target": "main", "size": "1 MiB", "bytes": 1_048_576u64, "merged": true, "commits": 1, "uncommitted": false}
            ], "cut": []}),
        ),
        unknown_tool(),
    ];
    items.extend(only("list_review_findings").into_iter().map(|mut card| {
        card["result"]["rounds"][0]["findings"][0]["title"] = json!("# Heading [x](http://evil)");
        card
    }));
    let Some(result) = open(
        items,
        vec![
            json!({"eval": "cards", "js": CARDS}),
            json!({"eval": "labels", "js": LABELS}),
        ],
    ) else {
        return;
    };
    let shown = cards(&result);
    for card in eval(&result, "labels").as_array().unwrap() {
        assert_eq!(card["outside"], json!([]), "no value makes a link: {card}");
        assert_eq!(
            card["marked"],
            json!([]),
            "no value makes bold or a heading: {card}"
        );
    }
    let text = |tool: &str| card_of(&shown, tool)["text"].as_str().unwrap().to_string();
    assert!(text("list_runs").contains("[x](http://evil)"), "{result}");
    assert!(
        text("list_runs").contains("<b>bold</b> **strong**"),
        "{result}"
    );
    assert!(text("storage_status").contains("<b>"), "{result}");
    assert!(text("storage_status").contains("_merged_"), "{result}");
    assert!(text("future_tool").contains("[x](http://evil)"), "{result}");
    assert!(text("future_tool").contains("<b>bold</b>"), "{result}");
    assert!(
        text("list_review_findings").contains("# Heading [x](http://evil)"),
        "{result}"
    );
}

/// The raw answer of the card of `tool`: its toggle's text and state, and the JSON it shows.
fn raw(tool: &str) -> String {
    format!("var c = document.querySelector('[data-ask-tool-card={tool}]'); var t = c.querySelector('[data-ask-tool-raw-toggle]'); var r = c.querySelector('[data-ask-tool-raw]'); return {{toggle: t ? t.textContent.trim() : null, pressed: t ? t.getAttribute('aria-pressed') : null, raw: r ? r.textContent : null}};")
}

#[test]
fn card_show_raw_shows_the_answer_as_json_and_a_long_card_starts_closed() {
    let todos: Vec<Value> = (1..=20)
        .map(|id| json!({"id": id, "name": format!("Todo {id}"), "description": "", "created_at": "2026-12-01T10:00:00Z", "updated_at": "2026-12-01T10:00:00Z", "version": 1}))
        .collect();
    let mut items = only("storage_status");
    items.push(card(
        "list_todos",
        "Todos",
        json!({}),
        json!({"todos": todos}),
    ));
    let Some(closed) = open(
        items.clone(),
        vec![
            json!({"eval": "cards", "js": CARDS}),
            json!({"eval": "raw", "js": raw("storage_status")}),
        ],
    ) else {
        return;
    };
    let shown = cards(&closed);
    assert_eq!(
        card_of(&shown, "storage_status")["open"],
        true,
        "a short card starts open: {closed}"
    );
    assert_eq!(
        card_of(&shown, "list_todos")["open"],
        false,
        "twenty todos are more rows than a short card holds: {closed}"
    );
    assert_eq!(
        eval(&closed, "raw"),
        &json!({"toggle": "Show raw", "pressed": "false", "raw": null}),
        "{closed}"
    );
    let Some(opened) = open(
        items.clone(),
        vec![
            json!({"click": "[data-ask-tool-card=storage_status] [data-ask-tool-raw-toggle]"}),
            json!({"wait": "[data-ask-tool-card=storage_status] [data-ask-tool-raw]"}),
            json!({"eval": "raw", "js": raw("storage_status")}),
        ],
    ) else {
        return;
    };
    let shown = eval(&opened, "raw");
    assert_eq!(shown["toggle"], "Hide raw", "{opened}");
    assert_eq!(shown["pressed"], "true", "{opened}");
    let json: Value = serde_json::from_str(shown["raw"].as_str().unwrap()).unwrap();
    // The page's JSON writes 38.0 as 38, so the free space is compared as a number.
    let answer = &items[0]["result"];
    assert_eq!(
        json["worktrees"], answer["worktrees"],
        "the raw answer is the tool's JSON: {opened}"
    );
    assert_eq!(json["free_disk_gb"].as_f64(), Some(38.0), "{opened}");
    assert_eq!(json["projects"], answer["projects"], "{opened}");
}

#[test]
fn test_acceptance_a_list_with_members_a_page_does_not_expect_shows_the_generic_view() {
    let Some(result) = open(
        vec![
            card(
                "list_runs",
                "Runs",
                json!({}),
                json!({"runs": ["unexpected result"]}),
            ),
            card(
                "queue_list",
                "Queue",
                json!({}),
                json!({"queue": {"paused": null, "entries": [{"feature": "add-search", "state": "waiting", "run": null}, 5]}}),
            ),
            card(
                "explain_run",
                "Explain run",
                json!({"run": RUN}),
                json!({"run": {"run_id": RUN, "feature": "fix-login", "state": "failed", "step": "gate", "reason": "", "chain": []}, "steps": {"steps": ["odd step"], "setup_notes": []}}),
            ),
        ],
        vec![json!({"eval": "cards", "js": CARDS})],
    ) else {
        return;
    };
    let shown = cards(&result);
    for (tool, kept) in [
        ("list_runs", "unexpected result"),
        ("queue_list", "5"),
        ("explain_run", "odd step"),
    ] {
        let card = card_of(&shown, tool);
        assert!(
            card["summary"]
                .as_str()
                .is_some_and(|s| s.ends_with("as the tool gave them.")),
            "{tool} shows the generic view: {card}"
        );
        assert!(
            card["text"].as_str().unwrap().contains(kept),
            "{tool} keeps {kept}: {card}"
        );
    }
    assert!(
        !card_of(&shown, "list_runs")["text"]
            .as_str()
            .unwrap()
            .contains("No runs."),
        "{result}"
    );
}

#[test]
fn test_acceptance_mcp_versions_says_when_a_project_or_a_version_could_not_be_read() {
    let mcp_versions = |projects: Value| {
        vec![card(
            "mcp_versions",
            "MCP versions",
            json!({}),
            json!({ "projects": projects }),
        )]
    };
    let summary = |items: Vec<Value>| -> Option<String> {
        let result = open(items, vec![json!({"eval": "cards", "js": CARDS})])?;
        let shown = cards(&result);
        Some(
            card_of(&shown, "mcp_versions")["summary"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        )
    };
    let Some(incomplete) = summary(mcp_versions(json!([
        {"project": "alpha", "error": "no lock file"},
        {"project": "beta", "mcps": [{"name": "x", "pin": "^1", "locked": null, "newest": "1.2.0", "pin_accepts_newest": true}], "worktrees": []},
        {"project": "gamma", "mcps": [{"name": "y", "pin": "^1", "locked": "1.0.0", "newest": "1.0.0", "pin_accepts_newest": true}], "worktrees": []}
    ]))) else {
        return;
    };
    assert_eq!(
        incomplete,
        "3 projects; 1 project could not be read; 1 MCP has an unknown version."
    );
    let Some(current) = summary(mcp_versions(json!([
        {"project": "gamma", "mcps": [{"name": "y", "pin": "^1", "locked": "1.0.0", "newest": "1.0.0", "pin_accepts_newest": true}], "worktrees": []}
    ]))) else {
        return;
    };
    assert_eq!(current, "1 project; every MCP is on its newest version.");
}

#[test]
fn test_acceptance_every_read_tools_card_reads_like_a_page_with_a_summary_and_headings_lists_or_tables(
) {
    let Some(result) = open(
        every_read_tool(),
        vec![json!({"eval": "cards", "js": CARDS})],
    ) else {
        return;
    };
    let shown = cards(&result);
    assert_eq!(shown.len(), 13, "{result}");
    for card in &shown {
        let tool = card["tool"].as_str().unwrap();
        assert_eq!(card["open"], true, "a short card starts open: {card}");
        assert!(
            card["summary"].as_str().is_some_and(|s| !s.is_empty()),
            "{tool} has a one-line summary: {card}"
        );
        let structure = card["headings"].as_i64().unwrap()
            + card["tables"].as_i64().unwrap()
            + card["lists"].as_i64().unwrap();
        assert!(
            structure > 0,
            "{tool} has headings, lists or tables: {card}"
        );
        let text = card["text"].as_str().unwrap();
        assert!(
            !text.contains('{') && !text.contains('}') && !text.contains("\":"),
            "{tool} shows no JSON: {card}"
        );
    }
    let storage = card_of(&shown, "storage_status");
    let text = storage["text"].as_str().unwrap();
    assert!(
        storage["summary"]
            .as_str()
            .unwrap()
            .contains("38 GB free (machine minimum 20 GB)"),
        "{storage}"
    );
    assert!(storage["tables"].as_i64().unwrap() >= 1, "{storage}");
    for shown in ["fix--login", "fix--search", "1.6 GB", "357 MB", "2.0 GB"] {
        assert!(text.contains(shown), "storage shows {shown}: {storage}");
    }
}
