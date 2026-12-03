//! `orq ask-tools --chat <id>`: the stdio MCP server named `orq` that an Ask orq turn has, and its only tools.
//! It answers about the chat's project alone (the Todo list is the machine's), each tool with the JSON the web's
//! matching endpoint returns, read by the same code and redacted the same way. A tool that cannot answer says why
//! in its result; the server itself carries on.

use std::io::{BufRead, Write};

use serde_json::{json, Value};

use crate::remote_inbox::ProjectsProvider;
use crate::storage::StorageRoots;

/// The server's name: a turn knows its tools as `mcp__orq__<tool>`.
pub const SERVER: &str = "orq";

/// The tools of the `orq` server, in the order `tools/list` gives them.
pub const TOOLS: [&str; 7] = [
    "list_runs",
    "get_run",
    "queue_list",
    "list_features",
    "get_feature",
    "reviews_waiting",
    "list_todos",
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
        return Ok(json!({ "todos": web("/api/todo")?["todos"] }));
    }
    let project = crate::ask_orq::chat_project(roots, chat)?
        .ok_or_else(|| "this chat is not there any more".to_string())?;
    if !segment(&project) {
        return Err("this chat's project cannot be named in a request".to_string());
    }
    let base = format!("/api/projects/{project}");
    match tool {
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
            let run = arguments["run"]
                .as_str()
                .filter(|run| segment(run))
                .ok_or_else(|| "run must be a run's id".to_string())?;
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
                _ => ("The Todo list, which is the machine's, not one project's.", none.clone()),
            };
            json!({ "name": name, "description": description, "inputSchema": schema })
        })
        .collect()
}
