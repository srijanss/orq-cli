//! Ask orq's MCP sync: the `orq` MCP server (`orq ask-tools --chat <id>`) reads which MCP versions each project
//! orq can see has locked, and proposes `mcpctl sync` for those a newer release would change. Nothing changes
//! until the person confirms; then each project's main checkout is synced and its run worktrees get its
//! `.mcpctl.toml` and `.mcpctl.lock`. A fake `mcpctl` stands in for the real one.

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
    let base = orq_test_support::process_temp_dir().join(format!("ask-orq-mcp-sync-{label}"));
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

/// The source folder of MCP `name`, whose newest release is `version`.
fn source(s: &Setup, name: &str, version: &str) -> PathBuf {
    let path = s.base.join("sources").join(name);
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(
        path.join("pyproject.toml"),
        format!("[project]\nname = \"{name}\"\nversion = \"{version}\"\n"),
    )
    .unwrap();
    path
}

/// `.mcpctl.toml` naming MCP `name` from `source` with pin `pin`.
fn mcpctl_toml(project: &str, name: &str, pin: &str, source: &Path) -> String {
    format!(
        "[project]\nname = \"{project}\"\n\n[[mcp]]\nname = \"{name}\"\nversion = \"{pin}\"\nsource = \"{}\"\n",
        source.display()
    )
}

/// `.mcpctl.lock` locking MCP `name` from `source` at `version`.
fn mcpctl_lock(name: &str, version: &str, source: &Path) -> String {
    format!(
        "version = 1\n\n[[mcp]]\nname = \"{name}\"\nversion = \"{version}\"\nsource = \"{}\"\nmanifest_digest = \"sha256:{version}\"\n",
        source.display()
    )
}

/// A project `name` with one commit on `main`, its worktrees ignored; with `.mcpctl.toml` and `.mcpctl.lock` as
/// given, when given.
fn project(s: &Setup, name: &str, toml: Option<&str>, lock: Option<&str>) -> PathBuf {
    let repo = s.scan.join(name);
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(
        repo.join(".gitignore"),
        ".claude/settings.local.json\n.claude/worktrees/\n.mcpctl.lock\n",
    )
    .unwrap();
    std::fs::write(repo.join("README.md"), "readme\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    if let Some(toml) = toml {
        std::fs::write(repo.join(".mcpctl.toml"), toml).unwrap();
    }
    if let Some(lock) = lock {
        std::fs::write(repo.join(".mcpctl.lock"), lock).unwrap();
    }
    repo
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

/// A worktree of `repo` on `branch` that run `run` made and cleanup kept, with the MCP files of the main checkout
/// as they were when it was set up: `toml` and `lock`.
fn worktree(s: &Setup, repo: &Path, run: &str, branch: &str, toml: &str, lock: &str) -> PathBuf {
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
    std::fs::write(path.join(".mcpctl.toml"), toml).unwrap();
    std::fs::write(path.join(".mcpctl.lock"), lock).unwrap();
    add_run(s, repo, run, branch, &path, &["worktree.kept"]);
    path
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

fn create_chat(s: &Setup) -> String {
    let (status, created) = send(s, "POST", "/api/projects/alpha/chats", json!({}));
    assert_eq!(status, 200, "{created}");
    created["chat"]["id"].as_str().unwrap().to_string()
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

/// What tool call `answer` gave, which must not be an error.
fn tool_value(answer: &Value) -> Value {
    let result = &answer["result"];
    assert_eq!(result["isError"], false, "{answer}");
    let text = result["content"][0]["text"].as_str().expect("a text item");
    serde_json::from_str(text).unwrap()
}

/// A fake `mcpctl` that records each call (its folder and arguments) and, on `sync`, writes `lock` as the
/// folder's `.mcpctl.lock`; in a folder named `fail` it writes half a lock, prints an error naming a secret and
/// exits 1 instead. The provider of `s` runs it. Answers the file the calls are recorded in.
fn fake_mcpctl(s: Setup, lock: &str, fail: Option<&str>) -> (Setup, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let bin = s.base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let calls = s.base.join("mcpctl-calls");
    let fail = fail.unwrap_or("");
    let script = format!(
        "#!/bin/sh\nprintf '%s %s\\n' \"$(pwd)\" \"$*\" >> '{calls}'\n\
         if [ \"$(basename \"$(pwd)\")\" = '{fail}' ]; then\n\
         printf 'version = 1\\n[[mcp' > .mcpctl.lock\n\
         echo 'resolving tdd-mcp'\n\
         echo 'error: could not fetch tdd-mcp 0.7.2: token=ghp_abcdefghijklmnopqrstuvwxyz0123456789' >&2\n\
         exit 1\nfi\n\
         cat > .mcpctl.lock <<'EOF'\n{lock}EOF\n",
        calls = calls.display(),
    );
    let program = bin.join("mcpctl");
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let provider = s.provider.with_mcpctl(program);
    (Setup { provider, ..s }, calls)
}

/// Proposes `tool` with `arguments` from chat `chat`; the proposal's id.
fn propose(s: &Setup, chat: &str, tool: &str, arguments: Value) -> String {
    let answers = session(s, chat, &[call(tool, arguments)]);
    tool_value(&answers[0])["proposal"]
        .as_str()
        .unwrap_or_else(|| panic!("a proposal id: {}", answers[0]))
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
    let (status, body) = send(
        s,
        "GET",
        &format!("/api/projects/alpha/chats/{chat}"),
        Value::Null,
    );
    assert_eq!(status, 200, "{body}");
    body["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["type"] == "proposal")
        .cloned()
        .collect()
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// The calls the fake `mcpctl` recorded, one line each.
fn calls(file: &Path) -> Vec<String> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// Project `name`'s line of a card's `list`.
fn line<'a>(list: &'a Value, name: &str) -> &'a Value {
    list.as_array()
        .unwrap_or_else(|| panic!("a list: {list}"))
        .iter()
        .find(|line| line["project"] == name)
        .unwrap_or_else(|| panic!("{name} is on the card: {list}"))
}

/// A card's `list` of lines as the person sees them: without the digest of each project's manifest entry, which
/// only the confirm reads.
fn shown(list: &Value) -> Value {
    let mut list = list.clone();
    let lines = list.as_array_mut().expect("a list of lines");
    for line in lines {
        let entry = line.as_object_mut().unwrap().remove("entry");
        assert!(
            entry
                .as_ref()
                .and_then(Value::as_str)
                .is_some_and(|d| d.len() == 64),
            "each line has its entry's digest: {line}"
        );
    }
    list
}

/// Project `name`'s row of `versions`.
fn row<'a>(versions: &'a Value, name: &str) -> &'a Value {
    versions["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["project"] == name)
        .unwrap_or_else(|| panic!("{name} is listed: {versions}"))
}

#[test]
fn mcp_versions_lists_each_projects_locked_newest_and_worktree_versions() {
    let s = setup("versions");
    let tdd = source(&s, "tdd-mcp", "0.7.2");
    let alpha_toml = mcpctl_toml("alpha", "tdd-mcp", "^0.7.0", &tdd);
    let alpha = project(
        &s,
        "alpha",
        Some(&alpha_toml),
        Some(&mcpctl_lock("tdd-mcp", "0.7.0", &tdd)),
    );
    worktree(
        &s,
        &alpha,
        "r-a",
        "fix--a",
        &alpha_toml,
        &mcpctl_lock("tdd-mcp", "0.6.9", &tdd),
    );
    project(
        &s,
        "beta",
        Some(&mcpctl_toml("beta", "tdd-mcp", "^0.7.0", &tdd)),
        Some(&mcpctl_lock("tdd-mcp", "0.7.1", &tdd)),
    );
    // A project whose MCPs mcpctl does not manage is not listed.
    project(&s, "gamma", None, None);
    let chat = create_chat(&s);

    let answers = session(&s, &chat, &[call("mcp_versions", json!({}))]);

    let versions = tool_value(&answers[0]);
    let projects = versions["projects"].as_array().expect("a list of projects");
    assert_eq!(projects.len(), 2, "{versions}");
    let alpha_row = row(&versions, "alpha");
    assert_eq!(
        alpha_row["mcps"],
        json!([{ "name": "tdd-mcp", "pin": "^0.7.0", "locked": "0.7.0", "newest": "0.7.2", "pin_accepts_newest": true }]),
        "{versions}"
    );
    assert_eq!(
        alpha_row["worktrees"],
        json!([{ "branch": "fix--a", "mcps": [{ "name": "tdd-mcp", "locked": "0.6.9" }] }]),
        "{versions}"
    );
    let beta_row = row(&versions, "beta");
    assert_eq!(
        beta_row["mcps"],
        json!([{ "name": "tdd-mcp", "pin": "^0.7.0", "locked": "0.7.1", "newest": "0.7.2", "pin_accepts_newest": true }]),
        "{versions}"
    );
    assert_eq!(beta_row["worktrees"], json!([]), "{versions}");
}

#[test]
fn confirming_a_sync_runs_mcpctl_in_each_main_checkout_and_gives_its_worktrees_the_main_files() {
    let s = setup("confirm");
    let tdd = source(&s, "tdd-mcp", "0.7.2");
    let alpha_toml = mcpctl_toml("alpha", "tdd-mcp", "^0.7.0", &tdd);
    let alpha = project(
        &s,
        "alpha",
        Some(&alpha_toml),
        Some(&mcpctl_lock("tdd-mcp", "0.7.0", &tdd)),
    );
    // Set up before the pin was raised: the worktree gets the main checkout's manifest too.
    let fix = worktree(
        &s,
        &alpha,
        "r-a",
        "fix--a",
        &mcpctl_toml("alpha", "tdd-mcp", "^0.6.0", &tdd),
        &mcpctl_lock("tdd-mcp", "0.6.9", &tdd),
    );
    let beta = project(
        &s,
        "beta",
        Some(&mcpctl_toml("beta", "tdd-mcp", "^0.7.0", &tdd)),
        Some(&mcpctl_lock("tdd-mcp", "0.7.1", &tdd)),
    );
    let newest_lock = mcpctl_lock("tdd-mcp", "0.7.2", &tdd);
    let (s, calls_file) = fake_mcpctl(s, &newest_lock, None);
    let chat = create_chat(&s);

    let id = propose(&s, &chat, "propose_mcp_sync", json!({"mcp": "tdd-mcp"}));
    let card = proposals(&s, &chat).pop().expect("the card");
    assert_eq!(card["kind"], "mcp_sync", "{card}");
    let lines = shown(&card["projects"]);
    assert_eq!(
        line(&lines, "alpha"),
        &json!({ "project": "alpha", "from": "0.7.0", "to": "0.7.2" }),
        "{card}"
    );
    assert_eq!(
        line(&lines, "beta"),
        &json!({ "project": "beta", "from": "0.7.1", "to": "0.7.2" }),
        "{card}"
    );
    assert!(
        calls(&calls_file).is_empty(),
        "nothing runs until the person confirms"
    );

    let (status, confirmed) = confirm(&s, &chat, &id);

    assert_eq!(status, 200, "{confirmed}");
    let outcome = &confirmed["proposal"]["outcome"]["projects"];
    assert_eq!(line(outcome, "alpha")["state"], "synced", "{confirmed}");
    assert_eq!(line(outcome, "beta")["state"], "synced", "{confirmed}");
    let mut ran = calls(&calls_file);
    ran.sort();
    assert_eq!(
        ran,
        vec![
            format!("{} sync", alpha.display()),
            format!("{} sync", beta.display())
        ]
    );
    assert_eq!(read(&alpha.join(".mcpctl.lock")), newest_lock);
    assert_eq!(read(&beta.join(".mcpctl.lock")), newest_lock);
    assert_eq!(
        read(&alpha.join(".mcpctl.toml")),
        alpha_toml,
        "the pin is not edited"
    );
    assert_eq!(
        read(&fix.join(".mcpctl.lock")),
        read(&alpha.join(".mcpctl.lock"))
    );
    assert_eq!(read(&fix.join(".mcpctl.toml")), alpha_toml);
}

#[test]
fn a_failing_sync_leaves_its_project_as_it_was_and_shows_mcpctls_last_line_while_the_other_is_synced(
) {
    let s = setup("failing");
    let tdd = source(&s, "tdd-mcp", "0.7.2");
    let alpha = project(
        &s,
        "alpha",
        Some(&mcpctl_toml("alpha", "tdd-mcp", "^0.7.0", &tdd)),
        Some(&mcpctl_lock("tdd-mcp", "0.7.0", &tdd)),
    );
    let beta_toml = mcpctl_toml("beta", "tdd-mcp", "^0.7.0", &tdd);
    let beta_lock = mcpctl_lock("tdd-mcp", "0.7.1", &tdd);
    let beta = project(&s, "beta", Some(&beta_toml), Some(&beta_lock));
    let beta_fix_lock = mcpctl_lock("tdd-mcp", "0.7.0", &tdd);
    let beta_fix = worktree(&s, &beta, "r-b", "fix--b", &beta_toml, &beta_fix_lock);
    let newest_lock = mcpctl_lock("tdd-mcp", "0.7.2", &tdd);
    let (s, _) = fake_mcpctl(s, &newest_lock, Some("beta"));
    let chat = create_chat(&s);
    let id = propose(&s, &chat, "propose_mcp_sync", json!({"mcp": "tdd-mcp"}));

    let (status, confirmed) = confirm(&s, &chat, &id);

    assert_eq!(status, 200, "one project was synced: {confirmed}");
    let outcome = &confirmed["proposal"]["outcome"]["projects"];
    assert_eq!(line(outcome, "alpha")["state"], "synced", "{confirmed}");
    let failed = line(outcome, "beta");
    assert_eq!(failed["state"], "failed", "{confirmed}");
    let error = failed["error"].as_str().expect("why beta was not synced");
    assert!(
        error.starts_with("error: could not fetch tdd-mcp 0.7.2"),
        "mcpctl's last line: {error}"
    );
    assert!(!error.contains("ghp_abcdefghij"), "redacted: {error}");
    assert_eq!(read(&alpha.join(".mcpctl.lock")), newest_lock);
    assert_eq!(
        read(&beta.join(".mcpctl.lock")),
        beta_lock,
        "the half-written lock is put back"
    );
    assert_eq!(read(&beta.join(".mcpctl.toml")), beta_toml);
    assert_eq!(
        read(&beta_fix.join(".mcpctl.lock")),
        beta_fix_lock,
        "its worktree is not touched"
    );
    // The card the chat shows says the same.
    let card = proposals(&s, &chat).pop().expect("the card");
    assert_eq!(line(&card["outcome"]["projects"], "beta")["error"], error);
}

#[test]
fn a_release_no_pin_accepts_is_reported_and_not_synced() {
    let s = setup("pinned");
    let tdd = source(&s, "tdd-mcp", "0.8.0");
    let alpha = project(
        &s,
        "alpha",
        Some(&mcpctl_toml("alpha", "tdd-mcp", ">=0.7.0, <0.9.0", &tdd)),
        Some(&mcpctl_lock("tdd-mcp", "0.7.2", &tdd)),
    );
    let beta_toml = mcpctl_toml("beta", "tdd-mcp", "^0.7.0", &tdd);
    let beta_lock = mcpctl_lock("tdd-mcp", "0.7.2", &tdd);
    let beta = project(&s, "beta", Some(&beta_toml), Some(&beta_lock));
    let (s, calls_file) = fake_mcpctl(s, &mcpctl_lock("tdd-mcp", "0.8.0", &tdd), None);
    let chat = create_chat(&s);

    let id = propose(&s, &chat, "propose_mcp_sync", json!({"mcp": "tdd-mcp"}));
    let card = proposals(&s, &chat).pop().expect("the card");
    assert_eq!(
        shown(&card["projects"]),
        json!([{ "project": "alpha", "from": "0.7.2", "to": "0.8.0" }]),
        "{card}"
    );
    let reported = line(&card["reported"], "beta");
    assert_eq!(reported["to"], "0.8.0", "{card}");
    assert_eq!(
        reported["why"], "its pin ^0.7.0 does not accept 0.8.0; the pin is not changed",
        "{card}"
    );
    let (status, confirmed) = confirm(&s, &chat, &id);

    assert_eq!(status, 200, "{confirmed}");
    assert_eq!(
        calls(&calls_file),
        vec![format!("{} sync", alpha.display())]
    );
    assert_eq!(
        read(&beta.join(".mcpctl.lock")),
        beta_lock,
        "beta is not synced"
    );
    assert_eq!(
        read(&beta.join(".mcpctl.toml")),
        beta_toml,
        "its pin is not changed"
    );
    // With every project's pin refusing it, there is nothing to propose.
    let only_beta = setup("pinned-only");
    let tdd = source(&only_beta, "tdd-mcp", "0.8.0");
    project(
        &only_beta,
        "alpha",
        Some(&mcpctl_toml("alpha", "tdd-mcp", "~0.7.1", &tdd)),
        Some(&mcpctl_lock("tdd-mcp", "0.7.2", &tdd)),
    );
    let chat = create_chat(&only_beta);
    let answers = session(
        &only_beta,
        &chat,
        &[call("propose_mcp_sync", json!({"mcp": "tdd-mcp"}))],
    );
    assert_eq!(answers[0]["result"]["isError"], true, "{}", answers[0]);
    assert_eq!(
        answers[0]["result"]["content"][0]["text"],
        "no project would change by syncing tdd-mcp (alpha: its pin ~0.7.1 does not accept 0.8.0; the pin is not changed)"
    );
    assert!(proposals(&only_beta, &chat).is_empty());
}

#[test]
fn a_confirm_syncs_only_the_versions_on_the_card_and_refuses_what_changed_since() {
    let s = setup("stale");
    let alpha_source = source(&s, "tdd-mcp", "0.7.2");
    let alpha_toml = mcpctl_toml("alpha", "tdd-mcp", "^0.7.0", &alpha_source);
    let alpha_lock = mcpctl_lock("tdd-mcp", "0.7.0", &alpha_source);
    let alpha = project(&s, "alpha", Some(&alpha_toml), Some(&alpha_lock));
    // Beta takes the same MCP from a source of its own.
    let beta_source = other_source(&s, "tdd-mcp", "0.7.2");
    let beta_toml = mcpctl_toml("beta", "tdd-mcp", "^0.7.0", &beta_source);
    let beta_lock = mcpctl_lock("tdd-mcp", "0.7.1", &beta_source);
    let beta = project(&s, "beta", Some(&beta_toml), Some(&beta_lock));
    // mcpctl resolves a release newer than the one the card names.
    let (s, calls_file) = fake_mcpctl(s, &mcpctl_lock("tdd-mcp", "0.7.3", &alpha_source), None);
    let chat = create_chat(&s);
    let id = propose(&s, &chat, "propose_mcp_sync", json!({"mcp": "tdd-mcp"}));
    // Alpha's source moves on between the card and the confirm.
    source(&s, "tdd-mcp", "0.7.3");

    let (status, confirmed) = confirm(&s, &chat, &id);

    assert_eq!(status, 409, "no project was synced: {confirmed}");
    let outcome = &confirmed["proposal"]["outcome"]["projects"];
    let moved = line(outcome, "alpha");
    assert_eq!(moved["state"], "failed", "{confirmed}");
    assert_eq!(
        moved["error"],
        "it would now go from 0.7.0 to 0.7.3, not to 0.7.2 as the card says; it was not synced"
    );
    let resolved = line(outcome, "beta");
    assert_eq!(resolved["state"], "failed", "{confirmed}");
    assert_eq!(
        resolved["error"],
        "mcpctl sync locked tdd-mcp at 0.7.3, not 0.7.2 as the card says; both files were put back"
    );
    assert_eq!(calls(&calls_file), vec![format!("{} sync", beta.display())]);
    assert_eq!(read(&alpha.join(".mcpctl.lock")), alpha_lock);
    assert_eq!(read(&beta.join(".mcpctl.lock")), beta_lock);
    assert_eq!(read(&beta.join(".mcpctl.toml")), beta_toml);
}

/// Replaces the fake `mcpctl` of `s` with a program that runs `body` in the folder it is run in.
fn fake_program(s: &Setup, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    let program = s.base.join("bin").join("mcpctl");
    std::fs::write(&program, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_sync_that_leaves_no_lock_puts_the_main_files_back_and_leaves_the_worktrees_alone() {
    let s = setup("no-lock");
    let tdd = source(&s, "tdd-mcp", "0.7.2");
    let alpha_toml = mcpctl_toml("alpha", "tdd-mcp", "^0.7.0", &tdd);
    let alpha_lock = mcpctl_lock("tdd-mcp", "0.7.0", &tdd);
    let alpha = project(&s, "alpha", Some(&alpha_toml), Some(&alpha_lock));
    let fix_toml = mcpctl_toml("alpha", "tdd-mcp", "^0.6.0", &tdd);
    let fix_lock = mcpctl_lock("tdd-mcp", "0.6.9", &tdd);
    let fix = worktree(&s, &alpha, "r-a", "fix--a", &fix_toml, &fix_lock);
    let (s, _) = fake_mcpctl(s, "", None);
    // mcpctl says it synced, but leaves no lock.
    fake_program(&s, "rm -f .mcpctl.lock\nexit 0");
    let chat = create_chat(&s);
    let id = propose(&s, &chat, "propose_mcp_sync", json!({"mcp": "tdd-mcp"}));

    let (status, confirmed) = confirm(&s, &chat, &id);

    assert_eq!(status, 409, "{confirmed}");
    let failed = line(&confirmed["proposal"]["outcome"]["projects"], "alpha");
    assert_eq!(failed["state"], "failed", "{confirmed}");
    assert_eq!(
        failed["error"],
        "mcpctl sync locked tdd-mcp at no version, not 0.7.2 as the card says; both files were put back"
    );
    assert_eq!(read(&alpha.join(".mcpctl.lock")), alpha_lock);
    assert_eq!(read(&alpha.join(".mcpctl.toml")), alpha_toml);
    assert_eq!(read(&fix.join(".mcpctl.lock")), fix_lock);
    assert_eq!(read(&fix.join(".mcpctl.toml")), fix_toml);
}

#[test]
fn a_worktree_whose_lock_cannot_be_replaced_keeps_its_old_manifest_and_is_named_not_updated() {
    let s = setup("worktree-pair");
    let tdd = source(&s, "tdd-mcp", "0.7.2");
    let alpha_toml = mcpctl_toml("alpha", "tdd-mcp", "^0.7.0", &tdd);
    let alpha = project(
        &s,
        "alpha",
        Some(&alpha_toml),
        Some(&mcpctl_lock("tdd-mcp", "0.7.0", &tdd)),
    );
    let fix_toml = mcpctl_toml("alpha", "tdd-mcp", "^0.6.0", &tdd);
    let fix = worktree(&s, &alpha, "r-a", "fix--a", &fix_toml, "");
    // A lock no file can be renamed over.
    std::fs::remove_file(fix.join(".mcpctl.lock")).unwrap();
    std::fs::create_dir(fix.join(".mcpctl.lock")).unwrap();
    let newest_lock = mcpctl_lock("tdd-mcp", "0.7.2", &tdd);
    let (s, _) = fake_mcpctl(s, &newest_lock, None);
    let chat = create_chat(&s);
    let id = propose(&s, &chat, "propose_mcp_sync", json!({"mcp": "tdd-mcp"}));

    let (status, confirmed) = confirm(&s, &chat, &id);

    assert_eq!(status, 200, "{confirmed}");
    let synced = line(&confirmed["proposal"]["outcome"]["projects"], "alpha");
    assert_eq!(synced["state"], "synced", "{confirmed}");
    assert_eq!(synced["worktrees"], 0, "{confirmed}");
    assert_eq!(
        synced["worktrees_not_updated"],
        json!(["fix--a"]),
        "{confirmed}"
    );
    assert_eq!(read(&alpha.join(".mcpctl.lock")), newest_lock);
    assert_eq!(
        read(&fix.join(".mcpctl.toml")),
        fix_toml,
        "the worktree keeps the manifest that goes with its lock"
    );
}

#[test]
fn a_later_pre_release_is_newer_and_an_exact_pre_release_pin_does_not_accept_it() {
    let s = setup("pre-release");
    let tdd = source(&s, "tdd-mcp", "0.8.0-rc.10");
    project(
        &s,
        "alpha",
        Some(&mcpctl_toml("alpha", "tdd-mcp", "=0.8.0-rc.9", &tdd)),
        Some(&mcpctl_lock("tdd-mcp", "0.8.0-rc.9", &tdd)),
    );
    project(
        &s,
        "beta",
        Some(&mcpctl_toml(
            "beta",
            "tdd-mcp",
            ">=0.8.0-rc.1, <0.9.0",
            &tdd,
        )),
        Some(&mcpctl_lock("tdd-mcp", "0.8.0-rc.9", &tdd)),
    );
    let chat = create_chat(&s);

    propose(&s, &chat, "propose_mcp_sync", json!({"mcp": "tdd-mcp"}));

    let card = proposals(&s, &chat).pop().expect("the card");
    assert_eq!(
        shown(&card["projects"]),
        json!([{ "project": "beta", "from": "0.8.0-rc.9", "to": "0.8.0-rc.10" }]),
        "{card}"
    );
    assert_eq!(
        line(&card["reported"], "alpha")["why"],
        "its pin =0.8.0-rc.9 does not accept 0.8.0-rc.10; the pin is not changed",
        "{card}"
    );
}

/// Alpha, locked at 0.7.0 with a newer 0.7.2 at its source and a worktree `fix--a`, with a fake `mcpctl` that
/// runs `body`, and a chat whose proposal to sync it is waiting: the setup, alpha, its worktree, alpha's manifest
/// and lock, the worktree's lock, the chat and the proposal's id.
struct Proposed {
    s: Setup,
    alpha: PathBuf,
    fix: PathBuf,
    toml: String,
    lock: String,
    fix_lock: String,
    chat: String,
    id: String,
}

fn proposed(
    label: &str,
    body: &str,
    provider: impl FnOnce(StoreProjects) -> StoreProjects,
) -> Proposed {
    let s = setup(label);
    let tdd = source(&s, "tdd-mcp", "0.7.2");
    let toml = mcpctl_toml("alpha", "tdd-mcp", "^0.7.0", &tdd);
    let lock = mcpctl_lock("tdd-mcp", "0.7.0", &tdd);
    let alpha = project(&s, "alpha", Some(&toml), Some(&lock));
    let fix_lock = mcpctl_lock("tdd-mcp", "0.6.9", &tdd);
    let fix = worktree(&s, &alpha, "r-a", "fix--a", &toml, &fix_lock);
    let (s, _) = fake_mcpctl(s, "", None);
    fake_program(&s, body);
    let s = Setup {
        provider: provider(s.provider),
        ..s
    };
    let chat = create_chat(&s);
    let id = propose(&s, &chat, "propose_mcp_sync", json!({"mcp": "tdd-mcp"}));
    Proposed {
        s,
        alpha,
        fix,
        toml,
        lock,
        fix_lock,
        chat,
        id,
    }
}

/// Confirms `p`'s proposal, which must leave alpha and its worktree as they were; alpha's error.
fn confirm_unchanged(p: &Proposed) -> String {
    let (status, confirmed) = confirm(&p.s, &p.chat, &p.id);
    assert_eq!(status, 409, "{confirmed}");
    let failed = line(&confirmed["proposal"]["outcome"]["projects"], "alpha");
    assert_eq!(failed["state"], "failed", "{confirmed}");
    assert_eq!(read(&p.alpha.join(".mcpctl.toml")), p.toml);
    assert_eq!(read(&p.alpha.join(".mcpctl.lock")), p.lock);
    assert_eq!(read(&p.fix.join(".mcpctl.toml")), p.toml);
    assert_eq!(read(&p.fix.join(".mcpctl.lock")), p.fix_lock);
    failed["error"].as_str().unwrap().to_string()
}

#[test]
fn an_mcpctl_that_cannot_be_started_or_changes_the_manifest_leaves_the_project_as_it_was() {
    let missing = proposed("mcpctl-missing", "", |provider| {
        provider.with_mcpctl(PathBuf::from("/nonexistent/orq-test/mcpctl"))
    });
    assert_eq!(
        confirm_unchanged(&missing),
        "mcpctl sync could not be started (NotFound)"
    );

    let edits_pin = proposed(
        "mcpctl-edits-pin",
        "printf 'version = 1\\n' > .mcpctl.lock\necho '# edited' >> .mcpctl.toml\nexit 0",
        |provider| provider,
    );
    assert_eq!(
        confirm_unchanged(&edits_pin),
        "mcpctl sync changed .mcpctl.toml, whose pins are never changed here; both files were put back"
    );
}

#[test]
fn a_sync_that_leaves_a_lock_that_cannot_be_read_whole_puts_the_main_files_back() {
    let unread = "its .mcpctl.lock could not be read after mcpctl sync; both files were put back";
    let linked = proposed(
        "lock-link",
        "printf 'version = 1\\n' > ../stray.lock\nrm -f .mcpctl.lock\nln -s ../stray.lock .mcpctl.lock\nexit 0",
        |provider| provider,
    );
    assert_eq!(confirm_unchanged(&linked), unread);
    assert!(
        std::fs::symlink_metadata(linked.alpha.join(".mcpctl.lock"))
            .unwrap()
            .is_file(),
        "the link is replaced by the lock that was there"
    );

    let oversized = proposed(
        "lock-oversized",
        "head -c 300000 /dev/zero | tr '\\0' 'x' > .mcpctl.lock\nexit 0",
        |provider| provider,
    );
    assert_eq!(confirm_unchanged(&oversized), unread);
}

#[test]
fn an_mcpctl_that_runs_past_its_limit_is_stopped_with_its_children_and_the_project_is_left_as_it_was(
) {
    let hangs = proposed(
        "mcpctl-hangs",
        "printf 'version = 1\\n[[mcp' > .mcpctl.lock\n( sleep 2; echo late > \"$PWD/late\" ) &\nsleep 30",
        |provider| provider.with_mcp_sync_limit(std::time::Duration::from_secs(1)),
    );
    let started = std::time::Instant::now();

    let error = confirm_unchanged(&hangs);

    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "it is stopped at its limit"
    );
    assert_eq!(
        error,
        "mcpctl sync did not finish within 1s and was stopped"
    );
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert!(
        !hangs.alpha.join("late").exists(),
        "what mcpctl started was stopped with it"
    );
}

/// The permission bits of the file at `path`.
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

/// Makes the file at `path` readable by its owner only.
fn private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn replaced_and_put_back_files_keep_their_private_permissions() {
    let s = setup("permissions");
    let tdd = source(&s, "tdd-mcp", "0.7.2");
    let alpha_toml = mcpctl_toml("alpha", "tdd-mcp", "^0.7.0", &tdd);
    let alpha = project(
        &s,
        "alpha",
        Some(&alpha_toml),
        Some(&mcpctl_lock("tdd-mcp", "0.7.0", &tdd)),
    );
    let fix = worktree(
        &s,
        &alpha,
        "r-a",
        "fix--a",
        &alpha_toml,
        &mcpctl_lock("tdd-mcp", "0.6.9", &tdd),
    );
    private(&fix.join(".mcpctl.toml"));
    private(&fix.join(".mcpctl.lock"));
    let beta = project(
        &s,
        "beta",
        Some(&mcpctl_toml("beta", "tdd-mcp", "^0.7.0", &tdd)),
        Some(&mcpctl_lock("tdd-mcp", "0.7.1", &tdd)),
    );
    private(&beta.join(".mcpctl.toml"));
    private(&beta.join(".mcpctl.lock"));
    let (s, _) = fake_mcpctl(s, &mcpctl_lock("tdd-mcp", "0.7.2", &tdd), Some("beta"));
    let chat = create_chat(&s);
    let id = propose(&s, &chat, "propose_mcp_sync", json!({"mcp": "tdd-mcp"}));

    let (status, confirmed) = confirm(&s, &chat, &id);

    assert_eq!(status, 200, "{confirmed}");
    let outcome = &confirmed["proposal"]["outcome"]["projects"];
    assert_eq!(line(outcome, "alpha")["worktrees"], 1, "{confirmed}");
    assert_eq!(line(outcome, "beta")["state"], "failed", "{confirmed}");
    assert_eq!(
        mode(&fix.join(".mcpctl.toml")),
        0o600,
        "a replaced manifest"
    );
    assert_eq!(mode(&fix.join(".mcpctl.lock")), 0o600, "a replaced lock");
    assert_eq!(
        mode(&beta.join(".mcpctl.toml")),
        0o600,
        "a put-back manifest"
    );
    assert_eq!(mode(&beta.join(".mcpctl.lock")), 0o600, "a put-back lock");
}

/// The source of function `name` in the web source, whichever file holds it, up to the next function or
/// its file's end.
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
fn the_card_lists_each_projects_from_and_to_versions_the_reported_ones_and_after_confirm_each_projects_result(
) {
    let card = web_function("AskProposalCard");
    for wanted in [
        // Before Confirm: the projects that would change, and those a pin keeps back.
        "item.projects",
        "item.reported",
        "data-ask-proposal-mcp-projects",
        "data-ask-proposal-mcp-reported",
        // After: each project's result, synced or the reason it was not.
        "outcome.projects",
        "data-ask-proposal-mcp-outcome",
    ] {
        assert!(card.contains(wanted), "the card has {wanted}: {card}");
    }
    let bundle =
        std::fs::read_to_string(format!("{}/web/app.react.js", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    for wanted in [
        "data-ask-proposal-mcp-projects",
        "data-ask-proposal-mcp-reported",
        "data-ask-proposal-mcp-outcome",
    ] {
        assert!(bundle.contains(wanted), "the built bundle has {wanted}");
    }
}

#[test]
fn a_project_whose_run_stays_in_setup_is_not_synced_while_the_other_is() {
    let s = setup("in-setup");
    let tdd = source(&s, "tdd-mcp", "0.7.2");
    let alpha = project(
        &s,
        "alpha",
        Some(&mcpctl_toml("alpha", "tdd-mcp", "^0.7.0", &tdd)),
        Some(&mcpctl_lock("tdd-mcp", "0.7.0", &tdd)),
    );
    let alpha_lock = read(&alpha.join(".mcpctl.lock"));
    // Just started: no MCP setup and no stage yet.
    add_run(
        &s,
        &alpha,
        "r-setup",
        "fix--setup",
        &alpha.join(".claude/worktrees/fix--setup"),
        &[],
    );
    let beta = project(
        &s,
        "beta",
        Some(&mcpctl_toml("beta", "tdd-mcp", "^0.7.0", &tdd)),
        Some(&mcpctl_lock("tdd-mcp", "0.7.1", &tdd)),
    );
    let newest_lock = mcpctl_lock("tdd-mcp", "0.7.2", &tdd);
    let (s, calls_file) = fake_mcpctl(s, &newest_lock, None);
    let s = Setup {
        provider: s
            .provider
            .with_mcp_setup_wait(std::time::Duration::from_millis(500)),
        ..s
    };
    let chat = create_chat(&s);
    let id = propose(&s, &chat, "propose_mcp_sync", json!({"mcp": "tdd-mcp"}));

    let (status, confirmed) = confirm(&s, &chat, &id);

    assert_eq!(status, 200, "beta was synced: {confirmed}");
    let outcome = &confirmed["proposal"]["outcome"]["projects"];
    let waited = line(outcome, "alpha");
    assert_eq!(waited["state"], "failed", "{confirmed}");
    assert_eq!(
        waited["error"],
        "run r-setup was still setting up its MCP servers; this project was not synced"
    );
    assert_eq!(line(outcome, "beta")["state"], "synced", "{confirmed}");
    assert_eq!(calls(&calls_file), vec![format!("{} sync", beta.display())]);
    assert_eq!(read(&alpha.join(".mcpctl.lock")), alpha_lock);
}

/// A second source folder of MCP `name`, apart from [`source`]'s, whose newest release is `version`.
fn other_source(s: &Setup, name: &str, version: &str) -> PathBuf {
    let path = s.base.join("other-sources").join(name);
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(
        path.join("pyproject.toml"),
        format!("[project]\nname = \"{name}\"\nversion = \"{version}\"\n"),
    )
    .unwrap();
    path
}

#[test]
fn a_confirm_refuses_a_project_whose_mcp_entry_names_another_source_than_on_the_card() {
    let s = setup("moved-source");
    let tdd = source(&s, "tdd-mcp", "0.7.2");
    let toml = mcpctl_toml("alpha", "tdd-mcp", "^0.7.0", &tdd);
    let lock = mcpctl_lock("tdd-mcp", "0.7.0", &tdd);
    let alpha = project(&s, "alpha", Some(&toml), Some(&lock));
    // Another source that offers the same release.
    let other = other_source(&s, "tdd-mcp", "0.7.2");
    let (s, calls_file) = fake_mcpctl(s, &mcpctl_lock("tdd-mcp", "0.7.2", &other), None);
    let chat = create_chat(&s);
    let id = propose(&s, &chat, "propose_mcp_sync", json!({"mcp": "tdd-mcp"}));
    // Between the card and the confirm, the manifest takes tdd-mcp from the other source.
    let moved = mcpctl_toml("alpha", "tdd-mcp", "^0.7.0", &other);
    std::fs::write(alpha.join(".mcpctl.toml"), &moved).unwrap();

    let (status, confirmed) = confirm(&s, &chat, &id);

    assert_eq!(status, 409, "no project was synced: {confirmed}");
    let refused = line(&confirmed["proposal"]["outcome"]["projects"], "alpha");
    assert_eq!(refused["state"], "failed", "{confirmed}");
    assert_eq!(
        refused["error"],
        "its .mcpctl.toml entry for tdd-mcp changed after the card was made; it was not synced"
    );
    assert!(calls(&calls_file).is_empty(), "mcpctl was not run");
    assert_eq!(read(&alpha.join(".mcpctl.lock")), lock);
    assert_eq!(read(&alpha.join(".mcpctl.toml")), moved);
}

#[test]
fn a_confirm_refuses_a_project_whose_mcp_pin_or_other_setting_changed_since_the_card() {
    // Neither edit changes the card's versions: the new pin accepts 0.7.2 as the old one did.
    let pin = |toml: &str| toml.replace("version = \"^0.7.0\"", "version = \">=0.7.0, <0.8.0\"");
    let setting = |toml: &str| format!("{toml}args = [\"--verbose\"]\n");
    let edits: [(&str, &dyn Fn(&str) -> String); 2] =
        [("changed-pin", &pin), ("changed-setting", &setting)];
    for (label, edit) in edits {
        let p = proposed(label, "touch \"$PWD/ran\"\nexit 1", |provider| provider);
        let edited = edit(&p.toml);
        assert_ne!(edited, p.toml, "{label}: the manifest is edited");
        std::fs::write(p.alpha.join(".mcpctl.toml"), &edited).unwrap();

        let (status, confirmed) = confirm(&p.s, &p.chat, &p.id);

        assert_eq!(status, 409, "{label}: {confirmed}");
        let refused = line(&confirmed["proposal"]["outcome"]["projects"], "alpha");
        assert_eq!(refused["state"], "failed", "{label}: {confirmed}");
        assert_eq!(
            refused["error"],
            "its .mcpctl.toml entry for tdd-mcp changed after the card was made; it was not synced",
            "{label}"
        );
        assert!(!p.alpha.join("ran").exists(), "{label}: mcpctl was not run");
        assert_eq!(read(&p.alpha.join(".mcpctl.lock")), p.lock, "{label}");
        assert_eq!(read(&p.alpha.join(".mcpctl.toml")), edited, "{label}");
        assert_eq!(read(&p.fix.join(".mcpctl.lock")), p.fix_lock, "{label}");
    }
}

#[test]
fn a_sync_that_locks_the_cards_version_from_another_source_puts_the_main_files_back() {
    let p = proposed("lock-source", "exit 1", |provider| provider);
    // mcpctl locks the card's version, but from a source the manifest does not name.
    let other = other_source(&p.s, "tdd-mcp", "0.7.2");
    fake_program(
        &p.s,
        &format!(
            "cat > .mcpctl.lock <<'EOF'\n{}EOF",
            mcpctl_lock("tdd-mcp", "0.7.2", &other)
        ),
    );

    assert_eq!(
        confirm_unchanged(&p),
        "mcpctl sync locked tdd-mcp from another source than its .mcpctl.toml names; both files were put back"
    );
}

#[test]
fn a_sync_whose_lock_names_the_manifests_relative_source_by_its_absolute_path_is_synced() {
    let s = setup("relative-source");
    let tdd = source(&s, "tdd-mcp", "0.7.2");
    // The manifest names the source relative to the checkout, through `..`.
    let relative = Path::new("../../sources/tdd-mcp");
    let toml = mcpctl_toml("alpha", "tdd-mcp", "^0.7.0", relative);
    let alpha = project(
        &s,
        "alpha",
        Some(&toml),
        Some(&mcpctl_lock("tdd-mcp", "0.7.0", relative)),
    );
    assert_eq!(
        alpha.join(relative).canonicalize().unwrap(),
        tdd.canonicalize().unwrap()
    );
    // mcpctl writes the same folder as its resolved absolute path.
    let newest_lock = mcpctl_lock("tdd-mcp", "0.7.2", &tdd.canonicalize().unwrap());
    let (s, _) = fake_mcpctl(s, &newest_lock, None);
    let chat = create_chat(&s);
    let id = propose(&s, &chat, "propose_mcp_sync", json!({"mcp": "tdd-mcp"}));

    let (status, confirmed) = confirm(&s, &chat, &id);

    assert_eq!(status, 200, "{confirmed}");
    let synced = line(&confirmed["proposal"]["outcome"]["projects"], "alpha");
    assert_eq!(synced["state"], "synced", "{confirmed}");
    assert_eq!(read(&alpha.join(".mcpctl.lock")), newest_lock);
    assert_eq!(read(&alpha.join(".mcpctl.toml")), toml);
}
