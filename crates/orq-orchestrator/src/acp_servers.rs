//! What a plug-in's agent is given from its worktree's settings, as a Claude session there is: the environment
//! they set, and the MCP servers of `.mcp.json` they approve.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::acp_rules::settings;

/// The settings of `worktree`, the later ones over the earlier. Those that cannot be read say nothing: the
/// session's rules stop it for that.
fn settings_of(worktree: &Path) -> [Value; 2] {
    [".claude/settings.json", ".claude/settings.local.json"]
        .map(|name| settings(&worktree.join(name)).unwrap_or_default())
}

/// The environment the settings in `worktree` give a session, without what signs Claude in.
pub(crate) fn settings_env(worktree: &Path) -> Vec<(String, String)> {
    env_of(&settings_of(worktree))
}

fn env_of(settings: &[Value]) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = Vec::new();
    for settings in settings {
        for (name, value) in texts(&settings["env"]).filter(|(name, _)| !is_claudes(name)) {
            env.retain(|(known, _)| *known != name);
            env.push((name, value));
        }
    }
    env
}

fn is_claudes(name: &str) -> bool {
    name.starts_with("ANTHROPIC_") || name.starts_with("CLAUDE_CODE_")
}

/// The entries of the object `table`, a number or a boolean as its text.
fn texts(table: &Value) -> impl Iterator<Item = (String, String)> + '_ {
    table
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, value)| {
            let text = value.as_str().map(str::to_string);
            (name.clone(), text.unwrap_or_else(|| value.to_string()))
        })
}

/// The approved MCP servers of a session.
#[derive(Default)]
pub(crate) struct Servers {
    /// Each as the protocol has it.
    found: Vec<Value>,
    /// Each approved server the agent does not get, with why.
    missing: Vec<String>,
}

impl Servers {
    /// The servers `.mcp.json` in `worktree` declares and its settings approve, for an agent with the
    /// environment `env`. Each server gets `given`, and the environment of the settings over it.
    pub(crate) fn read(
        worktree: &Path,
        env: &[(String, String)],
        mut given: Vec<(String, String)>,
    ) -> Servers {
        let mut servers = Servers::default();
        let declared = match settings(&worktree.join(".mcp.json")) {
            Ok(declared) => declared,
            Err(why) => {
                servers.missing.push(format!("MCP servers left out: {why}"));
                return servers;
            }
        };
        let settings = settings_of(worktree);
        put_over(&mut given, env_of(&settings));
        let listed = |list: &str, name: &str| {
            let holds = |one: &Value| {
                let names = one[list].as_array();
                names.is_some_and(|names| names.iter().any(|it| it == name))
            };
            settings.iter().any(holds)
        };
        let all = settings
            .iter()
            .any(|one| one["enableAllProjectMcpServers"] == true);
        for (name, entry) in declared["mcpServers"].as_object().into_iter().flatten() {
            let approved = all || listed("enabledMcpjsonServers", name);
            if !approved || listed("disabledMcpjsonServers", name) {
                continue;
            }
            match server(name, entry, worktree, env, &given) {
                Ok(server) => servers.found.push(server),
                Err(why) => servers.missing.push(left_out(name, &why)),
            }
        }
        servers
    }

    /// The servers for an agent with the capabilities `agent`, and a line for each it does not get.
    pub(crate) fn given(&self, agent: &Value) -> (Vec<Value>, Vec<String>) {
        let mut missing = self.missing.clone();
        let mut given = Vec::new();
        for server in &self.found {
            // One without a type is a program, which every agent can start.
            match server["type"].as_str() {
                Some(kind) if agent["mcpCapabilities"][kind] != true => missing.push(left_out(
                    server["name"].as_str().unwrap_or(""),
                    &format!("the agent takes no {kind} server"),
                )),
                _ => given.push(server.clone()),
            }
        }
        (given, missing)
    }
}

fn left_out(name: &str, why: &str) -> String {
    format!("MCP server {name} left out: {why}")
}

/// Puts the variables `over` in `env`, in the place of those with the same names.
fn put_over(env: &mut Vec<(String, String)>, over: Vec<(String, String)>) {
    env.retain(|(name, _)| !over.iter().any(|(known, _)| known == name));
    env.extend(over);
}

/// The server `name`, declared as `entry`, as the protocol has it. It gets the variables `given` too, as an
/// agent may start its servers without its own environment.
fn server(
    name: &str,
    entry: &Value,
    worktree: &Path,
    env: &[(String, String)],
    given: &[(String, String)],
) -> Result<Value, String> {
    let pairs = |table: &Value| -> Result<Vec<(String, String)>, String> {
        texts(table)
            .map(|(name, value)| Ok((name, expanded(&value, env)?)))
            .collect()
    };
    let listed = |pairs: Vec<(String, String)>| -> Vec<Value> {
        let entry = |(name, value)| json!({"name": name, "value": value});
        pairs.into_iter().map(entry).collect()
    };
    if let Some(url) = entry["url"].as_str() {
        let kind = match entry["type"].as_str() {
            Some("sse") => "sse",
            _ => "http",
        };
        return Ok(json!({
            "type": kind,
            "name": name,
            "url": expanded(url, env)?,
            "headers": listed(pairs(&entry["headers"])?),
        }));
    }
    let command = expanded(entry["command"].as_str().unwrap_or(""), env)?;
    let program =
        program(&command, worktree, env).ok_or_else(|| format!("there is no program {command}"))?;
    let args: Vec<String> = entry["args"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|argument| expanded(argument, env))
        .collect::<Result<_, _>>()?;
    let mut given = given.to_vec();
    put_over(&mut given, pairs(&entry["env"])?);
    Ok(json!({"name": name, "command": program, "args": args, "env": listed(given)}))
}

/// The absolute path of the program `command` names: the protocol takes no other.
fn program(command: &str, worktree: &Path, env: &[(String, String)]) -> Option<PathBuf> {
    let runs = |path: &PathBuf| {
        path.metadata()
            .is_ok_and(|it| it.is_file() && it.permissions().mode() & 0o111 != 0)
    };
    if command.contains('/') {
        return Some(worktree.join(command)).filter(runs);
    }
    let (_, path) = env.iter().rev().find(|(name, _)| name == "PATH")?;
    std::env::split_paths(path)
        .map(|folder| worktree.join(folder).join(command))
        .find(runs)
}

/// `text` with each `${NAME}` and `${NAME:-default}` in it filled in from `env`.
fn expanded(text: &str, env: &[(String, String)]) -> Result<String, String> {
    let mut filled = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("${") {
        let Some((named, after)) = after.split_once('}') else {
            break;
        };
        let (name, default) = match named.split_once(":-") {
            Some((name, default)) => (name, Some(default)),
            None => (named, None),
        };
        let set = env.iter().rev().find(|(known, _)| known == name);
        let value = set.map(|(_, value)| value.as_str()).or(default);
        filled.push_str(before);
        filled.push_str(value.ok_or_else(|| format!("{name} is not set"))?);
        rest = after;
    }
    filled.push_str(rest);
    Ok(filled)
}
