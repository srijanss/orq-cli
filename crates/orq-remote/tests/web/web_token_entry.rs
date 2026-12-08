//! Tests on the page source: what the script is able to do with the token.

use crate::web_deps;

use serde_json::{json, Value};
use std::process::Command;

/// The page and api.js, the module its requests that change something leave from. The page is
/// main.jsx and the files its pages and components live in, not main.jsx alone.
fn script() -> String {
    let page = web_deps::page_source();
    let api = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/web-src/src/api.js"))
        .expect("the request module exists");
    page + "\n" + &api
}

/// The source without comments, so a remark about a forbidden thing is not
/// mistaken for using it. Each file's `// file:` line stays: it says where one file ends.
fn code() -> String {
    script()
        .lines()
        .filter(|line| line.starts_with("// file: ") || !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Where a file of the page's source ends: at the next file's line. A function cut out of the code
/// ends at the next function or here, whichever comes first.
const FILE_END: &str = "\n// file: ";

/// The code with the web-push helper's own request forms masked: `pushRequest` is the one other
/// fetch, to fixed `/api/push/` paths, and its callers alone name PUT, DELETE and their POSTs.
/// The service worker is only asked whether it exists and when it is ready, never registered or messaged.
fn code_without_push() -> String {
    let code = code();
    assert!(
        code.contains("const response = await fetch(\"/api/push/\" + tail, options);"),
        "the push fetch takes a fixed same-origin prefix"
    );
    assert!(code.contains("const options = { method, headers, cache: \"no-store\", referrerPolicy: \"no-referrer\" };"), "the push fetch states its method");
    assert!(
        code.contains("{ Authorization: \"Bearer \" + token }"),
        "the push fetch sends the token as a bearer header"
    );
    let masked = code
        .replace(
            "const response = await fetch(\"/api/push/\" + tail, options);",
            "const response = await pushFetch;",
        )
        .replace(
            "pushRequest(token, mute ? \"PUT\" : \"DELETE\"",
            "pushRequest(token, muteMethod",
        )
        .replace("pushRequest(token, \"PUT\"", "pushRequest(token, pushPut")
        .replace(
            "pushRequest(token, \"DELETE\"",
            "pushRequest(token, pushDelete",
        )
        .replace("pushRequest(token, \"POST\"", "pushRequest(token, pushPost")
        .replace("pushRequest(token, \"GET\"", "pushRequest(token, pushGet")
        .replace("!!navigator.serviceWorker &&", "workerExists &&")
        .replace("navigator.serviceWorker.ready.then(", "workerReady.then(");
    assert!(
        !masked.contains("pushRequest(token, \""),
        "every push request names its method in one of the known forms"
    );
    upload_masked(&ask_masked(&masked))
}

/// The code with the design package upload's own forms masked. `uploadRequest` alone uses XMLHttpRequest (fetch
/// cannot report an upload's progress): it posts the zip to the path it is given, the token in an Authorization
/// header (or a passkey session's CSRF header), never in the address. `blobPart` alone fetches an object URL, a
/// part of the chosen zip that never leaves the browser.
fn upload_masked(code: &str) -> String {
    const XHR: &str = "const request = new XMLHttpRequest();";
    const OPEN: &str = "request.open(\"POST\", path);";
    const PART: &str = "const response = await fetch(url);";
    for line in [XHR, OPEN, PART] {
        assert_eq!(
            code.matches(line).count(),
            1,
            "the design package upload's line appears once: {line}"
        );
    }
    assert_eq!(
        code.matches("XMLHttpRequest").count(),
        1,
        "only the upload uses XMLHttpRequest"
    );
    let upload = code
        .split("async function uploadRequest(")
        .nth(1)
        .expect("uploadRequest")
        .split(FILE_END)
        .next()
        .unwrap()
        .split("\nfunction ")
        .next()
        .unwrap();
    let upload = upload.split("\nasync function ").next().unwrap();
    assert!(
        upload.contains(XHR) && upload.contains(OPEN),
        "the upload's request is uploadRequest's own"
    );
    assert!(
        upload.contains("headers.Authorization = \"Bearer \" + token;"),
        "the upload sends the token as a bearer header"
    );
    assert!(
        upload.contains("request.setRequestHeader(name, value);"),
        "the upload's headers are set as headers"
    );
    let part = code
        .split("async function blobPart(")
        .nth(1)
        .expect("blobPart")
        .split(FILE_END)
        .next()
        .unwrap()
        .split("\nfunction ")
        .next()
        .unwrap();
    let part = part.split("\nasync function ").next().unwrap();
    assert!(
        part.contains("const url = URL.createObjectURL(blob.slice(from, to));")
            && part.contains(PART),
        "blobPart fetches only an object URL of the zip"
    );
    assert!(
        !part.to_lowercase().contains("token"),
        "blobPart never sees the token"
    );
    // A zip entry's compression method is a field read from the zip, not a request's method.
    const ENTRY: &str = "found = { method: directory.getUint16(at + 10, true),";
    assert_eq!(
        code.matches(ENTRY).count(),
        1,
        "the zip entry's compression field appears once"
    );
    code.replace(XHR, "const request = uploadXhr;")
        .replace(OPEN, "request.open(uploadPost, path);")
        .replace(PART, "const response = await readPart(url);")
        .replace(
            ENTRY,
            "found = { compression: directory.getUint16(at + 10, true),",
        )
}

/// The code with Ask orq's own forms masked. Its address lines read and write only `?ask=<chat>`, away from the
/// token. Its one stored value is the project picked outside a project, under its own key. Its one DELETE is sent
/// through the action helper (a chat, or a rule allowed in it).
fn ask_masked(code: &str) -> String {
    const READ: &str = "const value = new URLSearchParams(window.location.search).get(ASK_PARAM);";
    const PARAMS: &str = "const askParams = new URLSearchParams(window.location.search);";
    const WRITE: &str = "if (next !== window.location.pathname + window.location.search + window.location.hash) window.history.replaceState(window.history.state, \"\", next);";
    for line in [READ, PARAMS, WRITE] {
        assert_eq!(
            code.matches(line).count(),
            1,
            "Ask orq's address line appears once: {line}"
        );
    }
    for name in ["function askFromAddress(", "function useAskAddress("] {
        let body = code
            .split(name)
            .nth(1)
            .expect(name)
            .split(FILE_END)
            .next()
            .unwrap()
            .split("\nfunction ")
            .next()
            .unwrap();
        assert!(
            !body.to_lowercase().contains("token"),
            "{name} never sees the token"
        );
    }
    const STORED: [&str; 3] = [
        "localStorage.getItem(ASK_PROJECT_KEY)",
        "localStorage.removeItem(ASK_PROJECT_KEY)",
        "localStorage.setItem(ASK_PROJECT_KEY, next)",
    ];
    for line in STORED {
        assert_eq!(
            code.matches(line).count(),
            1,
            "the picked project is kept once: {line}"
        );
    }
    assert_eq!(
        code.matches("localStorage").count(),
        STORED.len(),
        "nothing else is kept in localStorage"
    );
    assert!(
        code.contains("const ASK_PROJECT_KEY = \"orq.ask.project\";"),
        "under its own key"
    );
    const DELETE: &str = "return sendAction(\"DELETE\", path, token, body);";
    assert_eq!(
        code.matches(DELETE).count(),
        1,
        "one DELETE, from deleteRequest"
    );
    let mut masked = code
        .replace(READ, "const value = askInAddress;")
        .replace(PARAMS, "const askParams = askQuery;")
        .replace(WRITE, "replaceAsk(next);")
        .replace(DELETE, "return sendAction(askDelete, path, token, body);");
    for line in STORED {
        masked = masked.replace(line, &line.replace("localStorage", "askProjectStore"));
    }
    masked
}

#[test]
fn the_token_lives_in_memory_and_this_tabs_session_storage_only() {
    let code = code_without_push();
    for banned in [
        "localStorage",
        "indexedDB",
        "document.cookie",
        "caches.",
        "cookieStore",
        "serviceWorker",
        "openDatabase",
    ] {
        assert!(!code.contains(banned), "the source uses {banned}");
    }
    assert!(
        code.contains("useState(keptToken)"),
        "the token is held in one piece of state, restored from this tab only"
    );
}

/// The code with the kind filter's own address handling masked: it alone reads the query and
/// replaces the address in place, and only ever with the `kind` value, never the token.
fn kind_filter_masked(code: &str) -> String {
    const READ: &str = "const asked = new URLSearchParams(window.location.search).get(\"kind\");";
    const PARAMS: &str = "const params = new URLSearchParams(window.location.search);";
    const WRITE: &str = "window.history.replaceState(window.history.state, \"\", window.location.pathname + (search === \"\" ? \"\" : \"?\" + search) + window.location.hash);";
    for line in [READ, PARAMS, WRITE] {
        assert_eq!(
            code.matches(line).count(),
            1,
            "the kind filter's address line appears once: {line}"
        );
    }
    let body = code
        .split("function useKindFilter(")
        .nth(1)
        .expect("useKindFilter")
        .split(FILE_END)
        .next()
        .unwrap()
        .split("\nfunction ")
        .next()
        .unwrap();
    assert!(
        body.contains(READ) && body.contains(PARAMS) && body.contains(WRITE),
        "only the kind filter touches the address query"
    );
    assert!(
        body.contains("params.delete(\"kind\")") && body.contains("params.set(\"kind\", next)"),
        "the kind filter writes only the kind"
    );
    assert!(
        !body.to_lowercase().contains("token"),
        "the kind filter never sees the token"
    );
    code.replace(READ, "const asked = kindInAddress;")
        .replace(PARAMS, "const params = addressQuery;")
        .replace(WRITE, "replaceAddress(search);")
}

/// The code with the Stats page's own address reads masked: `statsDays` reads only `?days=` and
/// `runsFilter` only `?runs=` (run ids), and neither sees the token or writes the address.
fn stats_masked(code: &str) -> String {
    const DAYS: &str =
        "const asked = Number(new URLSearchParams(window.location.search).get(\"days\"));";
    const RUNS: &str = "const asked = new URLSearchParams(window.location.search).get(\"runs\");";
    for (name, line) in [
        ("function statsDays(", DAYS),
        ("function runsFilter(", RUNS),
    ] {
        assert_eq!(
            code.matches(line).count(),
            1,
            "the Stats address read appears once: {line}"
        );
        let body = code
            .split(name)
            .nth(1)
            .expect(name)
            .split(FILE_END)
            .next()
            .unwrap()
            .split("\nfunction ")
            .next()
            .unwrap();
        assert!(body.contains(line), "{name} holds its own address read");
        assert!(
            !body.to_lowercase().contains("token"),
            "{name} never sees the token"
        );
        assert!(
            !body.contains("history."),
            "{name} never writes the address"
        );
    }
    code.replace(DAYS, "const asked = Number(daysInAddress);")
        .replace(RUNS, "const asked = runsInAddress;")
}

/// The code with the review list's own address lines masked: `askedWaiting` reads only `?status=`,
/// and opening a review or going back to the list keeps the address query (which never holds the
/// token) by appending it to a fixed page path.
fn review_status_masked(code: &str) -> String {
    const READ: &str = "const askedWaiting = () => new URLSearchParams(window.location.search).get(\"status\") === WAITING;";
    const OPEN: &str = "navigate(detailPrefix + run.run_id + window.location.search)";
    const BACK: &str = "navigate(listPath + window.location.search)";
    for line in [READ, OPEN, BACK] {
        assert_eq!(
            code.matches(line).count(),
            1,
            "the review list's address line appears once: {line}"
        );
        let at = code.lines().find(|l| l.contains(line)).unwrap();
        assert!(
            !at.to_lowercase().contains("token") && !at.contains("history."),
            "the review list's address line never sees the token or writes the address: {at}"
        );
    }
    code.replace(
        READ,
        "const askedWaiting = () => statusInAddress === WAITING;",
    )
    .replace(OPEN, "navigate(detailPrefix + run.run_id + addressQuery)")
    .replace(BACK, "navigate(listPath + addressQuery)")
}

#[test]
fn the_token_never_reaches_a_url_a_log_or_the_history() {
    let code = review_status_masked(&stats_masked(&kind_filter_masked(&code_without_push())));
    for banned in [
        "location.search",
        "location.href",
        "URLSearchParams",
        "history.",
        "console.",
        "alert(",
        "window.name",
        "postMessage",
        "sendBeacon",
        "WebSocket",
        "EventSource",
        "XMLHttpRequest",
        "document.write",
        "innerHTML",
        "eval(",
        "new Function",
    ] {
        assert!(!code.contains(banned), "the source uses {banned}");
    }
    // The page address may carry a run id, never the token.
    for line in code.lines().filter(|line| line.contains("location")) {
        assert!(
            !line.to_lowercase().contains("token"),
            "the address is built from the token: {line}"
        );
    }
    // There are two fetches, a read and the confirmed action, and each takes the path it is given.
    assert_eq!(code.matches("fetch(").count(), 2);
    // The action fetch is sent with "POST" from actionRequest, or with Ask orq's masked DELETE.
    assert!(
        code.contains("fetch(path, { method: \"GET\"")
            && code.contains("fetch(path, { method: method,")
            && code.contains("get(path, token"),
        "each fetch takes a path"
    );
    assert_eq!(
        code.matches("sendAction(").count(),
        3,
        "sendAction is defined once and called by actionRequest and deleteRequest"
    );
    // Every path is a fixed same-origin one, plus an encoded run id, with no query string.
    for call in code.split("<Loaded ").skip(1) {
        let target: String = call
            .split("path={")
            .nth(1)
            .unwrap()
            .chars()
            .take_while(|c| *c != '}')
            .collect();
        assert!(
            [
                "API_REVIEWS",
                "API_PROJECTS",
                "API_SETTINGS",
                "API_AUDIT",
                "path",
                "base",
                "featuresPath",
                "runsPath",
                "timelinePath",
                "apiRun",
                "pagePath",
                "api",
                "settingsPath",
                "queuePath"
            ]
            .contains(&target.trim()),
            "path {target:?} is not fixed"
        );
    }
    assert!(
        code.contains("api + \"/\" + encodeURIComponent(open)"),
        "the run id is encoded"
    );
    assert!(
        code.contains("\"/api/projects/\" + encodeURIComponent(projectId) + \"/reviews\""),
        "the project id is encoded"
    );
    assert!(
        code.contains("\"/api/projects/\" + encodeURIComponent(projectId) + \"/settings\""),
        "the project id is encoded for its settings"
    );
    assert!(
        code.contains("\"/api/projects/\" + encodeURIComponent(projectId) + \"/queue\""),
        "the project id is encoded for its queue"
    );
    assert!(!code.contains("API_REVIEWS + \"?"), "no query string");
}

#[test]
fn every_request_is_a_get_with_the_token_in_an_authorization_header() {
    let code = code_without_push();
    assert!(
        code.contains("Authorization") && code.contains("\"Bearer \" + token"),
        "the token travels as a bearer header"
    );
    assert!(code.contains("method: \"GET\""), "{code}");
    for banned in [
        "PUT",
        "DELETE",
        "PATCH",
        "credentials: \"include\"",
        "mode: \"no-cors\"",
    ] {
        assert!(!code.contains(banned), "the source uses {banned}");
    }
    // The only other method is the action POST, sent from the one helper that Start, Pause and Resume share.
    assert_eq!(code.matches("POST").count(), 1);
    assert!(code.find("POST") > code.find("function actionRequest("));
    assert_eq!(
        code.matches("method:").count(),
        code.matches("fetch(").count(),
        "each fetch states its method"
    );
}

#[test]
fn a_401_clears_the_token_and_asks_again_with_one_message_that_blames_neither_side() {
    let code = code();
    assert!(code.contains("401"), "the source handles a 401");
    assert!(
        code.contains("setToken(null)"),
        "a refused sign-in clears the token"
    );
    // One shared message for a refused token and a failed network.
    assert_eq!(
        code.matches("const SIGN_IN_FAILED").count(),
        1,
        "one message constant"
    );
    let message = code
        .split("const SIGN_IN_FAILED = \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("the message is a string constant");
    let lower = message.to_lowercase();
    for blamed in [
        "wrong",
        "invalid",
        "incorrect",
        "expired",
        "network",
        "offline",
        "unreachable",
        "timeout",
    ] {
        assert!(
            !lower.contains(blamed),
            "the message says {blamed}: {message}"
        );
    }
}

/// The page source alone (main.jsx and the files its pages and components live in), without comments
/// but for each file's `// file:` line, which says where one file ends.
fn page_code() -> String {
    web_deps::page_source()
        .lines()
        .filter(|line| line.starts_with("// file: ") || !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn no_page_signs_out_or_fetches_by_hand_the_api_helpers_do() {
    let page = page_code();
    let shell = page
        .split("\nfunction App() {")
        .nth(1)
        .expect("the app shell")
        .split(FILE_END)
        .next()
        .unwrap()
        .split("\nfunction ")
        .next()
        .unwrap();
    let pages = page.replace(shell, "");
    assert!(
        !pages.contains("onSignedOut()"),
        "only the app shell signs out; a page's 401 is the api.js helpers' to handle"
    );
    assert!(
        !page.contains("fetch("),
        "every request leaves through the api.js helpers"
    );
    assert!(
        shell.contains("whenSignedOut("),
        "the app shell tells api.js what a refused sign-in does"
    );
}

/// The harness output for `scenario`, or None when node or the web-src dependencies are not installed.
fn harness(scenario: Value) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let dir = env!("CARGO_MANIFEST_DIR");
    let output = Command::new("node")
        .arg(format!("{dir}/tests/web_react_harness.mjs"))
        .arg(format!("{dir}/web/app.react.js"))
        .arg(scenario.to_string())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(serde_json::from_slice(&output.stdout).unwrap())
}

/// Whether the last frame shows the token entry, with the one sign-in message.
fn shows_the_token_entry(out: &Value) -> bool {
    let settled = &out["frames"].as_array().unwrap().last().unwrap()["settled"];
    let texts: Vec<&str> = settled["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .collect();
    settled["inputs"].as_array().unwrap().len() == 1
        && texts
            .iter()
            .any(|t| t.contains("Could not sign in. Check the token and try again."))
}

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";

#[test]
fn a_401_on_a_page_read_or_an_action_shows_the_token_entry() {
    let Some(read) = harness(json!({"responses": [{"status": 401}], "steps": [{"submit": TOKEN}]}))
    else {
        return;
    };
    assert!(shows_the_token_entry(&read), "a page read: {read}");
    let settings = json!({"status": 200, "json": {"settings": {"implementer": null, "reviewer": null, "models": [], "remote_actions": true, "version": "v-1"}}});
    let refused = json!({"status": 401, "json": {"error": "unauthorized"}});
    let steps =
        json!([{"submit": TOKEN}, {"click": "[data-actions-off]"}, {"click": "[data-confirm]"}]);
    let Some(action) = harness(
        json!({"url": "/settings", "responses": [settings, refused], "steps": steps, "selectors": ["[data-actions-off]", "[data-confirm]"]}),
    ) else {
        return;
    };
    assert!(
        action["requests"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["method"] == "POST"),
        "the action was sent: {action}"
    );
    assert!(shows_the_token_entry(&action), "an action: {action}");
}

#[test]
fn several_401s_at_once_sign_out_once_and_read_the_sign_in_state_once() {
    let project = |id: &str| json!({"id": id, "name": id, "available": true, "features": 4, "active_runs": 0, "max_active_runs": null, "start_blocked": null, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24, "queue": null});
    let projects = json!({"status": 200, "json": {"projects": [project("alpha"), project("beta"), project("gamma")]}});
    let refused = json!({"status": 401, "json": {"error": "unauthorized"}});
    let signed_in = json!({"passkeys": true, "signed_in": true, "csrf": "c-1"});
    let signed_out = json!({"passkeys": true, "signed_in": false});
    let scenario = json!({"url": "/queue", "responses": [projects, refused, refused, refused], "auth_sequence": [signed_in, signed_out], "auth": signed_out, "steps": []});
    let Some(out) = harness(scenario) else { return };
    let gets = out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["url"].as_str().is_some_and(|u| u.ends_with("/queue")))
        .count();
    assert_eq!(gets, 3, "each project's queue was read: {out}");
    let status_reads = out["authRequests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["url"] == "/auth/status")
        .count();
    assert_eq!(
        status_reads, 2,
        "the first read and one more after signing out: {out}"
    );
}

#[test]
fn signing_in_again_after_a_401_is_signed_out_by_the_next_401() {
    let refused = json!({"status": 401, "json": {"error": "unauthorized"}});
    let Some(out) = harness(
        json!({"responses": [refused, refused], "steps": [{"submit": TOKEN}, {"submit": TOKEN}]}),
    ) else {
        return;
    };
    assert_eq!(
        out["requests"].as_array().unwrap().len(),
        2,
        "each sign-in read the page once: {out}"
    );
    assert!(
        shows_the_token_entry(&out),
        "the second sign-in was refused too: {out}"
    );
}

/// Restart server from Settings, signed in with a passkey session, the server answering the restart with
/// `replies` in turn and the browser answering the passkey prompt (or dismissing it when `cancel`).
fn restart_as_session(replies: Vec<Value>, cancel: bool) -> Option<Value> {
    let settings = json!({"status": 200, "json": {"settings": {"implementer": null, "reviewer": null, "models": [], "remote_actions": true, "version": "v-1"}, "server": {"running": "orq 0.1.0", "installed": "orq 0.2.0", "newer_installed": true, "restart_pending": false, "waiting_for": 1}}});
    let answer = json!({"rawId": [1, 2, 3], "clientDataJSON": [4, 5], "authenticatorData": [6, 7], "signature": [8, 9]});
    let mut responses = vec![settings.clone()];
    responses.extend(replies);
    responses.push(settings);
    harness(json!({
        "url": "/settings", "auth": {"passkeys": true, "signed_in": true, "csrf": "c-1"},
        "webauthn": {"secure": true, "api": true, "answer": answer, "cancel": cancel},
        "auth_replies": {
            "/auth/confirm/begin": {"challenge": "AAAA", "rpId": "127.0.0.1", "userVerification": "required", "timeout": 60000, "allowCredentials": []},
            "/auth/step-up": {"stepped_up": true}
        },
        "responses": responses, "steps": [{"click": "[data-restart-server]"}, {"click": "[data-confirm]"}],
        "selectors": ["[data-restart-server]", "[data-confirm]"]
    }))
}

fn status_reads(out: &Value) -> usize {
    out["authRequests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["url"] == "/auth/status")
        .count()
}

fn restarts(out: &Value) -> usize {
    out["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["url"] == "/api/server/restart")
        .count()
}

// Signing out reads the sign-in state once more, so each case is held against the same path ending in a 500.
#[test]
fn a_passkey_sessions_action_signs_out_on_a_refused_sign_in_but_not_on_a_step_up_it_asks_for() {
    let refused = json!({"status": 401, "json": {"error": "unauthorized"}});
    let failed = json!({"status": 500, "json": {"error": "boom"}});
    let needed = json!({"status": 401, "json": {"error": "step_up_required"}});

    let Some(kept) = restart_as_session(vec![failed.clone()], false) else {
        return;
    };
    let Some(ended) = restart_as_session(vec![refused.clone()], false) else {
        return;
    };
    assert_eq!(
        status_reads(&ended),
        status_reads(&kept) + 1,
        "an ordinary 401 signs out: {ended}"
    );

    let Some(cancelled) = restart_as_session(vec![needed.clone()], true) else {
        return;
    };
    assert_eq!(restarts(&cancelled), 1, "{cancelled}");
    assert_eq!(
        status_reads(&cancelled),
        status_reads(&kept),
        "a step-up asked for, then dismissed, does not sign out: {cancelled}"
    );

    let Some(retried) = restart_as_session(vec![needed.clone(), failed], false) else {
        return;
    };
    let Some(refused_again) = restart_as_session(vec![needed, refused], false) else {
        return;
    };
    assert_eq!(
        (restarts(&retried), restarts(&refused_again)),
        (2, 2),
        "sent once more after the step-up: {refused_again}"
    );
    assert_eq!(
        status_reads(&refused_again),
        status_reads(&retried) + 1,
        "a refused sign-in after the step-up signs out: {refused_again}"
    );
}

#[test]
fn there_is_no_remember_me_and_the_field_is_a_password_input_that_is_not_stored_by_the_browser() {
    let code = code();
    assert!(!code.to_lowercase().contains("remember"));
    assert!(
        code.contains("type=\"password\""),
        "the token field is masked"
    );
    assert!(
        code.contains("autoComplete=\"off\""),
        "the browser is told not to store it"
    );
    assert!(
        code.contains("value = \"\""),
        "the field is emptied once the token is taken"
    );
}
