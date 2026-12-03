//! `orq ask-tools --chat <id>`: the stdio MCP server named `orq` that an Ask orq turn has, and its only tools.
//! It answers about the chat's project alone (the Todo list is the machine's), each tool with the JSON the web's
//! matching endpoint returns, read by the same code and redacted the same way; a Todo item's name and description
//! are redacted too, which the web shows as stored. A tool that cannot answer says why in its result; the server
//! itself carries on.

use std::io::{BufRead, Write};

use serde_json::{json, Value};

use crate::remote_inbox::ProjectsProvider;
use crate::storage::StorageRoots;
use crate::store::todo::{TodoChange, TodoItem};

/// The server's name: a turn knows its tools as `mcp__orq__<tool>`.
pub const SERVER: &str = "orq";

/// The tools of the `orq` server, in the order `tools/list` gives them.
pub const TOOLS: [&str; 16] = [
    "list_runs",
    "get_run",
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
];

/// The MCP protocol version given when the client names none.
const PROTOCOL_VERSION: &str = "2025-06-18";

/// Serves chat `chat`'s tools: one JSON-RPC message per line of `input`, each answer one line of `output`, until
/// `input` ends.
pub fn serve(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    chat: &str,
    input: impl BufRead,
    mut output: impl Write,
) -> std::io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(answer) = answer(roots, provider, chat, &line) {
            writeln!(output, "{answer}")?;
            output.flush()?;
        }
    }
    Ok(())
}

/// The answer to one message; `None` for a notification, which has none.
fn answer(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    chat: &str,
    line: &str,
) -> Option<Value> {
    let Ok(message) = serde_json::from_str::<Value>(line) else {
        return Some(rpc_error(Value::Null, -32700, "the message is not JSON"));
    };
    let id = message.get("id").cloned()?;
    let result = match message["method"].as_str() {
        Some("initialize") => json!({
            "protocolVersion": message["params"]["protocolVersion"].as_str().unwrap_or(PROTOCOL_VERSION),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": SERVER, "version": env!("CARGO_PKG_VERSION") },
        }),
        Some("ping") => json!({}),
        Some("tools/list") => json!({ "tools": tool_list() }),
        Some("tools/call") => {
            let params = &message["params"];
            let arguments = match &params["arguments"] {
                Value::Null => json!({}),
                arguments => arguments.clone(),
            };
            tool_result(call(
                roots,
                provider,
                chat,
                params["name"].as_str().unwrap_or(""),
                &arguments,
            ))
        }
        _ => return Some(rpc_error(id, -32601, "no such method")),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// A tool's answer as MCP gives it: the value as JSON text and as structured content, or the reason it could
/// not answer, marked as an error.
fn tool_result(outcome: Result<Value, String>) -> Value {
    match outcome {
        Ok(value) => json!({
            "content": [{ "type": "text", "text": value.to_string() }],
            "structuredContent": value,
            "isError": false,
        }),
        Err(message) => json!({
            "content": [{ "type": "text", "text": message }],
            "isError": true,
        }),
    }
}

/// Tool `tool` called with `arguments` for chat `chat`.
fn call(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    chat: &str,
    tool: &str,
    arguments: &Value,
) -> Result<Value, String> {
    if !TOOLS.contains(&tool) {
        return Err(format!("there is no tool named {tool:?}"));
    }
    let web = |path: &str| get(roots, provider, path);
    if tool == "list_todos" {
        let body = web("/api/todo")?;
        let todos: Vec<Value> = rows(&body["todos"]).map(redacted_todo).collect();
        return Ok(json!({ "todos": todos }));
    }
    let project = crate::ask_orq::chat_project(roots, chat)?
        .ok_or_else(|| "this chat is not there any more".to_string())?;
    if !segment(&project) {
        return Err("this chat's project cannot be named in a request".to_string());
    }
    let base = format!("/api/projects/{project}");
    match tool {
        "create_todo" | "edit_todo" | "draft_from_todo" => {
            write_todo(roots, provider, &project, chat, tool, arguments)
        }
        "propose_run_resume" => {
            let run = run_arg(arguments)?;
            let answer = arguments["answer"]
                .as_str()
                .ok_or_else(|| "answer must be the text the resumed run is given".to_string())?;
            let answer = crate::store::run_queue::checked_answer(answer)?
                .ok_or_else(|| "answer must not be empty".to_string())?;
            let state = run_state(&web, &base, run)?;
            if !matches!(state.as_str(), "failed" | "blocked") {
                return Err(format!(
                    "{run} is {state}; only a failed or blocked run can be resumed"
                ));
            }
            propose(
                roots,
                chat,
                "run_resume",
                json!({ "run": run, "answer": answer }),
                &format!("Resume run {run} with this answer"),
            )
        }
        "propose_run_stop" => {
            let run = run_arg(arguments)?;
            let state = run_state(&web, &base, run)?;
            if state != "running" {
                return Err(format!(
                    "{run} is {state}; only a running run can be stopped"
                ));
            }
            propose(
                roots,
                chat,
                "run_stop",
                json!({ "run": run }),
                &format!("Stop run {run}"),
            )
        }
        "propose_queue_add" => {
            let features: Vec<&str> = arguments["features"]
                .as_array()
                .filter(|features| !features.is_empty())
                .and_then(|features| features.iter().map(Value::as_str).collect())
                .ok_or_else(|| "features must be a list of feature names".to_string())?;
            let body = web(&format!("{base}/features"))?;
            for name in &features {
                let feature = rows(&body["features"])
                    .find(|feature| feature["name"] == *name)
                    .ok_or_else(|| format!("this project has no feature named {name:?}"))?;
                let status = feature["status"].as_str().unwrap_or("unknown");
                if status != "pending" {
                    return Err(format!(
                        "{name} is {status}: only an approved (pending) feature can be queued"
                    ));
                }
            }
            propose(
                roots,
                chat,
                "queue_add",
                json!({ "features": features }),
                &format!("Add {} to the queue", features.join(", ")),
            )
        }
        "propose_queue_remove" => {
            let feature = arguments["feature"]
                .as_str()
                .ok_or_else(|| "feature must be a feature's name".to_string())?;
            let queue = web(&format!("{base}/queue"))?;
            if !rows(&queue["queue"]["entries"]).any(|entry| entry["feature"] == feature) {
                return Err(format!("{feature} is not in the queue"));
            }
            propose(
                roots,
                chat,
                "queue_remove",
                json!({ "feature": feature }),
                &format!("Remove {feature} from the queue"),
            )
        }
        "propose_queue_pause" | "propose_queue_resume" => {
            let queue = web(&format!("{base}/queue"))?;
            let paused = !queue["queue"]["paused"].is_null();
            let (kind, summary) = match (tool, paused) {
                ("propose_queue_pause", false) => ("queue_pause", "Pause the queue"),
                ("propose_queue_resume", true) => ("queue_resume", "Resume the queue"),
                ("propose_queue_pause", true) => {
                    return Err("the queue is already paused".to_string())
                }
                _ => return Err("the queue is not paused".to_string()),
            };
            propose(roots, chat, kind, json!({}), summary)
        }
        "list_runs" => {
            let limit = match &arguments["limit"] {
                Value::Null => 10,
                value => value
                    .as_u64()
                    .filter(|limit| (1..=200).contains(limit))
                    .ok_or_else(|| "limit must be a whole number from 1 to 200".to_string())?,
            };
            let body = web(&format!("{base}/runs?limit={limit}"))?;
            let runs: Vec<Value> = rows(&body["runs"])
                .map(|run| {
                    json!({
                        "run_id": run["run_id"],
                        "feature": run["feature"],
                        "state": run["state"],
                        "stage": run["stage"],
                        "reason": run["ending_reason"].as_str().map(short),
                    })
                })
                .collect();
            Ok(json!({ "runs": runs }))
        }
        "get_run" => {
            let run = run_arg(arguments)?;
            Ok(json!({ "run": web(&format!("{base}/runs/{run}"))?["run"] }))
        }
        "queue_list" => Ok(json!({ "queue": web(&format!("{base}/queue"))?["queue"] })),
        "list_features" => {
            let status = match &arguments["status"] {
                Value::Null => None,
                value => Some(
                    value
                        .as_str()
                        .ok_or_else(|| "status must be a feature status".to_string())?,
                ),
            };
            let body = web(&format!("{base}/features"))?;
            let features: Vec<Value> = rows(&body["features"])
                .filter(|feature| status.is_none_or(|status| feature["status"] == status))
                .map(|feature| {
                    json!({
                        "name": feature["name"],
                        "status": feature["status"],
                        "depends_on": feature["depends_on"],
                        "description": feature["description"].as_str().map(first_line),
                    })
                })
                .collect();
            Ok(json!({ "features": features }))
        }
        "get_feature" => {
            let name = arguments["name"]
                .as_str()
                .ok_or_else(|| "name must be a feature's name".to_string())?;
            let body = web(&format!("{base}/features"))?;
            let feature = rows(&body["features"])
                .find(|feature| feature["name"] == name)
                .ok_or_else(|| format!("this project has no feature named {name:?}"))?;
            Ok(json!({ "feature": feature }))
        }
        _ => {
            // No limit: the route then gives every review, so none waiting is left behind on a later page.
            let body = web(&format!("{base}/reviews"))?;
            let reviews: Vec<&Value> = rows(&body["reviews"])
                .filter(|review| {
                    !matches!(
                        review["status"].as_str(),
                        Some("merged" | "closed" | "resolved")
                    )
                })
                .collect();
            Ok(json!({ "reviews": reviews }))
        }
    }
}

/// The run a call's `run` argument names, if it is a run's id.
fn run_arg(arguments: &Value) -> Result<&str, String> {
    arguments["run"]
        .as_str()
        .filter(|run| segment(run))
        .ok_or_else(|| "run must be a run's id".to_string())
}

/// Run `run`'s state as the web's run page (`web`, under project path `base`) gives it now.
fn run_state(
    web: &dyn Fn(&str) -> Result<Value, String>,
    base: &str,
    run: &str,
) -> Result<String, String> {
    let shown = web(&format!("{base}/runs/{run}"))?;
    Ok(shown["run"]["state"]
        .as_str()
        .unwrap_or("unknown")
        .to_string())
}

/// Stores chat `chat`'s proposal of action `kind` with `args`, said in plain words by `summary`, and answers with
/// its id: nothing is done until the person confirms it.
fn propose(
    roots: &StorageRoots,
    chat: &str,
    kind: &str,
    args: Value,
    summary: &str,
) -> Result<Value, String> {
    let id = crate::ask_orq::propose(roots, chat, kind, &args, summary)?;
    Ok(
        json!({ "proposal": id, "state": "waiting", "message": "waiting for the person to confirm" }),
    )
}

/// What a Todo write answers when the list cannot be read or changed.
const TODO_FAILED: &str = "the Todo list could not be changed";
/// What a Todo write answers when the item it names is not on the list.
const TODO_GONE: &str = "there is no Todo item with that id";

/// Who a chat's Todo writes are audited as; the line's run names the chat.
const AUDIT_IDENTITY: &str = "ask-orq";

/// Todo write `tool` (create_todo, edit_todo or draft_from_todo) called with `arguments` from chat `chat` of
/// project `project`, with the web's own limits and versions. Like the web's own writes, each attempt leaves an
/// audit line (todo.add, todo.edit or todo.move) saying what it was done to and, when refused, why; its run is the
/// chat.
fn write_todo(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    project: &str,
    chat: &str,
    tool: &str,
    arguments: &Value,
) -> Result<Value, String> {
    use crate::remote_audit::{record, Attempt, Outcome};
    let action = match tool {
        "create_todo" => "todo.add",
        "edit_todo" => "todo.edit",
        _ => "todo.move",
    };
    // What it was done to: the item's name as read, or the name an add sent.
    let mut label = arguments["name"]
        .as_str()
        .filter(|_| tool == "create_todo")
        .map(str::to_string);
    let outcome = change_todo(roots, provider, project, tool, arguments, &mut label);
    let named = |what: &str| match &label {
        Some(label) => format!("{label}: {what}"),
        None => what.to_string(),
    };
    let (allowed, reason) = match &outcome {
        Ok(value) => match value["feature"].as_str() {
            Some(feature) => (Outcome::Allowed, named(feature)),
            None => (
                Outcome::Allowed,
                value["todo"]["name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            ),
        },
        Err(why) => {
            // A stale read's refusal carries the item for the agent; the line keeps only its words.
            let refusal: Option<Value> = serde_json::from_str(why).ok();
            let words = refusal
                .as_ref()
                .and_then(|refusal| refusal["error"].as_str())
                .unwrap_or(why);
            (Outcome::Refused, named(words))
        }
    };
    let _ = record(
        roots,
        &Attempt {
            identity: AUDIT_IDENTITY,
            action,
            project,
            run: Some(chat),
            outcome: allowed,
            reason: Some(&reason),
        },
        now() as u64,
    );
    outcome
}

/// [`write_todo`]'s change itself; `label` becomes the item's name once it is read.
fn change_todo(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    project: &str,
    tool: &str,
    arguments: &Value,
    label: &mut Option<String>,
) -> Result<Value, String> {
    // Behind the same switch as the Todo page's own writes, checked before the store is even opened.
    if !crate::remote_inbox::remote_actions_on(roots) {
        return Err(
            "Remote actions are off on this machine, so the Todo list cannot be changed from a chat; they are turned on in the web's Settings"
                .to_string(),
        );
    }
    let failed = |_| TODO_FAILED.to_string();
    let store = crate::store::Store::open(&roots.database()).map_err(failed)?;
    if tool == "create_todo" {
        let name = arguments["name"]
            .as_str()
            .ok_or_else(|| "name must be the item's name".to_string())?;
        let description = text(arguments, "description")?.unwrap_or_default();
        return match store.todo_add(name, &description, now()).map_err(failed)? {
            TodoChange::Done(item) => Ok(json!({ "todo": todo_json(&item) })),
            TodoChange::Invalid(why) => Err(why),
            _ => Err(TODO_FAILED.to_string()),
        };
    }
    let (id, version) = item_read(arguments)?;
    let item = store
        .todo(id)
        .map_err(failed)?
        .ok_or_else(|| TODO_GONE.to_string())?;
    *label = Some(item.name.clone());
    if tool == "edit_todo" {
        let name = text(arguments, "name")?.unwrap_or(item.name);
        let description = text(arguments, "description")?.unwrap_or(item.description);
        return match store
            .todo_edit(id, &name, &description, version, now())
            .map_err(failed)?
        {
            TodoChange::Done(item) => Ok(json!({ "todo": todo_json(&item) })),
            TodoChange::Invalid(why) => Err(why),
            TodoChange::Conflict => match store.todo(id).map_err(failed)? {
                Some(current) => Err(changed_since_read(&current)),
                None => Err(TODO_GONE.to_string()),
            },
            TodoChange::Unknown => Err(TODO_GONE.to_string()),
        };
    }
    if item.version != version {
        return Err(changed_since_read(&item));
    }
    draft(&store, provider, project, &item)
}

/// Moves Todo `item`, as read, into project `project` as a draft feature named after it, as the web's move does:
/// the item goes only once the draft is saved, and only if it was not changed meanwhile. Nothing is queued.
fn draft(
    store: &crate::store::Store,
    provider: &dyn ProjectsProvider,
    project: &str,
    item: &TodoItem,
) -> Result<Value, String> {
    use crate::remote_inbox::{FeatureInput, FeatureSave};
    let feature = feature_name(&item.name);
    if feature.is_empty() {
        return Err("the item's name has no letters or digits to name a feature by".to_string());
    }
    let description = if item.description.trim().is_empty() {
        &item.name
    } else {
        &item.description
    };
    let input = FeatureInput {
        name: Some(feature.clone()),
        description: Some(description.clone()),
        ..FeatureInput::default()
    };
    match provider.save_feature(project, None, &input, None) {
        Ok(FeatureSave::Saved) => match store.todo_delete_at(item.id, item.version) {
            Ok(true) => Ok(json!({ "feature": feature, "project": project })),
            Ok(false) => Err(
                "The draft was saved, but the Todo item changed meanwhile and was kept".to_string(),
            ),
            Err(_) => Err("the draft was saved but the Todo item could not be removed".to_string()),
        },
        Ok(FeatureSave::Invalid(why) | FeatureSave::Conflict(why)) => Err(why),
        // The reason can name a path on this machine, so the agent is only told it failed.
        Err(_) => Err("the feature could not be saved".to_string()),
        Ok(_) => Err("this chat's project is not there any more".to_string()),
    }
}

/// The id and the version as read of the Todo item a write names.
fn item_read(arguments: &Value) -> Result<(i64, i64), String> {
    let id = arguments["id"]
        .as_i64()
        .ok_or_else(|| "id must be the item's id".to_string())?;
    let version = arguments["version"]
        .as_i64()
        .ok_or_else(|| "version must be the item's version as read".to_string())?;
    Ok((id, version))
}

/// Text argument `key`: `None` when not given, refused when it is not text.
fn text(arguments: &Value, key: &str) -> Result<Option<String>, String> {
    match &arguments[key] {
        Value::Null => Ok(None),
        Value::String(text) => Ok(Some(text.clone())),
        _ => Err(format!("{key} must be text")),
    }
}

/// The refusal of a write made from a stale read: the web's words and the item as it is now, to retry from.
fn changed_since_read(current: &TodoItem) -> String {
    json!({
        "error": "The item changed since you opened it; nothing was written",
        "todo": todo_json(current),
    })
    .to_string()
}

/// Seconds since the epoch.
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// Most characters of a feature name made from a Todo item's name.
const MAX_FEATURE_NAME: usize = 60;

/// A feature name made from a Todo item's `name`: its letters and digits in lower case, every other run of
/// characters one `-`, cut to [`MAX_FEATURE_NAME`]; empty when it has no letter or digit.
fn feature_name(name: &str) -> String {
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.truncate(MAX_FEATURE_NAME);
    slug.trim_end_matches('-').to_string()
}

/// A Todo item as the web's `/api/todo` gives it, with its name and description redacted for the agent.
fn todo_json(item: &TodoItem) -> Value {
    redacted_todo(&json!({
        "id": item.id,
        "name": item.name,
        "description": item.description,
        "created_at": item.created_at,
        "updated_at": item.updated_at,
        "version": item.version,
    }))
}

/// Todo item `todo` as the web gives it, with any secret in its name or description redacted: the stored item
/// keeps them, the agent never sees them.
fn redacted_todo(todo: &Value) -> Value {
    let mut todo = todo.clone();
    for key in ["name", "description"] {
        if let Some(text) = todo[key].as_str() {
            todo[key] = json!(crate::redact::redact(text));
        }
    }
    todo
}

/// The items of a JSON array, none when it is not one.
fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

/// The first line of `text`.
fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("")
}

/// Most characters a run's short reason keeps.
const SHORT_REASON: usize = 200;

/// The first line of a reason, cut to [`SHORT_REASON`] characters.
fn short(reason: &str) -> String {
    let line = first_line(reason);
    match line.char_indices().nth(SHORT_REASON) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_string(),
    }
}

/// Whether `value` can stand as one segment of a path: an id, never a way to another route.
fn segment(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// The token of the requests the server makes to the web's code in this process; it never leaves it.
const IN_PROCESS_TOKEN: &str = "ask-orq-tools-in-process-request";

/// The web's answer to GET `path`, read by the same code the web's routes use: its body on success, else the
/// reason it gave.
fn get(roots: &StorageRoots, provider: &dyn ProjectsProvider, path: &str) -> Result<Value, String> {
    let authorization = format!("Bearer {IN_PROCESS_TOKEN}");
    let response = crate::remote_inbox::handle_with(
        roots,
        &crate::remote_inbox::RemoteConfig {
            token: IN_PROCESS_TOKEN.to_string(),
        },
        "",
        "",
        &crate::remote_inbox::Request {
            method: "GET",
            path,
            peer: std::net::Ipv4Addr::LOCALHOST.into(),
            authorization: Some(&authorization),
        },
        provider,
    );
    if response.status == 200 {
        return Ok(response.body);
    }
    Err(match response.body["error"].as_str() {
        Some(error) => error.to_string(),
        None if response.status == 404 => "not found".to_string(),
        None => format!("the request failed ({})", response.status),
    })
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// Each tool's name, what it answers and the arguments it takes.
fn tool_list() -> Vec<Value> {
    let none = json!({ "type": "object", "properties": {}, "additionalProperties": false });
    TOOLS
        .iter()
        .map(|&name| {
            let (description, schema) = match name {
                "list_runs" => (
                    "The project's runs, newest first: id, feature, state, step and a short reason.",
                    json!({ "type": "object", "properties": { "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 10, "description": "How many runs, 10 when not given." } }, "additionalProperties": false }),
                ),
                "get_run" => (
                    "One run of the project: its state, step, full reason, merge request link and the run it was resumed as.",
                    json!({ "type": "object", "properties": { "run": { "type": "string", "description": "The run's id." } }, "required": ["run"], "additionalProperties": false }),
                ),
                "queue_list" => (
                    "The project's queue: each entry's state, and whether the queue is paused and why.",
                    none.clone(),
                ),
                "list_features" => (
                    "The project's features: name, status, what each depends on and the first line of its description.",
                    json!({ "type": "object", "properties": { "status": { "type": "string", "description": "Only the features with this status (draft, pending, in_progress, completed...)." } }, "additionalProperties": false }),
                ),
                "get_feature" => (
                    "One feature of the project's ledger, in full.",
                    json!({ "type": "object", "properties": { "name": { "type": "string", "description": "The feature's name." } }, "required": ["name"], "additionalProperties": false }),
                ),
                "reviews_waiting" => (
                    "The project's reviews waiting for a person.",
                    none.clone(),
                ),
                "create_todo" => (
                    "Adds an item to the Todo list, with the web's limits on the name and description; answers with the item.",
                    json!({ "type": "object", "properties": { "name": { "type": "string", "maxLength": crate::store::todo::MAX_NAME_CHARS, "description": "The item's name." }, "description": { "type": "string", "maxLength": crate::store::todo::MAX_DESCRIPTION_CHARS, "description": "What the item is about; empty when not given." } }, "required": ["name"], "additionalProperties": false }),
                ),
                "edit_todo" => (
                    "Changes a Todo item's name or description, if it still has the version read; a stale version is refused with the item as it is now, to retry from.",
                    json!({ "type": "object", "properties": { "id": { "type": "integer", "description": "The item's id." }, "version": { "type": "integer", "description": "The item's version as read." }, "name": { "type": "string", "maxLength": crate::store::todo::MAX_NAME_CHARS, "description": "The new name; kept when not given." }, "description": { "type": "string", "maxLength": crate::store::todo::MAX_DESCRIPTION_CHARS, "description": "The new description; kept when not given." } }, "required": ["id", "version"], "additionalProperties": false }),
                ),
                "draft_from_todo" => (
                    "Moves a Todo item into this chat's project as a draft feature, if it still has the version read, and answers with the draft's name. The draft is not approved or queued.",
                    json!({ "type": "object", "properties": { "id": { "type": "integer", "description": "The item's id." }, "version": { "type": "integer", "description": "The item's version as read." } }, "required": ["id", "version"], "additionalProperties": false }),
                ),
                "propose_run_resume" => (
                    "Proposes resuming a failed or blocked run of the project with an answer for its session. Nothing is resumed: the person sees the proposal in the chat and confirms or dismisses it; answers with the proposal's id.",
                    json!({ "type": "object", "properties": { "run": { "type": "string", "description": "The run's id." }, "answer": { "type": "string", "maxLength": crate::store::run_queue::MAX_ANSWER_CHARS, "description": "The answer the resumed session is given, in full." } }, "required": ["run", "answer"], "additionalProperties": false }),
                ),
                "propose_queue_add" => (
                    "Proposes adding approved (pending) features to the end of the project's queue. Nothing is queued: the person sees the proposal in the chat and confirms or dismisses it; answers with the proposal's id.",
                    json!({ "type": "object", "properties": { "features": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "The features' names, in the order they are queued." } }, "required": ["features"], "additionalProperties": false }),
                ),
                "propose_run_stop" => (
                    "Proposes stopping a running run of the project. Nothing is stopped: the person sees the proposal in the chat and confirms or dismisses it; answers with the proposal's id.",
                    json!({ "type": "object", "properties": { "run": { "type": "string", "description": "The run's id." } }, "required": ["run"], "additionalProperties": false }),
                ),
                "propose_queue_remove" => (
                    "Proposes taking a feature off the project's queue. Nothing is removed: the person sees the proposal in the chat and confirms or dismisses it; answers with the proposal's id.",
                    json!({ "type": "object", "properties": { "feature": { "type": "string", "description": "The queued feature's name." } }, "required": ["feature"], "additionalProperties": false }),
                ),
                "propose_queue_pause" => (
                    "Proposes pausing the project's queue, so it starts no more runs. Nothing is paused: the person sees the proposal in the chat and confirms or dismisses it; answers with the proposal's id.",
                    none.clone(),
                ),
                "propose_queue_resume" => (
                    "Proposes resuming the project's paused queue. Nothing is resumed: the person sees the proposal in the chat and confirms or dismisses it; answers with the proposal's id.",
                    none.clone(),
                ),
                _ => ("The Todo list, which is the machine's, not one project's.", none.clone()),
            };
            json!({ "name": name, "description": description, "inputSchema": schema })
        })
        .collect()
}
