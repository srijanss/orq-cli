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
pub const TOOLS: [&str; 26] = [
    "list_runs",
    "get_run",
    "explain_run",
    "run_setup",
    "server_status",
    "list_review_findings",
    "storage_status",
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
    "propose_draft",
    "propose_approve",
    "propose_ledger_remove",
    "propose_worktree_remove",
    "propose_worktree_clean",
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
        "propose_draft" => {
            let fields = draft_fields(arguments)?;
            let name = fields["name"].as_str().unwrap_or_default().to_string();
            let body = web(&format!("{base}/features"))?;
            if rows(&body["features"]).any(|feature| feature["name"] == name.as_str()) {
                return Err(format!("this project already has a feature named {name}"));
            }
            propose(
                roots,
                chat,
                "draft",
                fields,
                &format!("Add draft {name} to the ledger"),
            )
        }
        "propose_approve" => {
            let features = feature_names(arguments)?;
            let queue = match &arguments["queue"] {
                Value::Null => false,
                Value::Bool(queue) => *queue,
                _ => return Err("queue must be true or false".to_string()),
            };
            let body = web(&format!("{base}/features"))?;
            for name in &features {
                let feature = rows(&body["features"])
                    .find(|feature| feature["name"] == *name)
                    .ok_or_else(|| format!("this project has no feature named {name:?}"))?;
                let status = feature["status"].as_str().unwrap_or("unknown");
                if status != "draft" {
                    return Err(format!("{name} is {status}: only a draft can be approved"));
                }
            }
            let list = features.join(", ");
            let summary = if queue {
                format!("Approve {list} and add them to the queue in this order")
            } else {
                format!("Approve {list}")
            };
            propose(
                roots,
                chat,
                "approval",
                json!({ "features": features, "queue": queue }),
                &summary,
            )
        }
        "propose_ledger_remove" => {
            let feature = arguments["feature"]
                .as_str()
                .filter(|feature| feature_name_problem(feature).is_none())
                .ok_or_else(|| "feature must be a feature's name".to_string())?;
            // The provider's failure can name a path on this machine, so the agent is only told it failed.
            let refusal = provider
                .feature_removal_refusal(&project, feature)
                .map_err(|_| "the ledger could not be read".to_string())?;
            if let Some(why) = refusal {
                return Err(why);
            }
            // Named now, so the person knows where the ledger as it was will be before confirming.
            let backup = crate::ask_orq::ledger_backup_path(
                roots,
                &project,
                &crate::ask_orq::ledger_backup_file(feature),
            );
            let backup = backup.to_string_lossy();
            propose(
                roots,
                chat,
                "ledger_remove",
                json!({ "feature": feature, "backup": backup }),
                &format!(
                    "Remove {feature} from the ledger, after saving a backup of it to {backup}"
                ),
            )
        }
        "propose_worktree_remove" => {
            let branch = branch_arg(arguments)?;
            let worktree = kept_worktree(provider, &project, branch, "removed")?;
            if worktree["merged"] != true {
                let target = worktree["target"].as_str().unwrap_or("its target");
                return Err(format!(
                    "{branch} is not merged into {target}; it is not removed"
                ));
            }
            match explain::uncommitted(&worktree) {
                Some(false) => {}
                Some(true) => {
                    return Err(format!(
                        "{branch} has uncommitted changes; it is not removed"
                    ))
                }
                None => {
                    return Err(format!(
                        "whether {branch} has uncommitted changes cannot be told; it is not removed"
                    ))
                }
            }
            propose(
                roots,
                chat,
                "worktree_remove",
                json!({
                    "branch": branch,
                    "version": worktree["version"],
                    "bytes": worktree["bytes"],
                    "size": worktree["size"],
                }),
                &format!("Remove the worktree of {branch} and its branch"),
            )
        }
        "propose_worktree_clean" => {
            let branch = branch_arg(arguments)?;
            // The build output's own lookup finds the kept worktree, so the sized listing of every one is not read.
            not_in_active_run(provider, &project, branch, "cleaned")?;
            let output = provider
                .worktree_build_output(&project, branch)
                .map_err(|_| format!("the build output of {branch} could not be read"))?
                .ok_or_else(|| format!("this project has no kept worktree on {branch}"))?;
            let folders: Vec<&str> = rows(&output["folders"]).filter_map(Value::as_str).collect();
            if folders.is_empty() {
                return Err(format!(
                    "{branch} has no build output (target/ or node_modules/) to delete"
                ));
            }
            // A folder holding what git keeps is not only build output, so nothing of it is offered for deletion.
            if let Some(folder) = rows(&output["holding_source"]).find_map(Value::as_str) {
                return Err(format!(
                    "{branch}'s {folder}/ holds files git tracks or does not ignore; it is not cleaned"
                ));
            }
            let size = output["size"].as_str().unwrap_or("an unknown size");
            let listed = folders
                .iter()
                .map(|folder| format!("{folder}/"))
                .collect::<Vec<_>>()
                .join(" and ");
            propose(
                roots,
                chat,
                "worktree_clean",
                json!({
                    "branch": branch,
                    "worktree": output["worktree"],
                    "folders": folders,
                    "bytes": output["bytes"],
                    "size": size,
                }),
                &format!("Delete {listed} in the worktree of {branch}, freeing {size}"),
            )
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
        "explain_run" => {
            let run = run_arg(arguments)?;
            explain::explain_run(roots, &web, &base, run)
        }
        "run_setup" => explain::run_setup(roots, &web, &base, arguments),
        "server_status" => explain::server_status(provider.server()),
        "list_review_findings" => {
            let run = run_arg(arguments)?;
            explain::review_findings(roots, &web, &base, run)
        }
        "storage_status" => explain::storage_status(provider, &project),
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

/// The branch a call's `branch` argument names, if it can be a branch: parts that can each stand as a path's
/// segment, so it never names a way out of the worktrees folder.
fn branch_arg(arguments: &Value) -> Result<&str, String> {
    arguments["branch"]
        .as_str()
        .filter(|branch| branch.split('/').all(segment))
        .ok_or_else(|| "branch must be a kept worktree's branch".to_string())
}

/// Project `project`'s kept worktree on `branch`, as `storage_status` reads it; refused, saying why, when an
/// active run is on that branch or no kept worktree is. `done` says what would be done to it ("removed").
fn kept_worktree(
    provider: &dyn ProjectsProvider,
    project: &str,
    branch: &str,
    done: &str,
) -> Result<Value, String> {
    not_in_active_run(provider, project, branch, done)?;
    provider
        .kept_worktrees_of(project)
        .map_err(|_| "the project's kept worktrees could not be read".to_string())?
        .unwrap_or_default()
        .into_iter()
        .find(|worktree| worktree["branch"] == branch)
        .ok_or_else(|| format!("this project has no kept worktree on {branch}"))
}

/// Refused, saying which run, when an active run of project `project` is on `branch`; `done` says what would be
/// done to its worktree ("cleaned").
fn not_in_active_run(
    provider: &dyn ProjectsProvider,
    project: &str,
    branch: &str,
    done: &str,
) -> Result<(), String> {
    // The provider's failure can name a path on this machine, so the agent is only told it failed.
    let active = provider
        .worktree_active_run(project, branch)
        .map_err(|_| "the project's runs could not be read".to_string())?;
    match active {
        Some(run) => Err(format!(
            "{branch} is in active run {run}; it is not {done} while the run is on"
        )),
        None => Ok(()),
    }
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

/// The fields of a `propose_draft` call as the web's feature editor sends them, each checked: a name that can
/// only be a feature's, a description, and the optional dependencies, target files, test file and
/// parallelizable flag.
fn draft_fields(arguments: &Value) -> Result<Value, String> {
    let name = arguments["name"]
        .as_str()
        .ok_or_else(|| "name must be the draft's name".to_string())?;
    if let Some(problem) = feature_name_problem(name) {
        return Err(problem);
    }
    let description = arguments["description"]
        .as_str()
        .filter(|description| !description.trim().is_empty())
        .ok_or_else(|| "description must be the draft's spec".to_string())?;
    let mut fields = json!({ "name": name, "description": description });
    let names = |key: &str| -> Result<Option<Vec<&str>>, String> {
        match &arguments[key] {
            Value::Null => Ok(None),
            value => value
                .as_array()
                .and_then(|items| items.iter().map(Value::as_str).collect())
                .map(Some)
                .ok_or_else(|| format!("{key} must be a list of text")),
        }
    };
    if let Some(depends_on) = names("dependsOn")? {
        fields["depends_on"] = json!(depends_on);
    }
    if let Some(target_files) = names("targetFiles")? {
        fields["target_files"] = json!(target_files);
    }
    if let Some(test_file) = text(arguments, "testFile")? {
        fields["test_file"] = json!(test_file);
    }
    match &arguments["parallelizable"] {
        Value::Null => {}
        Value::Bool(parallelizable) => fields["parallelizable"] = json!(parallelizable),
        _ => return Err("parallelizable must be true or false".to_string()),
    }
    Ok(fields)
}

/// The feature names a call's `features` argument lists: at least one, none twice.
fn feature_names(arguments: &Value) -> Result<Vec<&str>, String> {
    let features: Vec<&str> = arguments["features"]
        .as_array()
        .filter(|features| !features.is_empty())
        .and_then(|features| features.iter().map(Value::as_str).collect())
        .ok_or_else(|| "features must be a list of feature names".to_string())?;
    for (n, name) in features.iter().enumerate() {
        if features[..n].contains(name) {
            return Err(format!("{name} is named twice"));
        }
    }
    Ok(features)
}

/// What `name` would need changed to be a feature name, `None` when it is one: only ASCII letters, digits,
/// '-', '_' and '.', and no leading '.', so it can never be a path. The ledger's own rule.
fn feature_name_problem(name: &str) -> Option<String> {
    if name.is_empty() {
        return Some("a feature name is required".to_string());
    }
    if name.starts_with('.') {
        return Some("a feature name may not start with '.'".to_string());
    }
    let (index, bad) = name
        .chars()
        .enumerate()
        .find(|(_, c)| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))?;
    Some(format!(
        "U+{:04X} at position {} is not allowed in a feature name; use letters, digits, '-', '_' or '.'",
        bad as u32,
        index + 1
    ))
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
                "explain_run" => (
                    "Why a run of the project failed or is blocked: its state, step, full reason and the runs it was resumed from or as; its steps in order with their outcome and setup notes; its implement and fix sessions' run_tests calls (newest 20) with their counts; its review rounds and findings; and, for a failed gate, the failing tests and the end of the gate log. Redacted and capped; a note says what was cut.",
                    json!({ "type": "object", "properties": { "run": { "type": "string", "description": "The run's id." } }, "required": ["run"], "additionalProperties": false }),
                ),
                "run_setup" => (
                    "How a run of the project was set up, or each of its last 5 runs newest first (recent): the MCP servers it locked (name, source, version) from its MCP setup, the setup notes, and each closing run_tests call that had a regressionScope with its passed, failed and durationMs. Redacted and capped; a note says what was cut.",
                    json!({ "type": "object", "properties": { "run": { "type": "string", "description": "The run's id." }, "recent": { "type": "boolean", "description": "true for the project's last 5 runs instead of one run." } }, "additionalProperties": false }),
                ),
                "server_status" => (
                    "This machine's orq server: the running orq version, the installed orq's version, whether a restart is waiting for idle, and the active runs on the machine it waits on (project, run, feature, step). Redacted and capped; a note says what was cut.",
                    none.clone(),
                ),
                "list_review_findings" => (
                    "A run of the project's review rounds, oldest first, and each round's findings: id, severity, category, state now (open, fixed, rejected or deferred), file and line, title, the reviewer's text and suggestion, and why it was rejected or deferred. Redacted and capped; a note says what was cut.",
                    json!({ "type": "object", "properties": { "run": { "type": "string", "description": "The run's id." } }, "required": ["run"], "additionalProperties": false }),
                ),
                "storage_status" => (
                    "The disk: its free space where the project's worktrees go (GB, rounded down), this machine's minimum free space to start a run and each project's own, and each worktree orq kept for the project: branch, size, merged into its target or not, uncommitted changes or not (null when unknown), commits not on the target and the run that made it. Worktrees of active runs are not listed. Redacted and capped; a note says what was cut.",
                    none.clone(),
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
                "propose_draft" => (
                    "Proposes adding a draft feature to the project's ledger, as `orq feature add` does. The name is checked now: it must be a feature name and not taken. Nothing is written: the person reads the full description in the chat and confirms or dismisses it; answers with the proposal's id.",
                    json!({ "type": "object", "properties": {
                        "name": { "type": "string", "description": "The draft's name: letters, digits, '-', '_' or '.'." },
                        "description": { "type": "string", "description": "The draft's spec, in full." },
                        "dependsOn": { "type": "array", "items": { "type": "string" }, "description": "The features it depends on." },
                        "targetFiles": { "type": "array", "items": { "type": "string" }, "description": "The files it is expected to change." },
                        "testFile": { "type": "string", "description": "Its test file." },
                        "parallelizable": { "type": "boolean", "description": "Whether it may run beside other features." }
                    }, "required": ["name", "description"], "additionalProperties": false }),
                ),
                "propose_approve" => (
                    "Proposes approving drafts of the project's ledger (draft to pending) and, with queue, adding them to the end of the queue in the order given. Nothing is changed: the person sees the proposal in the chat and confirms or dismisses it; answers with the proposal's id.",
                    json!({ "type": "object", "properties": {
                        "features": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "The drafts' names, in the order they are queued." },
                        "queue": { "type": "boolean", "default": false, "description": "true to also add them to the queue." }
                    }, "required": ["features"], "additionalProperties": false }),
                ),
                "propose_ledger_remove" => (
                    "Proposes removing an entry from the project's ledger, after a backup of the ledger is saved under orq's state; the card names the backup. A completed entry, one another entry depends on, or one in an active run is refused now. Nothing is removed: the person sees the proposal in the chat and confirms or dismisses it; answers with the proposal's id.",
                    json!({ "type": "object", "properties": { "feature": { "type": "string", "description": "The entry's name." } }, "required": ["feature"], "additionalProperties": false }),
                ),
                "propose_worktree_remove" => (
                    "Proposes removing a kept worktree and its branch, as `orq worktree remove` does. One not merged into its target, with uncommitted changes, or in an active run is refused now, saying which. Nothing is removed: the person sees the proposal in the chat and confirms or dismisses it; answers with the proposal's id.",
                    json!({ "type": "object", "properties": { "branch": { "type": "string", "description": "The worktree's branch, as storage_status lists it." } }, "required": ["branch"], "additionalProperties": false }),
                ),
                "propose_worktree_clean" => (
                    "Proposes deleting a kept worktree's build output (target/ for Rust, node_modules/ for JS) to free disk, keeping the worktree and its files; the card shows the size it frees. One in an active run is refused now. Nothing is deleted: the person sees the proposal in the chat and confirms or dismisses it; answers with the proposal's id.",
                    json!({ "type": "object", "properties": { "branch": { "type": "string", "description": "The worktree's branch, as storage_status lists it." } }, "required": ["branch"], "additionalProperties": false }),
                ),
                _ => ("The Todo list, which is the machine's, not one project's.", none.clone()),
            };
            json!({ "name": name, "description": description, "inputSchema": schema })
        })
        .collect()
}

/// Most bytes of `explain_run`'s answer as JSON text.
pub use explain::MAX_ANSWER_BYTES as EXPLAIN_RUN_MAX_BYTES;
/// Most bytes of `run_setup`'s answer as JSON text.
pub use explain::RUN_SETUP_MAX_BYTES;

/// `explain_run`: why a run failed or is blocked, put together from what orq recorded for it.
mod explain {
    use std::collections::{HashMap, HashSet};
    use std::io::{Read, Seek, SeekFrom};
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};

    use serde_json::{json, Value};

    use super::{rows, segment};
    use crate::storage::StorageRoots;

    /// Most bytes of `explain_run`'s answer as JSON text.
    pub const MAX_ANSWER_BYTES: usize = 32 * 1024;
    /// Most steps given, the newest.
    const MOST_STEPS: usize = 60;
    /// Most setup notes given, the newest.
    const MOST_SETUP_NOTES: usize = 10;
    /// Most `run_tests` calls given, the newest.
    const MOST_CALLS: usize = 20;
    /// Most review rounds given, the newest.
    const MOST_ROUNDS: usize = 5;
    /// Most findings given of one round.
    const MOST_FINDINGS: usize = 20;
    /// Most failing tests named.
    const MOST_FAILING_TESTS: usize = 20;
    /// How many of the gate log's last lines are given.
    const GATE_TAIL_LINES: usize = 40;
    /// Most characters of one gate log line.
    const LINE_CHARS: usize = 1000;
    /// Most characters of a step's reason, a note, a finding's title or a call's error.
    const TEXT_CHARS: usize = 300;
    /// Most characters of the run's reason: in full, short of a runaway one.
    const REASON_CHARS: usize = 8000;
    /// Most runs followed each way along the chain of resumes.
    const MOST_CHAIN: usize = 10;
    /// Most bytes read of a transcript or session log, from its end.
    const TRANSCRIPT_BYTES: u64 = 32 * 1024 * 1024;
    /// Most bytes read of a review ledger.
    const LEDGER_BYTES: u64 = 4 * 1024 * 1024;
    /// Most bytes read of the gate log, from its end.
    const GATE_TAIL_BYTES: u64 = 256 * 1024;
    /// The steps that run an implement or fix session.
    const SESSION_STEPS: [&str; 5] = [
        "implement_and_review",
        "gate_fix",
        "ci_fix",
        "rebase_fix",
        "design_fix",
    ];
    /// The gate's step.
    const GATE_STEP: &str = "verify";
    /// How many runs `run_setup` gives for `recent`, the newest.
    const RECENT_RUNS: usize = 5;
    /// Most bytes of `run_setup`'s answer as JSON text.
    pub const RUN_SETUP_MAX_BYTES: usize = 32 * 1024;
    /// Most MCP servers given of one run's setup.
    const MOST_SERVERS: usize = 40;
    /// Most closing `run_tests` calls given of one run, the newest.
    const MOST_SWEEPS: usize = 20;

    /// Run `run` of the project at web path `base`, explained: a run the web does not show for the project is
    /// not found.
    pub fn explain_run(
        roots: &StorageRoots,
        web: &dyn Fn(&str) -> Result<Value, String>,
        base: &str,
        run: &str,
    ) -> Result<Value, String> {
        let shown = web(&format!("{base}/runs/{run}"))?["run"].clone();
        let mut cut = Vec::new();
        let (events, worktree, logs) = run_files(roots, run);
        let reason = shown["ending_reason"]
            .as_str()
            .map(|reason| clip(reason, REASON_CHARS));
        let mut answer = json!({
            "run": {
                "run_id": run,
                "feature": shown["feature"],
                "state": shown["state"],
                "step": shown["stage"],
                "reason": reason,
                "chain": chain(web, base, run, &shown),
            },
            "steps": steps(&events, &mut cut),
            "run_tests": calls(&events, worktree.as_deref(), &logs, &mut cut),
            "reviews": reviews(worktree.as_deref(), &mut cut),
            "gate": gate(&events, &logs, &mut cut),
        });
        redact_all(&mut answer);
        fit(&mut answer, cut);
        Ok(answer)
    }

    /// What orq recorded of run `run`: its events, the worktree its record names and the folder of its logs.
    fn run_files(roots: &StorageRoots, run: &str) -> (Vec<Value>, Option<PathBuf>, PathBuf) {
        let dir = roots.state.join("runs").join(run);
        let events = read_events(&dir.join("events.jsonl"));
        (
            events,
            run_worktree(roots, run),
            roots.state.join("logs").join(run),
        )
    }

    /// The worktree run `run`'s record names.
    fn run_worktree(roots: &StorageRoots, run: &str) -> Option<PathBuf> {
        let record = roots.state.join("runs").join(run).join("run.json");
        read_file(&record, LEDGER_BYTES, false)
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|record| record["worktree"].as_str().map(PathBuf::from))
    }

    /// Most bytes of `list_review_findings`' answer as JSON text.
    pub const FINDINGS_MAX_BYTES: usize = 32 * 1024;
    /// Most review rounds `list_review_findings` gives, the newest.
    const MOST_LISTED_ROUNDS: usize = 10;
    /// Most findings `list_review_findings` gives of one round.
    const MOST_LISTED_FINDINGS: usize = 40;
    /// Most characters of a finding's text, suggestion or reason.
    const FINDING_TEXT_CHARS: usize = 2000;

    /// `list_review_findings`: run `run`'s review rounds, oldest first, each finding with its state now; a run
    /// the web does not show for the project at web path `base` is not found.
    pub fn review_findings(
        roots: &StorageRoots,
        web: &dyn Fn(&str) -> Result<Value, String>,
        base: &str,
        run: &str,
    ) -> Result<Value, String> {
        web(&format!("{base}/runs/{run}"))?;
        let worktree = run_worktree(roots, run);
        let read = |name: &str| {
            worktree
                .as_ref()
                .and_then(|worktree| read_file(&worktree.join(name), LEDGER_BYTES, false))
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        };
        let Some(ledger) = read(".tdd-review-rounds.json") else {
            return Ok(
                json!({ "run_id": run, "rounds": [], "note": "no review rounds could be read from the run's worktree" }),
            );
        };
        let live = read(".tdd-review-findings.json");
        let mut all: Vec<(&String, &Value)> = ledger
            .as_object()
            .into_iter()
            .flatten()
            .flat_map(|(scope, rounds)| rows(rounds).map(move |round| (scope, round)))
            .collect();
        all.sort_by(|a, b| a.1["recordedAt"].as_str().cmp(&b.1["recordedAt"].as_str()));
        let mut cut = Vec::new();
        let mut rounds: Vec<Value> = all
            .into_iter()
            .map(|(scope, round)| listed_round(round, live.as_ref().map(|live| &live[scope])))
            .collect();
        keep_newest(&mut rounds, MOST_LISTED_ROUNDS, "review rounds", &mut cut);
        let mut answer = json!({ "run_id": run, "rounds": rounds });
        if live.is_none() {
            answer["note"] = json!(
                "the run's live review findings could not be read, so each state is the one its round recorded"
            );
        }
        redact_all(&mut answer);
        fit_findings(&mut answer, cut);
        Ok(answer)
    }

    /// Review round `round` with each of its findings and its state now, from `live`, the findings the round's
    /// scope still holds (`None` when they cannot be read): a finding the round left open that the scope no
    /// longer holds was fixed, as a fix removes it.
    fn listed_round(round: &Value, live: Option<&Value>) -> Value {
        let sha = |key: &str| -> String {
            round[key]
                .as_str()
                .map_or(String::new(), |sha| sha.chars().take(12).collect())
        };
        let text = |value: &Value, most: usize| value.as_str().map(|text| clip(text, most));
        let findings: Vec<Value> = rows(&round["findings"])
            .take(MOST_LISTED_FINDINGS)
            .map(|finding| {
                let recorded = finding["status"].as_str();
                let now = live.map(|live| {
                    rows(live)
                        .find(|entry| entry["id"] == finding["id"] && !finding["id"].is_null())
                });
                let (state, reason) = match now {
                    Some(Some(entry)) => (entry["status"].as_str().or(recorded), &entry["reason"]),
                    Some(None) if recorded == Some("open") => (Some("fixed"), &Value::Null),
                    _ => (recorded, &finding["reason"]),
                };
                let claim = finding["claim"].as_str().unwrap_or("");
                let title = finding["title"]
                    .as_str()
                    .unwrap_or(super::first_line(claim));
                json!({
                    "id": scalar(&finding["id"]),
                    "severity": scalar(&finding["severity"]),
                    "category": scalar(&finding["category"]),
                    "state": state.map(|state| clip(state, TEXT_CHARS)),
                    "file": text(&finding["file"], TEXT_CHARS),
                    "line": scalar(&finding["line"]),
                    "title": clip(super::first_line(&crate::redact::redact(title)), TEXT_CHARS),
                    "text": clip(claim, FINDING_TEXT_CHARS),
                    "suggestion": text(&finding["suggestion"], FINDING_TEXT_CHARS),
                    "reason": text(reason, FINDING_TEXT_CHARS),
                })
            })
            .collect();
        let mut shown = json!({
            "round": scalar(&round["round"]),
            "reviewer": scalar(&round["reviewer"]),
            "model": scalar(&round["model"]),
            "range": format!("{}..{}", sha("start"), sha("head")),
            "decision": scalar(&round["decision"]),
            "recorded_at": scalar(&round["recordedAt"]),
            "findings": findings,
        });
        let more = rows(&round["findings"])
            .count()
            .saturating_sub(MOST_LISTED_FINDINGS);
        if more > 0 {
            shown["findings_more"] = json!(more);
        }
        shown
    }

    /// A ledger field as given, a text redacted and cut to [`TEXT_CHARS`]; a list or an object, which no round
    /// field should be, is left out as null.
    fn scalar(value: &Value) -> Value {
        match value {
            Value::String(text) => json!(clip(text, TEXT_CHARS)),
            Value::Array(_) | Value::Object(_) => Value::Null,
            value => value.clone(),
        }
    }

    /// Cuts `list_review_findings`' `answer` to [`FINDINGS_MAX_BYTES`] as JSON text, the oldest round first, then
    /// the newest round's last findings, and says in its `cut` what was cut, after the notes `cut` holds.
    fn fit_findings(answer: &mut Value, cut: Vec<String>) {
        let (mut rounds, mut findings) = (0usize, 0usize);
        loop {
            let mut notes = cut.clone();
            if rounds > 0 {
                notes.push(format!(
                    "the {rounds} oldest review rounds were cut to keep the answer under {FINDINGS_MAX_BYTES} bytes"
                ));
            }
            if findings > 0 {
                notes.push(format!(
                    "the last {findings} findings of the newest round were cut to keep the answer under {FINDINGS_MAX_BYTES} bytes"
                ));
            }
            answer["cut"] = json!(notes);
            if answer.to_string().len() <= FINDINGS_MAX_BYTES {
                return;
            }
            let Some(listed) = answer["rounds"].as_array_mut() else {
                return;
            };
            if listed.len() > 1 {
                listed.remove(0);
                rounds += 1;
                continue;
            }
            match listed
                .first_mut()
                .and_then(|round| round["findings"].as_array_mut())
                .filter(|items| !items.is_empty())
            {
                Some(items) => {
                    items.pop();
                    findings += 1;
                }
                None => return,
            }
        }
    }

    /// Most bytes of `storage_status`' answer as JSON text.
    pub const STORAGE_MAX_BYTES: usize = 32 * 1024;
    /// Most kept worktrees `storage_status` gives, in the web's order.
    const MOST_LISTED_WORKTREES: usize = 100;

    /// `storage_status`: the disk's free space, each start minimum and project `project`'s kept worktrees, as the
    /// web's storage status and `/api/storage/worktrees` give them, whether or not the web may act on them.
    pub fn storage_status(
        provider: &dyn crate::remote_inbox::ProjectsProvider,
        project: &str,
    ) -> Result<Value, String> {
        let status = provider
            .storage_status(project)?
            .ok_or_else(|| "this server cannot show the storage status".to_string())?;
        let all: Vec<Value> = provider
            .kept_worktrees_of(project)?
            .unwrap_or_default()
            .iter()
            .map(listed_worktree)
            .collect();
        let mut cut = Vec::new();
        let more = all.len().saturating_sub(MOST_LISTED_WORKTREES);
        if more > 0 {
            cut.push(format!(
                "the last {more} of {} worktrees were cut",
                all.len()
            ));
        }
        let worktrees: Vec<Value> = all.into_iter().take(MOST_LISTED_WORKTREES).collect();
        let mut answer = json!({
            "free_disk_gb": status["free_disk_gb"],
            "machine_min_free_disk_gb": status["machine_min_free_disk_gb"],
            "projects": status["projects"],
            "worktrees": worktrees,
        });
        clip_all(&mut answer, TEXT_CHARS);
        let (mut worktrees, mut projects) = (0usize, 0usize);
        loop {
            let mut notes = cut.clone();
            if worktrees > 0 {
                notes.push(format!(
                    "{worktrees} more worktrees were cut to keep the answer under {STORAGE_MAX_BYTES} bytes"
                ));
            }
            if projects > 0 {
                notes.push(format!(
                    "the last {projects} projects' minimums were cut to keep the answer under {STORAGE_MAX_BYTES} bytes"
                ));
            }
            answer["cut"] = json!(notes);
            if answer.to_string().len() <= STORAGE_MAX_BYTES {
                return Ok(answer);
            }
            // The worktrees go first, then the projects' minimums.
            let worktrees_left = rows(&answer["worktrees"]).next().is_some();
            let (listed, count) = if worktrees_left {
                (answer["worktrees"].as_array_mut(), &mut worktrees)
            } else {
                (answer["projects"].as_array_mut(), &mut projects)
            };
            match listed {
                Some(listed) if !listed.is_empty() => {
                    listed.pop();
                    *count += 1;
                }
                _ => return Ok(answer),
            }
        }
    }

    /// Every text in `value` redacted and cut to `most` characters.
    fn clip_all(value: &mut Value, most: usize) {
        match value {
            Value::String(text) => *text = clip(text, most),
            Value::Array(items) => items.iter_mut().for_each(|item| clip_all(item, most)),
            Value::Object(fields) => fields.values_mut().for_each(|field| clip_all(field, most)),
            _ => {}
        }
    }

    /// Kept worktree `worktree` as `/api/storage/worktrees` gives it, with whether it has uncommitted changes:
    /// a tracked or untracked file, not an ignored one; null when its files could not be read, or only some
    /// were listed and none of those are changes.
    fn listed_worktree(worktree: &Value) -> Value {
        let uncommitted = uncommitted(worktree);
        json!({
            "branch": worktree["branch"],
            "run": worktree["run"],
            "ending": worktree["ending"],
            "target": worktree["target"],
            "size": worktree["size"],
            "bytes": worktree["bytes"],
            "merged": worktree["merged"],
            "commits": worktree["commits"],
            "uncommitted": uncommitted,
        })
    }

    /// Whether kept worktree `worktree` has uncommitted changes: a tracked or untracked file, not an ignored
    /// one; `None` when its files could not be read, or only some were listed and none of those are changes.
    pub fn uncommitted(worktree: &Value) -> Option<bool> {
        let changed = rows(&worktree["files"]).any(|file| file["kind"] != "ignored");
        if worktree["files_unreadable"] == true {
            None
        } else if changed {
            Some(true)
        } else if worktree["more_files"].as_u64().unwrap_or(0) > 0 {
            None
        } else {
            Some(false)
        }
    }

    /// `run_setup`: how run `arguments.run` of the project at web path `base` was set up; a run the web does not
    /// show for the project is not found.
    pub fn run_setup(
        roots: &StorageRoots,
        web: &dyn Fn(&str) -> Result<Value, String>,
        base: &str,
        arguments: &Value,
    ) -> Result<Value, String> {
        let runs: Vec<String> = match (&arguments["run"], &arguments["recent"]) {
            (Value::Null, Value::Bool(true)) => {
                let listed = web(&format!("{base}/runs?limit={RECENT_RUNS}"))?;
                rows(&listed["runs"])
                    .filter_map(|run| run["run_id"].as_str())
                    .filter(|run| segment(run))
                    .take(RECENT_RUNS)
                    .map(str::to_string)
                    .collect()
            }
            (Value::String(_), Value::Null | Value::Bool(false)) => {
                let run = super::run_arg(arguments)?;
                web(&format!("{base}/runs/{run}"))?;
                vec![run.to_string()]
            }
            _ => {
                return Err(
                    "give either run (a run's id) or recent: true for the last 5 runs".to_string(),
                )
            }
        };
        let mut cut = Vec::new();
        let shown: Vec<Value> = runs
            .iter()
            .map(|run| setup_of(roots, run, &mut cut))
            .collect();
        let mut answer = json!({ "runs": shown });
        redact_all(&mut answer);
        fit_setup(&mut answer, cut);
        Ok(answer)
    }

    /// Run `run`'s setup: the MCP servers its setup locked, the notes it left and its closing `run_tests` calls.
    fn setup_of(roots: &StorageRoots, run: &str, cut: &mut Vec<String>) -> Value {
        let (events, worktree, logs) = run_files(roots, run);
        let setup = events
            .iter()
            .rev()
            .find(|event| event["kind"] == "mcp.setup");
        let text = |value: &Value| match value.as_str() {
            Some(text) => json!(clip(text, TEXT_CHARS)),
            None => value.clone(),
        };
        // `null`, not an empty list, when there was no setup: none locked and not known are not the same.
        let servers: Option<Vec<Value>> = setup.map(|event| {
            let all = rows(&event["payload"]["servers"]).count();
            if all > MOST_SERVERS {
                cut.push(format!(
                    "{run}: only the first {MOST_SERVERS} of its {all} MCP servers are given"
                ));
            }
            rows(&event["payload"]["servers"])
                .take(MOST_SERVERS)
                .map(|server| {
                    json!({ "name": text(&server["name"]), "source": text(&server["source"]), "version": text(&server["version"]) })
                })
                .collect()
        });
        let mut notes: Vec<Value> = setup
            .map(|event| {
                rows(&event["payload"]["notes"])
                    .filter_map(Value::as_str)
                    .map(|note| json!(clip(note, TEXT_CHARS)))
                    .collect()
            })
            .unwrap_or_default();
        keep_newest(
            &mut notes,
            MOST_SETUP_NOTES,
            &format!("setup notes of {run}"),
            cut,
        );
        // A session whose transcript cannot be read is named, so its closing calls are not taken for none.
        let (calls, mut missing) = session_calls(&events, worktree.as_deref(), &logs);
        keep_newest(
            &mut missing,
            MOST_SWEEPS,
            &format!("sessions of {run} whose transcript cannot be read"),
            cut,
        );
        let mut sweeps: Vec<Value> = calls
            .into_iter()
            .filter(|call| {
                call["regressionScope"]
                    .as_str()
                    .is_some_and(|scope| !scope.trim().is_empty() && scope != "skip")
            })
            .map(|call| {
                json!({
                    "step": call["step"],
                    "regressionScope": call["regressionScope"],
                    "passed": call["passed"],
                    "failed": call["failed"],
                    "durationMs": call["durationMs"],
                })
            })
            .collect();
        keep_newest(
            &mut sweeps,
            MOST_SWEEPS,
            &format!("closing run_tests calls of {run}"),
            cut,
        );
        let mut shown = json!({
            "run_id": run,
            "mcp_servers": servers,
            "setup_notes": notes,
            "closing_run_tests": sweeps,
            "missing_transcripts": missing,
        });
        if setup.is_none() {
            shown["mcp_setup"] = json!(
                "this run recorded no MCP setup: it has no mcp.setup event, so which versions it used is not known"
            );
        }
        shown
    }

    /// Cuts `run_setup`'s `answer` to [`RUN_SETUP_MAX_BYTES`] as JSON text, the oldest run's oldest parts first,
    /// and says in its `cut` what was cut, after the notes `cut` already holds.
    fn fit_setup(answer: &mut Value, cut: Vec<String>) {
        // Within a run: its oldest closing calls, its oldest notes, then its last servers.
        const PARTS: [(&str, &str, bool); 3] = [
            ("closing_run_tests", "closing run_tests calls", true),
            ("setup_notes", "setup notes", true),
            ("mcp_servers", "MCP servers", false),
        ];
        let runs = answer["runs"].as_array().map_or(0, Vec::len);
        let mut dropped = vec![[0usize; PARTS.len()]; runs];
        loop {
            let mut notes = cut.clone();
            for (run, counts) in dropped.iter().enumerate() {
                for ((_, what, _), count) in PARTS.iter().zip(counts) {
                    if *count > 0 {
                        let id = answer["runs"][run]["run_id"].as_str().unwrap_or("");
                        notes.push(format!(
                            "{id}: {count} {what} were cut to keep the answer under {RUN_SETUP_MAX_BYTES} bytes"
                        ));
                    }
                }
            }
            answer["cut"] = json!(notes);
            if answer.to_string().len() <= RUN_SETUP_MAX_BYTES {
                return;
            }
            // The oldest run is the last; the newest run is cut only once every older one has nothing left.
            let next = (0..runs).rev().find_map(|run| {
                PARTS
                    .iter()
                    .position(|(key, _, _)| {
                        answer["runs"][run][key]
                            .as_array()
                            .is_some_and(|items| !items.is_empty())
                    })
                    .map(|part| (run, part))
            });
            let Some((run, part)) = next else {
                return;
            };
            let (key, _, oldest_first) = PARTS[part];
            if let Some(items) = answer["runs"][run][key].as_array_mut() {
                if oldest_first {
                    items.remove(0);
                } else {
                    items.pop();
                }
            }
            dropped[run][part] += 1;
        }
    }

    /// The runs `run` was resumed from, oldest first, then `run`, then the runs it was resumed as: each its id and
    /// state.
    fn chain(
        web: &dyn Fn(&str) -> Result<Value, String>,
        base: &str,
        run: &str,
        shown: &Value,
    ) -> Vec<Value> {
        let mut seen = HashSet::from([run.to_string()]);
        let mut follow = |key: &str| {
            let mut found = Vec::new();
            let mut next = shown[key].as_str().map(str::to_string);
            while let Some(id) = next.take() {
                if found.len() >= MOST_CHAIN || !segment(&id) || !seen.insert(id.clone()) {
                    break;
                }
                match web(&format!("{base}/runs/{id}")) {
                    Ok(body) => {
                        found.push(json!({ "run_id": id, "state": body["run"]["state"] }));
                        next = body["run"][key].as_str().map(str::to_string);
                    }
                    Err(_) => found.push(json!({ "run_id": id, "state": "unknown" })),
                }
            }
            found
        };
        let mut before = follow("resumed_from");
        let after = follow("resumed_as");
        before.reverse();
        before.push(json!({ "run_id": run, "state": shown["state"], "this_run": true }));
        before.extend(after);
        before
    }

    /// The run's steps in order, each with its outcome, and the notes its setup left.
    fn steps(events: &[Value], cut: &mut Vec<String>) -> Value {
        let mut steps: Vec<Value> = Vec::new();
        let mut notes: Vec<Value> = Vec::new();
        for event in events {
            let kind = event["kind"].as_str().unwrap_or("");
            if kind == "mcp.setup" {
                notes.extend(
                    rows(&event["payload"]["notes"])
                        .filter_map(Value::as_str)
                        .map(|note| json!(clip(note, TEXT_CHARS))),
                );
                continue;
            }
            let Some(outcome) = kind.strip_prefix("stage.") else {
                continue;
            };
            let step = &event["stage"];
            let attempt = &event["attempt"];
            if outcome == "started" {
                steps.push(json!({ "step": step, "attempt": attempt, "outcome": "running", "at": event["occurred_at"] }));
                continue;
            }
            if !matches!(outcome, "completed" | "failed" | "skipped") {
                continue;
            }
            let at = steps.iter().rposition(|shown| {
                shown["step"] == *step
                    && shown["attempt"] == *attempt
                    && shown["outcome"] == "running"
            });
            let at = at.unwrap_or_else(|| {
                steps.push(json!({ "step": step, "attempt": attempt, "at": event["occurred_at"] }));
                steps.len() - 1
            });
            steps[at]["outcome"] = json!(outcome);
            if let Some(reason) = event["payload"]["reason"].as_str() {
                steps[at]["reason"] = json!(clip(reason, TEXT_CHARS));
            }
        }
        keep_newest(&mut steps, MOST_STEPS, "steps", cut);
        keep_newest(&mut notes, MOST_SETUP_NOTES, "setup notes", cut);
        json!({ "steps": steps, "setup_notes": notes })
    }

    /// The `run_tests` calls of the run's implement and fix sessions, newest last, read from each session's
    /// Claude session file or its session log; a session whose transcript cannot be read is named as missing.
    fn calls(
        events: &[Value],
        worktree: Option<&Path>,
        logs: &Path,
        cut: &mut Vec<String>,
    ) -> Value {
        let (mut calls, missing) = session_calls(events, worktree, logs);
        keep_newest(&mut calls, MOST_CALLS, "run_tests calls", cut);
        json!({ "calls": calls, "missing": missing })
    }

    /// Every `run_tests` call of the run's implement and fix sessions, oldest first, and the sessions whose
    /// transcript could not be read.
    fn session_calls(
        events: &[Value],
        worktree: Option<&Path>,
        logs: &Path,
    ) -> (Vec<Value>, Vec<Value>) {
        let claude = claude_dir();
        let mut calls = Vec::new();
        let mut missing = Vec::new();
        let mut read = HashSet::new();
        let sessions = events.iter().filter(|event| {
            event["kind"] == "stage.started"
                && event["stage"]
                    .as_str()
                    .is_some_and(|step| SESSION_STEPS.contains(&step))
        });
        for event in sessions {
            let session = event["payload"]["session_id"]
                .as_str()
                .filter(|id| segment(id));
            let mut sources = Vec::new();
            if let (Some(id), Some(claude), Some(worktree)) = (session, &claude, worktree) {
                sources.push(
                    claude
                        .join("projects")
                        .join(project_folder(worktree))
                        .join(format!("{id}.jsonl")),
                );
            }
            if let Some(log) = event["payload"]["log"]
                .as_str()
                .map(PathBuf::from)
                .filter(|log| log.parent() == Some(logs))
            {
                sources.push(log);
            }
            // A session an earlier step already ran in was read then: skip it before reading it again.
            if sources.iter().any(|path| read.contains(path)) {
                continue;
            }
            let label =
                json!({ "step": event["stage"], "attempt": event["attempt"], "session": session });
            let found = sources
                .into_iter()
                .find_map(|path| read_file(&path, TRANSCRIPT_BYTES, true).map(|text| (path, text)));
            match found {
                Some((path, text)) => {
                    read.insert(path);
                    calls.extend(run_tests_calls(&text, &label));
                }
                None => {
                    let mut gone = label;
                    gone["transcript"] =
                        json!("missing: no session file or log of this session could be read");
                    missing.push(gone);
                }
            }
        }
        (calls, missing)
    }

    /// The `run_tests` calls in transcript `text` (Claude's or pi's JSON lines), each with the test file the
    /// feature or drill-down it ran under named, its regression scope and its reply's counts or error.
    fn run_tests_calls(text: &str, label: &Value) -> Vec<Value> {
        let mut calls: Vec<Value> = Vec::new();
        let mut by_id: HashMap<String, usize> = HashMap::new();
        let mut test_files: Vec<Value> = Vec::new();
        for line in text.lines() {
            let Ok(entry) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let message = &entry["message"];
            // pi's reply to a tool call is a message of its own.
            if message["role"] == "toolResult" {
                if let Some(&at) = message["toolCallId"].as_str().and_then(|id| by_id.get(id)) {
                    answered(
                        &mut calls[at],
                        &message["content"],
                        message["isError"] == true,
                    );
                }
                continue;
            }
            for item in rows(&message["content"]) {
                match item["type"].as_str() {
                    Some(kind @ ("tool_use" | "toolCall")) => {
                        let input = if kind == "tool_use" {
                            &item["input"]
                        } else {
                            &item["arguments"]
                        };
                        let name = item["name"].as_str().unwrap_or("");
                        match name.rsplit("__").next().unwrap_or(name) {
                            "init_feature" => test_files = vec![input["testFile"].clone()],
                            "drill_down" => test_files.push(input["testFile"].clone()),
                            "return_to_parent" | "abandon_drill_down" => {
                                if test_files.len() > 1 {
                                    test_files.pop();
                                }
                            }
                            "run_tests" => {
                                let mut call = label.clone();
                                call["testFile"] =
                                    test_files.last().cloned().unwrap_or(Value::Null);
                                call["regressionScope"] = match &input["regressionScope"] {
                                    Value::String(scope) => json!(clip(scope, TEXT_CHARS)),
                                    scope => scope.clone(),
                                };
                                if let Some(id) = item["id"].as_str() {
                                    by_id.insert(id.to_string(), calls.len());
                                }
                                calls.push(call);
                            }
                            _ => {}
                        }
                    }
                    Some("tool_result") => {
                        if let Some(&at) = item["tool_use_id"].as_str().and_then(|id| by_id.get(id))
                        {
                            answered(&mut calls[at], &item["content"], item["is_error"] == true);
                        }
                    }
                    _ => {}
                }
            }
        }
        calls
    }

    /// Fills `call` with its reply `content`: the counts and duration it gave, or its error.
    fn answered(call: &mut Value, content: &Value, is_error: bool) {
        let text = match content {
            Value::String(text) => text.clone(),
            content => rows(content)
                .filter_map(|item| item["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        };
        if is_error {
            call["error"] = json!(clip(&text, TEXT_CHARS));
            return;
        }
        let Ok(reply) = serde_json::from_str::<Value>(&text) else {
            return;
        };
        let result = reply.get("testResult").unwrap_or(&reply);
        for key in ["passed", "failed", "durationMs"] {
            call[key] = result[key].clone();
        }
        if let Some(error) = reply["error"].as_str() {
            call["error"] = json!(clip(error, TEXT_CHARS));
        }
    }

    /// The review rounds of the review ledger left in the run's worktree, newest last.
    fn reviews(worktree: Option<&Path>, cut: &mut Vec<String>) -> Value {
        let Some(ledger) = worktree
            .and_then(|worktree| {
                read_file(
                    &worktree.join(".tdd-review-rounds.json"),
                    LEDGER_BYTES,
                    false,
                )
            })
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        else {
            return json!({ "rounds": [], "note": "no review rounds could be read from the run's worktree" });
        };
        let mut all: Vec<&Value> = ledger
            .as_object()
            .into_iter()
            .flat_map(|scopes| scopes.values())
            .flat_map(rows)
            .collect();
        all.sort_by(|a, b| a["recordedAt"].as_str().cmp(&b["recordedAt"].as_str()));
        let mut rounds: Vec<Value> = all
            .into_iter()
            .map(|round| {
                // The first 12 characters, not bytes: a malformed ledger can hold any text.
                let sha = |key: &str| -> String {
                    round[key]
                        .as_str()
                        .map_or(String::new(), |sha| sha.chars().take(12).collect())
                };
                let findings: Vec<Value> = rows(&round["findings"])
                    .take(MOST_FINDINGS)
                    .map(|finding| {
                        let title = finding["title"]
                            .as_str()
                            .or(finding["claim"].as_str())
                            .unwrap_or("");
                        json!({
                            "id": finding["id"],
                            "severity": finding["severity"],
                            "state": finding["status"],
                            "title": clip(
                                super::first_line(&crate::redact::redact(title)),
                                TEXT_CHARS
                            ),
                        })
                    })
                    .collect();
                let mut shown = json!({
                    "round": round["round"],
                    "reviewer": round["reviewer"],
                    "model": round["model"],
                    "range": format!("{}..{}", sha("start"), sha("head")),
                    "decision": round["decision"],
                    "recorded_at": round["recordedAt"],
                    "findings": findings,
                });
                let more = rows(&round["findings"])
                    .count()
                    .saturating_sub(MOST_FINDINGS);
                if more > 0 {
                    shown["findings_more"] = json!(more);
                }
                shown
            })
            .collect();
        keep_newest(&mut rounds, MOST_ROUNDS, "review rounds", cut);
        json!({ "rounds": rounds })
    }

    /// The run's last gate, when it failed: its reason, failing tests and the end of its log; `null` otherwise.
    fn gate(events: &[Value], logs: &Path, cut: &mut Vec<String>) -> Value {
        let last = events.iter().rev().find(|event| {
            event["stage"] == GATE_STEP
                && matches!(
                    event["kind"].as_str(),
                    Some("stage.completed" | "stage.failed" | "stage.skipped")
                )
        });
        let Some(failed) = last.filter(|event| event["kind"] == "stage.failed") else {
            return Value::Null;
        };
        let payload = &failed["payload"];
        let named: Vec<&str> = rows(&payload["failed_tests"])
            .filter_map(|test| test["name"].as_str())
            .collect();
        let more = named.len().saturating_sub(MOST_FAILING_TESTS)
            + payload["failed_tests_more"].as_u64().unwrap_or(0) as usize;
        let failing: Vec<Value> = named
            .iter()
            .take(MOST_FAILING_TESTS)
            .map(|name| json!(clip(name, TEXT_CHARS)))
            .collect();
        let mut shown = json!({
            "reason": payload["reason"].as_str().map(|reason| clip(reason, TEXT_CHARS)),
            "failing_tests": failing,
            "failing_tests_more": more,
            "log_tail": [],
        });
        let log = payload["log"]
            .as_str()
            .map(PathBuf::from)
            .filter(|log| log.parent() == Some(logs));
        match log.and_then(|log| read_file(&log, GATE_TAIL_BYTES, true)) {
            Some(text) => {
                let text = crate::redact::redact(&text);
                let lines: Vec<&str> = text.lines().collect();
                let tail = &lines[lines.len().saturating_sub(GATE_TAIL_LINES)..];
                let long = tail.iter().any(|line| line.chars().count() > LINE_CHARS);
                shown["log_tail"] = json!(tail
                    .iter()
                    .map(|line| clip(line, LINE_CHARS))
                    .collect::<Vec<_>>());
                if long {
                    cut.push(format!(
                        "gate log lines longer than {LINE_CHARS} characters were shortened"
                    ));
                }
            }
            None => shown["log"] = json!("the gate log could not be read"),
        }
        shown
    }

    /// Cuts `answer` to [`MAX_ANSWER_BYTES`] as JSON text, the oldest parts first, and says in its `cut` what was
    /// cut, after the notes `cut` already holds.
    fn fit(answer: &mut Value, mut cut: Vec<String>) {
        // The oldest parts first: the run's steps, the calls, the review rounds, then the gate log's lines.
        const PARTS: [(&str, &str); 7] = [
            ("/steps/steps", "steps"),
            ("/steps/setup_notes", "setup notes"),
            ("/run_tests/calls", "run_tests calls"),
            ("/reviews/rounds", "review rounds"),
            ("/gate/log_tail", "gate log lines"),
            ("/gate/failing_tests", "failing test names"),
            ("/run_tests/missing", "missing transcript notes"),
        ];
        let mut dropped = [0usize; PARTS.len()];
        loop {
            let mut notes = cut.clone();
            for ((_, what), count) in PARTS.iter().zip(dropped) {
                if count > 0 {
                    notes.push(format!(
                        "the {count} oldest {what} were cut to keep the answer under {MAX_ANSWER_BYTES} bytes"
                    ));
                }
            }
            answer["cut"] = json!(notes);
            if answer.to_string().len() <= MAX_ANSWER_BYTES {
                return;
            }
            let next = PARTS.iter().position(|(pointer, _)| {
                answer
                    .pointer(pointer)
                    .and_then(Value::as_array)
                    .is_some_and(|items| !items.is_empty())
            });
            match next {
                Some(n) => {
                    if let Some(items) =
                        answer.pointer_mut(PARTS[n].0).and_then(Value::as_array_mut)
                    {
                        items.remove(0);
                    }
                    dropped[n] += 1;
                }
                None => {
                    // Only the reason is left to make it too long.
                    if let Some(reason) = answer["run"]["reason"].as_str() {
                        answer["run"]["reason"] = json!(clip(reason, TEXT_CHARS));
                        cut.push("the run's reason was shortened".to_string());
                    }
                    answer["cut"] = json!(cut);
                    return;
                }
            }
        }
    }

    /// Keeps the newest `most` of `items` (the last), noting in `cut` how many older `what` were left out.
    fn keep_newest(items: &mut Vec<Value>, most: usize, what: &str, cut: &mut Vec<String>) {
        if items.len() > most {
            let older = items.len() - most;
            items.drain(..older);
            cut.push(format!(
                "only the newest {most} {what} are given; {older} older were left out"
            ));
        }
    }

    /// Most active runs `server_status` names.
    const MOST_ACTIVE_RUNS: usize = 50;
    /// Most characters of each text `server_status` gives.
    const STATUS_TEXT_CHARS: usize = 200;

    /// `server_status`: the running and installed orq builds, whether a restart waits for idle, and the
    /// machine's active runs it waits on, from `server`; `None` when this tool server cannot see one.
    pub fn server_status(
        server: Option<&dyn crate::remote_inbox::ServerControl>,
    ) -> Result<Value, String> {
        let server = server.ok_or_else(|| "this tool server cannot see orq serve".to_string())?;
        let status = server.status();
        let text = |value: &Value| value.as_str().map(|text| clip(text, STATUS_TEXT_CHARS));
        let waiting = status["restart_pending"] == true;
        let mut active_runs: Vec<Value> = rows(&status["active_runs"])
            .map(|run| {
                json!({
                    "project": text(&run["project"]),
                    "run": text(&run["run"]),
                    "feature": text(&run["feature"]),
                    "step": text(&run["step"]),
                })
            })
            .collect();
        let active = active_runs.len();
        let unreadable = text(&status["active_runs_unreadable"]);
        let restart = match (waiting, active) {
            (false, _) => "no restart is waiting".to_string(),
            // A run it cannot read may be active, and the restart waits for it.
            (true, _) if unreadable.is_some() => {
                "a restart is waiting for idle, and the runs cannot be read, so which runs it waits for is not known"
                    .to_string()
            }
            (true, 0) => "a restart is waiting for idle; no run is active".to_string(),
            (true, 1) => {
                "a restart is waiting for idle: for the 1 active run below to end".to_string()
            }
            (true, n) => {
                format!("a restart is waiting for idle: for the {n} active runs below to end")
            }
        };
        let mut answer = json!({
            "running": text(&status["running"]),
            "installed": text(&status["installed"]),
            "newer_installed": status["newer_installed"] == true,
            "restart_waiting": waiting,
            "restart": restart,
        });
        if active > MOST_ACTIVE_RUNS {
            active_runs.truncate(MOST_ACTIVE_RUNS);
            answer["cut"] = json!([format!(
                "only the first {MOST_ACTIVE_RUNS} of the {active} active runs are given"
            )]);
        }
        answer["active_runs"] = Value::Array(active_runs);
        if let Some(why) = unreadable {
            answer["active_runs_unreadable"] = json!(why);
        }
        redact_all(&mut answer);
        Ok(answer)
    }

    /// Every text in `value`, redacted as the web redacts.
    fn redact_all(value: &mut Value) {
        match value {
            Value::String(text) => *text = crate::redact::redact(text),
            Value::Array(items) => items.iter_mut().for_each(redact_all),
            Value::Object(fields) => fields.values_mut().for_each(redact_all),
            _ => {}
        }
    }

    /// `text` redacted, then cut to `most` characters, with `…` when it was cut: redacted whole first, so a cut
    /// cannot leave the start of a secret too short to be recognised.
    fn clip(text: &str, most: usize) -> String {
        let text = crate::redact::redact(text);
        match text.char_indices().nth(most) {
            Some((end, _)) => format!("{}…", &text[..end]),
            None => text.to_string(),
        }
    }

    /// The run's events, each line of its `events.jsonl` that reads as JSON, its `type` given as `kind`; none when
    /// it cannot be read.
    fn read_events(path: &Path) -> Vec<Value> {
        read_file(path, TRANSCRIPT_BYTES, true)
            .map(|text| {
                text.lines()
                    .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                    .map(|mut event| {
                        event["kind"] = event["type"].take();
                        event
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Where Claude keeps its session files: `CLAUDE_CONFIG_DIR`, else `~/.claude`.
    fn claude_dir() -> Option<PathBuf> {
        std::env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".claude")))
    }

    /// The folder Claude keeps the session files of `worktree` in: its path with every character but a letter or
    /// digit made `-`.
    fn project_folder(worktree: &Path) -> String {
        worktree
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect()
    }

    /// The text of the plain file at `path`, never a link, a FIFO or a device: at most `most` bytes, from its end
    /// when `from_end` (starting at a whole line). `None` when it cannot be read.
    fn read_file(path: &Path, most: u64, from_end: bool) -> Option<String> {
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() {
            return None;
        }
        let start = if from_end {
            meta.len().saturating_sub(most)
        } else {
            0
        };
        file.seek(SeekFrom::Start(start)).ok()?;
        let mut bytes = Vec::new();
        file.take(most).read_to_end(&mut bytes).ok()?;
        if start > 0 {
            let first = bytes
                .iter()
                .position(|b| *b == b'\n')
                .map_or(bytes.len(), |at| at + 1);
            bytes.drain(..first);
        }
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}
