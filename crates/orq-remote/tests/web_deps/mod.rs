//! Shared by the browser-behaviour tests: whether node and the locked web dependencies are there.
//! Without node the tests skip. With node but without `npm ci` they fail, so a checkout that
//! forgot the install cannot pass with nothing checked; `ORQ_SKIP_WEB_TESTS=1` opts out on purpose.
//!
//! This is also the one place the tests start node: `node()` for a script of their own, and
//! `react_harness()` for a scenario of tests/web_react_harness.mjs, which a harness server shared by
//! the run's test processes answers.
#![allow(dead_code)]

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
