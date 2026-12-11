//! The read-only HTTP face of the remote review inbox.
//!
//! Every request goes through `orq_core::remote_inbox::handle`, which checks the
//! peer, the bearer token and the method and can only read stored reports. This
//! crate adds nothing but the transport: it reads a request body only for an
//! action (capped, and judged by the handler), never routes by itself and never
//! answers anything the handler did not.

pub mod design_upload;
pub mod discard;
pub mod projects;
pub mod review_refresh;
pub mod review_stale_change;
pub mod run_stats;
pub mod web_push;

use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;

use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use orq_core::remote_inbox::{self, ProjectsProvider, RemoteConfig};
use orq_core::storage::StorageRoots;

/// How long a stop waits for requests in flight before cutting connections.
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Everything a request needs besides the request itself.
pub struct ServerState {
    pub roots: StorageRoots,
    pub config: RemoteConfig,
    pub project_id: String,
    pub project_name: String,
}

/// The request state plus the provider, when the server was started with one.
struct Shared {
    state: Arc<ServerState>,
    projects: Option<Arc<dyn ProjectsProvider + Send + Sync>>,
    /// Passkey sign-in, when the server was started with a passkey host.
    auth: Option<Arc<orq_core::passkey_routes::PasskeyAuth>>,
    /// Looks again at a provider review a signed-in page opens, when its last look is old.
    reviews: Option<Arc<review_refresh::ReviewRefresher>>,
}

/// The access token in force: the one rotated to from the web, else the one the server started with.
fn current_config(shared: &Shared) -> RemoteConfig {
    let token = &shared.state.config.token;
    RemoteConfig {
        token: shared
            .auth
            .as_ref()
            .map_or_else(|| token.clone(), |auth| auth.token(token)),
    }
}

/// What a server is started with besides its state.
#[derive(Default)]
pub struct ServerOptions {
    /// Answers `/api/projects`.
    pub projects: Option<Arc<dyn ProjectsProvider + Send + Sync>>,
    /// Serves the `/auth/*` passkey routes; needs `projects`.
    pub auth: Option<Arc<orq_core::passkey_routes::PasskeyAuth>>,
    /// Keeps open provider reviews fresh as pages open them.
    pub reviews: Option<Arc<review_refresh::ReviewRefresher>>,
}

/// A running server; dropping it stops it.
pub struct Server {
    addr: SocketAddr,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    /// Serves on `listener` until the returned value is dropped.
    pub fn start(listener: TcpListener, state: Arc<ServerState>) -> std::io::Result<Server> {
        Server::start_with(listener, state, ServerOptions::default())
    }

    /// Like `start`, and also answers `/api/projects` from `projects`.
    pub fn start_with_projects(
        listener: TcpListener,
        state: Arc<ServerState>,
        projects: Arc<dyn ProjectsProvider + Send + Sync>,
    ) -> std::io::Result<Server> {
        Server::start_with(
            listener,
            state,
            ServerOptions {
                projects: Some(projects),
                ..ServerOptions::default()
            },
        )
    }

    /// Like `start_with_projects`, and also serves the `/auth/*` passkey routes: a live session cookie
    /// opens `/api`, and once a passkey exists the bearer token no longer does from anywhere but this
    /// machine's own direct loopback.
    pub fn start_with_auth(
        listener: TcpListener,
        state: Arc<ServerState>,
        projects: Arc<dyn ProjectsProvider + Send + Sync>,
        auth: Arc<orq_core::passkey_routes::PasskeyAuth>,
    ) -> std::io::Result<Server> {
        Server::start_with(
            listener,
            state,
            ServerOptions {
                projects: Some(projects),
                auth: Some(auth),
                ..ServerOptions::default()
            },
        )
    }

    /// Serves on `listener` with what `options` adds; passkey routes are served only with projects.
    pub fn start_with(
        listener: TcpListener,
        state: Arc<ServerState>,
        options: ServerOptions,
    ) -> std::io::Result<Server> {
        let auth = options.auth.filter(|_| options.projects.is_some());
        if let Some(auth) = &auth {
            // Pushes name this server's https origin as their contact; Apple refuses a localhost one.
            web_push::set_contact(auth.host().origin());
            auth.set_session_limits(remote_inbox::session_limits(&state.roots));
        }
        Server::serve(
            listener,
            Shared {
                state,
                projects: options.projects,
                auth,
                reviews: options.reviews,
            },
        )
    }

    fn serve(listener: TcpListener, state: Shared) -> std::io::Result<Server> {
        let state = Arc::new(state);
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let thread = std::thread::spawn(move || {
            runtime.block_on(async move {
                let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
                    return;
                };
                let app = Router::new().fallback(answer).with_state(state);
                let (drained, drain) = tokio::sync::oneshot::channel::<()>();
                let serving = tokio::spawn(async move {
                    let _ = axum::serve(
                        listener,
                        app.into_make_service_with_connect_info::<SocketAddr>(),
                    )
                    .with_graceful_shutdown(async move {
                        let _ = drain.await;
                    })
                    .await;
                });
                let _ = stopped.await;
                let _ = drained.send(());
                // Connections that are still open after the grace period are cut.
                let _ = tokio::time::timeout(SHUTDOWN_GRACE, serving).await;
            });
            runtime.shutdown_timeout(SHUTDOWN_GRACE);
        });
        Ok(Server {
            addr,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

async fn answer(
    State(shared): State<Arc<Shared>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Response {
    let authorization = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let cookie = headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let path = uri.path().to_string();
    let method = method.as_str().to_string();

    // The page holds nothing private, so it needs no token; it still needs an
    // allowed peer. Anything else about the request goes to the handler below.
    if let Some(asset) = page_asset(peer.ip(), &method, &path) {
        return asset_response(asset, method == "HEAD");
    }
    if let Some(page) = not_found_page(peer.ip(), &method, &path) {
        let mut response = asset_response(page, method == "HEAD");
        *response.status_mut() = StatusCode::NOT_FOUND;
        return response;
    }

    if let Some(auth) = shared.auth.clone() {
        if path.starts_with("/auth/") {
            let text = |name: &str| {
                headers
                    .get(name)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_string)
            };
            let (origin, csrf) = (text("origin"), text("x-csrf-token"));
            let Ok(bytes) =
                axum::body::to_bytes(body, orq_core::passkey_routes::MAX_AUTH_BODY).await
            else {
                return json_reply(413, b"{\"error\":\"too large\"}".to_vec());
            };
            let (shared, path, method) = (shared.clone(), path.clone(), method.clone());
            let result = tokio::task::spawn_blocking(move || {
                let request = orq_core::passkey_routes::AuthRequest {
                    method: &method,
                    path: &path,
                    peer: peer.ip(),
                    authorization: authorization.as_deref(),
                    cookie: cookie.as_deref(),
                    origin: origin.as_deref(),
                    csrf: csrf.as_deref(),
                    body: &bytes,
                };
                let identity = web_identity(&shared, cookie.as_deref());
                orq_core::remote_audit::as_web(&identity, || {
                    auth.handle(&shared.state.roots, &current_config(&shared), &request)
                })
            })
            .await;
            let Ok(Some(reply)) = result else {
                return json_reply(404, b"{\"error\":\"not found\"}".to_vec());
            };
            let mut response = json_reply(reply.status, reply.body.to_string().into_bytes());
            if let Some(cookie) = reply
                .set_cookie
                .and_then(|value| HeaderValue::from_str(&value).ok())
            {
                response.headers_mut().insert(header::SET_COOKIE, cookie);
            }
            return response;
        }
    }

    let reads = method == "GET" || method == "HEAD";
    if !reads && path.starts_with("/api/") {
        if let Some(auth) = shared.auth.clone() {
            let text = |name: &str| {
                headers
                    .get(name)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_string)
            };
            let (origin, presented, cookie, roots) = (
                text("origin"),
                text("x-csrf-token"),
                cookie.clone(),
                shared.state.roots.clone(),
            );
            let allowed = tokio::task::spawn_blocking(move || {
                auth.change_allowed(
                    &roots,
                    cookie.as_deref(),
                    origin.as_deref(),
                    presented.as_deref(),
                )
            })
            .await
            .unwrap_or(false);
            if !allowed {
                return json_reply(403, b"{\"error\":\"not allowed\"}".to_vec());
            }
        }
    }
    if reads {
        let last_event_id = headers
            .get("last-event-id")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        if let Some((base, cursor)) = event_stream_target(&path, last_event_id.as_deref()) {
            let credentials = Credentials {
                forwarded: is_forwarded(&headers),
                authorization,
                cookie,
            };
            return follow(shared, peer, credentials, base, cursor, method == "HEAD").await;
        }
        if let Some(base) = chat_stream_target(&path) {
            let credentials = Credentials {
                forwarded: is_forwarded(&headers),
                authorization,
                cookie,
            };
            return follow_chat(shared, peer, credentials, base, method == "HEAD").await;
        }
    }
    let session = cookie.clone();
    let authorization = effective_authorization(
        &shared,
        peer.ip(),
        is_forwarded(&headers),
        authorization,
        cookie,
    )
    .await;
    // An action's body is read up to the cap. One over it is handed on as too long rather than refused
    // here, so the handler still checks the token and answers 404 while actions are off.
    // Only a POST is an action, so no other request waits on a body; a push setting is also changed by a PUT.
    // The body goes on as raw bytes: most actions take JSON, a design package upload takes a zip.
    let takes_body = method == "POST" || (method == "PUT" && path.starts_with("/api/push/"));
    let body = if !takes_body || !path.starts_with("/api/") {
        Vec::new()
    } else {
        match tokio::time::timeout(
            remote_inbox::action_body_deadline(&path),
            read_action_body(body, remote_inbox::action_body_cap(&path)),
        )
        .await
        {
            Ok(Some(bytes)) => bytes,
            // A body that broke off, or is still arriving at the deadline, is not one any action takes.
            Ok(None) | Err(_) => b"\0".to_vec(),
        }
    };

    // Push settings are the server's own, so they sit beside the handler: the same peer and credential
    // rules apply (a live session stands in for the token), and nothing else reaches them.
    if path.starts_with("/api/push/") {
        if !remote_inbox::peer_allowed(peer.ip())
            || !remote_inbox::token_matches(
                &current_config(&shared).token,
                authorization.as_deref(),
            )
        {
            log_refusal(peer.ip(), &method, refusal_path(&path));
            return json_reply(401, b"{\"error\":\"unauthorized\"}".to_vec());
        }
        if method == "GET" && path == "/api/push/text" {
            let (projects, query) = (
                shared.projects.clone(),
                uri.query().unwrap_or("").to_string(),
            );
            let Ok((code, reply)) =
                tokio::task::spawn_blocking(move || push_text_reply(projects.as_deref(), &query))
                    .await
            else {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            };
            return json_reply(code, reply.to_string().into_bytes());
        }
        let roots = shared.state.roots.clone();
        let Ok((code, reply)) =
            tokio::task::spawn_blocking(move || web_push::route(&roots, &method, &path, &body))
                .await
        else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        return json_reply(code, reply.to_string().into_bytes());
    }
    // Reading storage is blocking work.
    // The API reads its filter, sort and paging from the query; no other path looks at it.
    let target = match uri.query() {
        Some(query) if path.starts_with("/api/") => format!("{path}?{query}"),
        _ => path,
    };
    let opened = (method == "GET")
        .then(|| review_refresh::opened_run(&target).map(str::to_string))
        .flatten();
    let refresher = shared.reviews.clone();
    let result = tokio::task::spawn_blocking(move || {
        reply_to(
            &shared,
            peer.ip(),
            &method,
            &target,
            authorization.as_deref(),
            session.as_deref(),
            &body,
        )
    })
    .await;
    let Ok(reply) = result else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    // A review a signed-in page opened is looked at again in the background; the page shows it next time.
    if let (200, Some(run), Some(refresher)) = (reply.0, opened, refresher) {
        refresher.request(&run);
    }
    json_reply(reply.0, reply.1)
}

/// `GET /api/push/text?project=&run=&event=`: what a push about that event shows, for the worker to put on
/// screen; 404 for what this server does not show.
fn push_text_reply(
    projects: Option<&(dyn ProjectsProvider + Send + Sync)>,
    query: &str,
) -> (u16, serde_json::Value) {
    let not_found = || (404, serde_json::json!({ "error": "not found" }));
    let mut fields = (None, None, None);
    for pair in query.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let Some(value) = remote_inbox::query_decode(value).filter(|value| !value.is_empty())
        else {
            continue;
        };
        match name {
            "project" => fields.0 = Some(value),
            "run" => fields.1 = Some(value),
            "event" => fields.2 = Some(value),
            _ => {}
        }
    }
    let (Some(projects), (Some(project), run, Some(event))) = (projects, fields) else {
        return not_found();
    };
    match projects.push_text(&project, run.as_deref(), &event) {
        Ok(Some(text)) => (200, text),
        Ok(None) => not_found(),
        Err(_) => (
            500,
            serde_json::json!({ "error": "the event could not be read" }),
        ),
    }
}

/// Reads an action's body up to one byte past the cap, so a body over it reaches the handler as too
/// long; `None` when the body broke off before it ended.
async fn read_action_body(body: axum::body::Body, cap: usize) -> Option<Vec<u8>> {
    use futures_util::StreamExt;
    let mut stream = body.into_data_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        bytes.extend_from_slice(&chunk.ok()?);
        if bytes.len() > cap {
            bytes.truncate(cap + 1);
            break;
        }
    }
    Some(bytes)
}

/// What a request presented, kept for as long as a stream stays open so each look can be judged afresh.
struct Credentials {
    forwarded: bool,
    authorization: Option<String>,
    cookie: Option<String>,
}

/// The authorization the handler should see. A live session stands in for the token. Without one the
/// token is honoured only on a direct loopback connection (`tailscale serve` also connects from
/// loopback, but adds forwarding headers), and only while that is not switched off; anywhere else the
/// token can only enrol the first passkey through the `/auth` routes, so the request is refused and
/// the page sends the person to sign in.
async fn effective_authorization(
    shared: &Arc<Shared>,
    peer: std::net::IpAddr,
    forwarded: bool,
    authorization: Option<String>,
    cookie: Option<String>,
) -> Option<String> {
    let Some(auth) = shared.auth.clone() else {
        return authorization;
    };
    // Only a session known in memory costs a look at the passkey store, to see its passkey is still there.
    if auth.has_session(cookie.as_deref()) {
        let roots = shared.state.roots.clone();
        let live =
            tokio::task::spawn_blocking(move || auth.session_live(&roots, cookie.as_deref()))
                .await
                .unwrap_or(false);
        if live {
            return Some(format!("Bearer {}", current_config(shared).token));
        }
    }
    let auth = shared.auth.as_ref()?;
    if !orq_core::remote_inbox::token_matches(
        &current_config(shared).token,
        authorization.as_deref(),
    ) || (peer.is_loopback() && !forwarded && auth.loopback_token())
    {
        return authorization;
    }
    None
}

/// Whether a proxy put its marks on the request: `tailscale serve` adds `Tailscale-*` and forwarding headers.
fn is_forwarded(headers: &HeaderMap) -> bool {
    headers.keys().any(|name| {
        let name = name.as_str();
        name == "x-forwarded-for"
            || name == "x-forwarded-host"
            || name == "x-real-ip"
            || name == "forwarded"
            || name.starts_with("tailscale-")
    })
}

/// The handler's status and body as a JSON response that is never cached.
fn json_reply(code: u16, body: Vec<u8>) -> Response {
    let status = StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = (status, body).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}

/// What the handler answers for one request: its status and body.
/// `cookie` is the request's own, before a session stands in for the token: only a passkey session can
/// confirm a change with a step-up passkey check.
fn reply_to(
    shared: &Shared,
    peer: std::net::IpAddr,
    method: &str,
    path: &str,
    authorization: Option<&str>,
    cookie: Option<&str>,
    body: &[u8],
) -> (u16, Vec<u8>) {
    let identity = web_identity(shared, cookie);
    orq_core::remote_audit::as_web(&identity, || {
        reply_as_web(shared, peer, method, path, authorization, cookie, body)
    })
}

/// Who a web request came from, for the audit log: the passkey device behind its session, or else `token`.
fn web_identity(shared: &Shared, cookie: Option<&str>) -> String {
    shared
        .auth
        .as_ref()
        .and_then(|auth| auth.session_device(&shared.state.roots, cookie))
        .unwrap_or_else(|| "token".to_string())
}

fn reply_as_web(
    shared: &Shared,
    peer: std::net::IpAddr,
    method: &str,
    path: &str,
    authorization: Option<&str>,
    cookie: Option<&str>,
    body: &[u8],
) -> (u16, Vec<u8>) {
    let request = remote_inbox::Request {
        method,
        path,
        peer,
        authorization,
    };
    let state = &shared.state;
    let config = current_config(shared);
    // A passkey session takes a risky action only within a few minutes of a step-up; the page then asks for the
    // passkey and tries again. The token on this machine's own loopback is the terminal's peer and is not asked.
    if let Some(auth) = shared.auth.as_ref().filter(|auth| auth.has_session(cookie)) {
        if let Some(action) = remote_inbox::step_up_action(
            method,
            path,
            body,
            shared
                .projects
                .as_deref()
                .map(|projects| projects as &dyn remote_inbox::ProjectsProvider),
        )
        .filter(|_| !auth.stepped_up(cookie))
        {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs());
            let attempt = orq_core::remote_audit::Attempt {
                identity: "web",
                action,
                project: "web",
                run: None,
                outcome: orq_core::remote_audit::Outcome::Refused,
                reason: Some("step-up required"),
            };
            let _ = orq_core::remote_audit::record(&state.roots, &attempt, now);
            return (401, br#"{"error":"step_up_required"}"#.to_vec());
        }
    }
    let purpose = remote_inbox::step_up_purpose(path);
    // Allowing a chat rule or confirming a chat's proposal takes either its own fresh assertion, for that
    // purpose, or the session's recent step-up.
    let confirm = |assertion: &serde_json::Value| {
        shared.auth.as_ref().is_some_and(|auth| {
            (matches!(purpose, "chat.allow" | "chat.proposal")
                && assertion.is_null()
                && auth.stepped_up(cookie))
                || auth.confirm(&state.roots, cookie, purpose, assertion)
        })
    };
    let step_up: Option<remote_inbox::StepUp> = shared
        .auth
        .as_ref()
        .filter(|auth| auth.has_session(cookie))
        .map(|_| &confirm as remote_inbox::StepUp);
    let reply = match &shared.projects {
        Some(projects) => remote_inbox::handle_with_confirm(
            &state.roots,
            &config,
            &state.project_id,
            &state.project_name,
            &request,
            body,
            projects.as_ref(),
            step_up,
        ),
        None => remote_inbox::handle(
            &state.roots,
            &config,
            &state.project_id,
            &state.project_name,
            &request,
        ),
    };
    if reply.status == 401 {
        log_refusal(peer, request.method, refusal_path(request.path));
    }
    // The core router reads the path without its query, so this must too, or a save at `...?x` would not apply.
    if reply.status == 200 && method == "POST" && refusal_path(path) == "/api/settings/sessions" {
        if let Some(auth) = &shared.auth {
            auth.set_session_limits(remote_inbox::session_limits(&state.roots));
        }
    }
    // Serializing a large report is work too, so it stays off the async workers.
    (reply.status, reply.body_bytes())
}

/// How often a followed run is looked at again, and how long a quiet stream goes without a line.
const FOLLOW_POLL: std::time::Duration = std::time::Duration::from_secs(1);
const FOLLOW_KEEPALIVE: std::time::Duration = std::time::Duration::from_secs(15);
// A quiet stream must say something before a proxy in front of the server gives up on it.
const _: () = assert!(FOLLOW_KEEPALIVE.as_secs() <= 25);

/// [`FOLLOW_KEEPALIVE`], which a test may shorten.
fn keepalive() -> std::time::Duration {
    orq_core::test_timing::shortened("ORQ_TEST_STREAM_KEEPALIVE_MS", FOLLOW_KEEPALIVE)
}

/// `/api/projects/{id}/runs/{run}/events[/after/{event}]`: the timeline path to read, and the event to
/// resume after (the address wins over `Last-Event-ID`). Nothing else is a stream.
fn event_stream_target(
    path: &str,
    last_event_id: Option<&str>,
) -> Option<(String, Option<String>)> {
    let plain = |segment: &str| !segment.is_empty() && segment != "." && segment != "..";
    let segments: Vec<&str> = path.strip_prefix('/')?.split('/').collect();
    let (project, run, cursor) = match segments.as_slice() {
        ["api", "projects", project, "runs", run, "events"] => (project, run, last_event_id),
        ["api", "projects", project, "runs", run, "events", "after", cursor] => {
            (project, run, Some(*cursor))
        }
        _ => return None,
    };
    // The cursor becomes a path segment again, so only a plain one is accepted.
    let sound = |cursor: &str| {
        plain(cursor)
            && !cursor.contains(['/', '?', '#', '\\'])
            && !cursor.chars().any(char::is_control)
    };
    if !plain(project) || !plain(run) || !cursor.map_or(true, sound) {
        return None;
    }
    Some((
        format!("/api/projects/{project}/runs/{run}"),
        cursor.map(String::from),
    ))
}

/// Answers a stream request: the handler's own refusal when it refuses, otherwise server-sent events,
/// each carrying the event id so a dropped connection resumes after the last one seen.
async fn follow(
    shared: Arc<Shared>,
    peer: SocketAddr,
    credentials: Credentials,
    base: String,
    cursor: Option<String>,
    head: bool,
) -> Response {
    struct Follow {
        shared: Arc<Shared>,
        peer: SocketAddr,
        credentials: Credentials,
        base: String,
        cursor: Option<String>,
        queue: std::collections::VecDeque<String>,
        quiet: std::time::Duration,
        hurry: bool,
    }
    // The path of the timeline page after the last event sent.
    fn page_path(state: &Follow) -> String {
        match &state.cursor {
            Some(cursor) => format!("{}/after/{cursor}", state.base),
            None => state.base.clone(),
        }
    }
    // Queues the page's events as stream lines; says whether there were any.
    fn absorb(state: &mut Follow, page: &serde_json::Value) -> bool {
        let events = page["events"].as_array().cloned().unwrap_or_default();
        for event in &events {
            let Some(id) = event["event_id"]
                .as_str()
                .filter(|id| !id.chars().any(char::is_control))
            else {
                continue;
            };
            state
                .queue
                .push_back(format!("id: {id}\nevent: event\ndata: {event}\n\n"));
            state.cursor = Some(id.to_string());
        }
        state.hurry = !page["next_cursor"].is_null();
        !events.is_empty()
    }
    // Reads what came after the last event; false when the run can no longer be read.
    async fn fetch(state: &mut Follow) -> bool {
        let path = page_path(state);
        let shared = state.shared.clone();
        let peer = state.peer.ip();
        // Judged on every look, so a logout, an expired session or a newly enrolled passkey ends the stream.
        let authorization = effective_authorization(
            &shared,
            peer,
            state.credentials.forwarded,
            state.credentials.authorization.clone(),
            state.credentials.cookie.clone(),
        )
        .await;
        let Ok((200, body)) = tokio::task::spawn_blocking(move || {
            reply_to(
                &shared,
                peer,
                "GET",
                &path,
                authorization.as_deref(),
                None,
                b"",
            )
        })
        .await
        else {
            return false;
        };
        let Ok(page) = serde_json::from_slice::<serde_json::Value>(&body) else {
            return false;
        };
        if absorb(state, &page) {
            state.quiet = std::time::Duration::ZERO;
        } else {
            state.quiet += FOLLOW_POLL;
            if state.quiet >= keepalive() {
                state.queue.push_back(": keepalive\n\n".to_string());
                state.quiet = std::time::Duration::ZERO;
            }
        }
        true
    }

    let mut state = Follow {
        shared,
        peer,
        credentials,
        base,
        cursor,
        queue: Default::default(),
        quiet: Default::default(),
        hurry: false,
    };
    // The first look decides the answer: a refused or unknown request is the handler's plain reply.
    let first = {
        let (shared, ip, path) = (state.shared.clone(), peer.ip(), page_path(&state));
        let authorization = effective_authorization(
            &shared,
            ip,
            state.credentials.forwarded,
            state.credentials.authorization.clone(),
            state.credentials.cookie.clone(),
        )
        .await;
        tokio::task::spawn_blocking(move || {
            reply_to(
                &shared,
                ip,
                "GET",
                &path,
                authorization.as_deref(),
                None,
                b"",
            )
        })
        .await
    };
    let Ok((code, body)) = first else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if code != 200 {
        return json_reply(code, body);
    }
    state.queue.push_back(": connected\n\n".to_string());
    if let Ok(page) = serde_json::from_slice::<serde_json::Value>(&body) {
        absorb(&mut state, &page);
    }
    let stream = futures_util::stream::unfold(state, |mut state| async move {
        loop {
            if let Some(chunk) = state.queue.pop_front() {
                return Some((Ok::<_, std::convert::Infallible>(chunk), state));
            }
            if !state.hurry {
                tokio::time::sleep(FOLLOW_POLL).await;
            }
            if !fetch(&mut state).await {
                return None;
            }
        }
    });
    // A HEAD gets the stream's headers and nothing to follow.
    let body = if head {
        axum::body::Body::empty()
    } else {
        axum::body::Body::from_stream(stream)
    };
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}

/// How often a chat being streamed is read again.
const CHAT_POLL: std::time::Duration = std::time::Duration::from_millis(500);

/// `/api/projects/{id}/chats/{chat}/stream`: the chat's own path, read on each look. Nothing else is a chat stream.
fn chat_stream_target(path: &str) -> Option<String> {
    let plain = |segment: &str| !segment.is_empty() && segment != "." && segment != "..";
    match path
        .strip_prefix('/')?
        .split('/')
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["api", "projects", project, "chats", chat, "stream"] if plain(project) && plain(chat) => {
            Some(format!("/api/projects/{project}/chats/{chat}"))
        }
        _ => None,
    }
}

/// Answers a chat stream: the handler's own refusal when it refuses (a chat needs a passkey session, so the
/// request's cookie goes with every look), otherwise server-sent events: each item of the chat as `item` with
/// its index as the id, again when it changes (a tool's result arriving), and `state` when a reply starts or
/// ends. A stream taken up again starts from the first item whatever the page last had, since any item may have
/// changed meanwhile; the page replaces items by index.
async fn follow_chat(
    shared: Arc<Shared>,
    peer: SocketAddr,
    credentials: Credentials,
    base: String,
    head: bool,
) -> Response {
    struct Chat {
        shared: Arc<Shared>,
        peer: SocketAddr,
        credentials: Credentials,
        base: String,
        sent: Vec<String>,
        running: Option<bool>,
        queue: std::collections::VecDeque<String>,
        quiet: std::time::Duration,
    }
    // Reads the chat; its status and body.
    async fn look(state: &Chat) -> Option<(u16, Vec<u8>)> {
        let (shared, ip, path, cookie) = (
            state.shared.clone(),
            state.peer.ip(),
            state.base.clone(),
            state.credentials.cookie.clone(),
        );
        // Judged on every look, so a logout or an expired session ends the stream.
        let authorization = effective_authorization(
            &shared,
            ip,
            state.credentials.forwarded,
            state.credentials.authorization.clone(),
            cookie.clone(),
        )
        .await;
        tokio::task::spawn_blocking(move || {
            reply_to(
                &shared,
                ip,
                "GET",
                &path,
                authorization.as_deref(),
                cookie.as_deref(),
                b"",
            )
        })
        .await
        .ok()
    }
    // Queues what is new or changed in the chat; says whether there was anything.
    fn absorb(state: &mut Chat, page: &serde_json::Value) -> bool {
        let before = state.queue.len();
        for (index, item) in page["items"].as_array().into_iter().flatten().enumerate() {
            let text = item.to_string();
            if state.sent.get(index) == Some(&text) {
                continue;
            }
            state.queue.push_back(format!(
                "id: {index}\nevent: item\ndata: {}\n\n",
                serde_json::json!({ "index": index, "item": item })
            ));
            match state.sent.get_mut(index) {
                Some(sent) => *sent = text,
                None => state.sent.push(text),
            }
        }
        let running = page["running"].as_bool();
        if running.is_some() && running != state.running {
            state.running = running;
            state.queue.push_back(format!(
                "event: state\ndata: {}\n\n",
                serde_json::json!({ "running": running })
            ));
        }
        state.queue.len() > before
    }

    let mut state = Chat {
        shared,
        peer,
        credentials,
        base,
        sent: Vec::new(),
        running: None,
        queue: Default::default(),
        quiet: Default::default(),
    };
    // The first look decides the answer: a refused or unknown request is the handler's plain reply.
    let Some((code, body)) = look(&state).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if code != 200 {
        return json_reply(code, body);
    }
    state.queue.push_back(": connected\n\n".to_string());
    if let Ok(page) = serde_json::from_slice::<serde_json::Value>(&body) {
        absorb(&mut state, &page);
    }
    let stream = futures_util::stream::unfold(state, |mut state| async move {
        loop {
            if let Some(chunk) = state.queue.pop_front() {
                return Some((Ok::<_, std::convert::Infallible>(chunk), state));
            }
            tokio::time::sleep(CHAT_POLL).await;
            let page = match look(&state).await {
                Some((200, body)) => serde_json::from_slice::<serde_json::Value>(&body).ok()?,
                _ => return None,
            };
            if absorb(&mut state, &page) {
                state.quiet = std::time::Duration::ZERO;
            } else {
                state.quiet += CHAT_POLL;
                if state.quiet >= keepalive() {
                    state.queue.push_back(": keepalive\n\n".to_string());
                    state.quiet = std::time::Duration::ZERO;
                }
            }
        }
    });
    let body = if head {
        axum::body::Body::empty()
    } else {
        axum::body::Body::from_stream(stream)
    };
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}

/// A file compiled into the binary and the exact path it is served at.
pub struct Asset {
    pub path: &'static str,
    pub content_type: &'static str,
    pub body: &'static [u8],
}

/// The compiled-in file to serve without a token, if there is one: only for
/// GET or HEAD, only from a peer allowed to connect, only on an exact path.
/// Everything else is left to the handler, which refuses it.
pub fn page_asset(peer: std::net::IpAddr, method: &str, path: &str) -> Option<&'static Asset> {
    if !matches!(method, "GET" | "HEAD") || !remote_inbox::peer_allowed(peer) {
        return None;
    }
    let path = if is_application_path(path) { "/" } else { path };
    ASSETS.iter().find(|asset| asset.path == path)
}

/// The app's page for an address that names nothing, to be sent with status 404 so the page itself can
/// say so. The same methods and peers as the page; never under the API or sign-in routes, and never
/// for an address with an empty or dot segment.
fn not_found_page(peer: std::net::IpAddr, method: &str, path: &str) -> Option<&'static Asset> {
    let mut segments = path.strip_prefix('/')?.split('/').peekable();
    if matches!(segments.peek(), Some(&("api" | "auth")))
        || segments.any(|segment| matches!(segment, "" | "." | ".."))
    {
        return None;
    }
    page_asset(peer, method, "/")
}

/// Places the page itself draws, so a reload or a shared address opens them. Only these exact
/// shapes count, with plain non-empty segments, so the API, dot segments, extra segments and
/// unknown sections keep their answers.
fn is_application_path(path: &str) -> bool {
    let plain = |segment: &str| !segment.is_empty() && segment != "." && segment != "..";
    let segments: Vec<&str> = path
        .strip_prefix('/')
        .map(|rest| rest.split('/').collect())
        .unwrap_or_default();
    match segments.as_slice() {
        ["dashboard"]
        | ["todos"]
        | ["reviews"]
        | ["settings"]
        | ["settings", "audit"]
        | ["projects"]
        | ["features"]
        | ["orchestrations"]
        | ["queue"]
        | ["stats"] => true,
        ["projects", project] => plain(project),
        ["projects", project, section] => {
            plain(project)
                && [
                    "archived",
                    "features",
                    "orchestrations",
                    "reviews",
                    "queue",
                    "settings",
                    "stats",
                ]
                .contains(section)
        }
        ["projects", project, "reviews", run] | ["projects", project, "features", run] => {
            plain(project) && plain(run)
        }
        // A run, its next pages of events, and its logs (a file, then the page after a line).
        ["projects", project, "orchestrations", run]
        | ["projects", project, "orchestrations", run, "logs"] => plain(project) && plain(run),
        ["projects", project, "orchestrations", run, "after", cursor]
        | ["projects", project, "orchestrations", run, "logs", cursor] => {
            plain(project) && plain(run) && plain(cursor)
        }
        ["projects", project, "orchestrations", run, "logs", file, "after", cursor] => {
            plain(project) && plain(run) && plain(file) && plain(cursor)
        }
        ["projects", project, "orchestrations", run, "logs", file, "after", cursor, "line", mark] => {
            plain(project) && plain(run) && plain(file) && plain(cursor) && plain(mark)
        }
        ["reviews", run] => plain(run),
        _ => false,
    }
}

/// The whole set of files the page path can ever serve. No request path is
/// ever joined to a directory, so nothing outside this list can be read.
const ASSETS: [Asset; 9] = [
    Asset {
        path: "/",
        content_type: "text/html; charset=utf-8",
        body: include_bytes!("../web/index.html"),
    },
    Asset {
        path: "/app.css",
        content_type: "text/css; charset=utf-8",
        body: include_bytes!("../web/app.css"),
    },
    // Built from web-src by `node crates/orq-remote/web-src/build.mjs`; a test fails when it is stale.
    Asset {
        path: "/app.react.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_bytes!("../web/app.react.js"),
    },
    // The install prompt and the home-screen icon are fetched before or without a session.
    Asset {
        path: "/manifest.webmanifest",
        content_type: "application/manifest+json",
        body: include_bytes!("../web/manifest.webmanifest"),
    },
    // Rendered once from web-src/icons/orq.svg by web-src/icons/render.mjs and checked in.
    Asset {
        path: "/icons/icon-192.png",
        content_type: "image/png",
        body: include_bytes!("../web/icons/icon-192.png"),
    },
    Asset {
        path: "/icons/icon-512.png",
        content_type: "image/png",
        body: include_bytes!("../web/icons/icon-512.png"),
    },
    Asset {
        path: "/icons/icon-maskable-512.png",
        content_type: "image/png",
        body: include_bytes!("../web/icons/icon-maskable-512.png"),
    },
    Asset {
        path: "/icons/apple-touch-icon.png",
        content_type: "image/png",
        body: include_bytes!("../web/icons/apple-touch-icon.png"),
    },
    // The offline shell's service worker, built from web-src/src/sw.js with the page bundle.
    Asset {
        path: WORKER_PATH,
        content_type: "text/javascript; charset=utf-8",
        body: include_bytes!("../web/sw.js"),
    },
];

/// The service worker's path. The browser checks it for a new release on every start, so it is
/// revalidated instead of never stored, and it may control the whole app from "/".
const WORKER_PATH: &str = "/sw.js";

/// Only same-origin scripts, styles, requests, the app manifest, its icons and the service worker; no inline code,
/// framing, form posts or base tag. Images may also be blobs the page made itself: a design review's references and
/// captures, fetched with the page's auth.
const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; manifest-src 'self'; img-src 'self' blob:; worker-src 'self'; frame-ancestors 'none'; form-action 'none'; base-uri 'none'";

fn asset_response(asset: &Asset, head_only: bool) -> Response {
    let body = if head_only { &[][..] } else { asset.body };
    let mut response = (StatusCode::OK, body).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(asset.content_type),
    );
    if asset.path == WORKER_PATH {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        headers.insert(
            HeaderName::from_static("service-worker-allowed"),
            HeaderValue::from_static("/"),
        );
    } else {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_SECURITY_POLICY),
    );
    response
}

/// Most refusal lines written per second; the rest are dropped so unauthenticated
/// traffic cannot turn into unlimited logging I/O.
const LOG_PER_SECOND: u32 = 10;

/// The path of a refused request as it may be logged: the query string can carry values that
/// must not reach a log, so it is left off.
fn refusal_path(target: &str) -> &str {
    target.split_once('?').map_or(target, |(path, _)| path)
}

/// Logs the peer, method and a bounded, escaped path; never the Authorization
/// header. Runs on a blocking thread, so a slow stderr cannot stall the workers.
fn log_refusal(peer: std::net::IpAddr, method: &str, path: &str) {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    // The window start and its count change together under one lock.
    static WINDOW: Mutex<Option<(Instant, u32)>> = Mutex::new(None);
    let allowed = {
        let mut window = WINDOW
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = Instant::now();
        match *window {
            Some((start, count)) if now.duration_since(start) < Duration::from_secs(1) => {
                *window = Some((start, count.saturating_add(1)));
                count < LOG_PER_SECOND
            }
            _ => {
                *window = Some((now, 1));
                true
            }
        }
    };
    if !allowed {
        return;
    }
    eprintln!("{}", refusal_line(peer, method, path));
}

/// One log line for a refused request: the peer, the method and a bounded,
/// escaped path, on a single line. It takes no header, so no credential can
/// reach it.
pub fn refusal_line(peer: std::net::IpAddr, method: &str, path: &str) -> String {
    let shown: String = path
        .chars()
        .take(100)
        .flat_map(char::escape_default)
        .collect();
    let method: String = method
        .chars()
        .take(16)
        .flat_map(char::escape_default)
        .collect();
    format!("orq-remote: refused {peer} {method} {shown}")
}

#[cfg(test)]
mod tests {
    use super::refusal_path;

    #[test]
    fn a_refusal_is_logged_without_the_query_string() {
        assert_eq!(
            refusal_path("/api/projects/p/runs?cursor=secret&limit=3"),
            "/api/projects/p/runs"
        );
        assert_eq!(refusal_path("/api/reviews"), "/api/reviews");
    }
}
