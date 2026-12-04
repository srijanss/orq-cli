//! Ask orq's `storage_status` and `list_review_findings` tools: the disk's free space, the minimums to start a
//! run and the chat project's worktrees, as the web's Storage card shows them; and a run's review rounds with
//! each finding's state. Read over stdio from `orq ask-tools --chat <id>`.

use std::path::{Path, PathBuf};
use std::process::Command;

use orq_core::remote_inbox::{
    handle_with_confirm, ProjectsProvider, RemoteConfig, Request, StepUp,
};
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
    let base = orq_test_support::process_temp_dir()
        .join(format!("ask-orq-storage-findings-tools-{label}"));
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

/// A git project `name` with one commit on `main`, its worktrees ignored.
fn git_repo(s: &Setup, name: &str) -> PathBuf {
    let repo = s.scan.join(name);
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(
        repo.join(".gitignore"),
        ".claude/settings.local.json\n.claude/worktrees/\n",
    )
    .unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    repo
}

fn project_id(repo: &Path) -> String {
    orq_git::project_id(&orq_git::resolve_project(repo).unwrap())
}

/// A request from a passkey session, as the web sends it.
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
    let yes = |_: &Value| true;
    let confirm: Option<StepUp> = Some(&yes as StepUp);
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

fn create_chat(s: &Setup, project: &str) -> String {
    let (status, created) = send(
        s,
        "POST",
        &format!("/api/projects/{project}/chats"),
        json!({}),
    );
    assert_eq!(status, 200, "{created}");
    created["chat"]["id"].as_str().unwrap().to_string()
}

/// Records run `run` of project `repo` on `branch`, its worktree at `worktree`, with `events`: each its kind,
/// stage and payload.
fn add_run(
    s: &Setup,
    repo: &Path,
    run: &str,
    branch: &str,
    worktree: &Path,
    events: &[(&str, Option<&str>, Value)],
) {
    let project = project_id(repo);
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
    for (n, (kind, stage, payload)) in events.iter().enumerate() {
        store
            .append_event(&Event {
                schema_version: 1,
                event_id: format!("{run}-{n:03}"),
                run_id: run.into(),
                project_id: project.clone(),
                feature_id: format!("feature-{run}"),
                kind: (*kind).into(),
                stage: stage.map(str::to_string),
                attempt: 1,
                occurred_at: format!("2026-12-01T10:00:{n:02}Z"),
                payload: payload.clone(),
            })
            .unwrap();
    }
}

/// Runs `orq ask-tools --chat <chat>` with this setup's folders, calls tool `tool` with `arguments` and returns
/// the tool's result.
fn call(s: &Setup, chat: &str, tool: &str, arguments: Value) -> Value {
    use std::io::Write;
    let requests = [
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}),
    ];
    let mut child = Command::new(orq_test_support::orq_binary())
        .args(["ask-tools", "--chat", chat])
        .env("XDG_DATA_HOME", s.base.join("data"))
        .env("XDG_CONFIG_HOME", s.base.join("config"))
        .env("XDG_STATE_HOME", s.base.join("state"))
        .env("XDG_CACHE_HOME", s.base.join("cache"))
        .env("ORQ_REMOTE_PROJECTS_ROOT", &s.scan)
        .env("CLAUDE_CONFIG_DIR", s.base.join("claude"))
        .env("ORQ_INSTALLED_BINARY", s.base.join("no-installed-orq"))
        // A debug build reads this as the disk's free space.
        .env("ORQ_TEST_FREE_DISK_BYTES", "12345000000")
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
    assert_eq!(answers.len(), 2, "{answers:?}");
    answers[1]["result"].clone()
}

/// The value of tool result `result`, which must not be an error.
fn value(result: &Value) -> Value {
    assert_eq!(result["isError"], false, "{result}");
    let text = result["content"][0]["text"].as_str().expect("a text item");
    serde_json::from_str(text).unwrap()
}

/// A run of project `repo` whose session left a review: one round with a finding it deferred and one it fixed
/// (gone from the live findings, as a fix removes it).
fn reviewed_run(s: &Setup, repo: &Path, run: &str) {
    let worktree = repo.join(".claude/worktrees").join(run);
    std::fs::create_dir_all(&worktree).unwrap();
    add_run(
        s,
        repo,
        run,
        &format!("fix--{run}"),
        &worktree,
        &[("run.launched", None, json!({}))],
    );
    let start = "1".repeat(40);
    let round = json!({
        "start": start, "head": "2".repeat(40), "reviewer": "pi", "model": "openai/gpt-6.1-sol",
        "round": 1, "recordedAt": "2026-12-01T10:30:00+00:00", "decision": "continue",
        "findings": [
            {"id": "slow-scan", "severity": "low", "status": "open", "category": "performance",
                "file": "src/scan.rs", "line": 12, "title": "The scan reads every file twice",
                "claim": "The scan reads every file twice\nOnce to size it and once to hash it."},
            {"id": "missing-lockout", "severity": "medium", "status": "open", "category": "bugs",
                "file": "src/login.rs", "line": 7, "claim": "A wrong password never locks the account"},
        ],
    });
    std::fs::write(
        worktree.join(".tdd-review-rounds.json"),
        json!({ format!("review:{start}"): [round] }).to_string(),
    )
    .unwrap();
    std::fs::write(
        worktree.join(".tdd-review-findings.json"),
        json!({ format!("review:{start}"): [
            {"id": "slow-scan", "severity": "low", "status": "deferred", "category": "performance",
                "file": "src/scan.rs", "line": 12, "claim": "The scan reads every file twice",
                "reason": "out of scope for this feature"},
        ] })
        .to_string(),
    )
    .unwrap();
}

/// A worktree of `repo` on `branch`, recorded as run `run`, that cleanup kept: with a commit not on `main` and a
/// file not committed when `active`.
fn kept(s: &Setup, repo: &Path, run: &str, branch: &str, active: bool) {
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
    if active {
        std::fs::write(path.join("b.txt"), "b\n").unwrap();
        git(&path, &["add", "."]);
        git(&path, &["commit", "-q", "-m", "b"]);
        std::fs::write(path.join("c.txt"), "not committed\n").unwrap();
    }
    add_run(
        s,
        repo,
        run,
        branch,
        &path,
        &[(
            "worktree.kept",
            Some("cleanup"),
            json!({ "worktree": path, "reason": "kept", "run_succeeded": true }),
        )],
    );
}

#[test]
fn storage_status_gives_the_free_disk_the_minimums_and_the_worktrees_as_the_storage_card_does() {
    let s = setup("storage");
    std::fs::write(
        s.roots.config_file(),
        "remote_actions = true\n\n[runs]\nmin_free_disk_gb = 5\n\n[ask_orq_agent]\nharness = \"claude\"\nmodel = \"opus\"\n",
    )
    .unwrap();
    let alpha = git_repo(&s, "alpha");
    let beta = git_repo(&s, "beta");
    kept(&s, &alpha, "r-merged", "fix--merged", false);
    kept(&s, &alpha, "r-active", "fix--active", true);
    kept(&s, &beta, "r-beta", "fix--beta", false);
    let (status, saved) = send(
        &s,
        "POST",
        "/api/projects/alpha/settings",
        json!({"implementer": null, "reviewer": null, "delivery": "review", "max_active_runs": null, "min_free_disk_gb": 15, "revision": 0}),
    );
    assert_eq!(status, 200, "{saved}");
    let chat = create_chat(&s, "alpha");

    let shown = value(&call(&s, &chat, "storage_status", json!({})));

    assert_eq!(shown["free_disk_gb"], 12.3, "{shown}");
    assert_eq!(shown["machine_min_free_disk_gb"], 5, "{shown}");
    assert_eq!(
        shown["projects"],
        json!([
            {"id": "alpha", "name": "alpha", "min_free_disk_gb": 15},
            {"id": "beta", "name": "beta", "min_free_disk_gb": null},
        ]),
        "{shown}"
    );
    let (status, listed) = send(&s, "GET", "/api/storage/worktrees", Value::Null);
    assert_eq!(status, 200, "{listed}");
    let group = listed["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["id"] == "alpha")
        .expect("alpha's kept worktrees");
    let web: Vec<Value> = group["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| json!({"branch": w["branch"], "size": w["size"], "merged": w["merged"], "run": w["run"]}))
        .collect();
    let worktrees = shown["worktrees"].as_array().expect("the worktrees");
    let tool: Vec<Value> = worktrees
        .iter()
        .map(|w| json!({"branch": w["branch"], "size": w["size"], "merged": w["merged"], "run": w["run"]}))
        .collect();
    assert_eq!(tool, web, "{shown}");
    assert_eq!(tool.len(), 2, "{shown}");
    let active = &worktrees[0];
    assert_eq!(active["branch"], "fix--active", "{shown}");
    assert_eq!(active["merged"], false, "{shown}");
    assert_eq!(active["uncommitted"], true, "{shown}");
    let merged = &worktrees[1];
    assert_eq!(merged["branch"], "fix--merged", "{shown}");
    assert_eq!(merged["merged"], true, "{shown}");
    assert_eq!(merged["uncommitted"], false, "{shown}");
}

/// A provider with a fixed disk picture whose chat project's kept worktrees are `worktrees`, as the web lists
/// them; it knows no projects of its own, so a chat must be made through the setup's provider.
struct Listed {
    worktrees: Vec<Value>,
    projects: Vec<Value>,
}

impl ProjectsProvider for Listed {
    fn projects(&self) -> Result<Value, String> {
        Ok(json!([]))
    }

    fn storage_status(&self, _id: &str) -> Result<Option<Value>, String> {
        Ok(Some(json!({
            "free_disk_gb": 1.5,
            "machine_min_free_disk_gb": null,
            "projects": self.projects,
        })))
    }

    fn kept_worktrees_of(&self, _id: &str) -> Result<Option<Vec<Value>>, String> {
        Ok(Some(self.worktrees.clone()))
    }
}

/// Kept worktree `branch` as `/api/storage/worktrees` lists it, with the files listed of `kinds`, `more` not
/// listed, and `unreadable` when its files could not be read.
fn listed(branch: &str, kinds: &[&str], more: usize, unreadable: bool) -> Value {
    let files: Vec<Value> = kinds
        .iter()
        .enumerate()
        .map(|(n, kind)| json!({"path": format!("f{n}"), "kind": kind}))
        .collect();
    json!({
        "branch": branch, "run": "r", "ending": "completed", "reason": "kept", "target": "main",
        "commits": 0, "files": files, "more_files": more, "files_unreadable": unreadable,
        "merged": true, "safe": false, "bytes": 10, "size": "10 B", "version": "v",
    })
}

/// Tool `tool` with `arguments` answered in process by `provider` for chat `chat`.
fn served(
    s: &Setup,
    provider: &dyn ProjectsProvider,
    chat: &str,
    tool: &str,
    arguments: Value,
) -> Value {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}});
    let mut output = Vec::new();
    orq_core::ask_orq_tools::serve(
        &s.roots,
        provider,
        chat,
        format!("{request}\n").as_bytes(),
        &mut output,
    )
    .unwrap();
    let answer: Value = serde_json::from_slice(&output).unwrap();
    answer["result"].clone()
}

#[test]
fn storage_status_shows_no_worktrees_when_the_run_store_cannot_be_read() {
    let s = setup("unreadable-store");
    let alpha = git_repo(&s, "alpha");
    let chat = create_chat(&s, "alpha");
    // A runs folder that is a file cannot be listed, as an unreadable run store.
    let runs = s.roots.state.join("runs");
    let _ = std::fs::remove_dir_all(&runs);
    std::fs::write(&runs, "not a folder").unwrap();

    let listed = s.provider.kept_worktrees_of(&project_id(&alpha));
    let shown = value(&served(&s, &s.provider, &chat, "storage_status", json!({})));

    assert_eq!(listed, Ok(Some(Vec::new())));
    assert_eq!(shown["worktrees"], json!([]), "{shown}");
    assert!(shown["projects"].is_array(), "{shown}");
}

#[test]
fn storage_status_calls_a_worktree_clean_only_when_all_its_files_were_read() {
    let s = setup("uncommitted");
    git_repo(&s, "alpha");
    let chat = create_chat(&s, "alpha");
    let provider = Listed {
        worktrees: vec![
            listed("fix--unreadable", &[], 0, true),
            listed("fix--ignored-and-more", &["ignored", "ignored"], 3, false),
            listed("fix--changed-and-more", &["ignored", "untracked"], 5, false),
            listed("fix--tracked", &["tracked"], 0, false),
            listed("fix--only-ignored", &["ignored"], 0, false),
        ],
        projects: vec![],
    };

    let shown = value(&served(&s, &provider, &chat, "storage_status", json!({})));

    let uncommitted: Vec<(&Value, &Value)> = shown["worktrees"]
        .as_array()
        .expect("the worktrees")
        .iter()
        .map(|w| (&w["branch"], &w["uncommitted"]))
        .collect();
    assert_eq!(
        uncommitted,
        [
            (&json!("fix--unreadable"), &Value::Null),
            (&json!("fix--ignored-and-more"), &Value::Null),
            (&json!("fix--changed-and-more"), &json!(true)),
            (&json!("fix--tracked"), &json!(true)),
            (&json!("fix--only-ignored"), &json!(false)),
        ],
        "{shown}"
    );
}

#[test]
fn storage_status_stays_under_its_cap_however_many_projects_there_are() {
    let s = setup("storage-cap");
    git_repo(&s, "alpha");
    let chat = create_chat(&s, "alpha");
    let long = "p".repeat(5000);
    let provider = Listed {
        worktrees: vec![listed(&format!("fix--{long}"), &[], 0, false)],
        projects: (0..400)
            .map(|n| json!({"id": format!("{n}-{long}"), "name": format!("{n}-{long}"), "min_free_disk_gb": 10}))
            .collect(),
    };

    let result = served(&s, &provider, &chat, "storage_status", json!({}));

    let text = result["content"][0]["text"].as_str().expect("a text item");
    assert!(text.len() <= 32 * 1024, "{} bytes", text.len());
    let shown = value(&result);
    assert_eq!(shown["free_disk_gb"], 1.5, "{shown}");
    let cut = shown["cut"].to_string();
    assert!(cut.contains("projects"), "{cut}");
}

#[test]
fn storage_status_trims_a_long_project_listing_quickly_to_the_most_projects_that_fit() {
    let s = setup("storage-cap-many");
    git_repo(&s, "alpha");
    let chat = create_chat(&s, "alpha");
    let total = 5000;
    let provider = Listed {
        worktrees: vec![],
        projects: (0..total)
            .map(|n| json!({"id": format!("p-{n}"), "name": format!("project {n} of the machine"), "min_free_disk_gb": 10}))
            .collect(),
    };

    let started = std::time::Instant::now();
    let result = served(&s, &provider, &chat, "storage_status", json!({}));
    let took = started.elapsed();

    // Trimming one project per pass serializes the whole answer each time: seconds for this listing.
    assert!(took < std::time::Duration::from_secs(2), "took {took:?}");
    let text = result["content"][0]["text"].as_str().expect("a text item");
    assert!(text.len() <= 32 * 1024, "{} bytes", text.len());
    // No more projects are cut than the cap needs: one more would not fit.
    assert!(text.len() > 32 * 1024 - 80, "{} bytes", text.len());
    let shown = value(&result);
    let kept: Vec<&str> = shown["projects"]
        .as_array()
        .expect("the projects")
        .iter()
        .map(|p| p["id"].as_str().expect("an id"))
        .collect();
    let first: Vec<String> = (0..kept.len()).map(|n| format!("p-{n}")).collect();
    assert_eq!(kept, first, "the first projects are kept, in order");
    let note = format!(
        "the last {} projects' minimums were cut to keep the answer under {} bytes",
        total - kept.len(),
        32 * 1024
    );
    assert_eq!(shown["cut"], json!([note]), "{shown}");
}

#[test]
fn list_review_findings_gives_each_round_with_its_deferred_and_fixed_findings() {
    let s = setup("findings");
    let alpha = git_repo(&s, "alpha");
    reviewed_run(&s, &alpha, "r1");
    let chat = create_chat(&s, "alpha");

    let shown = value(&call(
        &s,
        &chat,
        "list_review_findings",
        json!({"run": "r1"}),
    ));

    let rounds = shown["rounds"].as_array().expect("the rounds");
    assert_eq!(rounds.len(), 1, "{shown}");
    assert_eq!(rounds[0]["round"], 1, "{shown}");
    assert_eq!(rounds[0]["reviewer"], "pi", "{shown}");
    assert_eq!(rounds[0]["decision"], "continue", "{shown}");
    let findings = rounds[0]["findings"].as_array().expect("the findings");
    assert_eq!(findings.len(), 2, "{shown}");
    let deferred = &findings[0];
    assert_eq!(deferred["id"], "slow-scan", "{shown}");
    assert_eq!(deferred["severity"], "low", "{shown}");
    assert_eq!(deferred["state"], "deferred", "{shown}");
    assert_eq!(deferred["file"], "src/scan.rs", "{shown}");
    assert_eq!(deferred["line"], 12, "{shown}");
    assert_eq!(
        deferred["title"], "The scan reads every file twice",
        "{shown}"
    );
    assert_eq!(
        deferred["text"], "The scan reads every file twice\nOnce to size it and once to hash it.",
        "{shown}"
    );
    let fixed = &findings[1];
    assert_eq!(fixed["id"], "missing-lockout", "{shown}");
    assert_eq!(fixed["severity"], "medium", "{shown}");
    assert_eq!(fixed["state"], "fixed", "{shown}");
    assert_eq!(fixed["file"], "src/login.rs", "{shown}");
    assert_eq!(fixed["line"], 7, "{shown}");
    assert_eq!(
        fixed["title"], "A wrong password never locks the account",
        "{shown}"
    );
}

#[test]
fn list_review_findings_gives_the_recorded_states_when_the_live_findings_cannot_be_read() {
    let s = setup("unreadable-live");
    let alpha = git_repo(&s, "alpha");
    reviewed_run(&s, &alpha, "r-missing");
    let missing = alpha.join(".claude/worktrees/r-missing/.tdd-review-findings.json");
    std::fs::remove_file(&missing).unwrap();
    reviewed_run(&s, &alpha, "r-malformed");
    let malformed = alpha.join(".claude/worktrees/r-malformed/.tdd-review-findings.json");
    std::fs::write(&malformed, "{ not json").unwrap();
    let chat = create_chat(&s, "alpha");

    for run in ["r-missing", "r-malformed"] {
        let shown = value(&call(
            &s,
            &chat,
            "list_review_findings",
            json!({"run": run}),
        ));

        let findings = shown["rounds"][0]["findings"]
            .as_array()
            .expect("the findings");
        let states: Vec<&Value> = findings.iter().map(|finding| &finding["state"]).collect();
        assert_eq!(states, [&json!("open"), &json!("open")], "{run}: {shown}");
        let note = shown["note"].as_str().expect("a note");
        assert!(note.contains("could not be read"), "{run}: {shown}");
    }
}

#[test]
fn list_review_findings_stays_under_its_cap_however_long_a_rounds_fields_are() {
    let s = setup("findings-cap");
    let alpha = git_repo(&s, "alpha");
    reviewed_run(&s, &alpha, "r-long");
    let long = "x".repeat(50_000);
    let start = "1".repeat(40);
    let round = json!({
        "start": start, "head": long, "reviewer": long, "model": long, "round": long,
        "recordedAt": long, "decision": long,
        "findings": [{"id": long, "severity": long, "status": long, "category": long, "file": "src/a.rs",
            "line": long, "claim": "short"}],
    });
    std::fs::write(
        alpha.join(".claude/worktrees/r-long/.tdd-review-rounds.json"),
        json!({ format!("review:{start}"): [round] }).to_string(),
    )
    .unwrap();
    let chat = create_chat(&s, "alpha");

    let result = call(&s, &chat, "list_review_findings", json!({"run": "r-long"}));

    let text = result["content"][0]["text"].as_str().expect("a text item");
    assert!(text.len() <= 32 * 1024, "{} bytes", text.len());
    let shown = value(&result);
    assert_eq!(
        shown["rounds"][0]["findings"][0]["text"], "short",
        "{shown}"
    );
}

#[test]
fn list_review_findings_does_not_find_another_projects_run() {
    let s = setup("other-project");
    git_repo(&s, "alpha");
    let beta = git_repo(&s, "beta");
    reviewed_run(&s, &beta, "r-beta");
    let chat = create_chat(&s, "alpha");

    let result = call(&s, &chat, "list_review_findings", json!({"run": "r-beta"}));

    assert_eq!(result["isError"], true, "{result}");
    let text = result["content"][0]["text"].as_str().expect("a text item");
    assert!(text.contains("not found"), "{result}");
    assert!(!text.contains("slow-scan"), "{result}");
}
