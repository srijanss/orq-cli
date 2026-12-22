//! Shared by the browser-behaviour tests: whether node and the locked web dependencies are there.
//! Without node the tests skip. With node but without `npm ci` they fail, so a checkout that
//! forgot the install cannot pass with nothing checked; `ORQ_SKIP_WEB_TESTS=1` opts out on purpose.
//!
//! This is also the one place the tests start node: `node()` for a script of their own, and
//! `react_harness()` for a scenario of tests/web_react_harness.mjs, which a harness server shared by
//! the run's test processes answers.
//!
//! The helpers the web tests share are at the end: `run()` runs a scenario against the built page,
//! `texts()`, `count()`, `posts()` and the others read what it gave back, and `projects()` and the
//! others are replies many scenarios need.
#![allow(dead_code)]

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Run,
    Skip,
    Fail(String),
}

pub fn decide(node: bool, dependencies: bool, opted_out: bool) -> Decision {
    if !node {
        return Decision::Skip;
    }
    if dependencies {
        return Decision::Run;
    }
    if opted_out {
        return Decision::Skip;
    }
    Decision::Fail("node is installed but the web dependencies are not: run `npm ci` in crates/orq-remote/web-src, or set ORQ_SKIP_WEB_TESTS=1 to skip the browser tests on purpose".to_string())
}

#[derive(Debug, PartialEq, Eq)]
pub enum NodeProbe {
    Present,
    Absent,
    Broken(String),
}

/// Only a node that is not installed counts as absent. A node that cannot be started for any
/// other reason, or that exits with an error for `--version`, is a broken test environment.
pub fn classify_node_probe(result: Result<bool, std::io::ErrorKind>) -> NodeProbe {
    match result {
        Ok(true) => NodeProbe::Present,
        Ok(false) => NodeProbe::Broken("node is installed but `node --version` failed".to_string()),
        Err(std::io::ErrorKind::NotFound) => NodeProbe::Absent,
        Err(kind) => NodeProbe::Broken(format!(
            "node could not be started ({kind}); fix the environment or set ORQ_SKIP_WEB_TESTS=1"
        )),
    }
}

/// True when the test should run. Prints why when it skips; panics when the policy says fail.
pub fn ready() -> bool {
    let probe = node()
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .map_err(|error| error.kind());
    let opted_out = std::env::var("ORQ_SKIP_WEB_TESTS")
        .map(|value| value == "1")
        .unwrap_or(false);
    let node = match classify_node_probe(probe) {
        NodeProbe::Present => true,
        NodeProbe::Absent => false,
        NodeProbe::Broken(message) if opted_out => {
            eprintln!("skipped: {message}");
            return false;
        }
        NodeProbe::Broken(message) => panic!("{message}"),
    };
    let dependencies = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("web-src/node_modules/jsdom")
        .exists();
    match decide(node, dependencies, opted_out) {
        Decision::Run => true,
        Decision::Skip => {
            eprintln!("skipped: node or the web-src dependencies are not available");
            false
        }
        Decision::Fail(message) => panic!("{message}"),
    }
}

/// Makes one new directory under `base`, owner-only. It fails when the name already exists,
/// as a directory, a file or a link someone planted, so a guessed path is never reused or followed.
pub fn create_private_dir(base: &Path, name: &str) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let path = base.join(name);
    std::fs::DirBuilder::new().mode(0o700).create(&path)?;
    Ok(path)
}

/// A fresh private directory in the system temp dir with an unpredictable name.
pub fn private_temp_dir(tag: &str) -> PathBuf {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    for _ in 0..16 {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u32(std::process::id());
        let name = format!("orq-web-{tag}-{:016x}", hasher.finish());
        match create_private_dir(&orq_test_support::process_temp_dir(), &name) {
            Ok(path) => return path,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create a private temp dir: {error}"),
        }
    }
    panic!("cannot find an unused private temp dir name");
}

/// The `node` command, for a test that runs a script of its own.
pub fn node() -> Command {
    Command::new("node")
}

/// Set by nextest's setup script `orq-web-harness` (.config/nextest.toml): a private directory made
/// once per run, where the run's harness server listens, so every test process of the run shares it.
pub const HARNESS_DIR_VAR: &str = "ORQ_WEB_HARNESS_DIR";
/// What the server sends first, once it holds a request: from then on the scenario is its to run.
const ACCEPTED: &[u8] = b"accepted\n";
/// How many times a test starts a server for one scenario before it gives up.
const SERVER_STARTS: usize = 2;
/// How long a starting server has to listen.
const SERVER_START_LIMIT: Duration = Duration::from_secs(60);
/// When nextest stops a test: `slow-timeout` in .config/nextest.toml, 60 s times 3. Queue time counts.
pub const TEST_DEADLINE: Duration = Duration::from_secs(180);
/// How long a test waits for its answer once a worker took the scenario. The server fails a
/// scenario itself after 150 s.
pub const ANSWER_LIMIT: Duration = Duration::from_secs(155);
/// How long a test waits for a worker to take its scenario before it withdraws and runs the
/// scenario in a node of its own. Together with the answer limit it stays within the test deadline.
pub const QUEUE_LIMIT: Duration = Duration::from_secs(20);
/// A Unix socket's path must fit in 108 bytes (104 on macOS); a longer one runs the scenario
/// in a node of its own instead.
const SOCKET_PATH_LIMIT: usize = 100;

fn react_harness_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/web_react_harness.mjs")
}

/// What `node tests/web_react_harness.mjs <bundle> <scenario>` prints and the status it ends with,
/// answered by the run's harness server, which this starts when none is up. Err when node cannot be
/// started (NotFound when it is not installed) or the server stopped while it ran the scenario.
pub fn react_harness(
    bundle: impl AsRef<Path>,
    scenario: impl AsRef<str>,
) -> std::io::Result<Output> {
    react_harness_in(&harness_dir(), bundle, scenario, QUEUE_LIMIT, ANSWER_LIMIT)
}

/// A node of its own for one scenario, stopped and reported as a failed scenario (as the server
/// does) when it runs past `limit`.
fn run_one_shot(bundle: &Path, scenario: &str, limit: Duration) -> std::io::Result<Output> {
    let mut child = node()
        .arg(react_harness_script())
        .arg(bundle)
        .arg(scenario)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        })
    };
    let stdout = drain(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = drain(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let deadline = Instant::now() + limit;
    let (status, timed_out) = loop {
        if let Some(status) = child.try_wait()? {
            break (status, false);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            break (child.wait()?, true);
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let stdout = stdout.join().unwrap_or_default();
    let mut stderr = stderr.join().unwrap_or_default();
    if timed_out {
        stderr.extend_from_slice(
            format!(
                "the web harness: the scenario did not finish within {} s\n",
                limit.as_secs()
            )
            .as_bytes(),
        );
    }
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

/// `react_harness` with the server directory, the time to wait for a worker and the time to wait for
/// the answer given. A scenario no worker took in the queue time is withdrawn from the queue and run
/// in a node of its own, which gets the answer time, so queue time and run time together stay within
/// the runner's deadline however many scenarios are ahead of it.
pub fn react_harness_in(
    dir: &Path,
    bundle: impl AsRef<Path>,
    scenario: impl AsRef<str>,
    queue_limit: Duration,
    answer_limit: Duration,
) -> std::io::Result<Output> {
    let bundle = std::path::absolute(bundle.as_ref())?;
    let scenario = scenario.as_ref();
    let socket = dir.join("server.sock");
    let one_shot = || run_one_shot(&bundle, scenario, answer_limit);
    let Some(bundle_text) = bundle
        .to_str()
        .filter(|_| socket.as_os_str().len() < SOCKET_PATH_LIMIT)
    else {
        return one_shot();
    };
    let request = serde_json::json!({"bundle": bundle_text, "scenario": scenario}).to_string();
    let mut starts = 0;
    loop {
        match ask(&socket, &request, queue_limit, answer_limit) {
            Asked::Answered(output) => return Ok(output),
            Asked::Queued => return one_shot(),
            Asked::Broke(reason) => {
                return Err(std::io::Error::other(format!(
                    "the web harness server at {}: {reason}",
                    socket.display()
                )))
            }
            Asked::NotServing if starts < SERVER_STARTS => {
                start_server(&dir, &socket)?;
                starts += 1;
            }
            Asked::NotServing => {
                return Err(std::io::Error::other(format!(
                    "the web harness server at {} did not take the scenario after {starts} starts",
                    socket.display()
                )))
            }
        }
    }
}

/// The run's harness directory: the one nextest's setup script made, or, without it (`cargo test`
/// runs a whole test binary in one process), a directory in this process's temp dir.
fn harness_dir() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(
        || match std::env::var_os(HARNESS_DIR_VAR).filter(|dir| !dir.is_empty()) {
            Some(dir) => shared_harness_dir(PathBuf::from(dir)),
            None => create_private_dir(&orq_test_support::process_temp_dir(), "web-harness")
                .unwrap_or_else(|error| panic!("cannot create the web harness directory: {error}")),
        },
    )
    .clone()
}

/// The run's directory, made again when the setup script of a later run swept it while this run
/// went quiet. The server in it runs whatever bundle it is sent, so only a directory of this user
/// that nobody else can enter is used.
fn shared_harness_dir(dir: PathBuf) -> PathBuf {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => panic!("cannot create {HARNESS_DIR_VAR} {}: {error}", dir.display()),
    }
    let metadata = std::fs::symlink_metadata(&dir)
        .unwrap_or_else(|error| panic!("cannot read {HARNESS_DIR_VAR} {}: {error}", dir.display()));
    // SAFETY: getuid cannot fail.
    let me = unsafe { libc::getuid() };
    assert!(
        metadata.is_dir() && metadata.uid() == me && metadata.mode() & 0o077 == 0,
        "{HARNESS_DIR_VAR} {} is not a private directory of this user, so the web harness does not use it",
        dir.display()
    );
    dir
}

enum Asked {
    Answered(Output),
    /// The server never took the scenario: there is none, or it was stopping.
    NotServing,
    /// No worker took the scenario within the queue limit; the connection is closed, which takes
    /// the scenario out of the server's queue.
    Queued,
    Broke(String),
}

/// Sends one scenario and reads its answer.
fn ask(socket: &Path, request: &str, queue_limit: Duration, answer_limit: Duration) -> Asked {
    use std::io::ErrorKind::{ConnectionRefused, NotFound};
    let mut stream = match UnixStream::connect(socket) {
        Ok(stream) => stream,
        Err(error) if matches!(error.kind(), NotFound | ConnectionRefused) => {
            return Asked::NotServing
        }
        Err(error) => return Asked::Broke(format!("cannot connect: {error}")),
    };
    // A failed send shows as no "accepted" below: a server that is stopping closes without reading.
    let _ = stream.write_all(format!("{request}\n").as_bytes());
    // "accepted" comes when a worker takes the scenario, after the scenarios ahead of it.
    let _ = stream.set_read_timeout(Some(queue_limit));
    let mut reply = [0u8; ACCEPTED.len()];
    let mut got = 0;
    while got < reply.len() {
        match stream.read(&mut reply[got..]) {
            Ok(0) => break,
            Ok(read) => got += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            // Closed before it took the scenario, so the scenario never ran.
            Err(error) if got == 0 && error.kind() == std::io::ErrorKind::ConnectionReset => break,
            Err(error)
                if got == 0
                    && matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
            {
                return Asked::Queued
            }
            Err(error) => {
                return Asked::Broke(format!("reading the server's answer failed ({error})"))
            }
        }
    }
    if &reply[..got] != ACCEPTED {
        return if got == 0 {
            Asked::NotServing
        } else {
            Asked::Broke(format!(
                "it answered {:?}",
                String::from_utf8_lossy(&reply[..got])
            ))
        };
    }
    let _ = stream.set_read_timeout(Some(answer_limit));
    let mut answer = Vec::new();
    if let Err(error) = stream.read_to_end(&mut answer) {
        return Asked::Broke(format!(
            "no answer to the scenario it accepted ({error}); it stopped or hangs"
        ));
    }
    serde_json::from_slice::<serde_json::Value>(&answer)
        .ok()
        .and_then(|result| output_of(&result))
        .map_or_else(
            || Asked::Broke("it stopped while it ran the scenario, before it answered".to_string()),
            Asked::Answered,
        )
}

/// The server's `{status, stdout, stderr}` as the output of the one-shot node run it stands for.
fn output_of(result: &serde_json::Value) -> Option<Output> {
    use std::os::unix::process::ExitStatusExt;
    let status = i32::try_from(result["status"].as_i64()?).ok()?;
    Some(Output {
        status: std::process::ExitStatus::from_raw((status & 0xff) << 8),
        stdout: result["stdout"].as_str()?.as_bytes().to_vec(),
        stderr: result["stderr"].as_str()?.as_bytes().to_vec(),
    })
}

/// Starts the run's server, unless another test did while this one waited: the tests that found no
/// server take the lock on the directory in turn, so one of them starts it.
fn start_server(dir: &Path, socket: &Path) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    let lock = std::fs::File::open(dir)?;
    // SAFETY: locks a descriptor this function owns; the lock goes when `lock` is closed.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if UnixStream::connect(socket).is_ok() {
        return Ok(());
    }
    // A socket nobody listens on is what a killed server leaves.
    match std::fs::remove_file(socket) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    // The server's own errors, read here when it does not start. It outlives this test, and the
    // test's output pipes with it would keep nextest waiting, so it gets none of them.
    let log_path = private_temp_dir("harness-server").join("server.log");
    let log = std::fs::File::create(&log_path)?;
    let mut server = node()
        .arg(react_harness_script())
        .arg("--serve")
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        // Its own process group, so stopping this test does not stop the server the others use.
        .process_group(0)
        .spawn()?;
    let deadline = Instant::now() + SERVER_START_LIMIT;
    loop {
        if UnixStream::connect(socket).is_ok() {
            return Ok(());
        }
        let log = || std::fs::read_to_string(&log_path).unwrap_or_default();
        if let Some(status) = server.try_wait()? {
            return Err(std::io::Error::other(format!(
                "the web harness server did not start ({status}): {}",
                log()
            )));
        }
        if Instant::now() >= deadline {
            let _ = server.kill();
            let _ = server.wait();
            return Err(std::io::Error::other(format!(
                "the web harness server did not listen on {} within {} s: {}",
                socket.display(),
                SERVER_START_LIMIT.as_secs(),
                log()
            )));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// True for a web source file (its path from web-src/src) that holds the page's own code: main.jsx,
/// and any file in a folder of the source folder, where the pages and components moved out of main.jsx
/// live. The modules that stand beside main.jsx (api.js, passkey.js, shell.jsx and the rest) are not
/// the page: each has its own rules and its own tests.
pub fn is_page_file(name: &str) -> bool {
    name == "main.jsx" || name.contains('/')
}

/// The page's own code as one text, each file after its `// file: <path>` line: what main.jsx alone
/// held before its pages and components moved to their own files. Each declaration reads without its
/// `export`, so a test finds `function name(`, and the end of the function before it, as it did there.
pub fn page_source() -> String {
    let files: Vec<(String, String)> = orq_test_support::web_source_files()
        .into_iter()
        .filter(|(name, _)| is_page_file(name))
        .collect();
    assert!(
        files.iter().any(|(name, _)| name == "main.jsx"),
        "the web source has no main.jsx"
    );
    orq_test_support::without_exports(&orq_test_support::web_source_text(&files))
}

/// The token a test types into the token form.
pub const TOKEN: &str = "typed-token-0123456789abcdef0123456789";

pub fn crate_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

/// The JSON a harness printed; a harness that failed fails the test with what it said.
fn printed(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

/// Runs `scenario` against the built page. None where the web tests skip.
pub fn run(scenario: Value) -> Option<Value> {
    ready().then(|| {
        let bundle = crate_dir().join("web/app.react.js");
        printed(react_harness(bundle, scenario.to_string()).unwrap())
    })
}

/// Runs `scenario` with tests/web_shell_run.mjs. None where the web tests skip.
pub fn run_shell(scenario: Value) -> Option<Value> {
    ready().then(|| {
        let script = crate_dir().join("tests/web_shell_run.mjs");
        let output = node().arg(script).arg(scenario.to_string()).output();
        printed(output.unwrap())
    })
}

/// `steps` after typing the token.
pub fn with_token(steps: impl Into<Value>) -> Vec<Value> {
    let mut all = vec![json!({"submit": TOKEN})];
    all.extend(steps.into().as_array().unwrap().iter().cloned());
    all
}

pub fn last(out: &Value) -> &Value {
    out["frames"].as_array().unwrap().last().unwrap()
}

/// What the page held once the last step settled.
pub fn settled(out: &Value) -> &Value {
    &last(out)["settled"]
}

fn strings(list: &Value) -> Vec<String> {
    let list = list.as_array().unwrap().iter();
    list.filter_map(|t| t.as_str()).map(String::from).collect()
}

pub fn texts(frame: &Value) -> Vec<String> {
    strings(&frame["settled"]["texts"])
}

/// The frame's texts as one, with " | " between them.
pub fn joined_texts(frame: &Value) -> String {
    texts(frame).join(" | ")
}

/// Whether one of the frame's texts is exactly `text`.
pub fn has(frame: &Value, text: &str) -> bool {
    texts(frame).iter().any(|t| t == text)
}

/// Whether one of the frame's texts contains `wanted`.
pub fn shows(frame: &Value, wanted: &str) -> bool {
    texts(frame).iter().any(|t| t.contains(wanted))
}

pub fn buttons(frame: &Value) -> Vec<String> {
    strings(&frame["settled"]["buttons"])
}

/// Each link of the frame: its address and its text.
pub fn links(frame: &Value) -> Vec<(String, String)> {
    let part = |link: &Value, name: &str| link[name].as_str().unwrap_or("").to_string();
    let links = frame["settled"]["links"].as_array().unwrap().iter();
    links.map(|l| (part(l, "href"), part(l, "text"))).collect()
}

/// How many elements `selector` matched; the scenario must list it in `selectors`.
pub fn count(frame: &Value, selector: &str) -> u64 {
    frame["settled"]["matches"][selector]
        .as_u64()
        .unwrap_or_else(|| panic!("{selector} is not measured: {frame}"))
}

/// Whether the focus is on `selector`; the scenario must list it in `selectors`.
pub fn focused(frame: &Value, selector: &str) -> bool {
    frame["settled"]["focusMatches"][selector]
        .as_bool()
        .unwrap_or_else(|| panic!("{selector} is not measured: {frame}"))
}

/// The requests sent with `method` to an address that contains `part`.
pub fn requests(out: &Value, method: &str, part: &str) -> Vec<Value> {
    let sent = out["requests"].as_array().unwrap().iter();
    sent.filter(|r| r["method"] == method && r["url"].as_str().unwrap().contains(part))
        .cloned()
        .collect()
}

pub fn posts(out: &Value) -> Vec<Value> {
    requests(out, "POST", "")
}

/// Each POST's address and its body as JSON (null without one).
pub fn posted(out: &Value) -> Vec<(String, Value)> {
    let posted = |r: &Value| {
        let body = serde_json::from_str(r["body"].as_str().unwrap_or("null")).unwrap();
        (r["url"].as_str().unwrap().to_string(), body)
    };
    posts(out).iter().map(posted).collect()
}

/// The POST requests to the /auth addresses.
pub fn auth_posts(out: &Value) -> Vec<Value> {
    let sent = out["authRequests"].as_array().unwrap().iter();
    sent.filter(|r| r["method"] == "POST").cloned().collect()
}

/// The JSON a request sent.
pub fn sent_body(request: &Value) -> Value {
    serde_json::from_str(request["body"].as_str().unwrap()).unwrap()
}

/// The links of the frame, without the Settings link every page has.
pub fn report_links(frame: &Value) -> Vec<&Value> {
    let links = frame["settled"]["links"].as_array().unwrap().iter();
    links.filter(|l| l["settings"] != true).collect()
}

/// The address of every request, in order.
pub fn urls(out: &Value) -> Vec<String> {
    let sent = out["requests"].as_array().unwrap().iter();
    sent.map(|r| r["url"].as_str().unwrap().to_string())
        .collect()
}

/// The reply 200 with `body`.
pub fn ok(body: Value) -> Value {
    json!({"status": 200, "json": body})
}

/// An event stream that sends nothing and stays open.
pub fn quiet_stream() -> Value {
    json!({"status": 200, "stream": [], "end": "hold"})
}

/// The reply of a project without runs.
pub fn no_runs() -> Value {
    ok(json!({"runs": [], "next_cursor": null, "total": 0, "running": 0}))
}

/// An available project with `features` features, no runs and nothing to review.
pub fn project_card(id: &str, features: u64) -> Value {
    json!({"id": id, "name": id, "available": true, "features": features, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24})
}

/// The projects reply that lists `cards`.
pub fn project_list(cards: Vec<Value>) -> Value {
    ok(json!({"projects": cards}))
}

/// The projects reply with one project, alpha, that has one feature.
pub fn projects() -> Value {
    project_list(vec![project_card("alpha", 1)])
}

/// The projects reply with alpha and beta, one feature each.
pub fn two_projects() -> Value {
    project_list(vec![project_card("alpha", 1), project_card("beta", 1)])
}

/// A feature of the ledger reply, without a description or dependencies.
pub fn ledger_feature(name: &str, status: &str) -> Value {
    json!({"name": name, "description": null, "status": status, "depends_on": [], "recorded_at": null})
}

/// A row of the runs reply, for the feature `f-<id>`.
pub fn run_row(id: &str, state: &str) -> Value {
    json!({"run_id": id, "feature": format!("f-{id}"), "state": state, "stage": null, "started_at": null, "updated_at": null, "target_branch": "main"})
}

pub fn todo_item(id: i64) -> Value {
    json!({"id": id, "name": format!("idea {id}"), "description": "", "created_at": id * 10, "updated_at": id * 10, "version": 1})
}

/// The to-do reply with `count` items, the newest first.
pub fn todos(count: i64) -> Value {
    ok(
        json!({"todos": (1..=count).rev().map(todo_item).collect::<Vec<_>>(), "remote_actions": true}),
    )
}

/// The machine's settings reply with no agents chosen.
pub fn machine_settings(remote_actions: bool) -> Value {
    ok(
        json!({"settings": {"implementer": null, "reviewer": null, "models": [], "remote_actions": remote_actions, "version": "v-1"}}),
    )
}

/// The Settings page signed in with a passkey, where `passkeys` are listed. `replies` and `failures`
/// are what the other /auth addresses answer.
pub fn passkey_settings(
    passkeys: Value,
    replies: Value,
    failures: Value,
    steps: Value,
    selectors: &[&str],
) -> Option<Value> {
    let mut auth_replies = json!({"/auth/passkeys": {"passkeys": passkeys}});
    for (path, reply) in replies.as_object().unwrap() {
        auth_replies[path] = reply.clone();
    }
    run(json!({
        "url": "/settings", "auth": {"passkeys": true, "signed_in": true, "csrf": "c-1"},
        "auth_replies": auth_replies, "auth_failures": failures, "responses": [machine_settings(false)],
        "steps": steps, "selectors": selectors
    }))
}

/// The replies a log address needs: it opens the run's page on its Logs tab, so the run, the projects,
/// its event stream and its file list come first, then the page. Every refresh after that asks for
/// the page, the list and the run again, in that order.
pub fn log_replies(name: &str, pages: &[Value]) -> Value {
    let header = json!({"run_id": "run-1", "feature": "login", "target_branch": "main", "state": "running", "stage": null, "started_at": null, "updated_at": null});
    let run = ok(json!({"run": header, "events": [], "next_cursor": null}));
    let files = ok(json!({"files": [{"name": name, "bytes": 9}]}));
    let mut all = vec![
        run.clone(),
        projects(),
        quiet_stream(),
        files.clone(),
        pages[0].clone(),
    ];
    for page in &pages[1..] {
        all.extend([page.clone(), files.clone(), run.clone()]);
    }
    Value::Array(all)
}
