//! Ask orq's worktree proposals: the `orq` MCP server (`orq ask-tools --chat <id>`) proposes removing a kept
//! worktree or deleting its build output, but changes nothing itself. Each proposal is checked when made and shown
//! on the chat as a card; the worktree changes only when the person confirms it.

use std::path::{Path, PathBuf};
use std::process::Command;

use orq_core::remote_inbox::{handle_with_confirm, RemoteConfig, Request, StepUp};
use orq_core::storage::StorageRoots;
use orq_orchestrator::{Event, RunRecord, RunStore};
use orq_remote::projects::StoreProjects;
use serde_json::{json, Value};

struct Setup {
    base: PathBuf,
    scan: PathBuf,
    roots: StorageRoots,
    provider: StoreProjects,
}

fn setup(label: &str) -> Setup {
    let base =
        orq_test_support::process_temp_dir().join(format!("ask-orq-propose-worktrees-{label}"));
    let _ = std::fs::remove_dir_all(&base);
    // Laid out as the XDG folders `orq ask-tools` resolves them from.
    let roots = StorageRoots {
        data: base.join("data").join("orq"),
        config: base.join("config").join("orq"),
        state: base.join("state").join("orq"),
        cache: base.join("cache").join("orq"),
    };
    roots.create_all().unwrap();
    std::fs::write(
        roots.config_file(),
        "remote_actions = true\n\n[ask_orq_agent]\nharness = \"claude\"\nmodel = \"opus\"\n",
    )
    .unwrap();
    let scan = base.join("code");
    std::fs::create_dir_all(&scan).unwrap();
    let scan = scan.canonicalize().unwrap();
    let provider = StoreProjects::new(roots.clone(), scan.clone());
    Setup {
        base,
        scan,
        roots,
        provider,
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A Rust project `alpha` with one commit on `main`, its worktrees and build output ignored.
fn git_repo(s: &Setup) -> PathBuf {
    let repo = s.scan.join("alpha");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(
        repo.join(".gitignore"),
        ".claude/settings.local.json\n.claude/worktrees/\ntarget/\n",
    )
    .unwrap();
    std::fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"alpha\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(repo.join("src/main.rs"), "fn main() {}\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    repo
}

/// A request from a passkey session whose step-up check passes, as the web sends it.
fn send(s: &Setup, method: &str, path: &str, body: Value) -> (u16, Value) {
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let request = Request {
        method,
        path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let check = |_: &Value| true;
    let confirm: Option<StepUp> = Some(&check as StepUp);
    let body = if body.is_null() {
        Vec::new()
    } else {
        body.to_string().into_bytes()
    };
    let r = handle_with_confirm(
        &s.roots,
        &config,
        "server-project",
        "server",
        &request,
        &body,
        &s.provider,
        confirm,
    );
    (r.status, r.body)
}

/// The web's answer to GET `path`, which must be a success.
fn web(s: &Setup, path: &str) -> Value {
    let (status, body) = send(s, "GET", path, Value::Null);
    assert_eq!(status, 200, "{path}: {body}");
    body
}

fn create_chat(s: &Setup) -> String {
    let (status, created) = send(s, "POST", "/api/projects/alpha/chats", json!({}));
    assert_eq!(status, 200, "{created}");
    created["chat"]["id"].as_str().unwrap().to_string()
}

/// Records run `run` of project `repo` on `branch`, its worktree at `worktree`, with events of `kinds`.
fn add_run(s: &Setup, repo: &Path, run: &str, branch: &str, worktree: &Path, kinds: &[&str]) {
    let project = orq_git::project_id(&orq_git::resolve_project(repo).unwrap());
    let store = RunStore::new(&s.roots.state);
    store
        .create(&RunRecord {
            run_id: run.into(),
            project_id: project.clone(),
            feature_id: format!("feature-{run}"),
            remote: String::new(),
            provider: String::new(),
            target_branch: "main".into(),
            base_sha: git(repo, &["rev-parse", "main"]),
            branch: branch.into(),
            worktree: worktree.to_path_buf(),
            repository: String::new(),
            profiles: Default::default(),
            delivery: Default::default(),
        })
        .unwrap();
    for (n, kind) in kinds.iter().enumerate() {
        let payload = if *kind == "worktree.kept" {
            json!({ "worktree": worktree, "reason": "kept", "run_succeeded": true })
        } else {
            json!({})
        };
        store
            .append_event(&Event {
                schema_version: 1,
                event_id: format!("{run}-{n:03}"),
                run_id: run.into(),
                project_id: project.clone(),
                feature_id: format!("feature-{run}"),
                kind: (*kind).into(),
                stage: (*kind == "worktree.kept").then(|| "cleanup".to_string()),
                attempt: 1,
                occurred_at: format!("2026-12-01T10:00:{n:02}Z"),
                payload,
            })
            .unwrap();
    }
}

/// A worktree of `repo` on `branch` that run `run` made, with a Rust build's `target/` in it: kept by cleanup, or
/// still in use when `active`.
fn worktree(s: &Setup, repo: &Path, run: &str, branch: &str, active: bool) -> PathBuf {
    let path = repo.join(".claude/worktrees").join(branch);
    git(
        repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            branch,
            path.to_str().unwrap(),
        ],
    );
    std::fs::create_dir_all(path.join("target/debug")).unwrap();
    std::fs::write(path.join("target/debug/alpha"), vec![7u8; 64 * 1024]).unwrap();
    let kinds: &[&str] = if active {
        &["run.started"]
    } else {
        &["worktree.kept"]
    };
    add_run(s, repo, run, branch, &path, kinds);
    path
}

/// Runs `orq ask-tools --chat <chat>` with this setup's folders, sends it `initialize` and each of `calls`, and
/// returns the answers to the calls, in order.
fn session(s: &Setup, chat: &str, calls: &[Value]) -> Vec<Value> {
    use std::io::Write;
    let mut requests = vec![
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    ];
    for (n, params) in calls.iter().enumerate() {
        requests
            .push(json!({"jsonrpc": "2.0", "id": n + 1, "method": "tools/call", "params": params}));
    }
    let mut child = Command::new(orq_test_support::orq_binary())
        .args(["ask-tools", "--chat", chat])
        .env("XDG_DATA_HOME", s.base.join("data"))
        .env("XDG_CONFIG_HOME", s.base.join("config"))
        .env("XDG_STATE_HOME", s.base.join("state"))
        .env("XDG_CACHE_HOME", s.base.join("cache"))
        .env("ORQ_REMOTE_PROJECTS_ROOT", &s.scan)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the MCP server starts");
    {
        let mut stdin = child.stdin.take().unwrap();
        for request in &requests {
            writeln!(stdin, "{request}").unwrap();
        }
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "the MCP server failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let answers: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(answers.len(), calls.len() + 1, "{answers:?}");
    answers[1..].to_vec()
}

fn call(tool: &str, arguments: Value) -> Value {
    json!({"name": tool, "arguments": arguments})
}

/// What tool call `answer` said, which must be an error.
fn tool_error(answer: &Value) -> String {
    let result = &answer["result"];
    assert_eq!(result["isError"], true, "{answer}");
    result["content"][0]["text"]
        .as_str()
        .expect("a text item")
        .to_string()
}

/// What tool call `answer` gave, which must not be an error.
fn tool_value(answer: &Value) -> Value {
    let result = &answer["result"];
    assert_eq!(result["isError"], false, "{answer}");
    let text = result["content"][0]["text"].as_str().expect("a text item");
    serde_json::from_str(text).unwrap()
}

/// Proposes `tool` with `arguments` from chat `chat`; the proposal's id.
fn propose(s: &Setup, chat: &str, tool: &str, arguments: Value) -> String {
    let answers = session(s, chat, &[call(tool, arguments)]);
    tool_value(&answers[0])["proposal"]
        .as_str()
        .expect("a proposal id")
        .to_string()
}

/// Confirms proposal `id` of chat `chat` as the person would; the web's answer.
fn confirm(s: &Setup, chat: &str, id: &str) -> (u16, Value) {
    send(
        s,
        "POST",
        &format!("/api/projects/alpha/chats/{chat}/proposals/{id}/confirm"),
        json!({}),
    )
}

/// The chat's proposal items.
fn proposals(s: &Setup, chat: &str) -> Vec<Value> {
    web(s, &format!("/api/projects/alpha/chats/{chat}"))["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["type"] == "proposal")
        .cloned()
        .collect()
}

#[test]
fn propose_worktree_remove_of_an_unmerged_a_dirty_or_an_active_worktree_is_refused_with_its_reason()
{
    let s = setup("remove-refused");
    let alpha = git_repo(&s);
    let unmerged = worktree(&s, &alpha, "r-unmerged", "fix--unmerged", false);
    std::fs::write(unmerged.join("b.txt"), "b\n").unwrap();
    git(&unmerged, &["add", "."]);
    git(&unmerged, &["commit", "-q", "-m", "b"]);
    let dirty = worktree(&s, &alpha, "r-dirty", "fix--dirty", false);
    std::fs::write(dirty.join("c.txt"), "not committed\n").unwrap();
    let busy = worktree(&s, &alpha, "r-busy", "fix--busy", true);
    let chat = create_chat(&s);

    let answers = session(
        &s,
        &chat,
        &[
            call(
                "propose_worktree_remove",
                json!({"branch": "fix--unmerged"}),
            ),
            call("propose_worktree_remove", json!({"branch": "fix--dirty"})),
            call("propose_worktree_remove", json!({"branch": "fix--busy"})),
        ],
    );

    assert_eq!(
        tool_error(&answers[0]),
        "fix--unmerged is not merged into main; it is not removed"
    );
    assert_eq!(
        tool_error(&answers[1]),
        "fix--dirty has uncommitted changes; it is not removed"
    );
    assert_eq!(
        tool_error(&answers[2]),
        "fix--busy is in active run r-busy; it is not removed while the run is on"
    );
    assert!(
        proposals(&s, &chat).is_empty(),
        "nothing is stored for a refused proposal"
    );
    for path in [unmerged, dirty, busy] {
        assert!(path.join("target").is_dir(), "{path:?} is kept");
    }
}

#[test]
fn propose_worktree_remove_of_a_merged_clean_worktree_removes_it_and_its_branch_only_once_confirmed(
) {
    let s = setup("remove");
    let alpha = git_repo(&s);
    let done = worktree(&s, &alpha, "r-done", "fix--done", false);
    let chat = create_chat(&s);

    let id = propose(
        &s,
        &chat,
        "propose_worktree_remove",
        json!({"branch": "fix--done"}),
    );

    assert!(
        done.join("target/debug/alpha").is_file(),
        "nothing is removed until the person confirms"
    );
    let shown = &proposals(&s, &chat)[0];
    assert_eq!(shown["kind"], "worktree_remove", "{shown}");
    assert_eq!(shown["branch"], "fix--done", "{shown}");
    assert!(
        shown["size"].is_string(),
        "the card shows its size: {shown}"
    );

    let (status, body) = confirm(&s, &chat, &id);
    assert_eq!(status, 200, "{body}");
    let proposal = &body["proposal"];
    assert_eq!(proposal["state"], "done", "{body}");
    assert!(!done.exists(), "the worktree is gone");
    assert_eq!(
        git(
            &alpha,
            &[
                "for-each-ref",
                "--format=%(refname:short)",
                "refs/heads/fix--done"
            ]
        ),
        "",
        "its branch is gone"
    );
    let outcome = &proposal["outcome"];
    assert!(
        outcome["freed_bytes"].as_u64().unwrap() >= 64 * 1024,
        "the outcome says the space freed: {outcome}"
    );
    assert!(outcome["freed"].is_string(), "{outcome}");
    assert!(
        outcome["free_disk_gb"].is_number(),
        "the outcome says the disk's free space after: {outcome}"
    );
}

#[test]
fn propose_worktree_clean_while_a_run_is_active_in_the_worktree_is_refused() {
    let s = setup("clean-active");
    let alpha = git_repo(&s);
    let busy = worktree(&s, &alpha, "r-busy", "fix--busy", true);
    let chat = create_chat(&s);

    let answers = session(
        &s,
        &chat,
        &[call(
            "propose_worktree_clean",
            json!({"branch": "fix--busy"}),
        )],
    );

    assert_eq!(
        tool_error(&answers[0]),
        "fix--busy is in active run r-busy; it is not cleaned while the run is on"
    );
    assert!(proposals(&s, &chat).is_empty());
    assert!(
        busy.join("target/debug/alpha").is_file(),
        "the run's build output stays"
    );
}

#[test]
fn propose_worktree_clean_of_build_output_holding_files_git_tracks_or_does_not_ignore_is_refused_and_they_stay(
) {
    let s = setup("clean-not-build-output");
    let alpha = git_repo(&s);
    // A file committed under target/ despite the ignore rule.
    let tracked = worktree(&s, &alpha, "r-tracked", "fix--tracked", false);
    std::fs::write(tracked.join("target/README.md"), "kept in git\n").unwrap();
    git(&tracked, &["add", "-f", "target/README.md"]);
    git(
        &tracked,
        &["commit", "-q", "-m", "a tracked file in target"],
    );
    // A JS project whose node_modules/ git does not ignore.
    let unignored = worktree(&s, &alpha, "r-unignored", "fix--unignored", false);
    std::fs::write(unignored.join("package.json"), "{}\n").unwrap();
    std::fs::create_dir_all(unignored.join("node_modules/local")).unwrap();
    std::fs::write(unignored.join("node_modules/local/index.js"), "// mine\n").unwrap();
    let chat = create_chat(&s);

    let answers = session(
        &s,
        &chat,
        &[
            call("propose_worktree_clean", json!({"branch": "fix--tracked"})),
            call(
                "propose_worktree_clean",
                json!({"branch": "fix--unignored"}),
            ),
        ],
    );

    assert_eq!(
        tool_error(&answers[0]),
        "fix--tracked's target/ holds files git tracks or does not ignore; it is not cleaned"
    );
    assert_eq!(
        tool_error(&answers[1]),
        "fix--unignored's node_modules/ holds files git tracks or does not ignore; it is not cleaned"
    );
    assert!(proposals(&s, &chat).is_empty());
    assert!(tracked.join("target/README.md").is_file());
    assert!(tracked.join("target/debug/alpha").is_file());
    assert!(unignored.join("node_modules/local/index.js").is_file());
}

#[test]
fn a_confirmed_clean_deletes_only_the_build_output_it_proposed() {
    let s = setup("clean-scope");
    let alpha = git_repo(&s);
    let kept = worktree(&s, &alpha, "r-scope", "fix--scope", false);
    let chat = create_chat(&s);
    let id = propose(
        &s,
        &chat,
        "propose_worktree_clean",
        json!({"branch": "fix--scope"}),
    );
    // After the card was shown, the worktree gains a JS build too, ignored by git.
    std::fs::write(
        alpha.join(".git/info/exclude"),
        "node_modules/\npackage.json\n",
    )
    .unwrap();
    std::fs::write(kept.join("package.json"), "{}\n").unwrap();
    std::fs::create_dir_all(kept.join("node_modules/dep")).unwrap();
    std::fs::write(kept.join("node_modules/dep/index.js"), "// dep\n").unwrap();

    let (status, body) = confirm(&s, &chat, &id);

    assert_eq!(status, 200, "{body}");
    assert_eq!(body["proposal"]["state"], "done", "{body}");
    assert!(
        !kept.join("target").exists(),
        "the proposed target/ is gone"
    );
    assert!(
        kept.join("node_modules/dep/index.js").is_file(),
        "node_modules/ was not on the card, so it stays"
    );
}

#[test]
fn a_clean_confirmed_after_a_run_started_in_the_worktree_is_refused_and_the_build_output_stays() {
    let s = setup("clean-run-started");
    let alpha = git_repo(&s);
    let kept = worktree(&s, &alpha, "r-old", "fix--again", false);
    let chat = create_chat(&s);
    let id = propose(
        &s,
        &chat,
        "propose_worktree_clean",
        json!({"branch": "fix--again"}),
    );
    // A new run picks the worktree up before the person confirms.
    add_run(&s, &alpha, "r-new", "fix--again", &kept, &["run.started"]);

    let (status, body) = confirm(&s, &chat, &id);

    assert_eq!(status, 409, "{body}");
    let proposal = &body["proposal"];
    assert_eq!(proposal["state"], "refused", "{body}");
    assert_eq!(
        proposal["outcome"]["error"],
        "there is no kept worktree on fix--again now, or a run is using it",
        "{body}"
    );
    assert!(
        kept.join("target/debug/alpha").is_file(),
        "the run's build output stays"
    );
}

#[test]
fn a_clean_confirmed_after_the_worktree_was_replaced_on_its_branch_is_refused_and_the_new_build_output_stays(
) {
    let s = setup("clean-replaced");
    let alpha = git_repo(&s);
    let path = worktree(&s, &alpha, "r-first", "fix--replaced", false);
    let chat = create_chat(&s);
    let id = propose(
        &s,
        &chat,
        "propose_worktree_clean",
        json!({"branch": "fix--replaced"}),
    );
    // Before the person confirms, that worktree is removed and a later run makes another on the same branch.
    git(
        &alpha,
        &["worktree", "remove", "--force", path.to_str().unwrap()],
    );
    git(
        &alpha,
        &[
            "worktree",
            "add",
            "-q",
            path.to_str().unwrap(),
            "fix--replaced",
        ],
    );
    std::fs::create_dir_all(path.join("target/debug")).unwrap();
    std::fs::write(path.join("target/debug/alpha"), "the new run's build\n").unwrap();
    add_run(
        &s,
        &alpha,
        "r-second",
        "fix--replaced",
        &path,
        &["worktree.kept"],
    );

    let (status, body) = confirm(&s, &chat, &id);

    assert_eq!(status, 409, "{body}");
    let proposal = &body["proposal"];
    assert_eq!(proposal["state"], "refused", "{body}");
    assert_eq!(
        proposal["outcome"]["error"],
        "the worktree on fix--replaced is not the one proposed; it is not cleaned",
        "{body}"
    );
    assert!(
        path.join("target/debug/alpha").is_file(),
        "the new worktree's build output stays"
    );
}

#[test]
fn a_clean_confirmed_after_the_worktree_folder_was_replaced_under_the_same_run_is_refused_and_the_new_build_output_stays(
) {
    let s = setup("clean-folder-replaced");
    let alpha = git_repo(&s);
    let path = worktree(&s, &alpha, "r-only", "fix--refolded", false);
    let chat = create_chat(&s);
    let id = propose(
        &s,
        &chat,
        "propose_worktree_clean",
        json!({"branch": "fix--refolded"}),
    );
    // Before the person confirms, the folder is swapped for a new one at the same path, with no new run recorded:
    // the old folder is kept elsewhere, so the new one cannot reuse its place on disk.
    let held = s.base.join("held-old-worktree");
    std::fs::rename(&path, &held).unwrap();
    std::fs::create_dir(&path).unwrap();
    std::fs::copy(held.join(".git"), path.join(".git")).unwrap();
    git(&path, &["reset", "-q", "--hard"]);
    std::fs::create_dir_all(path.join("target/debug")).unwrap();
    std::fs::write(path.join("target/debug/alpha"), "the new folder's build\n").unwrap();

    let (status, body) = confirm(&s, &chat, &id);

    assert_eq!(status, 409, "{body}");
    let proposal = &body["proposal"];
    assert_eq!(proposal["state"], "refused", "{body}");
    assert_eq!(
        proposal["outcome"]["error"],
        "the worktree on fix--refolded is not the one proposed; it is not cleaned",
        "{body}"
    );
    assert!(
        path.join("target/debug/alpha").is_file(),
        "the new folder's build output stays"
    );
    assert!(
        held.join("target/debug/alpha").is_file(),
        "the old folder is untouched too"
    );
}

/// A worktree of `repo` on `branch`, kept by run `run`, with a Rust build's `target/` and a JS build's
/// `node_modules/`, both ignored by git.
fn rust_and_js_worktree(s: &Setup, repo: &Path, run: &str, branch: &str) -> PathBuf {
    std::fs::write(
        repo.join(".git/info/exclude"),
        "node_modules/\npackage.json\n",
    )
    .unwrap();
    let path = worktree(s, repo, run, branch, false);
    std::fs::write(path.join("package.json"), "{}\n").unwrap();
    std::fs::create_dir_all(path.join("node_modules/dep")).unwrap();
    std::fs::write(path.join("node_modules/dep/index.js"), "// dep\n").unwrap();
    path
}

/// Proposes cleaning `branch` from chat `chat`, which must offer both `target/` and `node_modules/`; the
/// proposal's id.
fn propose_both_folders(s: &Setup, chat: &str, branch: &str) -> String {
    let id = propose(s, chat, "propose_worktree_clean", json!({"branch": branch}));
    let shown = proposals(s, chat)
        .into_iter()
        .find(|item| item["id"] == id.as_str())
        .unwrap_or_else(|| panic!("the chat shows proposal {id}"));
    assert_eq!(
        shown["folders"],
        json!(["target", "node_modules"]),
        "{shown}"
    );
    id
}

/// Confirms proposal `id` of chat `chat`, which must be refused with `error`, and checks every proposed folder
/// of worktree `path` stays as it was.
fn assert_refused_and_kept(s: &Setup, chat: &str, id: &str, error: &str, path: &Path) {
    let (status, body) = confirm(s, chat, id);
    assert_eq!(status, 409, "{body}");
    let proposal = &body["proposal"];
    assert_eq!(proposal["state"], "refused", "{body}");
    assert_eq!(proposal["outcome"]["error"], error, "{body}");
    assert!(
        path.join("target/debug/alpha").is_file(),
        "target/ stays: {body}"
    );
    assert!(
        path.join("node_modules/dep/index.js").is_file(),
        "node_modules/ stays: {body}"
    );
}

#[test]
fn a_clean_confirmed_after_a_proposed_folder_came_to_hold_a_tracked_file_is_refused_and_every_proposed_folder_stays(
) {
    let s = setup("clean-became-tracked");
    let alpha = git_repo(&s);
    let path = rust_and_js_worktree(&s, &alpha, "r-tracked", "fix--tracked");
    let chat = create_chat(&s);
    let id = propose_both_folders(&s, &chat, "fix--tracked");
    // After the card was shown, a file under target/ is committed despite the ignore rule.
    std::fs::write(path.join("target/README.md"), "kept in git\n").unwrap();
    git(&path, &["add", "-f", "target/README.md"]);
    git(&path, &["commit", "-q", "-m", "a tracked file in target"]);

    assert_refused_and_kept(
        &s,
        &chat,
        &id,
        "fix--tracked's target/ holds files git tracks or does not ignore; it is not cleaned",
        &path,
    );
    assert!(path.join("target/README.md").is_file());
}

#[test]
fn a_clean_confirmed_after_its_second_folder_stopped_being_ignored_is_refused_and_the_first_stays_too(
) {
    let s = setup("clean-became-unignored");
    let alpha = git_repo(&s);
    let path = rust_and_js_worktree(&s, &alpha, "r-unignored", "fix--unignored");
    let chat = create_chat(&s);
    let id = propose_both_folders(&s, &chat, "fix--unignored");
    // After the card was shown, git stops ignoring node_modules/; target/ still qualifies.
    std::fs::write(alpha.join(".git/info/exclude"), "package.json\n").unwrap();

    assert_refused_and_kept(
        &s,
        &chat,
        &id,
        "fix--unignored's node_modules/ holds files git tracks or does not ignore; it is not cleaned",
        &path,
    );
}

#[test]
fn a_clean_confirmed_after_a_folder_lost_its_manifest_is_refused_and_every_proposed_folder_stays() {
    let s = setup("clean-lost-manifest");
    let alpha = git_repo(&s);
    let path = rust_and_js_worktree(&s, &alpha, "r-manifest", "fix--manifest");
    let chat = create_chat(&s);
    let id = propose_both_folders(&s, &chat, "fix--manifest");
    // After the card was shown, package.json goes, so node_modules/ is no longer a JS build's output.
    std::fs::remove_file(path.join("package.json")).unwrap();

    assert_refused_and_kept(
        &s,
        &chat,
        &id,
        "fix--manifest's node_modules/ is no longer build output to delete; it is not cleaned",
        &path,
    );
}

#[test]
fn a_clean_confirmed_when_git_cannot_check_the_folders_is_refused_and_every_proposed_folder_stays()
{
    let s = setup("clean-git-fails");
    let alpha = git_repo(&s);
    let path = rust_and_js_worktree(&s, &alpha, "r-broken", "fix--broken");
    let chat = create_chat(&s);
    let id = propose_both_folders(&s, &chat, "fix--broken");
    // After the card was shown, the worktree's index is damaged, so git cannot list what it tracks.
    std::fs::write(
        alpha.join(".git/worktrees/fix--broken/index"),
        "not an index",
    )
    .unwrap();

    assert_refused_and_kept(
        &s,
        &chat,
        &id,
        "fix--broken's target/ holds files git tracks or does not ignore; it is not cleaned",
        &path,
    );
}

#[test]
fn a_remove_confirmed_after_the_worktree_gained_uncommitted_work_is_refused_and_it_is_kept() {
    let s = setup("remove-dirtied");
    let alpha = git_repo(&s);
    let done = worktree(&s, &alpha, "r-dirtied", "fix--dirtied", false);
    let chat = create_chat(&s);
    let id = propose(
        &s,
        &chat,
        "propose_worktree_remove",
        json!({"branch": "fix--dirtied"}),
    );
    // Someone writes in the worktree before the person confirms.
    std::fs::write(done.join("later.txt"), "written after the card\n").unwrap();

    let (status, body) = confirm(&s, &chat, &id);

    assert_eq!(status, 409, "{body}");
    let proposal = &body["proposal"];
    assert_eq!(proposal["state"], "refused", "{body}");
    assert!(
        proposal["outcome"]["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty()),
        "the card says why: {body}"
    );
    assert!(done.join("later.txt").is_file(), "the new work stays");
    assert_eq!(
        git(
            &alpha,
            &[
                "for-each-ref",
                "--format=%(refname:short)",
                "refs/heads/fix--dirtied"
            ]
        ),
        "fix--dirtied",
        "its branch stays"
    );
}

/// The source of function `name` in the web source, whichever file holds it: from its line to the next
/// top-level function, or to its file's end.
fn web_function(name: &str) -> String {
    // Read without its exports: a function a file exports is found, and ends, as a plain one.
    let source = orq_test_support::web_source_without_exports();
    let start = source
        .find(&format!("\nfunction {name}("))
        .unwrap_or_else(|| panic!("the web source has no function {name}"));
    let rest = &source[start + 1..];
    let rest = &rest[..rest.find("\n// file: ").unwrap_or(rest.len())];
    let end = rest.find("\nfunction ").unwrap_or(rest.len());
    rest[..end].to_string()
}

#[test]
fn the_card_shows_the_size_a_worktree_proposal_frees_and_after_confirm_the_space_freed_and_the_disks_free_space(
) {
    let card = web_function("AskProposalCard");
    for wanted in [
        // Before Confirm: the folders a clean deletes and the size it frees.
        "item.folders",
        "item.size",
        "data-ask-proposal-size",
        // After: the space freed and the disk's free space.
        "outcome.freed",
        "outcome.free_disk_gb",
        "data-ask-proposal-freed",
    ] {
        assert!(card.contains(wanted), "the card has {wanted}: {card}");
    }
    let bundle =
        std::fs::read_to_string(format!("{}/web/app.react.js", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    for wanted in ["data-ask-proposal-size", "data-ask-proposal-freed"] {
        assert!(bundle.contains(wanted), "the built bundle has {wanted}");
    }
}

#[test]
fn propose_worktree_clean_deletes_the_build_output_once_confirmed_and_keeps_the_worktree_and_its_files(
) {
    let s = setup("clean");
    let alpha = git_repo(&s);
    let kept = worktree(&s, &alpha, "r-kept", "fix--kept", false);
    std::fs::write(kept.join("notes.txt"), "not committed\n").unwrap();
    let chat = create_chat(&s);

    let id = propose(
        &s,
        &chat,
        "propose_worktree_clean",
        json!({"branch": "fix--kept"}),
    );

    assert!(
        kept.join("target/debug/alpha").is_file(),
        "nothing is deleted until the person confirms"
    );
    let shown = &proposals(&s, &chat)[0];
    assert_eq!(shown["kind"], "worktree_clean", "{shown}");
    assert_eq!(shown["branch"], "fix--kept", "{shown}");
    assert_eq!(shown["folders"], json!(["target"]), "{shown}");
    assert!(
        shown["bytes"].as_u64().unwrap() >= 64 * 1024,
        "the card shows the size it will free: {shown}"
    );
    assert!(shown["size"].is_string(), "{shown}");

    let (status, body) = confirm(&s, &chat, &id);
    assert_eq!(status, 200, "{body}");
    let proposal = &body["proposal"];
    assert_eq!(proposal["state"], "done", "{body}");
    assert!(!kept.join("target").exists(), "the build output is gone");
    for file in ["Cargo.toml", "src/main.rs", "notes.txt"] {
        assert!(kept.join(file).is_file(), "{file} stays");
    }
    assert_eq!(
        git(
            &alpha,
            &[
                "for-each-ref",
                "--format=%(refname:short)",
                "refs/heads/fix--kept"
            ]
        ),
        "fix--kept",
        "the worktree's branch stays"
    );
    let outcome = &proposal["outcome"];
    assert!(
        outcome["freed_bytes"].as_u64().unwrap() >= 64 * 1024,
        "the outcome says the space freed: {outcome}"
    );
    assert!(outcome["freed"].is_string(), "{outcome}");
    assert!(outcome["free_disk_gb"].is_number(), "{outcome}");
}
