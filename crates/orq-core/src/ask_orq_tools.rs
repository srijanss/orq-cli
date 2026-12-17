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
pub const TOOLS: [&str; 29] = [
    "list_runs",
    "get_run",
    "explain_run",
    "run_setup",
    "server_status",
    "list_review_findings",
    "storage_status",
    "mcp_versions",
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
    "propose_mcp_sync",
    "suggest_actions",
];

/// What counts as a quick fix, in the one text every drafter (Draft with orq's prompt, Ask orq's `propose_draft`) is
/// told, so they never drift apart.
pub const QUICK_FIX_RULE: &str = "A quick fix is a small change with a clear expected result: it changes a few files at most (up to 5); \
it needs no migration, no new model, URL, setting or dependency; and it touches nothing about sign-in, permissions, \
payments, secrets or other security paths, however small the change is.";

/// The ledger kinds a draft may have, as `propose_draft`'s `kind` takes them.
const DRAFT_KINDS: [&str; 4] = ["tdd", "refactor", "chore", "investigate"];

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

/// The tools that only read, which the web's tools menu may run without the model: no proposal and no write.
pub const READ_TOOLS: [&str; 13] = [
    "list_runs",
    "get_run",
    "explain_run",
    "run_setup",
    "server_status",
    "list_review_findings",
    "storage_status",
    "mcp_versions",
    "queue_list",
    "list_features",
    "get_feature",
    "reviews_waiting",
    "list_todos",
];

/// Read tool `tool` called with `arguments` for chat `chat`, straight from the web's tools menu: the same code,
/// redaction and caps as the MCP server's call of it. Any other tool is refused.
pub fn call_read(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    chat: &str,
    tool: &str,
    arguments: &Value,
) -> Result<Value, String> {
    if !READ_TOOLS.contains(&tool) {
        return Err(format!("there is no read tool named {tool:?}"));
    }
    call(roots, provider, chat, tool, arguments)
}

/// The tools that only propose an action, which the web's Actions forms and the agent's suggested chips may start:
/// each stores a card and changes nothing until the person confirms it.
pub const PROPOSAL_TOOLS: [&str; 12] = [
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
    "propose_mcp_sync",
];

/// Proposal tool `tool` called with `arguments` for chat `chat`, straight from the web (an Actions form or a
/// chip): the same checks when it is made and the same card as the agent's call of it. Its proposal's id; any
/// other tool is refused.
pub fn call_proposal(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    chat: &str,
    tool: &str,
    arguments: &Value,
) -> Result<String, String> {
    if !PROPOSAL_TOOLS.contains(&tool) {
        return Err(format!("there is no proposal tool named {tool:?}"));
    }
    let proposed = call(roots, provider, chat, tool, arguments)?;
    proposed["proposal"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| "the proposal could not be stored".to_string())
}

/// Tool `tool`'s plain name, as the tools menu and a chat's tool card show it.
pub fn title(tool: &str) -> &'static str {
    match tool {
        "list_runs" => "Runs",
        "get_run" => "Run",
        "explain_run" => "Explain run",
        "run_setup" => "Run setup",
        "server_status" => "Server status",
        "list_review_findings" => "Review findings",
        "storage_status" => "Storage",
        "mcp_versions" => "MCP versions",
        "queue_list" => "Queue",
        "list_features" => "Features",
        "get_feature" => "Feature",
        "reviews_waiting" => "Reviews waiting",
        "list_todos" => "Todos",
        _ => "Tool",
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
    if tool == "suggest_actions" {
        return crate::ask_orq::suggest(roots, chat, arguments);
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
        "mcp_versions" => mcp::versions(provider),
        "propose_mcp_sync" => mcp::propose(roots, provider, chat, arguments),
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
    match &arguments["quick_fix"] {
        Value::Null => {}
        Value::Bool(quick_fix) => fields["quick_fix"] = json!(quick_fix),
        _ => return Err("quick_fix must be true or false".to_string()),
    }
    if let Some(kind) = text(arguments, "kind")? {
        if !DRAFT_KINDS.contains(&kind.as_str()) {
            return Err("kind must be tdd, refactor, chore or investigate".to_string());
        }
        fields["kind"] = json!(kind);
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
                "mcp_versions" => (
                    "The MCP servers mcpctl manages for each project orq can see (not only this chat's), from its .mcpctl.toml and .mcpctl.lock: each server's pin, the version the main checkout locked, the newest release at its source (null when it cannot be read) and whether the pin accepts it (null when that cannot be told), and each run worktree's locked versions. Redacted and capped; a note says what was cut.",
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
                        "parallelizable": { "type": "boolean", "description": "Whether it may run beside other features." },
                        "quick_fix": { "type": "boolean", "description": format!("Whether the draft is a quick fix, which runs in the light lane. {QUICK_FIX_RULE} Leave it out (false) when in doubt.") },
                        "kind": { "type": "string", "enum": DRAFT_KINDS, "description": "How the work is done: tdd (the default), refactor, chore or investigate." }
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
                "propose_mcp_sync" => (
                    "Proposes syncing an MCP server to the newest release at its source in each project orq can see where its pin accepts that release: on confirm, for each project in turn, it waits while one of its runs is setting up, runs mcpctl sync in the main checkout, then copies the main checkout's .mcpctl.toml and .mcpctl.lock into each of its run worktrees. A pin is never changed: a release no pin accepts is reported on the card, not synced. A project whose sync fails is left as it was, its card line showing mcpctl's last line, and the others go on. Nothing runs until the person confirms; answers with the proposal's id.",
                    json!({ "type": "object", "properties": { "mcp": { "type": "string", "description": "The MCP server's name, as mcp_versions lists it." } }, "required": ["mcp"], "additionalProperties": false }),
                ),
                "suggest_actions" => (
                    "Ends your reply with up to 3 suggested actions, shown under it as chips with a short label (\"Resume with this answer\", \"Draft a fix\"); a reply may end with at most 3 in all. Each names a propose_* tool and its filled arguments. Nothing is proposed or changed now: tapping a chip makes that proposal's card, with its usual checks, which the person still confirms or dismisses. Call it last, only when an action clearly follows from your answer.",
                    json!({ "type": "object", "properties": {
                        "suggestions": { "type": "array", "minItems": 1, "maxItems": crate::ask_orq::MOST_CHIPS, "items": { "type": "object", "properties": {
                            "label": { "type": "string", "minLength": 1, "maxLength": crate::ask_orq::MAX_CHIP_LABEL_CHARS, "description": "The chip's short label." },
                            "tool": { "type": "string", "enum": PROPOSAL_TOOLS, "description": "The proposal tool the chip calls." },
                            "arguments": { "type": "object", "description": "That tool's arguments, filled in." }
                        }, "required": ["label", "tool", "arguments"], "additionalProperties": false } }
                    }, "required": ["suggestions"], "additionalProperties": false }),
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
        // The worktrees go first, then the projects' minimums.
        cut_to_fit(
            &mut answer,
            ["worktrees", "projects"],
            STORAGE_MAX_BYTES,
            |[worktrees, projects]| {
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
                json!(notes)
            },
        );
        Ok(answer)
    }

    /// Cuts the last entries of `answer`'s lists `lists`, all of the first list's before any of the next one's,
    /// until `answer` as JSON text, with its `cut` set to what `notes` gives for the counts cut of each list, is
    /// at most `most` bytes, or no entry is left to cut. Each entry is serialized once and the answer's size
    /// worked out from those sizes, so a long list costs no more than a few passes over it.
    fn cut_to_fit<const N: usize>(
        answer: &mut Value,
        lists: [&str; N],
        most: usize,
        notes: impl Fn([usize; N]) -> Value,
    ) {
        let mut counts = [0usize; N];
        answer["cut"] = notes(counts);
        let mut size = answer.to_string().len();
        if size <= most {
            return;
        }
        // The answer's bytes besides its notes; the notes' size is added back for each count tried.
        size -= answer["cut"].to_string().len();
        for (count, list) in lists.iter().enumerate() {
            let sizes: Vec<usize> = rows(&answer[*list]).map(|e| e.to_string().len()).collect();
            while size + notes(counts).to_string().len() > most && counts[count] < sizes.len() {
                let left = sizes.len() - counts[count] - 1;
                // The entry and, unless it was the only one left, the comma before it.
                size -= sizes[left] + usize::from(left > 0);
                counts[count] += 1;
            }
            if let Some(items) = answer[*list].as_array_mut() {
                items.truncate(sizes.len() - counts[count]);
            }
        }
        answer["cut"] = notes(counts);
        debug_assert_eq!(
            answer.to_string().len(),
            size + answer["cut"].to_string().len()
        );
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
            // The sources in order, the session file first: the first one that can be read is the session's. One
            // an earlier step already read comes first means that step ran in this session: it was read then.
            let mut found = None;
            let mut already_read = false;
            for path in sources {
                if read.contains(&path) {
                    already_read = true;
                    break;
                }
                if let Some(text) = read_file(&path, TRANSCRIPT_BYTES, true) {
                    found = Some((path, text));
                    break;
                }
            }
            if already_read {
                continue;
            }
            let label =
                json!({ "step": event["stage"], "attempt": event["attempt"], "session": session });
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
    pub(super) fn read_file(path: &Path, most: u64, from_end: bool) -> Option<String> {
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

/// `mcp_versions` and `propose_mcp_sync`: the MCP servers mcpctl manages for each project orq can see, read from
/// its `.mcpctl.toml` (names and pins) and `.mcpctl.lock` (locked versions), and the newest release at each one's
/// source.
pub mod mcp {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    use serde_json::{json, Value};

    use crate::remote_inbox::{McpProject, ProjectsProvider};

    /// The project's MCP servers, with their pins: mcpctl's manifest.
    pub const MANIFEST: &str = ".mcpctl.toml";
    /// The versions mcpctl locked them at.
    pub const LOCK: &str = ".mcpctl.lock";

    /// Most projects an answer lists.
    const MAX_PROJECTS: usize = 50;
    /// Most MCP servers listed for one project.
    const MAX_MCPS: usize = 20;
    /// Most worktrees listed for one project.
    const MAX_WORKTREES: usize = 20;
    /// Most characters of any text in an answer.
    const MAX_TEXT: usize = 200;
    /// Most bytes read of a manifest, a lock or a source's version file.
    const MAX_FILE: u64 = 256 * 1024;

    /// One MCP server a project's manifest names: its name, its pin and where it comes from, as written, and the
    /// SHA-256 of its whole `[[mcp]]` entry, so a card can tell whether any of it changed since.
    struct Named {
        name: String,
        pin: Option<String>,
        source: Option<String>,
        entry: String,
    }

    /// The SHA-256, in hex, of `[[mcp]]` entry `table` as written.
    fn entry_digest(table: &toml_edit::Table) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(table.to_string().as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// The `[[mcp]]` tables of the TOML text `text`; `None` when it is not TOML.
    fn tables(text: &str) -> Option<Vec<toml_edit::Table>> {
        let doc = text.parse::<toml_edit::DocumentMut>().ok()?;
        Some(
            doc.get("mcp")
                .and_then(toml_edit::Item::as_array_of_tables)
                .map(|tables| tables.iter().cloned().collect())
                .unwrap_or_default(),
        )
    }

    /// A text field of table `table`.
    fn field(table: &toml_edit::Table, key: &str) -> Option<String> {
        table.get(key)?.as_str().map(str::to_string)
    }

    /// The MCP servers the manifest in `dir` names, in its order; why not when it cannot be read.
    fn manifest(dir: &Path) -> Result<Vec<Named>, String> {
        let text = super::explain::read_file(&dir.join(MANIFEST), MAX_FILE, false)
            .ok_or_else(|| format!("its {MANIFEST} could not be read"))?;
        let tables = tables(&text).ok_or_else(|| format!("its {MANIFEST} is not TOML"))?;
        Ok(tables
            .iter()
            .filter_map(|table| {
                Some(Named {
                    name: field(table, "name")?,
                    pin: field(table, "version"),
                    source: field(table, "source"),
                    entry: entry_digest(table),
                })
            })
            .collect())
    }

    /// The version each MCP server is locked at in `dir`'s lock; none when there is no lock to read.
    fn locked(dir: &Path) -> HashMap<String, String> {
        super::explain::read_file(&dir.join(LOCK), MAX_FILE, false)
            .map(|text| locked_in(&text))
            .unwrap_or_default()
    }

    /// The version each MCP server is locked at in the lock text `text`; none when it is not TOML.
    fn locked_in(text: &str) -> HashMap<String, String> {
        tables(text)
            .unwrap_or_default()
            .iter()
            .filter_map(|table| Some((field(table, "name")?, field(table, "version")?)))
            .collect()
    }

    /// The folder `source` names, relative to the main checkout `checkout`; `None` when it is not a folder on this
    /// machine (a URL).
    fn source_dir(checkout: &Path, source: &str) -> Option<PathBuf> {
        if source.contains("://") || source.starts_with("git@") || source.trim().is_empty() {
            return None;
        }
        let source = Path::new(source.strip_prefix("file:").unwrap_or(source));
        Some(checkout.join(source))
    }

    /// The version the project in folder `dir` is at now, its newest release: `[project]` of `pyproject.toml`,
    /// `[package]` of `Cargo.toml` or `package.json`'s, the first there is.
    fn release(dir: &Path) -> Option<String> {
        let read = |file: &str| super::explain::read_file(&dir.join(file), MAX_FILE, false);
        let toml_version = |file: &str, table: &str| {
            let doc = read(file)?.parse::<toml_edit::DocumentMut>().ok()?;
            doc.get(table)?.get("version")?.as_str().map(str::to_string)
        };
        toml_version("pyproject.toml", "project")
            .or_else(|| toml_version("Cargo.toml", "package"))
            .or_else(|| {
                let package: Value = serde_json::from_str(&read("package.json")?).ok()?;
                package["version"].as_str().map(str::to_string)
            })
    }

    /// Each source folder's newest release, each read once however many projects name it.
    #[derive(Default)]
    struct Releases(HashMap<PathBuf, Option<String>>);

    impl Releases {
        fn newest(&mut self, checkout: &Path, mcp: &Named) -> Option<String> {
            let dir = source_dir(checkout, mcp.source.as_deref()?)?;
            self.0
                .entry(dir)
                .or_insert_with_key(|dir| release(dir))
                .clone()
        }
    }

    /// One dot-separated identifier of a pre-release part; a number sorts before text, as in semver.
    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
    enum Ident {
        Number(u64),
        Text(String),
    }

    /// A version's stage: a pre-release, its identifiers in order (fewer sort first when the rest are equal),
    /// sorts before the release.
    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
    enum Stage {
        Pre(Vec<Ident>),
        Release,
    }

    /// A version: major, minor, patch and stage, ordered as semver orders them.
    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
    struct Version(u64, u64, u64, Stage);

    /// The stage a version's pre-release part `pre` names ("rc.1"); `None` when it is not one.
    fn stage(pre: &str) -> Option<Stage> {
        let idents = pre
            .split('.')
            .map(|ident| {
                if ident.is_empty()
                    || !ident
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    None
                } else if ident.bytes().all(|b| b.is_ascii_digit()) {
                    ident.parse().ok().map(Ident::Number)
                } else {
                    Some(Ident::Text(ident.to_string()))
                }
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Stage::Pre(idents))
    }

    /// The numbers of a version or a pin's partial version ("1", "1.2", "1.2.3"), with its stage; `None` when
    /// it is not one.
    fn numbers(text: &str) -> Option<(u64, Option<u64>, Option<u64>, Stage)> {
        let text = text.trim();
        let text = text.strip_prefix('v').unwrap_or(text);
        let text = text.split('+').next()?;
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) => (core, stage(pre)?),
            None => (text, Stage::Release),
        };
        let mut parts = core.split('.');
        let number = |part: Option<&str>| -> Option<Option<u64>> {
            match part {
                None => Some(None),
                Some(part) if !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) => {
                    part.parse().ok().map(Some)
                }
                Some(_) => None,
            }
        };
        let major = number(parts.next())??;
        let minor = number(parts.next())?;
        let patch = number(parts.next())?;
        if parts.next().is_some() || (minor.is_none() && patch.is_some()) {
            return None;
        }
        Some((major, minor, patch, pre))
    }

    /// Version `text` in full ("1.2.3", optionally with a pre-release part); `None` when it is not one.
    fn version(text: &str) -> Option<Version> {
        match numbers(text)? {
            (major, Some(minor), Some(patch), stage) => Some(Version(major, minor, patch, stage)),
            _ => None,
        }
    }

    /// The lowest version of a bound, below any of its pre-releases.
    fn below(major: u64, minor: u64, patch: u64) -> Version {
        Version(major, minor, patch, Stage::Pre(Vec::new()))
    }

    /// Whether pin `pin` accepts version `version`, as mcpctl reads a pin: comparators (`^`, `~`, `~=`, `=`,
    /// `==`, `>=`, `>`, `<=`, `<`; a bare version is `^`) joined by commas, all of which must hold, or `*`.
    /// `None` when either cannot be read, so it cannot be told.
    pub fn accepts(pin: &str, version: &str) -> Option<bool> {
        let version = self::version(version)?;
        let pin = pin.trim();
        if pin == "*" {
            return Some(true);
        }
        let mut all = true;
        for part in pin.split(',') {
            all &= comparator(part.trim(), &version)?;
        }
        Some(all)
    }

    /// Whether comparator `part` of a pin holds for `v`.
    fn comparator(part: &str, v: &Version) -> Option<bool> {
        const OPERATORS: [&str; 9] = ["~=", ">=", "<=", "==", "^", "~", "=", ">", "<"];
        let (op, rest) = OPERATORS
            .iter()
            .find_map(|op| part.strip_prefix(op).map(|rest| (*op, rest)))
            .unwrap_or(("^", part));
        let (major, minor, patch, stage) = numbers(rest)?;
        let low = &Version(major, minor.unwrap_or(0), patch.unwrap_or(0), stage);
        let full = minor.is_some() && patch.is_some();
        // The first version past what a partial version names ("1.2" -> 1.3.0).
        let past = match (minor, patch) {
            (Some(minor), Some(patch)) => below(major, minor, patch + 1),
            (Some(minor), None) => below(major, minor + 1, 0),
            _ => below(major + 1, 0, 0),
        };
        let caret = match (major, minor, patch) {
            (0, Some(0), Some(patch)) => below(0, 0, patch + 1),
            (0, Some(minor), _) => below(0, minor + 1, 0),
            (major, _, _) => below(major + 1, 0, 0),
        };
        let tilde = match minor {
            Some(minor) => below(major, minor + 1, 0),
            None => below(major + 1, 0, 0),
        };
        Some(match op {
            "^" => v >= low && v < &caret,
            "~" => v >= low && v < &tilde,
            "~=" => {
                let upper = match (minor, patch) {
                    (Some(minor), Some(_)) => below(major, minor + 1, 0),
                    (Some(_), None) => below(major + 1, 0, 0),
                    _ => return None,
                };
                v >= low && v < &upper
            }
            "=" | "==" if full => v == low,
            "=" | "==" => v >= low && v < &past,
            ">=" => v >= low,
            ">" if full => v > low,
            ">" => v >= &past,
            "<=" if full => v <= low,
            "<=" => v < &past,
            _ => v < low,
        })
    }

    /// Each string of `value`, at any depth, redacted and then cut to [`MAX_TEXT`] characters.
    fn clean(value: Value) -> Value {
        match value {
            Value::String(text) => {
                let text = crate::redact::redact(&text);
                Value::String(match text.char_indices().nth(MAX_TEXT) {
                    Some((end, _)) => format!("{}…", &text[..end]),
                    None => text,
                })
            }
            Value::Array(items) => Value::Array(items.into_iter().map(clean).collect()),
            Value::Object(fields) => Value::Object(
                fields
                    .into_iter()
                    .map(|(key, value)| (key, clean(value)))
                    .collect(),
            ),
            other => other,
        }
    }

    /// The projects orq can see whose manifest names an MCP server, each with what it names; why not when they
    /// cannot be listed.
    fn projects(provider: &dyn ProjectsProvider) -> Result<Vec<McpProject>, String> {
        // The provider's failure can name a path on this machine, so the agent is only told it failed.
        provider
            .mcp_projects()
            .map_err(|_| "the projects could not be read".to_string())
    }

    /// `mcp_versions`: for each project orq can see whose manifest names an MCP server, each server's pin, the
    /// version its main checkout locked, the newest release at its source and whether the pin accepts it, and each
    /// run worktree's locked versions. Redacted and capped; a note says what was cut.
    pub fn versions(provider: &dyn ProjectsProvider) -> Result<Value, String> {
        let mut releases = Releases::default();
        let mut notes = Vec::new();
        let mut rows = Vec::new();
        let mut more_projects = 0;
        for project in projects(provider)? {
            let named = match manifest(&project.checkout) {
                Ok(named) if named.is_empty() => continue,
                Ok(named) => named,
                Err(why) => {
                    if rows.len() < MAX_PROJECTS {
                        rows.push(json!({ "project": project.id, "error": why }));
                    } else {
                        more_projects += 1;
                    }
                    continue;
                }
            };
            if rows.len() >= MAX_PROJECTS {
                more_projects += 1;
                continue;
            }
            if named.len() > MAX_MCPS {
                notes.push(format!(
                    "{}: {} more MCP servers not listed",
                    project.id,
                    named.len() - MAX_MCPS
                ));
            }
            if project.worktrees.len() > MAX_WORKTREES {
                notes.push(format!(
                    "{}: {} more worktrees not listed",
                    project.id,
                    project.worktrees.len() - MAX_WORKTREES
                ));
            }
            let named = &named[..named.len().min(MAX_MCPS)];
            let main = locked(&project.checkout);
            let mcps: Vec<Value> = named
                .iter()
                .map(|mcp| {
                    let newest = releases.newest(&project.checkout, mcp);
                    let accepted = match (&mcp.pin, &newest) {
                        (Some(pin), Some(newest)) => accepts(pin, newest),
                        _ => None,
                    };
                    json!({
                        "name": mcp.name,
                        "pin": mcp.pin,
                        "locked": main.get(&mcp.name),
                        "newest": newest,
                        "pin_accepts_newest": accepted,
                    })
                })
                .collect();
            let worktrees: Vec<Value> = project
                .worktrees
                .iter()
                .take(MAX_WORKTREES)
                .map(|(branch, path)| {
                    let theirs = locked(path);
                    let mcps: Vec<Value> = named
                        .iter()
                        .map(|mcp| json!({ "name": mcp.name, "locked": theirs.get(&mcp.name) }))
                        .collect();
                    json!({ "branch": branch, "mcps": mcps })
                })
                .collect();
            rows.push(json!({ "project": project.id, "mcps": mcps, "worktrees": worktrees }));
        }
        if more_projects > 0 {
            notes.push(format!("{more_projects} more projects not listed"));
        }
        let mut answer = json!({ "projects": rows });
        if !notes.is_empty() {
            answer["note"] = json!(notes.join("; "));
        }
        Ok(clean(answer))
    }

    /// What a sync of MCP server `mcp` would do: each project whose main checkout locks it below the newest
    /// release at its source, which its pin accepts, with the versions from and to; and each project where a
    /// newer release is not synced, with why (no pin accepts it, or it cannot be told). A pin is never edited.
    fn plan(
        provider: &dyn ProjectsProvider,
        mcp: &str,
    ) -> Result<(Vec<Value>, Vec<Value>), String> {
        let mut releases = Releases::default();
        let (mut changes, mut reported) = (Vec::new(), Vec::new());
        for project in projects(provider)? {
            match plan_project(&mut releases, &project, mcp) {
                Some(Ok(change)) => changes.push(change),
                Some(Err(line)) => reported.push(line),
                None => {}
            }
        }
        Ok((changes, reported))
    }

    /// What a sync of `mcp` would do to `project` now: its change (`project`, `from`, `to`), or its reported line
    /// (with `why`) when a newer release is not synced; `None` when it does not name `mcp` or is at the newest.
    fn plan_project(
        releases: &mut Releases,
        project: &McpProject,
        mcp: &str,
    ) -> Option<Result<Value, Value>> {
        let named = match manifest(&project.checkout) {
            Ok(named) => named,
            Err(why) => return Some(Err(json!({ "project": project.id, "why": why }))),
        };
        let entry = named.iter().find(|named| named.name == mcp)?;
        let from = locked(&project.checkout).remove(mcp);
        let Some(newest) = releases.newest(&project.checkout, entry) else {
            return Some(Err(json!({
                "project": project.id,
                "from": from,
                "why": "the newest release at its source cannot be read",
            })));
        };
        let newer = match from.as_deref().and_then(version) {
            Some(locked) => version(&newest).is_some_and(|newest| newest > locked),
            None => true,
        };
        if !newer {
            return None;
        }
        let pin = entry.pin.as_deref().unwrap_or("*");
        Some(match accepts(pin, &newest) {
            Some(true) => Ok(json!({
                "project": project.id,
                "from": from,
                "to": newest,
                "entry": entry.entry,
            })),
            Some(false) => Err(json!({
                "project": project.id,
                "from": from,
                "to": newest,
                "why": format!("its pin {pin} does not accept {newest}; the pin is not changed"),
            })),
            None => Err(json!({
                "project": project.id,
                "from": from,
                "to": newest,
                "why": format!("whether its pin {pin} accepts {newest} cannot be told"),
            })),
        })
    }

    /// Whether `project` would still go from and to the versions of its card `line`, with its manifest's entry for
    /// `mcp` (its source, pin and the rest) as it was when the card was made; why not when it would not.
    fn still_as_on_card(project: &McpProject, mcp: &str, line: &Value) -> Result<String, String> {
        let shown = |value: &Value| value.as_str().unwrap_or("not locked").to_string();
        let (card_from, card_to) = (&line["from"], &line["to"]);
        let to = card_to
            .as_str()
            .ok_or("the card names no version to sync to; it was not synced")?;
        match plan_project(&mut Releases::default(), project, mcp) {
            Some(Ok(now)) if now["entry"] != line["entry"] => Err(format!(
                "its {MANIFEST} entry for {mcp} changed after the card was made; it was not synced"
            )),
            Some(Ok(now)) if now["from"] == *card_from && now["to"] == *card_to => {
                Ok(to.to_string())
            }
            Some(Ok(now)) => Err(format!(
                "it would now go from {} to {}, not {}to {to} as the card says; it was not synced",
                shown(&now["from"]),
                shown(&now["to"]),
                if now["from"] == *card_from {
                    String::new()
                } else {
                    format!("from {} ", shown(card_from))
                },
            )),
            Some(Err(now)) => Err(format!(
                "{}; it was not synced",
                now["why"].as_str().unwrap_or_default()
            )),
            None => Err("it no longer needs a sync; it was not synced".to_string()),
        }
    }

    /// `propose_mcp_sync`: proposes syncing MCP server `mcp` in each project a newer release its pin accepts would
    /// change; the card lists them with the versions from and to, and reports those not synced. Refused, saying
    /// why, when none would change. Nothing runs until the person confirms.
    pub fn propose(
        roots: &crate::storage::StorageRoots,
        provider: &dyn ProjectsProvider,
        chat: &str,
        arguments: &Value,
    ) -> Result<Value, String> {
        let mcp = arguments["mcp"]
            .as_str()
            .filter(|mcp| mcp.len() <= 100 && super::segment(mcp))
            .ok_or_else(|| {
                "mcp must be an MCP server's name, as mcp_versions lists it".to_string()
            })?;
        let (changes, reported) = plan(provider, mcp)?;
        if changes.is_empty() {
            let why: Vec<String> = reported
                .iter()
                .take(5)
                .map(|line| {
                    format!(
                        "{}: {}",
                        line["project"].as_str().unwrap_or_default(),
                        line["why"].as_str().unwrap_or_default()
                    )
                })
                .collect();
            let mut refusal = format!("no project would change by syncing {mcp}");
            if !why.is_empty() {
                refusal = format!("{refusal} ({})", why.join("; "));
            }
            return Err(clean(json!(refusal))
                .as_str()
                .unwrap_or_default()
                .to_string());
        }
        let count = changes.len();
        let mut args = json!({
            "mcp": mcp,
            "projects": changes.into_iter().take(MAX_PROJECTS).collect::<Vec<_>>(),
            "reported": reported.into_iter().take(MAX_PROJECTS).collect::<Vec<_>>(),
        });
        if count > MAX_PROJECTS {
            args["note"] = json!(format!(
                "{} more projects not listed; they are not synced",
                count - MAX_PROJECTS
            ));
        }
        let summary = format!(
            "Sync {mcp} in {} project{}: run mcpctl sync in each main checkout, then copy its {MANIFEST} and {LOCK} into its worktrees",
            count.min(MAX_PROJECTS),
            if count.min(MAX_PROJECTS) == 1 { "" } else { "s" }
        );
        super::propose(roots, chat, "mcp_sync", clean(args), &summary)
    }

    /// Most characters of mcpctl's last line on a card.
    const MAX_LINE: usize = MAX_TEXT;

    /// Takes confirmed `mcp_sync` proposal `args`: for each project on its card, in turn, waits while one of its
    /// runs is setting up, runs `mcpctl sync` in its main checkout, then copies the main checkout's manifest and
    /// lock into each of its worktrees. A project whose sync fails, or that changed its manifest, is left as it
    /// was and its line says why; the others go on. Whether any project was synced, and each project's line.
    pub fn sync(
        roots: &crate::storage::StorageRoots,
        provider: &dyn ProjectsProvider,
        args: &Value,
    ) -> (bool, Value) {
        let mcp = args["mcp"].as_str().unwrap_or_default();
        let known = projects(provider);
        let lines: Vec<Value> = super::rows(&args["projects"])
            .take(MAX_PROJECTS)
            .map(|line| {
                let id = line["project"].as_str().unwrap_or_default();
                let failed =
                    |why: String| json!({ "project": id, "state": "failed", "error": why });
                let project = match &known {
                    Ok(known) => known.iter().find(|project| project.id == id),
                    Err(why) => return failed(why.clone()),
                };
                let Some(project) = project else {
                    return failed("the project is not there any more".to_string());
                };
                match sync_project(roots, provider, project, mcp, line) {
                    Ok((to, copied)) => {
                        let mut synced = json!({
                            "project": id,
                            "state": "synced",
                            "from": line["from"],
                            "to": to,
                            "worktrees": copied.len(),
                        });
                        let missed: Vec<&String> = project
                            .worktrees
                            .iter()
                            .map(|(branch, _)| branch)
                            .filter(|branch| !copied.contains(branch))
                            .collect();
                        if !missed.is_empty() {
                            synced["worktrees_not_updated"] = json!(missed);
                        }
                        synced
                    }
                    Err(why) => failed(why),
                }
            })
            .collect();
        let any = lines.iter().any(|line| line["state"] == "synced");
        let mut outcome = json!({ "projects": lines });
        if !any {
            outcome["error"] = json!("no project was synced");
        }
        (any, clean(outcome))
    }

    /// Syncs `project` as its card `line` says: waits on a run in setup, refuses when `mcp` would no longer go
    /// from and to the card's versions with the card's manifest entry, runs `mcpctl sync` in its main checkout,
    /// puts both files back when that fails, changed the manifest, left a lock that cannot be read whole, or locked
    /// `mcp` at another version than the card's or from another source than the manifest's, else copies them into
    /// its worktrees. The version synced to and the branches of the worktrees updated, or why the project was left as
    /// it was.
    fn sync_project(
        roots: &crate::storage::StorageRoots,
        provider: &dyn ProjectsProvider,
        project: &McpProject,
        mcp: &str,
        line: &Value,
    ) -> Result<(String, Vec<String>), String> {
        wait_for_setup(provider, &project.id)?;
        let checkout = &project.checkout;
        let unread = |file: &str| format!("its {file} could not be read; it was not synced");
        // Read before the card is checked, so a manifest changed after the check differs from it after the sync.
        let manifest_before = read_bytes(&checkout.join(MANIFEST))
            .ok()
            .flatten()
            .ok_or_else(|| unread(MANIFEST))?;
        let to = still_as_on_card(project, mcp, line)?;
        // A lock that is there but cannot be read whole could not be put back, so nothing is run.
        let lock_before = read_bytes(&checkout.join(LOCK)).map_err(|_| unread(LOCK))?;
        // Put back with the permissions they had before mcpctl ran, whatever it left.
        let manifest_mode = file_mode(&checkout.join(MANIFEST)).unwrap_or(0o600);
        let lock_mode = file_mode(&checkout.join(LOCK)).unwrap_or(0o600);
        let put_back = |why: String| {
            let restored =
                write_file_mode(&checkout.join(MANIFEST), &manifest_before, manifest_mode).is_ok()
                    && match &lock_before {
                        Some(lock) => {
                            write_file_mode(&checkout.join(LOCK), lock, lock_mode).is_ok()
                        }
                        None => match std::fs::remove_file(checkout.join(LOCK)) {
                            Ok(()) => true,
                            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
                        },
                    };
            if restored {
                why
            } else {
                format!("{why}; its {MANIFEST} and {LOCK} could not all be put back")
            }
        };
        run_sync(roots, provider, checkout).map_err(&put_back)?;
        let manifest_after = read_bytes(&checkout.join(MANIFEST)).ok().flatten();
        if manifest_after.as_deref() != Some(manifest_before.as_slice()) {
            return Err(put_back(format!(
                "mcpctl sync changed {MANIFEST}, whose pins are never changed here; both files were put back"
            )));
        }
        // A lock that cannot be read whole (a link, not a plain file, too big) is put back too.
        let lock_after = read_bytes(&checkout.join(LOCK)).map_err(|_| {
            put_back(format!(
                "its {LOCK} could not be read after mcpctl sync; both files were put back"
            ))
        })?;
        // Only a lock that names `mcp` at the card's version, from the source the manifest names, is copied on;
        // anything else, or no lock, is put back.
        let locked_now = lock_after
            .as_deref()
            .and_then(|lock| mcp_field(lock, mcp, "version"));
        let lock_after = match lock_after {
            Some(lock) if locked_now.as_deref() == Some(to.as_str()) => lock,
            _ => {
                return Err(put_back(format!(
                    "mcpctl sync locked {mcp} at {}, not {to} as the card says; both files were put back",
                    locked_now.as_deref().unwrap_or("no version")
                )))
            }
        };
        let named = mcp_field(&manifest_before, mcp, "source");
        let resolved = mcp_field(&lock_after, mcp, "source");
        if !matches!((&named, &resolved), (Some(named), Some(resolved)) if same_source(checkout, named, resolved))
        {
            return Err(put_back(format!(
                "mcpctl sync locked {mcp} from another source than its {MANIFEST} names; both files were put back"
            )));
        }
        let mut copied = Vec::new();
        for (branch, worktree) in &project.worktrees {
            if copy_pair(worktree, &manifest_before, &lock_after) {
                copied.push(branch.clone());
            }
        }
        Ok((to, copied))
    }

    /// Field `key` of the first `[[mcp]]` table naming `mcp` in TOML `bytes`; `None` when there is none.
    fn mcp_field(bytes: &[u8], mcp: &str, key: &str) -> Option<String> {
        tables(std::str::from_utf8(bytes).ok()?)?
            .iter()
            .find(|table| field(table, "name").as_deref() == Some(mcp))
            .and_then(|table| field(table, key))
    }

    /// Whether sources `a` and `b`, as a manifest or lock of main checkout `checkout` writes them, are the same:
    /// the same text, or folders on this machine that resolve to the same one (through `..` and links). A folder
    /// that cannot be resolved is only the same as itself, written the same way.
    fn same_source(checkout: &Path, a: &str, b: &str) -> bool {
        if a == b {
            return true;
        }
        let (Some(a), Some(b)) = (source_dir(checkout, a), source_dir(checkout, b)) else {
            return false;
        };
        a == b
            || matches!(
                (a.canonicalize(), b.canonicalize()),
                (Ok(a), Ok(b)) if a == b
            )
    }

    /// Gives `worktree` the main checkout's `manifest` and `lock` as a pair: when either cannot be written, its
    /// manifest is put back, so it never has a new manifest beside its old lock. Whether both were written.
    fn copy_pair(worktree: &Path, manifest: &[u8], lock: &[u8]) -> bool {
        copy_pair_with(worktree, manifest, lock, write_file)
    }

    /// [`copy_pair`], writing each file with `write`.
    fn copy_pair_with(
        worktree: &Path,
        manifest: &[u8],
        lock: &[u8],
        write: impl Fn(&Path, &[u8]) -> std::io::Result<()>,
    ) -> bool {
        let (manifest_path, lock_path) = (worktree.join(MANIFEST), worktree.join(LOCK));
        // What is there now, which must be readable to be put back; when it is not, nothing is touched.
        let Ok(old_manifest) = read_bytes(&manifest_path) else {
            return false;
        };
        if read_bytes(&lock_path).is_err() {
            return false;
        }
        if write(&manifest_path, manifest).is_err() {
            return false;
        }
        if write(&lock_path, lock).is_ok() {
            return true;
        }
        let _ = match old_manifest {
            Some(old) => write(&manifest_path, &old),
            None => std::fs::remove_file(&manifest_path),
        };
        false
    }

    /// Waits while project `id` has a run setting up its MCP servers, at most the provider's wait.
    fn wait_for_setup(provider: &dyn ProjectsProvider, id: &str) -> Result<(), String> {
        let started = std::time::Instant::now();
        loop {
            match provider.mcp_setup_run(id) {
                Ok(None) => return Ok(()),
                Ok(Some(run)) if started.elapsed() >= provider.mcp_setup_wait() => {
                    return Err(format!(
                        "run {run} was still setting up its MCP servers; this project was not synced"
                    ))
                }
                Ok(Some(_)) => std::thread::sleep(std::time::Duration::from_millis(200)),
                // The provider's failure can name a path on this machine, so the card only says it failed.
                Err(_) => return Err("the project's runs could not be read; it was not synced".to_string()),
            }
        }
    }

    /// The bytes of the plain file at `path`, read whole and never through a link; `None` when there is no file
    /// there, refused when it cannot be read whole (a link, not a plain file, or over [`MAX_FILE`]).
    fn read_bytes(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
        use std::io::{Error, ErrorKind, Read};
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() > MAX_FILE {
            return Err(Error::from(ErrorKind::InvalidData));
        }
        let mut bytes = Vec::new();
        file.by_ref().take(MAX_FILE + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_FILE {
            return Err(Error::from(ErrorKind::InvalidData));
        }
        Ok(Some(bytes))
    }

    /// A number no other file this process names here has had, for a file's unique name.
    fn unique() -> String {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("{}-{}-{n}", std::process::id(), super::now())
    }

    /// The permission bits of the plain file at `path`, not through a link; `None` when there is none.
    fn file_mode(path: &Path) -> Option<u32> {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::symlink_metadata(path).ok()?;
        meta.is_file().then(|| meta.permissions().mode() & 0o7777)
    }

    /// Writes `bytes` as the file at `path` whole or not at all: a new file beside it, renamed over it, so a
    /// link there is replaced, never followed. It gets the permissions of the file it replaces, or owner-only
    /// ones when there is none, so a private file never becomes readable by others.
    fn write_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        write_file_mode(path, bytes, file_mode(path).unwrap_or(0o600))
    }

    /// [`write_file`] with permissions `mode`.
    fn write_file_mode(path: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let name = path
            .file_name()
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        let temp = path.with_file_name(format!(".{}.orq-{}", name.to_string_lossy(), unique()));
        let written = (|| {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&temp)?;
            file.set_permissions(std::fs::Permissions::from_mode(mode))?;
            file.write_all(bytes)?;
            file.sync_all()?;
            std::fs::rename(&temp, path)
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        written
    }

    /// Runs `mcpctl sync` in `checkout` in its own process group, its output in a log under orq's state, stopped
    /// after the provider's `mcp_sync_limit`. Why it failed: mcpctl's last line, redacted and cut, or how it ended.
    fn run_sync(
        roots: &crate::storage::StorageRoots,
        provider: &dyn ProjectsProvider,
        checkout: &Path,
    ) -> Result<(), String> {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};
        let dir = roots.state.join("ask-orq").join("mcp-sync");
        let log = dir.join(format!("{}.log", unique()));
        let opened = std::fs::create_dir_all(&dir).and_then(|()| {
            use std::os::unix::fs::OpenOptionsExt;
            // mcpctl's output is not redacted yet, so only the owner may read it.
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&log)
        });
        let Ok(out) = opened else {
            return Err("mcpctl sync was not run: its log could not be opened".to_string());
        };
        let ended = (|| {
            let err = out
                .try_clone()
                .map_err(|_| "mcpctl sync could not be started".to_string())?;
            let mut child = Command::new(provider.mcpctl_program())
                .arg("sync")
                .current_dir(checkout)
                .stdin(Stdio::null())
                .stdout(out)
                .stderr(err)
                .process_group(0)
                .spawn()
                .map_err(|error| {
                    format!("mcpctl sync could not be started ({:?})", error.kind())
                })?;
            let started = std::time::Instant::now();
            let limit = provider.mcp_sync_limit();
            loop {
                match child.try_wait() {
                    Ok(Some(status)) if status.success() => return Ok(()),
                    Ok(Some(status)) => return Err(format!("mcpctl sync failed ({status})")),
                    Ok(None) if started.elapsed() >= limit => {
                        // SAFETY: killpg only sends a signal; a group that is gone is an error it returns.
                        unsafe {
                            libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
                        }
                        let _ = child.wait();
                        return Err(format!(
                            "mcpctl sync did not finish within {}s and was stopped",
                            limit.as_secs()
                        ));
                    }
                    Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
                    Err(_) => {
                        // SAFETY: as above.
                        unsafe {
                            libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
                        }
                        let _ = child.wait();
                        return Err("mcpctl sync could not be waited for".to_string());
                    }
                }
            }
        })();
        let last = ended.as_ref().err().and_then(|_| last_line(&log));
        let _ = std::fs::remove_file(&log);
        ended.map_err(|how| last.unwrap_or(how))
    }

    /// The last non-empty line of `log`, read from its end, redacted whole and then cut to [`MAX_LINE`].
    fn last_line(log: &Path) -> Option<String> {
        let text = super::explain::read_file(log, 4096, true)?;
        let line = text.lines().map(str::trim).rfind(|line| !line.is_empty())?;
        Some(crate::redact::redact(line).chars().take(MAX_LINE).collect())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_worktree_whose_lock_write_fails_after_its_manifest_gets_its_old_manifest_back() {
            for (label, old_manifest) in [
                ("had-manifest", Some("old manifest")),
                ("no-manifest", None),
            ] {
                let dir =
                    orq_test_support::process_temp_dir().join(format!("mcp-copy-pair-{label}"));
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir).unwrap();
                if let Some(old) = old_manifest {
                    std::fs::write(dir.join(MANIFEST), old).unwrap();
                }
                std::fs::write(dir.join(LOCK), "old lock").unwrap();
                let written = std::cell::RefCell::new(Vec::new());
                // Every write goes through; only the lock's fails.
                let lock_fails = |path: &Path, bytes: &[u8]| {
                    written
                        .borrow_mut()
                        .push(path.file_name().unwrap().to_owned());
                    if path.ends_with(LOCK) {
                        Err(std::io::Error::other("the lock cannot be replaced"))
                    } else {
                        write_file(path, bytes)
                    }
                };

                let copied = copy_pair_with(&dir, b"new manifest", b"new lock", lock_fails);

                assert!(!copied, "{label}: the worktree is not updated");
                assert_eq!(
                    written.borrow()[..2],
                    [MANIFEST, LOCK].map(std::ffi::OsString::from),
                    "{label}: the lock failed after the manifest was replaced"
                );
                assert_eq!(std::fs::read_to_string(dir.join(LOCK)).unwrap(), "old lock");
                match old_manifest {
                    Some(old) => assert_eq!(
                        std::fs::read_to_string(dir.join(MANIFEST)).unwrap(),
                        old,
                        "{label}: the old manifest is put back"
                    ),
                    None => assert!(
                        !dir.join(MANIFEST).exists(),
                        "{label}: the new manifest is removed"
                    ),
                }
            }
        }
    }
}
