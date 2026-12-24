//! Shared by the API tests: storage in a private folder, temporary projects, requests to the API as
//! the signed-in page sends them, and the runs, events and reviews a test puts in the store.
//!
//! Each helper does one job that several files need. What matters to a test's result (a run's stage,
//! its base, its provider, an event's time) is a parameter, so the test that uses it still shows it.
//! The four binaries beside this folder (see main.rs) declare this file too, by path.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orq_core::project_settings::ProjectSettings;
use orq_core::remote_inbox::{handle_with_body, ProjectsProvider, RemoteConfig, Request};
use orq_core::review_lifecycle::{ProviderState, ReviewLifecycle};
use orq_core::storage::StorageRoots;
use orq_core::store::push::NewSubscription;
use orq_core::store::Store;
use orq_orchestrator::{Event, RunRecord, RunStore};
use orq_remote::projects::{LaunchError, QueueRound, RunLauncher, StoreProjects};
use orq_remote::web_push::Sending;
use serde_json::{json, Value};

use crate::web_deps;

// Storage and setups.

/// The four storage folders under `base`, created.
pub fn roots_under(base: &Path) -> StorageRoots {
    let roots = StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    roots
}

/// A server's storage and the folder it looks for projects in, which starts missing.
pub struct Setup {
    pub scan: PathBuf,
    pub roots: StorageRoots,
}

/// Without a config file, so remote actions are off.
pub fn setup(label: &str) -> Setup {
    let base = web_deps::private_temp_dir(label);
    Setup {
        roots: roots_under(&base),
        scan: base.join("code"),
    }
}

pub fn setup_with_config(label: &str, config: &str) -> Setup {
    let s = setup(label);
    std::fs::write(s.roots.config_file(), config).unwrap();
    s
}

pub fn setup_with_actions(label: &str) -> Setup {
    setup_with_config(label, "remote_actions = true\n")
}

/// `setup` with a project `alpha`, whose repository has no commit.
pub fn setup_with_project(label: &str) -> Setup {
    let s = setup(label);
    git_repo(&s.scan, "alpha");
    s
}

/// The projects under `s.scan`, with nothing to launch runs with.
pub fn plain_provider(s: &Setup) -> StoreProjects {
    StoreProjects::new(s.roots.clone(), s.scan.clone())
}

/// The projects under `s.scan`, with `launcher` to launch runs with, if there is one.
pub fn provider_with<L: RunLauncher + Send + Sync + 'static>(
    s: &Setup,
    launcher: Option<&Arc<L>>,
) -> StoreProjects {
    let provider = plain_provider(s);
    match launcher {
        Some(launcher) => provider.with_launcher(launcher.clone()),
        None => provider,
    }
}

// Projects.

/// Runs git in `dir` with an identity to commit with, and gives back what it printed, trimmed.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let mut all = vec![
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "init.defaultBranch=main",
    ];
    all.extend(args);
    orq_test_support::git(dir, &all).trim().to_string()
}

/// A repository `name` under `root` without a commit.
pub fn git_repo(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    std::fs::create_dir_all(&path).unwrap();
    git(&path, &["init", "-q"]);
    path
}

/// A repository `name` under `root` on `main` with one empty commit; its real path.
pub fn git_repo_on_main(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    std::fs::create_dir_all(&path).unwrap();
    git(&path, &["init", "-q", "-b", "main"]);
    git(&path, &["commit", "-q", "--allow-empty", "-m", "start"]);
    std::fs::canonicalize(path).unwrap()
}

/// A project `alpha` cloned from a bare origin, with one commit on `main` that is pushed.
pub struct ClonedProject {
    pub scan: PathBuf,
    /// The project's main checkout, a clone of `origin`.
    pub repo: PathBuf,
    /// The bare repository the project pushes to and the MR merges into.
    pub origin: PathBuf,
    /// Another clone of `origin`, standing for the forge merging MRs.
    pub forge: PathBuf,
}

pub fn cloned_project(base: &Path) -> ClonedProject {
    let origin = base.join("origin.git");
    let origin_path = origin.to_str().unwrap();
    git(base, &["init", "-q", "--bare", "-b", "main", origin_path]);
    let scan = base.join("code");
    std::fs::create_dir_all(&scan).unwrap();
    git(&scan, &["clone", "-q", origin_path, "alpha"]);
    let repo = std::fs::canonicalize(scan.join("alpha")).unwrap();
    git(&repo, &["checkout", "-q", "-b", "main"]);
    std::fs::write(repo.join("README"), "start\n").unwrap();
    std::fs::write(repo.join(".gitignore"), ".tdd-*.json\n.claude/\n").unwrap();
    git(&repo, &["add", "README", ".gitignore"]);
    git(&repo, &["commit", "-q", "-m", "start"]);
    git(&repo, &["push", "-q", "origin", "main"]);
    git(base, &["clone", "-q", origin_path, "forge"]);
    ClonedProject {
        scan,
        repo,
        forge: base.join("forge"),
        origin,
    }
}

/// The project's ledger, with each feature as (name, status, the features it depends on).
pub fn write_ledger(repo: &Path, features: &[(&str, &str, &[&str])]) {
    let ledger: Vec<Value> = features
        .iter()
        .map(|(name, status, depends_on)| {
            json!({"featureName": name, "dependsOn": depends_on, "status": status})
        })
        .collect();
    std::fs::write(repo.join(".tdd-features.json"), json!(ledger).to_string()).unwrap();
}

/// The project's ledger, with `features` approved and independent of each other.
pub fn write_pending(repo: &Path, features: &[&str]) {
    let features: Vec<(&str, &str, &[&str])> = features
        .iter()
        .map(|name| (*name, "pending", &[][..]))
        .collect();
    write_ledger(repo, &features);
}

pub fn project_id(repo: &Path) -> String {
    orq_git::project_id(&orq_git::resolve_project(repo).unwrap())
}

pub fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// Requests.

/// A request to the API of a server whose token is "tok", with the `authorization` header given.
pub fn request_with(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    method: &str,
    path: &str,
    authorization: Option<&str>,
    body: &[u8],
) -> (u16, Value) {
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let request = Request {
        method,
        path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization,
    };
    let r = handle_with_body(
        roots,
        &config,
        "server-project",
        "server",
        &request,
        body,
        provider,
    );
    (r.status, r.body)
}

/// A request with the server's token.
pub fn send(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    method: &str,
    path: &str,
    body: &[u8],
) -> (u16, Value) {
    request_with(roots, provider, method, path, Some("Bearer tok"), body)
}

/// What a page reads from `path`, which must answer 200.
pub fn read_ok(roots: &StorageRoots, provider: &dyn ProjectsProvider, path: &str) -> Value {
    let (status, body) = send(roots, provider, "GET", path, b"");
    assert_eq!(status, 200, "{body}");
    body
}

/// A request over the socket to the server at `addr`: the answer's status line, header block and body.
pub fn send_over_socket(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> (String, String, String) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let extra: String = headers
        .iter()
        .map(|(k, v)| format!("{k}: {v}\r\n"))
        .collect();
    let head = format!("{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{extra}Content-Length: {}\r\n\r\n", body.len());
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    let mut bytes = Vec::new();
    let _ = stream.read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head.lines().next().unwrap_or("").to_string();
    (status, head.to_string(), body.to_string())
}

// The queue.

/// The queue of project `alpha` as the page reads it.
pub fn queue(roots: &StorageRoots, provider: &dyn ProjectsProvider) -> Value {
    read_ok(roots, provider, "/api/projects/alpha/queue")["queue"].clone()
}

/// Adds `features` to the queue of project `alpha` as the page does, and checks they were added.
pub fn queue_features(roots: &StorageRoots, provider: &dyn ProjectsProvider, features: &[&str]) {
    let body = json!({"features": features}).to_string();
    let path = "/api/projects/alpha/queue";
    let (status, answer) = send(roots, provider, "POST", path, body.as_bytes());
    assert_eq!(status, 200, "{answer}");
}

/// Saves the first settings of the project at `repo`.
pub fn save_settings(roots: &StorageRoots, repo: &Path, settings: &ProjectSettings) {
    Store::open(&roots.database())
        .unwrap()
        .save_project_settings(repo, 0, settings)
        .unwrap();
}

/// Each entry of `queue` as (feature, state), in queue order.
pub fn states(queue: &Value) -> Vec<(String, String)> {
    queue["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["feature"].as_str().unwrap().to_string(),
                e["state"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

pub fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

/// A round of the queue at noon, with no restart pending.
pub const NOON: QueueRound = QueueRound {
    minute_of_day: 12 * 60,
    restart_pending: false,
};

/// Starts a run the way `orq run` records one: `seed(state, repo, run, feature)` puts it in the store.
pub struct SeedingLauncher {
    state: PathBuf,
    seed: fn(&Path, &Path, &str, &str),
    started: Mutex<Vec<String>>,
}

impl SeedingLauncher {
    pub fn new(roots: &StorageRoots, seed: fn(&Path, &Path, &str, &str)) -> Arc<Self> {
        Arc::new(Self {
            state: roots.state.clone(),
            seed,
            started: Mutex::default(),
        })
    }

    /// The features started, in order.
    pub fn started(&self) -> Vec<String> {
        self.started.lock().unwrap().clone()
    }
}

impl RunLauncher for SeedingLauncher {
    fn start(&self, repo: &Path, feature: &str) -> Result<String, LaunchError> {
        let mut started = self.started.lock().unwrap();
        started.push(feature.to_string());
        let run = format!("run-{}-{feature}", started.len());
        (self.seed)(&self.state, repo, &run, feature);
        Ok(run)
    }
}

/// Notes what it was asked to start and resume, and puts nothing in the store.
#[derive(Default)]
pub struct NotingLauncher {
    pub started: Mutex<Vec<String>>,
    pub resumed: Mutex<Vec<String>>,
}

impl RunLauncher for NotingLauncher {
    fn start(&self, _repo: &Path, feature: &str) -> Result<String, LaunchError> {
        self.started.lock().unwrap().push(feature.to_string());
        Ok("run-new".into())
    }

    fn resume(&self, _repo: &Path, run: &str) -> Result<String, LaunchError> {
        self.resumed.lock().unwrap().push(run.to_string());
        Ok("run-resumed".into())
    }
}

// Runs and their events.

/// Run `run` of feature `f-{run}`, of a project whose repository the test does not need.
pub fn run_record(scan: &Path, project: &str, run: &str) -> RunRecord {
    RunRecord {
        run_id: run.into(),
        project_id: project.into(),
        feature_id: format!("f-{run}"),
        remote: String::new(),
        provider: String::new(),
        target_branch: "main".into(),
        base_sha: "a".repeat(40),
        branch: format!("orq/{run}"),
        worktree: scan.join(run),
        repository: String::new(),
        profiles: Default::default(),
        delivery: Default::default(),
    }
}

/// Run `run` of `feature` in the project at `repo`, for `main` from `base_sha`, in the worktree and on
/// the branch `orq run` gives it.
pub fn repo_run(
    repo: &Path,
    run: &str,
    feature: &str,
    provider: &str,
    base_sha: String,
) -> RunRecord {
    RunRecord {
        feature_id: feature.into(),
        remote: "origin".into(),
        provider: provider.into(),
        base_sha,
        worktree: repo.join(".claude/worktrees").join(run),
        ..run_record(repo, &project_id(repo), run)
    }
}

/// Event `n` of `record`'s run.
pub fn run_event(
    record: &RunRecord,
    n: usize,
    kind: &str,
    stage: Option<&str>,
    at: &str,
    payload: Value,
) -> Event {
    Event {
        schema_version: 1,
        event_id: format!("{}-{n}", record.run_id),
        run_id: record.run_id.clone(),
        project_id: record.project_id.clone(),
        feature_id: record.feature_id.clone(),
        kind: kind.into(),
        stage: stage.map(String::from),
        attempt: 1,
        occurred_at: at.into(),
        payload,
    }
}

/// Puts `run` of `project` in the store with `events` as (kind, payload), all of `stage` and at one time.
pub fn add_run(s: &Setup, run: &str, project: &str, stage: Option<&str>, events: &[(&str, Value)]) {
    let store = RunStore::new(&s.roots.state);
    let record = run_record(&s.scan, project, run);
    store.create(&record).unwrap();
    for (n, (kind, payload)) in events.iter().enumerate() {
        let at = "2026-11-01T10:00:00Z";
        store
            .append_event(&run_event(&record, n, kind, stage, at, payload.clone()))
            .unwrap();
    }
}

/// Puts `run` of `project` in the store with events of `kinds`, which have no stage and say nothing more.
pub fn add_run_of_kinds(s: &Setup, run: &str, project: &str, kinds: &[&str]) {
    let events: Vec<_> = kinds.iter().map(|kind| (*kind, json!({}))).collect();
    add_run(s, run, project, None, &events);
}

/// Puts `run` of `project` for `target` in the store with `events` as (kind, stage, time). Each event's
/// payload holds "secret reason", which no list or timeline may show.
pub fn add_timed_run(
    s: &Setup,
    run: &str,
    project: &str,
    target: &str,
    events: &[(&str, Option<&str>, &str)],
) {
    let store = RunStore::new(&s.roots.state);
    let record = RunRecord {
        target_branch: target.into(),
        ..run_record(&s.scan, project, run)
    };
    store.create(&record).unwrap();
    for (n, (kind, stage, at)) in events.iter().enumerate() {
        let payload = json!({"reason": "secret reason"});
        store
            .append_event(&run_event(&record, n, kind, *stage, at, payload))
            .unwrap();
    }
}

/// A run of `repo` whose worktree is a real checkout of its own branch, one commit ahead of main, with
/// events of `kinds` a second apart.
pub fn add_checkout_run(s: &Setup, repo: &Path, run: &str, kinds: &[&str]) {
    let worktree = repo.join(".claude").join("worktrees").join(run);
    let record = RunRecord {
        base_sha: git(repo, &["rev-parse", "HEAD"]),
        worktree: worktree.clone(),
        ..run_record(&s.scan, &project_id(repo), run)
    };
    let path = worktree.to_str().unwrap();
    git(repo, &["worktree", "add", "-q", "-b", &record.branch, path]);
    let message = format!("work of {run}");
    git(
        &worktree,
        &["commit", "-q", "--allow-empty", "-m", &message],
    );
    let store = RunStore::new(&s.roots.state);
    store.create(&record).unwrap();
    for (n, kind) in kinds.iter().enumerate() {
        let at = format!("2026-11-01T10:00:0{n}Z");
        store
            .append_event(&run_event(&record, n, kind, None, &at, json!({})))
            .unwrap();
    }
}

/// Adds the next event of `run`, of the implement stage, at the time given.
pub fn event(store: &RunStore, run: &str, kind: &str, payload: Value, at: &str) {
    let record = store.load(run).unwrap();
    let n = store.events(run).unwrap().len();
    store
        .append_event(&run_event(&record, n, kind, Some("implement"), at, payload))
        .unwrap();
}

/// Adds the next event of `run`, of the implement stage, as many seconds into `minute` (such as
/// "2026-11-24T10:00") as the run has events.
pub fn event_counted(store: &RunStore, run: &str, kind: &str, payload: Value, minute: &str) {
    let n = store.events(run).unwrap().len();
    event(store, run, kind, payload, &format!("{minute}:{n:02}Z"));
}

/// Puts the run in the store, started at `at` and still running.
pub fn seed_run(state: &Path, record: &RunRecord, at: &str) {
    let store = RunStore::new(state);
    store.create(record).unwrap();
    event(&store, &record.run_id, "stage.started", json!({}), at);
}

/// Ends the run at `at` with `ending` (`merged`, `review_ready`, `failed`, ...), as `orq run` records it.
pub fn end_run(roots: &StorageRoots, run: &str, ending: &str, at: &str) {
    let store = RunStore::new(&roots.state);
    event(&store, run, "run.completed", json!({"ending": ending}), at);
}

/// The run's events of `kind`, oldest first.
pub fn events_of(roots: &StorageRoots, run: &str, kind: &str) -> Vec<Event> {
    RunStore::new(&roots.state)
        .events(run)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == kind)
        .collect()
}

/// The run's latest event of `kind`, waited for up to 15 seconds.
pub fn wait_for(roots: &StorageRoots, run: &str, kind: &str) -> Option<Event> {
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(found) = events_of(roots, run, kind).pop() {
            return Some(found);
        }
        if Instant::now() > until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A push service on loopback that takes everything sent to it; its endpoint.
fn push_service() -> String {
    use std::io::{BufRead, BufReader};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/push/one", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut length, mut header) = (0, String::new());
            while reader.read_line(&mut header).unwrap_or(0) > 2 {
                if let Some((name, value)) = header.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                header.clear();
            }
            let _ = reader.read_exact(&mut vec![0u8; length]);
            let _ = stream.write_all(
                b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    endpoint
}

/// Subscribes one device to the server's pushes, which reach it.
pub fn subscribe_device(roots: &StorageRoots) {
    use orq_remote::web_push::base64url_encode;
    use p256::elliptic_curve::sec1::ToEncodedPoint;
    let device = p256::SecretKey::random(&mut p256::elliptic_curve::rand_core::OsRng);
    let public = device.public_key().to_encoded_point(false);
    let subscription = NewSubscription {
        endpoint: push_service(),
        p256dh: base64url_encode(public.as_bytes()),
        auth: base64url_encode(&[7u8; 16]),
        label: "phone".into(),
    };
    let store = Store::open(&roots.database()).unwrap();
    store.add_push_subscription(&subscription, 1).unwrap();
}

/// How many notifications of `sends` reached a device, once each was sent.
pub fn reached(sends: Vec<Sending>) -> usize {
    let reached = sends.into_iter().map(|send| send.join().unwrap());
    reached.sum()
}

/// What the review refresh saved about the run's MR, !12: `state` at the provider.
pub fn save_mr(roots: &StorageRoots, run: &str, state: ProviderState) {
    let mut lifecycle = ReviewLifecycle::associate(
        "gitlab",
        "12",
        "https://gitlab.example/alpha/-/merge_requests/12",
        &"b".repeat(40),
    );
    lifecycle.state = state;
    lifecycle.observed = true;
    Store::open(&roots.database())
        .unwrap()
        .save_lifecycle(run, &lifecycle)
        .unwrap();
}
