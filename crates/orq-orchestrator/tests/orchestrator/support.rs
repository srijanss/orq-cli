//! What several of these test files set up or read in the same way, written once.
//!
//! Each helper does one job. A file whose setup really differs keeps its own helper, and what matters
//! to a test's result (the delivery, the target, the files, the events) stays in the file: a record or
//! event that differs is written as `RunRecord { base_sha, ..run_record(…) }`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use orq_core::project_settings::Delivery;
use orq_core::storage::StorageRoots;
use orq_core::store::Store;
use orq_orchestrator::{summarize_run, Event, Gate, RoleProfile, RunPhase, RunRecord, RunStore};
use orq_test_support::GitFixture;
use serde_json::Value;

/// A new, empty folder of this test process: `name` is the test file's, `tag` the test's.
pub fn scratch(name: &str, tag: &str) -> PathBuf {
    let dir =
        orq_test_support::process_temp_dir().join(format!("{name}-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs git in `dir` as a user of its own and returns what it printed, trimmed. It has to succeed.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    orq_test_support::git(dir, &[&identity, args].concat())
        .trim()
        .to_string()
}

pub fn head(dir: &Path) -> String {
    git(dir, &["rev-parse", "HEAD"])
}

pub fn branch_exists(repo: &Path, branch: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("refs/heads/{branch}"))
        .output()
        .unwrap()
        .status
        .success()
}

/// Commits everything in `dir` and returns the new commit.
pub fn commit_all(dir: &Path, message: &str) -> String {
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", message]);
    head(dir)
}

/// Writes `file` with `contents`, commits it with everything else in `dir`, and returns the new commit.
pub fn commit_file(dir: &Path, file: &str, contents: &str, message: &str) -> String {
    fs::write(dir.join(file), contents).unwrap();
    commit_all(dir, message)
}

/// Writes `file`, which holds the commit's message, commits it alone, and returns the new commit.
pub fn commit(dir: &Path, file: &str, message: &str) -> String {
    commit_only(dir, file, message, message)
}

/// Writes `path` (in a folder of its own, perhaps) with `contents` and commits it alone.
pub fn commit_path(dir: &Path, path: &str, contents: &str) {
    commit_only(dir, path, contents, path);
}

fn commit_only(dir: &Path, path: &str, contents: &str, message: &str) -> String {
    let file = dir.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, contents).unwrap();
    git(dir, &["add", path]);
    git(dir, &["commit", "-q", "-m", message]);
    head(dir)
}

/// What git printed when run in `dir` without the machine's configuration, whether or not it succeeded.
pub fn git_out(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A repository with a linked worktree on the branch `branch`: what a run's session is started in.
pub fn checkout(branch: &str) -> (GitFixture, PathBuf) {
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree(branch);
    (repo, worktree)
}

/// Makes `dir` a repository on `main` whose one commit holds `a.txt`, and returns that commit.
pub fn init_repo(dir: &Path) -> String {
    fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    commit_file(dir, "a.txt", "a\n", "base")
}

/// Adds a worktree of `repo` at `path` on the new branch `branch`.
pub fn add_worktree(repo: &Path, branch: &str, path: &Path) {
    let path = path.to_str().unwrap();
    git(repo, &["worktree", "add", "-q", "-b", branch, path]);
}

/// [`add_worktree`] where orq puts a run's: in the repository's worktrees folder, named as its branch.
pub fn add_run_worktree(repo: &Path, branch: &str) -> PathBuf {
    let path = repo.join(".claude/worktrees").join(branch);
    add_worktree(repo, branch, &path);
    path
}

/// A repository whose `.orq/run.toml` holds `run_toml`.
pub fn repo_with(run_toml: &str) -> GitFixture {
    let repo = GitFixture::new();
    fs::create_dir_all(repo.root().join(".orq")).unwrap();
    fs::write(repo.root().join(".orq/run.toml"), run_toml).unwrap();
    repo
}

/// Clones `remote` into `into`.
pub fn clone(remote: &Path, into: &Path) {
    let (from, to) = (remote.to_str().unwrap(), into.to_str().unwrap());
    git(remote, &["clone", "-q", from, to]);
}

/// A bare repository `remote.git` in `root` and a clone of it in the folder `clone_name`. The clone has
/// its own identity, since the rebase orq runs there commits.
pub fn remote_and_clone(root: &Path, clone_name: &str) -> (PathBuf, PathBuf) {
    let remote = root.join("remote.git");
    let path = remote.to_str().unwrap();
    git(root, &["init", "-q", "--bare", "-b", "main", path]);
    let cloned = root.join(clone_name);
    clone(&remote, &cloned);
    git(&cloned, &["config", "user.name", "t"]);
    git(&cloned, &["config", "user.email", "t@example.com"]);
    git(&cloned, &["config", "commit.gpgsign", "false"]);
    (remote, cloned)
}

/// The run `run-1` of project `repo-1` for `feature`, on branch `fix--<feature>` in `worktree`.
pub fn run_record(feature: &str, worktree: impl Into<PathBuf>) -> RunRecord {
    RunRecord {
        delivery: Default::default(),
        run_id: "run-1".to_string(),
        project_id: "repo-1".to_string(),
        feature_id: feature.to_string(),
        remote: "origin".to_string(),
        provider: "github".to_string(),
        target_branch: "main".to_string(),
        base_sha: "0".repeat(40),
        branch: format!("fix--{feature}"),
        worktree: worktree.into(),
        repository: String::new(),
        profiles: BTreeMap::new(),
    }
}

/// The run `run_id` of project `p` for feature `F`, whose worktree does not exist.
pub fn bare_record(run_id: &str) -> RunRecord {
    RunRecord {
        run_id: run_id.to_string(),
        project_id: "p".to_string(),
        ..run_record("F", "/tmp/none")
    }
}

/// The run `run_id` of project `repo-1` for the feature `feat`, whose worktree does not exist.
pub fn feat_record(run_id: &str) -> RunRecord {
    RunRecord {
        run_id: run_id.to_string(),
        ..run_record("feat", ".claude/worktrees/fix--feat")
    }
}

/// The run `run_id` of `project` for `feature`, whose worktree does not exist.
pub fn project_run(project: &str, run_id: &str, feature: &str) -> RunRecord {
    RunRecord {
        run_id: run_id.to_string(),
        project_id: project.to_string(),
        ..run_record(feature, format!("/w/{run_id}"))
    }
}

/// The profiles of a run whose implementer is Claude's Opus.
pub fn opus_implementer() -> BTreeMap<String, RoleProfile> {
    let profile = RoleProfile {
        harness: "claude".to_string(),
        model: "opus".to_string(),
        thinking: None,
        thinking_source: None,
        model_source: None,
    };
    BTreeMap::from([("implementer".to_string(), profile)])
}

/// An event `kind` of the run `record`, outside any stage.
pub fn event(record: &RunRecord, kind: &str, payload: Value) -> Event {
    Event {
        schema_version: 1,
        event_id: format!("e-{kind}"),
        run_id: record.run_id.clone(),
        project_id: record.project_id.clone(),
        feature_id: record.feature_id.clone(),
        kind: kind.to_string(),
        stage: None,
        attempt: 1,
        occurred_at: "2026-11-02T10:00:00Z".to_string(),
        payload,
    }
}

/// Appends an event `kind`, outside any stage, to the stored run `run_id`, under an id of its own and a
/// second after the event before it.
pub fn append_event(store: &RunStore, run_id: &str, kind: &str, payload: Value) {
    append(store, run_id, None, kind, payload);
}

/// [`append_event`] of an event of the stage `stage`.
pub fn append_stage_event(store: &RunStore, run_id: &str, stage: &str, kind: &str, payload: Value) {
    append(store, run_id, Some(stage), kind, payload);
}

/// [`append_event`] of an event that is in the stage `stage` or in none.
pub fn append(store: &RunStore, run_id: &str, stage: Option<&str>, kind: &str, payload: Value) {
    let n = store.events(run_id).unwrap().len();
    let event = event(&store.load(run_id).unwrap(), kind, payload);
    store
        .append_event(&Event {
            event_id: format!("{run_id}-{n}"),
            stage: stage.map(str::to_string),
            occurred_at: format!("2026-11-02T10:{:02}:{:02}Z", n / 60, n % 60),
            ..event
        })
        .unwrap();
}

/// Stores the run `record`, which started and failed at `at`.
pub fn store_failed_run(store: &RunStore, record: &RunRecord, at: &str) {
    store.create(record).unwrap();
    for kind in ["run.started", "run.failed"] {
        store
            .append_event(&Event {
                occurred_at: at.to_string(),
                ..event(record, kind, serde_json::json!({}))
            })
            .unwrap();
    }
}

/// Records that `run-1` opened the review request `id` on the forge project `o/r`.
pub fn record_review_created(store: &RunStore, id: &str) {
    let url = format!("https://github.example/o/r/pull/{id}");
    let payload = serde_json::json!({ "url": url, "id": id, "provider": "github" });
    append_stage_event(store, "run-1", "review_request", "review.created", payload);
}

/// An open, high finding `leak` of an external review.
pub fn open_leak() -> Value {
    serde_json::json!({
        "id": "leak", "severity": "high", "file": "src/lib.rs", "line": 7, "category": "bugs",
        "claim": "claim of leak", "suggestion": "fix it", "status": "open", "reviewer": "pi", "model": "m",
    })
}

/// Writes into `dir` the review files of one review of `start` to `head` whose only recorded round is
/// number `round` and left `findings` as they are.
pub fn write_review(dir: &Path, start: &str, head: &str, round: u64, findings: &[Value]) {
    let scope = format!("review:{start}");
    let recorded = serde_json::json!({
        "start": start, "head": head, "reviewer": "pi", "model": "m", "findings": findings,
        "round": round, "recordedAt": "2026-11-02T09:00:00+00:00",
    });
    for (file, entries) in [
        (".tdd-review-rounds.json", serde_json::json!([recorded])),
        (".tdd-review-findings.json", serde_json::json!(findings)),
    ] {
        let ledger = serde_json::json!({ &scope: entries });
        fs::write(dir.join(file), ledger.to_string()).unwrap();
    }
}

/// The kinds of `run-1`'s events, in order.
pub fn kinds(store: &RunStore) -> Vec<String> {
    let events = store.events("run-1").unwrap();
    events.into_iter().map(|e| e.kind).collect()
}

/// The stage (empty outside one) and the kind of each of `run-1`'s events, in order.
pub fn stage_kinds(store: &RunStore) -> Vec<(String, String)> {
    let events = store.events("run-1").unwrap();
    events
        .into_iter()
        .map(|e| (e.stage.unwrap_or_default(), e.kind))
        .collect()
}

/// Two names as the code under test gives them: an entry of [`stage_kinds`], or a run and its feature.
pub fn pair(first: &str, second: &str) -> (String, String) {
    (first.to_string(), second.to_string())
}

/// The payloads of `run-1`'s events of `kind`, in order.
pub fn payloads(store: &RunStore, kind: &str) -> Vec<Value> {
    let events = store.events("run-1").unwrap();
    events
        .into_iter()
        .filter(|e| e.kind == kind)
        .map(|e| e.payload)
        .collect()
}

pub fn phase(store: &RunStore) -> RunPhase {
    summarize_run(&store.events("run-1").unwrap()).phase
}

pub fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|item| item.to_string()).collect()
}

/// The command that runs `script` in a shell.
pub fn sh(script: &str) -> Vec<String> {
    strings(&["sh", "-c", script])
}

/// A gate that runs `steps`.
pub fn gate(steps: Vec<Vec<String>>) -> Gate {
    Gate::Steps {
        steps,
        notes: Vec::new(),
    }
}

/// A gate that passes once `fixed` exists in the worktree.
pub fn gate_needing_fixed() -> Gate {
    gate(vec![sh("test -f fixed")])
}

pub fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

/// The texts of a JSON list.
pub fn string_list(value: &Value) -> Vec<String> {
    serde_json::from_value(value.clone()).unwrap()
}

/// What the session settings in `worktree` let a session do without asking.
pub fn allowed(worktree: &Path) -> Vec<String> {
    let settings = read_json(&worktree.join(".claude/settings.local.json"));
    string_list(&settings["permissions"]["allow"])
}

/// A stored `run-1` of `COM-02` whose worktree is an empty folder, not a repository.
pub struct FolderWorld {
    pub store: RunStore,
    pub root: PathBuf,
    pub worktree: PathBuf,
    /// Where the tests have a gate write its log.
    pub gate_log: PathBuf,
}

pub fn folder_world(name: &str, tag: &str) -> FolderWorld {
    let root = scratch(name, tag);
    let worktree = root.join("worktree");
    fs::create_dir_all(&worktree).unwrap();
    let store = RunStore::new(&root.join("state"));
    store.create(&run_record("COM-02", &worktree)).unwrap();
    FolderWorld {
        store,
        gate_log: root.join("gate.log"),
        root,
        worktree,
    }
}

/// The store of a `run-1` of `COM-02` with the forge `provider`, started against `repository` (empty: not
/// pinned), whose worktree is a repository with `remote_url` as its origin.
pub fn forge_run(
    name: &str,
    tag: &str,
    provider: &str,
    remote_url: &str,
    repository: &str,
) -> RunStore {
    let root = scratch(name, tag);
    let worktree = root.join("worktree");
    fs::create_dir_all(&worktree).unwrap();
    git(&worktree, &["init", "-q", "-b", "main"]);
    git(&worktree, &["remote", "add", "origin", remote_url]);
    let store = RunStore::new(&root.join("state"));
    store
        .create(&RunRecord {
            provider: provider.to_string(),
            repository: repository.to_string(),
            ..run_record("COM-02", worktree)
        })
        .unwrap();
    store
}

/// A stored `run-1` of `COM-02` in a repository of its own.
pub struct RepoWorld {
    pub store: RunStore,
    /// The repository, with `main` checked out at `base`.
    pub repo: PathBuf,
    /// A linked worktree on `fix--COM-02`.
    pub worktree: PathBuf,
    pub base: String,
}

/// A repository in `root` with `main` checked out, and a linked worktree on `fix--COM-02` with one commit
/// of its own, of `mine.txt`: the repository, the worktree and the commit both start from.
pub fn repo_and_worktree(root: &Path) -> (PathBuf, PathBuf, String) {
    let (repo, worktree) = (root.join("repo"), root.join("worktree"));
    let base = init_repo(&repo);
    add_worktree(&repo, "fix--COM-02", &worktree);
    commit_file(&worktree, "mine.txt", "mine\n", "mine");
    (repo, worktree, base)
}

/// A [`RepoWorld`] of [`repo_and_worktree`], delivered `delivery`.
pub fn repo_world(name: &str, tag: &str, delivery: Delivery) -> RepoWorld {
    let root = scratch(name, tag);
    let (repo, worktree, base) = repo_and_worktree(&root);
    stored_repo_world(&root, repo, worktree, base, delivery)
}

/// Stores the run of a [`RepoWorld`] whose `repo` and `worktree` were made in `root`.
pub fn stored_repo_world(
    root: &Path,
    repo: PathBuf,
    worktree: PathBuf,
    base: String,
    delivery: Delivery,
) -> RepoWorld {
    let store = RunStore::new(&root.join("state"));
    store
        .create(&RunRecord {
            delivery,
            base_sha: base.clone(),
            ..run_record("COM-02", &worktree)
        })
        .unwrap();
    RepoWorld {
        store,
        repo,
        worktree,
        base,
    }
}

/// The run `run-1` of project `p` for feature `F`, not stored yet, in a linked worktree on `orq-run-1`
/// with `commits` commits beyond its base.
pub fn linked_run(commits: usize) -> (GitFixture, RunRecord) {
    let repo = GitFixture::new();
    let base_sha = head(repo.root());
    let worktree = repo.add_linked_worktree("orq-run-1");
    for n in 0..commits {
        commit_file(&worktree, &format!("work{n}.txt"), "work", "work");
    }
    let record = RunRecord {
        base_sha,
        branch: "orq-run-1".to_string(),
        worktree,
        ..bare_record("run-1")
    };
    (repo, record)
}

/// The stored run `run-1` of `COM-02`, whose `worktree` does not exist.
pub fn stored_run(name: &str, tag: &str, worktree: &str) -> (RunStore, RunRecord) {
    let store = RunStore::new(&scratch(name, tag));
    let record = run_record("COM-02", worktree);
    store.create(&record).unwrap();
    (store, record)
}

/// The store, in `root`, of the run `run-1` of project `p`, which is in its implement stage in `worktree`.
pub fn implementing_run(root: &Path, worktree: &Path) -> RunStore {
    let store = RunStore::new(&root.join("state"));
    store
        .create(&RunRecord {
            branch: "orq/run-1".to_string(),
            worktree: worktree.to_path_buf(),
            ..bare_record("run-1")
        })
        .unwrap();
    append_stage_event(
        &store,
        "run-1",
        "implement",
        "stage.started",
        serde_json::json!({}),
    );
    store
}

/// A stored `run-1` for the feature `F` whose session finished cleanly, its work committed.
pub struct FinishedSession {
    pub store: RunStore,
    pub repo: PathBuf,
    pub worktree: PathBuf,
    /// The commit the session ended at, and that its review, if any, looked at.
    pub reviewed: String,
}

/// A [`FinishedSession`] on the forge `provider`. With a `round`, the round of that number of the
/// session's review left [`open_leak`] open.
pub fn finished_session(
    name: &str,
    tag: &str,
    provider: &str,
    round: Option<u64>,
) -> FinishedSession {
    let root = scratch(name, tag);
    let repo = root.join("repo");
    let base = init_repo(&repo);
    let worktree = add_run_worktree(&repo, "fix--F");
    let reviewed = commit(&worktree, "work.txt", "the work");
    if let Some(round) = round {
        write_review(&worktree, &base, &reviewed, round, &[open_leak()]);
    }
    let store = RunStore::new(&root.join("state"));
    store
        .create(&RunRecord {
            provider: provider.to_string(),
            base_sha: base,
            repository: format!("https://{provider}.example/o/r"),
            ..run_record("F", &worktree)
        })
        .unwrap();
    let nothing = serde_json::json!({});
    append_event(&store, "run-1", "run.started", nothing.clone());
    for kind in ["stage.started", "stage.completed"] {
        append_stage_event(
            &store,
            "run-1",
            "implement_and_review",
            kind,
            nothing.clone(),
        );
    }
    FinishedSession {
        store,
        repo,
        worktree,
        reviewed,
    }
}

/// orq's database and a store of runs beside it, as the retention facts are collected from.
pub struct FactsWorld {
    pub base: PathBuf,
    pub store: Store,
    pub runs: RunStore,
}

pub fn facts_world(name: &str, tag: &str) -> FactsWorld {
    let base = scratch(name, tag);
    let roots = StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    FactsWorld {
        store: Store::open(&roots.database()).unwrap(),
        runs: RunStore::new(&base.join("runs-state")),
        base,
    }
}

/// A stored `run-1` for the implement stage: the folder its session runs in and the log it writes.
pub struct ImplementRun {
    pub store: RunStore,
    pub root: PathBuf,
    pub cwd: PathBuf,
    pub log: PathBuf,
}

pub fn implement_run(name: &str, tag: &str) -> ImplementRun {
    let root = scratch(name, tag);
    let store = RunStore::new(&root.join("state"));
    let cwd = root.join("worktree");
    fs::create_dir_all(&cwd).unwrap();
    store
        .create(&RunRecord {
            profiles: opus_implementer(),
            ..run_record("COM-02", ".claude/worktrees/fix--COM-02")
        })
        .unwrap();
    ImplementRun {
        store,
        cwd,
        log: root.join("implement.log"),
        root,
    }
}
