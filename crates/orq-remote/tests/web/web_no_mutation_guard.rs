//! Every request the page sends that changes something (POST, PUT, PATCH or DELETE) leaves from one module,
//! `web-src/src/api.js`, and only to a route it declares in its one list, `ROUTES`. That list is the server's own
//! mutating routes, no more and no fewer: a web action is added by adding its route there, and this guard fails only
//! when a mutation bypasses the module or a route is missing on either side.

use crate::web_deps;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const MUTATING: [&str; 4] = ["POST", "PUT", "PATCH", "DELETE"];

fn crate_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn read(path: PathBuf) -> String {
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn core_source(name: &str) -> String {
    read(crate_dir().join("../orq-core/src").join(name))
}

/// The text of `fn name(` in `code` up to the next top-level item.
fn function<'a>(code: &'a str, name: &str) -> &'a str {
    let start = code
        .find(&format!("fn {name}("))
        .unwrap_or_else(|| panic!("fn {name} is not in the source"));
    let body = &code[start..];
    let end = body.find("\n}\n").map_or(body.len(), |end| end + 3);
    &body[..end]
}

/// The quoted strings in `text`, in order.
fn quoted(text: &str) -> Vec<&str> {
    text.split('"').skip(1).step_by(2).collect()
}

/// The string a `const NAME: &str = "...";` in `code` holds.
fn constant<'a>(code: &'a str, name: &str) -> &'a str {
    let line = code
        .lines()
        .find(|line| {
            line.trim_start()
                .starts_with(&format!("const {name}: &str = "))
        })
        .unwrap_or_else(|| panic!("const {name} is not in the source"));
    quoted(line)[0]
}

/// The leaf a `helper(path, LEAF)` call names, a literal or a constant of `code`.
fn leaf<'a>(code: &'a str, condition: &'a str, helper: &str) -> &'a str {
    let argument = condition
        .split(&format!("{helper}(path, "))
        .nth(1)
        .unwrap()
        .split(')')
        .next()
        .unwrap();
    match argument.strip_prefix('"') {
        Some(literal) => literal.strip_suffix('"').unwrap(),
        None => constant(code, argument),
    }
}

/// The mutating routes of the core router (`remote_inbox::route`), each `METHOD path` with `{name}` for one path
/// segment and `{name...}` for one or more. Every POST branch of the router is read; one this guard does not know
/// how to read fails it, so a new kind of route is noticed rather than missed.
fn inbox_routes() -> BTreeSet<String> {
    let code = core_source("remote_inbox.rs");
    let route = function(&code, "route");
    let writes = route
        .split("if !matches!(request.method, \"GET\" | \"HEAD\")")
        .next()
        .unwrap();
    let mut routes = BTreeSet::new();
    let mut add = |path: String| routes.insert(format!("POST {path}"));
    for condition in writes
        .split("\n    if ")
        .skip(1)
        .map(|branch| branch.lines().next().unwrap())
    {
        let helper = |name: &str| function(&code, name);
        if condition.starts_with("!peer_allowed(") {
            continue; // The token check every request passes first.
        } else if condition.contains("crate::ask_orq::target(path)") {
            continue; // Ask orq's chats, read from its own router below.
        } else if condition.contains("run_start_target(path)") {
            assert!(condition.contains("(id, feature)"), "{condition}");
            add(format!(
                "/api/projects/{{project}}/features/{{feature}}/{}",
                leaf(&code, helper("run_start_target"), "feature_target")
            ));
        } else if condition.contains("run_control_target(path)") {
            for line in helper("run_control_target")
                .lines()
                .filter(|line| line.contains("=> Some((id, run, RunControl::"))
            {
                add(format!(
                    "/api/projects/{{project}}/runs/{{run}}/{}",
                    quoted(line)[0]
                ));
            }
        } else if condition.contains("review_action_target(path)") {
            let review = core_source("review_inbox.rs");
            let as_str = function(&review, "as_str")
                .split("\n    }\n")
                .next()
                .unwrap(); // a method: up to its own end
            for line in as_str
                .lines()
                .filter(|line| line.contains("ReviewAction::") && line.contains("=>"))
            {
                let action = quoted(line)[0];
                add(format!("/api/reviews/{{run}}/{action}"));
                add(format!(
                    "/api/projects/{{project}}/reviews/{{run}}/{action}"
                ));
            }
        } else if condition.contains("run_target(path, ") {
            add(format!(
                "/api/projects/{{project}}/runs/{{run}}/{}",
                leaf(&code, condition, "run_target")
            ));
        } else if condition.contains("feature_target(path, ") {
            add(format!(
                "/api/projects/{{project}}/features/{{feature}}/{}",
                leaf(&code, condition, "feature_target")
            ));
        } else if condition.contains("project_target(path, ") {
            add(format!(
                "/api/projects/{{project}}/{}",
                leaf(&code, condition, "project_target")
            ));
        } else if condition.contains("feature_path(path)") {
            add("/api/projects/{project}/features/{feature}".to_string());
        } else if condition.starts_with("path == \"") {
            add(quoted(condition)[0].to_string());
        } else if condition.starts_with("path.starts_with(\"/api/storage/worktrees/\")") {
            assert!(
                helper("worktree_target").contains("strip_suffix(\"/delete\")"),
                "a kept worktree's delete"
            );
            add("/api/storage/worktrees/{project}/{branch...}/delete".to_string());
        } else if condition.contains("queue_target(path)") {
            let queue = helper("queue_target");
            add(format!(
                "/api/projects/{{project}}/{}",
                leaf(&code, queue, "project_target")
            ));
            let leaves = queue
                .split("[\"")
                .nth(1)
                .unwrap()
                .split(']')
                .next()
                .unwrap();
            for leaf in quoted(&format!("\"{leaves}")) {
                add(format!("/api/projects/{{project}}/queue/{leaf}"));
            }
        } else if condition.contains("todo_plan_target(path)") {
            assert!(
                helper("todo_plan_target").contains("strip_suffix(PLAN_LEAF)"),
                "a Todo item's plan"
            );
            add(format!(
                "/api/todo/{{item}}/{}",
                constant(&code, "PLAN_LEAF")
            ));
        } else if condition.contains("todo_target(path)") {
            let todo = helper("todo_target");
            assert!(
                todo.contains("if path == \"/api/todo\"")
                    && todo.contains("\"\" if !rest.ends_with('/') => TodoTarget::Edit"),
                "{todo}"
            );
            add("/api/todo".to_string());
            add("/api/todo/{item}".to_string());
            for line in todo.lines().filter(|line| {
                line.trim_start().starts_with('"')
                    && !line.trim_start().starts_with("\"\"")
                    && line.contains("=> TodoTarget::")
            }) {
                add(format!("/api/todo/{{item}}/{}", quoted(line)[0]));
            }
        } else {
            panic!("the guard does not know how to read the server's route `{condition}`: teach inbox_routes it");
        }
    }
    routes
}

/// Ask orq's mutating routes, under a project's chats.
fn chat_routes() -> BTreeSet<String> {
    let code = core_source("ask_orq.rs");
    let mut routes = BTreeSet::new();
    for line in function(&code, "answer")
        .lines()
        .map(str::trim_start)
        .filter(|line| line.starts_with("([") && line.contains("], false, \""))
    {
        let tail = line[2..].split(']').next().unwrap();
        let method = quoted(line.split("], false, ").nth(1).unwrap())[0];
        let segments: String = tail
            .split(", ")
            .filter(|part| !part.is_empty())
            .map(|part| match part.strip_prefix('"') {
                Some(literal) => format!("/{}", literal.trim_end_matches('"')),
                None => format!("/{{{part}}}"),
            })
            .collect();
        routes.insert(format!(
            "{method} /api/projects/{{project}}/chats{segments}"
        ));
    }
    assert!(!routes.is_empty(), "Ask orq's routes were read");
    routes
}

/// The passkey routes under `/auth/` that change something.
fn auth_routes() -> BTreeSet<String> {
    let code = core_source("passkey_routes.rs");
    let handle = function(&code, "handle");
    let mut routes = BTreeSet::new();
    for line in handle.lines().map(str::trim_start) {
        if line.starts_with("(true, \"") {
            routes.insert(format!("POST /auth/passkeys/{{id}}/{}", quoted(line)[0]));
        } else if line.starts_with("(\"POST\", \"") {
            routes.insert(format!("POST /auth/{}", quoted(line)[1]));
        }
    }
    assert!(
        handle.contains(
            "route.strip_prefix(\"sessions/\").and_then(|rest| rest.strip_suffix(\"/revoke\"))"
        ),
        "a session's revoke"
    );
    routes.insert("POST /auth/sessions/{id}/revoke".to_string());
    routes
}

/// The web push settings' routes under `/api/push/` that change something.
fn push_routes() -> BTreeSet<String> {
    let code = read(crate_dir().join("src/web_push.rs"));
    let mut routes = BTreeSet::new();
    for line in function(&code, "route")
        .lines()
        .map(str::trim_start)
        .filter(|line| {
            line.starts_with('(') && line.contains(") => ")
                || line.starts_with('(') && line.ends_with("=> {")
        })
    {
        let head = line.split("=>").next().unwrap();
        let methods: Vec<&str> = MUTATING
            .into_iter()
            .filter(|method| head.contains(&format!("\"{method}\"")))
            .collect();
        if methods.is_empty() {
            continue;
        }
        let after = |call: &str| head.split(call).nth(1).map(|rest| quoted(rest)[0]);
        let path = match after(".starts_with(") {
            Some(prefix) => format!("{prefix}{{id}}{}", after(".ends_with(").unwrap_or("")),
            None => quoted(head)
                .into_iter()
                .find(|text| !MUTATING.contains(text))
                .unwrap_or_else(|| panic!("{head}"))
                .to_string(),
        };
        for method in methods {
            routes.insert(format!("{method} /api/push/{path}"));
        }
    }
    routes
}

fn server_routes() -> BTreeSet<String> {
    let mut routes = inbox_routes();
    routes.extend(chat_routes());
    routes.extend(auth_routes());
    routes.extend(push_routes());
    routes
}

fn api_source() -> String {
    read(crate_dir().join("web-src/src/api.js"))
}

/// The routes `api.js` declares in `ROUTES`: a list of paths under each method, written in lower case.
fn declared_routes() -> BTreeSet<String> {
    let code = api_source();
    let list = code
        .split("export const ROUTES = {")
        .nth(1)
        .expect("api.js declares ROUTES")
        .split("\n};")
        .next()
        .unwrap();
    let mut routes = BTreeSet::new();
    let mut method = None;
    for line in list.lines().map(str::trim) {
        if let Some(name) = line.strip_suffix(": [") {
            method = Some(name.trim_matches('"').to_uppercase());
        } else if line.starts_with('"') {
            let method = method.as_deref().expect("a route under a method");
            assert!(
                MUTATING.contains(&method),
                "{method} is not a method that changes something"
            );
            assert!(
                routes.insert(format!("{method} {}", quoted(line)[0])),
                "{method} {line} is declared twice"
            );
        }
    }
    routes
}

#[test]
fn the_declared_routes_are_the_servers_mutating_routes() {
    let (declared, server) = (declared_routes(), server_routes());
    let missing: Vec<&String> = server.difference(&declared).collect();
    let extra: Vec<&String> = declared.difference(&server).collect();
    assert!(missing.is_empty() && extra.is_empty(), "api.js ROUTES differs from the server's mutating routes; not declared: {missing:?}; not a server route: {extra:?}");
    assert!(
        declared.contains("POST /api/projects/{project}/runs/{run}/pause")
            && declared.contains("DELETE /api/projects/{project}/chats/{chat}"),
        "{declared:#?}"
    );
}

/// The code of a web module without its comment lines.
fn code_lines(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//") && !line.trim_start().starts_with('*'))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The arguments of each `fetch(` call in `code`, up to its closing parenthesis.
fn fetch_arguments(code: &str) -> Vec<&str> {
    code.match_indices("fetch(")
        .map(|(at, call)| {
            let rest = &code[at + call.len()..];
            let mut depth = 1;
            let end = rest.char_indices().find(|&(_, c)| {
                depth += match c {
                    '(' => 1,
                    ')' => -1,
                    _ => 0,
                };
                depth == 0
            });
            &rest[..end.map_or(rest.len(), |(end, _)| end)]
        })
        .collect()
}

/// Whether `code` names the Request constructor: the word `Request` on its own, not part of a longer name such as
/// XMLHttpRequest, whatever follows it (a space, a comment, an alias). A Request is fetched with its own method,
/// so a module that can build one could send a change the fetch call does not show.
fn builds_a_request(code: &str) -> bool {
    let name_char = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    code.match_indices("Request").any(|(at, word)| {
        !code[..at].ends_with(name_char) && !code[at + word.len()..].starts_with(name_char)
    })
}

/// The options a fetch call's `arguments` pass after the URL (after its first top-level comma), if any.
fn fetch_options(arguments: &str) -> Option<&str> {
    let mut depth = 0;
    for (at, c) in arguments.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => return Some(arguments[at + 1..].trim()),
            _ => {}
        }
    }
    None
}

/// Why `arguments` (a fetch call's) may change something, or None when they are plainly a read: no options, or an
/// object literal whose only method is "GET". Options the guard cannot read (a variable, a spread) count as a change.
fn mutation(arguments: &str) -> Option<String> {
    if builds_a_request(arguments) {
        return Some("fetches a Request, which carries its own method".to_string());
    }
    let options = fetch_options(arguments)?;
    if !options.starts_with('{') || options.contains("...") {
        return Some(format!("passes options the guard cannot read: {options}"));
    }
    let methods = options
        .match_indices("method")
        .map(|(at, word)| options[at + word.len()..].trim_start());
    if let Some(method) = methods
        .into_iter()
        .find(|after| !after.starts_with(": \"GET\""))
    {
        return Some(format!(
            "sends method{}",
            method.split([',', '}']).next().unwrap()
        ));
    }
    MUTATING
        .into_iter()
        .find(|name| options.contains(&format!("\"{name}\"")))
        .map(|name| format!("names {name}"))
}

/// The web modules (.js and .jsx) under `dir` and its folders, each with its path from `dir`, but for `dir`'s own
/// api.js: the module the page's changes leave from.
fn web_modules(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut modules = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let name = path
                .strip_prefix(dir)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if name != "api.js" && (name.ends_with(".js") || name.ends_with(".jsx")) {
                modules.push((name, path));
            }
        }
    }
    modules
}

#[test]
fn no_web_module_but_api_js_sends_a_mutation() {
    let mut offences = Vec::new();
    let mut fetches = 0;
    for (name, path) in web_modules(&crate_dir().join("web-src/src")) {
        let code = code_lines(&read(path));
        for arguments in fetch_arguments(&code) {
            fetches += 1;
            if let Some(why) = mutation(arguments) {
                offences.push(format!("{name}: fetch({arguments}) {why}"));
            }
        }
        for sender in ["XMLHttpRequest", "sendBeacon"] {
            if code.contains(sender) {
                offences.push(format!("{name}: uses {sender}"));
            }
        }
        if builds_a_request(&code) {
            offences.push(format!(
                "{name}: builds a Request, which a fetch sends with its own method"
            ));
        }
    }
    assert!(fetches > 0, "the web modules' reads were found");
    assert!(
        offences.is_empty(),
        "a change sent outside api.js, which declares the routes the page may change: {offences:?}"
    );
    // The check itself sees a mutation in the forms it is written in.
    for sent in [
        "path, { method: \"POST\", headers }",
        "path, { method, headers }",
        "path, options",
        "path, { ...options }",
        "path, { method: \"GET\", body: \"DELETE\" }",
        "f(a, b), { method: m }",
        "new Request(path, { method: \"POST\" })",
        "new Request(path)",
    ] {
        assert!(mutation(sent).is_some(), "{sent} reads as a mutation");
    }
    for read in [
        "path, { method: \"GET\", headers, signal }",
        "request",
        "\"/auth/status\", { cache: \"no-store\" }",
        "f(a, b)",
    ] {
        assert!(mutation(read).is_none(), "{read} reads as a read");
    }
    // A module in a folder is read too; only the top api.js is the request module.
    let fixture = web_deps::private_temp_dir("mutation-guard-modules");
    std::fs::create_dir_all(fixture.join("views/deep")).unwrap();
    for file in [
        "api.js",
        "main.jsx",
        "views/api.js",
        "views/deep/list.jsx",
        "views/notes.md",
    ] {
        std::fs::write(fixture.join(file), "").unwrap();
    }
    let mut found: Vec<String> = web_modules(&fixture)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    found.sort();
    std::fs::remove_dir_all(&fixture).unwrap();
    assert_eq!(found, ["main.jsx", "views/api.js", "views/deep/list.jsx"]);
    // A Request built elsewhere and fetched later carries its own method, so no module but api.js builds one.
    assert_eq!(
        builds_a_request("const sent = new Request(path, { method: \"POST\" });"),
        true
    );
    assert_eq!(
        builds_a_request("const request = event.request; new XMLHttpRequest();"),
        false
    );
    for built in [
        "new Request (path, { method: \"POST\" })",
        "new Request\n(path)",
        "new Request/* x */(path)",
        "new window.Request(path)",
        "const R = Request; new R(path)",
    ] {
        assert!(builds_a_request(built), "{built} builds a Request");
    }
}

/// api.js run in node with `fetch` stubbed to record what is sent: each check's name and whether it held.
const HEADLESS: &str = r#"
import { pathToFileURL } from "node:url";
const sent = [];
globalThis.fetch = async (path, options) => {
  sent.push([options && options.method, path]);
  return { status: 200, ok: true, json: async () => ({}) };
};
const api = await import(pathToFileURL(process.argv[1]).href);
const refused = async (send) => {
  const before = sent.length;
  try {
    await send();
    return false;
  } catch (error) {
    return String(error && error.message).startsWith("refused:") && sent.length === before;
  }
};
const checks = {
  "an undeclared route": await refused(() => api.actionRequest("/api/projects/p/runs/r/explode", "t")),
  "a declared route under another method": await refused(() => api.deleteRequest("/api/projects/p/runs/r/pause", "t")),
  "a method with no routes": await refused(() => api.sendJson("PATCH", "/api/todo", {}, {})),
  "an undeclared push route": await refused(() => api.pushRequest("t", "PUT", "nope")),
  "an undeclared upload": await refused(() => api.uploadRequest("/api/projects/p/explode", "t", null, () => {})),
  "a dot segment for a name": await refused(() => api.actionRequest("/api/todo/../delete", "t")),
  "a dot segment in a branch": await refused(() => api.actionRequest("/api/storage/worktrees/p/a/./delete", "t")),
  "another origin": await refused(() => api.actionRequest("//elsewhere.test/api/todo", "t")),
  "a full address": await refused(() => api.actionRequest("https://elsewhere.test/api/todo", "t")),
  "an encoded dot segment": await refused(() => api.actionRequest("/api/todo/%2e%2E/delete", "t")),
  "an encoded dot in a branch": await refused(() => api.actionRequest("/api/storage/worktrees/p/a/%2e/delete", "t")),
  "a backslash": await refused(() => api.actionRequest("/api/todo/a\\..\\b/delete", "t")),
  "a fragment": await refused(() => api.actionRequest("/api/todo/x#/../../delete", "t")),
  "an upload's encoded dot segment": await refused(() => api.uploadRequest("/api/projects/%2e%2e/design-packages", "t", null, () => {})),
  "a push route's encoded dot segment": await refused(() => api.pushRequest("t", "DELETE", "mutes/%2e%2e")),
  "a passkey change elsewhere": await refused(() => api.sendJson("post", "/auth/passkeys/k/explode", {}, {})),
};
await api.actionRequest("/api/projects/p/runs/r/pause?from=page", "t");
checks["a declared route is sent once"] = sent.length === 1 && sent[0][0] === "POST" && sent[0][1] === "/api/projects/p/runs/r/pause?from=page";
await api.pushRequest("t", "GET", "kinds");
checks["a push read is not checked"] = sent.length === 2;
const filled = (route) => route.replace(/\{[a-z]+\.\.\.\}/g, "a/b").replace(/\{[a-z]+\}/g, "x1");
checks["every declared route is accepted"] = Object.entries(api.ROUTES).every(([method, routes]) => routes.every((route) => api.declared(method.toUpperCase(), filled(route))));
console.log(JSON.stringify(checks));
"#;

#[test]
fn api_js_refuses_a_route_it_does_not_declare() {
    if !web_deps::ready() {
        return;
    }
    let api = crate_dir().join("web-src/src/api.js");
    let output = std::process::Command::new("node")
        .args(["--input-type=module", "-e", HEADLESS])
        .arg(&api)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let checks: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&output.stdout).unwrap();
    let failed: Vec<&String> = checks
        .iter()
        .filter(|(_, held)| held != &&serde_json::Value::Bool(true))
        .map(|(name, _)| name)
        .collect();
    assert!(
        checks.len() == 19 && failed.is_empty(),
        "api.js did not hold: {failed:?}"
    );
}
