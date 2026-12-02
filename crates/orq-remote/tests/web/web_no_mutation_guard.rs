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

/// What a stretch of Rust source is: code, a literal (a string, raw string or char, as written) or a comment.
#[derive(Clone, Copy, PartialEq)]
enum Piece {
    Code,
    Literal,
    Comment,
}

/// The literal or comment that starts at byte `at` of `code`, if one does, with the byte it ends before.
fn literal_or_comment(code: &str, at: usize) -> Option<(Piece, usize)> {
    let rest = &code[at..];
    let bytes = code.as_bytes();
    let after_word =
        |at: usize| at > 0 && (bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_');
    if rest.starts_with("//") {
        return Some((
            Piece::Comment,
            rest.find('\n').map_or(code.len(), |end| at + end),
        ));
    }
    if rest.starts_with("/*") {
        // Block comments nest: the comment ends at the `*/` that closes its own `/*`.
        let (mut depth, mut end) = (0, at);
        while end < code.len() {
            if code[end..].starts_with("/*") {
                depth += 1;
                end += 2;
            } else if code[end..].starts_with("*/") {
                depth -= 1;
                end += 2;
                if depth == 0 {
                    return Some((Piece::Comment, end));
                }
            } else {
                end += code[end..].chars().next().map_or(1, char::len_utf8);
            }
        }
        return Some((Piece::Comment, code.len()));
    }
    if rest.starts_with('r') && (!after_word(at) || bytes[at - 1] == b'b' && !after_word(at - 1)) {
        let hashes = rest[1..].len() - rest[1..].trim_start_matches('#').len();
        if rest[1 + hashes..].starts_with('"') {
            let close = format!("\"{}", "#".repeat(hashes));
            let body = at + 2 + hashes;
            let end = code[body..]
                .find(&close)
                .map_or(code.len(), |end| body + end + close.len());
            return Some((Piece::Literal, end));
        }
    }
    if rest.starts_with('"') {
        let mut escaped = false;
        for (offset, c) in rest.char_indices().skip(1) {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => return Some((Piece::Literal, at + offset + 1)),
                _ => {}
            }
        }
        return Some((Piece::Literal, code.len()));
    }
    if rest.starts_with('\'') {
        let mut chars = rest[1..].chars();
        let first = chars.next()?;
        if first == '\\' {
            // An escape: `'\''`, `'\\'`, `'\n'`, `'\u{..}'`, closed by the first quote after the escaped character.
            return rest
                .get(3..)?
                .find('\'')
                .map(|end| (Piece::Literal, at + 3 + end + 1));
        }
        // A char literal closes right after its one character; anything else is a lifetime.
        return (chars.next() == Some('\''))
            .then(|| (Piece::Literal, at + 1 + first.len_utf8() + 1));
    }
    None
}

/// `code` split into its stretches of code, literals and comments, in order and together all of it.
fn pieces(code: &str) -> Vec<(Piece, &str)> {
    let mut pieces = Vec::new();
    let (mut start, mut at) = (0, 0);
    while at < code.len() {
        match literal_or_comment(code, at) {
            Some((piece, end)) => {
                if start < at {
                    pieces.push((Piece::Code, &code[start..at]));
                }
                pieces.push((piece, &code[at..end]));
                (start, at) = (end, end);
            }
            None => at += code[at..].chars().next().map_or(1, char::len_utf8),
        }
    }
    if start < code.len() {
        pieces.push((Piece::Code, &code[start..]));
    }
    pieces
}

/// The characters no space is kept next to by `layout_free`.
const TIGHT: [char; 9] = ['(', ')', '[', ']', '{', '}', ',', ';', '.'];

/// Adds `token` to the layout-free `out`, with the one space a pending run of whitespace leaves, if any is kept.
fn push_token(out: &mut String, space: &mut bool, token: &str) {
    let first = token.chars().next().unwrap();
    if *space && !out.is_empty() && !TIGHT.contains(&first) && !out.ends_with(TIGHT) {
        out.push(' ');
    }
    *space = false;
    if matches!(first, ')' | ']') && out.ends_with(',') {
        out.pop(); // a trailing comma
    }
    out.push_str(token);
}

/// Rust source `code` without its layout, so a reader finds the same code however rustfmt lays it out: comments are
/// dropped, each run of whitespace becomes one space, no space is kept next to a bracket, comma, semicolon or dot,
/// and a comma before a closing bracket is dropped. Literals are kept as written.
fn layout_free(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let mut space = false;
    for (piece, text) in pieces(code) {
        match piece {
            Piece::Comment => space = true,
            Piece::Literal => push_token(&mut out, &mut space, text),
            Piece::Code => {
                for c in text.chars() {
                    if c.is_whitespace() {
                        space = true;
                    } else {
                        push_token(&mut out, &mut space, c.encode_utf8(&mut [0; 4]));
                    }
                }
            }
        }
    }
    out
}

/// Whether the layout-free `code` holds the source `needle`, however that is laid out.
fn has(code: &str, needle: &str) -> bool {
    code.contains(&layout_free(needle))
}

/// Each character of `code` outside its literals and comments, with its byte offset.
fn code_chars(code: &str) -> Vec<(usize, char)> {
    let mut chars = Vec::new();
    let mut offset = 0;
    for (piece, text) in pieces(code) {
        if piece == Piece::Code {
            chars.extend(text.char_indices().map(|(at, c)| (offset + at, c)));
        }
        offset += text.len();
    }
    chars
}

/// The contents of the string literals in `code`, in order.
fn strings(code: &str) -> Vec<&str> {
    pieces(code)
        .into_iter()
        .filter(|(piece, _)| *piece == Piece::Literal)
        .filter_map(|(_, text)| text.strip_prefix('"')?.strip_suffix('"'))
        .collect()
}

/// The text of `fn name(` in the layout-free `code`, through the end of its body.
fn function<'a>(code: &'a str, name: &str) -> &'a str {
    let start = code
        .find(&format!("fn {name}("))
        .unwrap_or_else(|| panic!("fn {name} is not in the source"));
    let mut depth = 0;
    for (at, c) in code_chars(&code[start..]) {
        match c {
            '{' => depth += 1,
            '}' if depth == 1 => return &code[start..=start + at],
            '}' => depth -= 1,
            _ => {}
        }
    }
    panic!("fn {name} has no end")
}

/// The condition of each `if` that starts a statement of the layout-free `function`'s own body, in order.
fn top_level_conditions(function: &str) -> Vec<&str> {
    let chars = code_chars(function);
    let mut conditions = Vec::new();
    let mut depth = 0;
    for (index, &(at, c)) in chars.iter().enumerate() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            'i' if depth == 1
                && (function[at..].starts_with("if ") || function[at..].starts_with("if("))
                && function[..at].ends_with(['{', '}', ';']) =>
            {
                // The condition runs to its body's brace: the first one outside any bracket.
                let mut nesting = 0;
                let (end, _) = chars[index..]
                    .iter()
                    .find(|&&(_, c)| {
                        match c {
                            '(' | '[' => nesting += 1,
                            ')' | ']' => nesting -= 1,
                            _ => {}
                        }
                        c == '{' && nesting == 0
                    })
                    .unwrap_or_else(|| panic!("an if with no body: {}", &function[at..]));
                conditions.push(function[at + 2..*end].trim_start());
            }
            _ => {}
        }
    }
    conditions
}

/// The string pattern of each match arm of the layout-free `code` that reads `"pattern" => then...`.
fn arm_patterns<'a>(code: &'a str, then: &str) -> Vec<&'a str> {
    code.match_indices(&layout_free(then))
        .filter_map(|(at, _)| {
            let pattern = code[..at].trim_end();
            pattern
                .ends_with('"')
                .then(|| *strings(pattern).last().unwrap())
        })
        .collect()
}

/// The quoted strings in `text`, in order.
fn quoted(text: &str) -> Vec<&str> {
    text.split('"').skip(1).step_by(2).collect()
}

/// The string a `const NAME: &str = "...";` in the layout-free `code` holds.
fn constant<'a>(code: &'a str, name: &str) -> &'a str {
    let declared = layout_free(&format!("const {name}: &str ="));
    let at = code
        .find(&declared)
        .unwrap_or_else(|| panic!("const {name} is not in the source"));
    strings(&code[at + declared.len()..])[0]
}

/// The leaf a `helper(path, LEAF)` call names, a literal or a constant of the layout-free `code`.
fn leaf<'a>(code: &'a str, condition: &'a str, helper: &str) -> &'a str {
    let argument = condition
        .split(&format!("{helper}(path,"))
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
    inbox_routes_in(
        &core_source("remote_inbox.rs"),
        &core_source("review_inbox.rs"),
    )
}

/// `inbox_routes` of the router source `code`, with `review` the source of its review actions.
fn inbox_routes_in(code: &str, review: &str) -> BTreeSet<String> {
    let code = layout_free(code);
    let reads = layout_free(r#"!matches!(request.method, "GET" | "HEAD")"#);
    let mut routes = BTreeSet::new();
    let mut add = |path: String| routes.insert(format!("POST {path}"));
    for condition in top_level_conditions(function(&code, "route"))
        .into_iter()
        .take_while(|condition| *condition != reads)
    {
        let helper = |name: &str| function(&code, name);
        if condition.starts_with("!peer_allowed(") {
            continue; // The token check every request passes first.
        } else if has(condition, "crate::ask_orq::target(path)") {
            continue; // Ask orq's chats, read from its own router below.
        } else if has(condition, "run_start_target(path)") {
            assert!(has(condition, "(id, feature)"), "{condition}");
            add(format!(
                "/api/projects/{{project}}/features/{{feature}}/{}",
                leaf(&code, helper("run_start_target"), "feature_target")
            ));
        } else if has(condition, "run_control_target(path)") {
            for control in arm_patterns(
                helper("run_control_target"),
                "=> Some((id, run, RunControl::",
            ) {
                add(format!("/api/projects/{{project}}/runs/{{run}}/{control}"));
            }
        } else if has(condition, "review_action_target(path)") {
            let review = layout_free(review);
            for action in function(&review, "as_str")
                .split("ReviewAction::")
                .skip(1)
                .filter_map(|arm| arm.split_once("=>"))
                .map(|(_, value)| strings(value)[0])
            {
                add(format!("/api/reviews/{{run}}/{action}"));
                add(format!(
                    "/api/projects/{{project}}/reviews/{{run}}/{action}"
                ));
            }
        } else if has(condition, "run_target(path, ") {
            add(format!(
                "/api/projects/{{project}}/runs/{{run}}/{}",
                leaf(&code, condition, "run_target")
            ));
        } else if has(condition, "feature_target(path, ") {
            add(format!(
                "/api/projects/{{project}}/features/{{feature}}/{}",
                leaf(&code, condition, "feature_target")
            ));
        } else if has(condition, "project_target(path, ") {
            add(format!(
                "/api/projects/{{project}}/{}",
                leaf(&code, condition, "project_target")
            ));
        } else if has(condition, "feature_path(path)") {
            add("/api/projects/{project}/features/{feature}".to_string());
        } else if condition.starts_with("path == \"") {
            add(strings(condition)[0].to_string());
        } else if condition.starts_with("path.starts_with(\"/api/storage/worktrees/\")") {
            assert!(
                has(helper("worktree_target"), "strip_suffix(\"/delete\")"),
                "a kept worktree's delete"
            );
            add("/api/storage/worktrees/{project}/{branch...}/delete".to_string());
        } else if has(condition, "queue_target(path)") {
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
            for leaf in strings(&format!("\"{leaves}")) {
                add(format!("/api/projects/{{project}}/queue/{leaf}"));
            }
        } else if has(condition, "todo_plan_target(path)") {
            assert!(
                has(helper("todo_plan_target"), "strip_suffix(PLAN_LEAF)"),
                "a Todo item's plan"
            );
            add(format!(
                "/api/todo/{{item}}/{}",
                constant(&code, "PLAN_LEAF")
            ));
        } else if has(condition, "todo_target(path)") {
            let todo = helper("todo_target");
            assert!(
                has(todo, "if path == \"/api/todo\"")
                    && has(todo, "\"\" if !rest.ends_with('/') => TodoTarget::Edit"),
                "{todo}"
            );
            add("/api/todo".to_string());
            add("/api/todo/{item}".to_string());
            for leaf in arm_patterns(todo, "=> TodoTarget::") {
                if !leaf.is_empty() {
                    add(format!("/api/todo/{{item}}/{leaf}"));
                }
            }
        } else {
            panic!("the guard does not know how to read the server's route `{condition}`: teach inbox_routes it");
        }
    }
    routes
}

/// Ask orq's mutating routes, under a project's chats.
fn chat_routes() -> BTreeSet<String> {
    chat_routes_in(&core_source("ask_orq.rs"))
}

/// `chat_routes` of Ask orq's source `code`: each arm `([segments], false, "METHOD")` of its `answer`.
fn chat_routes_in(code: &str) -> BTreeSet<String> {
    let code = layout_free(code);
    let mut routes = BTreeSet::new();
    for arm in function(&code, "answer").split("([").skip(1) {
        let Some((tail, rest)) = arm.split_once(']') else {
            continue;
        };
        let Some(rest) = rest
            .strip_prefix(",false,")
            .filter(|rest| rest.starts_with('"'))
        else {
            continue;
        };
        let method = strings(rest)[0];
        let segments: String = tail
            .split(',')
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
    auth_routes_in(&core_source("passkey_routes.rs"))
}

/// `auth_routes` of the passkey routes' source `code`: the arms of its `handle`.
fn auth_routes_in(code: &str) -> BTreeSet<String> {
    let code = layout_free(code);
    let handle = function(&code, "handle");
    let mut routes = BTreeSet::new();
    for (at, _) in handle.match_indices(&layout_free(r#"(true, ""#)) {
        routes.insert(format!(
            "POST /auth/passkeys/{{id}}/{}",
            strings(&handle[at..])[0]
        ));
    }
    for (at, _) in handle.match_indices(&layout_free(r#"("POST", ""#)) {
        routes.insert(format!("POST /auth/{}", strings(&handle[at..])[1]));
    }
    assert!(
        has(
            handle,
            "route.strip_prefix(\"sessions/\").and_then(|rest| rest.strip_suffix(\"/revoke\"))"
        ),
        "a session's revoke"
    );
    routes.insert("POST /auth/sessions/{id}/revoke".to_string());
    routes
}

/// The web push settings' routes under `/api/push/` that change something.
fn push_routes() -> BTreeSet<String> {
    push_routes_in(&read(crate_dir().join("src/web_push.rs")))
}

/// `push_routes` of the web push source `code`: each arm of its `route` that names a mutating method.
fn push_routes_in(code: &str) -> BTreeSet<String> {
    let code = layout_free(code);
    let route = function(&code, "route");
    let mut routes = BTreeSet::new();
    // An arm's pattern starts a tuple right after the match's brace or the arm before it, and runs to its `=>`.
    let heads = code_chars(route)
        .into_iter()
        .filter(|&(at, c)| c == '(' && route[..at].ends_with(['{', ',', '}']))
        .filter_map(|(at, _)| route[at..].find("=>").map(|end| &route[at..at + end]))
        .filter(|head| !head.contains([';', '{', '}']));
    for head in heads {
        let methods: Vec<&str> = MUTATING
            .into_iter()
            .filter(|method| strings(head).contains(method))
            .collect();
        if methods.is_empty() {
            continue;
        }
        let after = |call: &str| head.split(call).nth(1).map(|rest| strings(rest)[0]);
        let path = match after(".starts_with(") {
            Some(prefix) => format!("{prefix}{{id}}{}", after(".ends_with(").unwrap_or("")),
            None => strings(head)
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

/// A router with its routes laid out over several lines, as rustfmt may write them.
const INBOX_OVER_LINES: &str = r#"
fn route(request: &Request, path: &str) -> Response {
    // A comment with "quotes" and a { brace in it.
    if !peer_allowed(request.peer) {
        return error(401, "a valid bearer token is required");
    }
    if let Some((id, run)) = (request.method == "POST")
        .then(|| run_target(path, "discard"))
        .flatten()
    {
        return discard_run(id, run);
    }
    if path == "/api/server/restart"
        && request.method == "POST"
    {
        return restart_server();
    }
    if !matches!(
        request.method,
        "GET" | "HEAD"
    ) {
        return error(405, "this view is read-only");
    }
    if path == "/api/projects" {
        return projects();
    }
}
"#;

const CHAT_OVER_LINES: &str = r#"
fn answer(tail: &[&str], read: bool, method: &str) -> Response {
    match (tail, read, method) {
        ([], true, _) => list(),
        (
            [chat, "allow"],
            false,
            "DELETE",
        ) => remove_rule(chat),
        ([chat], false, "DELETE") => {
            delete(chat)
        }
        _ => error(405, "not a chat action"),
    }
}
"#;

const AUTH_OVER_LINES: &str = r#"
    pub fn handle(&self, request: &AuthRequest) -> Option<AuthReply> {
        let route = request.path.strip_prefix("/auth/")?;
        if let Some((id, verb)) = route
            .strip_prefix("passkeys/")
            .and_then(|rest| rest.split_once('/'))
        {
            match (post, verb) {
                (
                    true,
                    "label",
                ) => return Some(self.rename(id)),
                _ => {}
            }
        }
        if let Some(handle) = route
            .strip_prefix("sessions/")
            .and_then(|rest| rest.strip_suffix("/revoke"))
        {
            return Some(self.revoke(handle));
        }
        Some(match (request.method, route) {
            (
                "POST",
                "register/begin",
            ) if post => begin(),
            _ => refuse(),
        })
    }
"#;

const PUSH_OVER_LINES: &str = r#"
pub fn route(method: &str, path: &str) -> (u16, Value) {
    let rest = path.strip_prefix("/api/push/").unwrap_or("");
    match (method, rest) {
        ("GET", "key") => key(),
        (
            "POST",
            test,
        ) if test.starts_with("subscriptions/")
            && test.ends_with("/test") =>
        {
            send_test(test)
        }
        ("DELETE", "mutes") => {
            unmute()
        }
        _ => refuse(404, "not found"),
    }
}
"#;

fn route_set(routes: &[&str]) -> BTreeSet<String> {
    routes.iter().map(|route| route.to_string()).collect()
}

#[test]
fn a_route_written_over_several_lines_is_read() {
    assert_eq!(
        inbox_routes_in(INBOX_OVER_LINES, ""),
        route_set(&[
            "POST /api/projects/{project}/runs/{run}/discard",
            "POST /api/server/restart",
        ])
    );
    assert_eq!(
        chat_routes_in(CHAT_OVER_LINES),
        route_set(&[
            "DELETE /api/projects/{project}/chats/{chat}",
            "DELETE /api/projects/{project}/chats/{chat}/allow",
        ])
    );
    assert_eq!(
        auth_routes_in(AUTH_OVER_LINES),
        route_set(&[
            "POST /auth/passkeys/{id}/label",
            "POST /auth/register/begin",
            "POST /auth/sessions/{id}/revoke",
        ])
    );
    assert_eq!(
        push_routes_in(PUSH_OVER_LINES),
        route_set(&[
            "DELETE /api/push/mutes",
            "POST /api/push/subscriptions/{id}/test",
        ])
    );
}

/// A router whose block comments nest, with a quote and brackets left inside the outer comment after the inner one.
const CHAT_WITH_NESTED_COMMENTS: &str = r#"
fn answer(tail: &[&str], read: bool, method: &str) -> Response {
    /* outer /* inner */ a " and a { left open */
    match (tail, read, method) {
        /* a /* b */ ([chat], false, "PUT") => */
        ([chat], false, "DELETE") => delete(chat),
        _ => error(405, "not a chat action"),
    }
}
"#;

#[test]
fn a_block_comment_ends_where_its_nesting_does() {
    assert_eq!(layout_free("a /* x /* y */ \" { */ b"), "a b");
    assert_eq!(layout_free("a /**/ b /* /* */ */ c"), "a b c");
    assert_eq!(layout_free("a /* /* /* */ */ */ (b)"), "a(b)");
}

#[test]
fn a_nested_block_comment_hides_all_it_holds() {
    assert_eq!(
        chat_routes_in(CHAT_WITH_NESTED_COMMENTS),
        route_set(&["DELETE /api/projects/{project}/chats/{chat}"])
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
