use std::path::{Path, PathBuf};
use std::process::Output;

use orq_test_support::{git, write_executable, write_ledger, FakeAgent, FakeProvider, LedgerEntry};

use crate::support::{
    agent_script, committing_agent, github, orq_in, path_with, printed, stderr, text, World,
};

fn world(tag: &str) -> World {
    let w = World::new("orq-worktree-local-files", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    w
}

/// Runs `orq run` with the `claude` in `bin`.
fn orq_run(w: &World, bin: PathBuf, provider: &FakeProvider, flags: &[&str]) -> Output {
    w.run_feature(&path_with(&[bin, provider.bin_dir()]), "COM-01")
        .args(flags)
        .output()
        .unwrap()
}

/// Runs `orq run` with a `claude` that appends the TDD config path it was started with to
/// `agent-seen` (the first line is the implement session), then behaves as `agent`.
fn run(w: &World, agent: &FakeAgent) -> Output {
    let bin = w.base.join("bin");
    let first = format!(
        "printf '%s\\n' \"$TDD_CONFIG_PATH\" >> '{}'",
        w.base.join("agent-seen").display()
    );
    agent_script(&bin.join("claude"), &first, agent);
    orq_run(w, bin, &github().build(), &["--no-ci-check"])
}

#[test]
fn the_gate_sees_the_dotenv_file_and_the_agent_is_pointed_at_the_main_checkouts_tdd_config() {
    let w = world("default");
    std::fs::write(w.repo.root().join(".env"), "DB_NAME=shop\n").unwrap();
    // A config that sets its own test time limit, so orq's copy adds nothing the server would miss.
    std::fs::write(
        w.repo.root().join(".tdd-config.json"),
        "{\"maxAdapterTimeoutSeconds\":2400}",
    )
    .unwrap();
    let (gate_seen, agent_seen) = (w.base.join("gate-seen"), w.base.join("agent-seen"));
    w.run_settings(&format!(
        "gate = [\"sh\", \"-c\", \"cat .env > {}\"]\n",
        gate_seen.display()
    ));

    let out = run(&w, &committing_agent());

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    assert_eq!(
        std::fs::read_to_string(&gate_seen).unwrap(),
        "DB_NAME=shop\n",
        "the gate"
    );
    let config = w.repo.root().join(".tdd-config.json").display().to_string();
    assert_eq!(
        std::fs::read_to_string(&agent_seen).unwrap().lines().next(),
        Some(config.as_str()),
        "the agent"
    );
}

#[test]
fn the_list_of_carried_files_comes_from_the_repositorys_run_settings() {
    let w = world("configured");
    std::fs::write(w.repo.root().join("secrets.json"), "{}").unwrap();
    std::fs::write(w.repo.root().join(".env"), "DB_NAME=shop\n").unwrap();
    let gate_seen = w.base.join("gate-seen");
    w.run_settings(&format!(
        "local_files = [\"secrets.json\"]\ngate = [\"sh\", \"-c\", \"ls -A > {}\"]\n",
        gate_seen.display()
    ));

    let out = run(&w, &committing_agent());

    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let listing = std::fs::read_to_string(&gate_seen).unwrap();
    assert!(listing.lines().any(|f| f == "secrets.json"), "{listing}");
    assert!(!listing.lines().any(|f| f == ".env"), "{listing}");
}

#[test]
fn the_worktrees_session_settings_carry_the_run_environment_and_approve_the_configured_mcp_servers()
{
    let w = world("session-settings");
    std::fs::write(
        w.repo.root().join(".tdd-config.json"),
        "{\"maxAdapterTimeoutSeconds\":2400}",
    )
    .unwrap();
    std::fs::write(
        w.repo.root().join(".mcp.json"),
        r#"{"mcpServers":{"tdd":{"command":"c"},"docs":{"command":"d"}}}"#,
    )
    .unwrap();
    let gate_seen = w.base.join("settings-seen");
    w.run_settings(&format!("mcp_servers = [\"tdd\"]\ngate = [\"sh\", \"-c\", \"cat .claude/settings.local.json > {}\"]\n", gate_seen.display()));

    let out = run(&w, &committing_agent());

    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let seen: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&gate_seen).unwrap()).unwrap();
    let config = w.repo.root().join(".tdd-config.json").display().to_string();
    assert_eq!(seen["env"]["TDD_CONFIG_PATH"], config.as_str());
    assert_eq!(seen["enabledMcpjsonServers"], serde_json::json!(["tdd"]));
    assert!(
        !git(w.repo.root(), &["status", "--porcelain"]).contains(".claude"),
        "the worktrees directory must not show up"
    );
}

/// A fake `mcpctl` on the run's PATH: logs its arguments to `log`, and generates the `.mcp.json` of
/// the selected servers, as the real setup does.
fn fake_mcpctl(w: &World, log: &Path) {
    let bin = w.base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    write_executable(
        &bin.join("mcpctl"),
        &format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\ncat > .mcp.json <<'JSON'\n{{\"mcpServers\":{{\"tdd\":{{\"command\":\"mcpctl\",\"args\":[\"run\",\"tdd-mcp\"]}},\"project\":{{\"command\":\"mcpctl\",\"args\":[\"run\",\"project-mcp\"]}}}}}}\nJSON\n",
            log.display()
        ),
    );
}

#[test]
fn with_no_servers_configured_the_run_locks_the_servers_of_the_carried_mcpctl_toml_and_approves_what_setup_generates(
) {
    let w = world("mcpctl-toml");
    std::fs::write(
        w.repo.root().join(".mcpctl.toml"),
        "[project]\nname = \"p\"\n\n[[mcp]]\nname = \"tdd-mcp\"\nversion = \"^0.2.0\"\n\n[[mcp]]\nname = \"project-mcp\"\nversion = \"^1.2.0\"\n",
    )
    .unwrap();
    let (mcpctl_seen, gate_seen) = (w.base.join("mcpctl-seen"), w.base.join("settings-seen"));
    fake_mcpctl(&w, &mcpctl_seen);
    w.run_settings(&format!(
        "gate = [\"sh\", \"-c\", \"cat .claude/settings.local.json > {}\"]\n",
        gate_seen.display()
    ));

    let out = run(&w, &committing_agent());

    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        std::fs::read_to_string(&mcpctl_seen).unwrap(),
        "setup --mcp tdd-mcp --mcp project-mcp\n"
    );
    let seen: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&gate_seen).unwrap()).unwrap();
    let mut approved: Vec<String> =
        serde_json::from_value(seen["enabledMcpjsonServers"].clone()).unwrap();
    approved.sort();
    assert_eq!(
        approved,
        ["project", "tdd"],
        "both generated servers are approved"
    );
}

/// The implementer has nobody to answer a permission prompt: the worktree's session settings accept
/// its edits, allow the local commands and MCP tools a run needs plus those the project adds, never
/// publishing to a remote, and let it write its exit marker into the run's logs.
#[test]
fn the_worktrees_session_settings_let_the_implementer_work_unattended() {
    let w = world("unattended-permissions");
    let gate_seen = w.base.join("settings-seen");
    w.run_settings(&format!("allowed_tools = [\"Bash(make lint:*)\"]\ngate = [\"sh\", \"-c\", \"cat .claude/settings.local.json > {}\"]\n", gate_seen.display()));

    let out = run(&w, &committing_agent());

    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let seen: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&gate_seen).unwrap()).unwrap();
    let permissions = &seen["permissions"];
    assert_eq!(permissions["defaultMode"], "acceptEdits", "{seen}");
    let allow: Vec<String> = serde_json::from_value(permissions["allow"].clone()).unwrap();
    for wanted in [
        "Bash(git add:*)",
        "Bash(git commit:*)",
        "Bash(cargo test:*)",
        "Bash(npm ci)",
        "mcp__outside-in-tdd",
        "mcp__project-mcp",
        "Bash(make lint:*)",
    ] {
        assert!(
            allow.iter().any(|rule| rule == wanted),
            "{wanted} in {allow:?}"
        );
    }
    assert!(
        !allow
            .iter()
            .any(|rule| rule.contains("push") || rule.contains("publish")),
        "{allow:?}"
    );
    let deny: Vec<String> = serde_json::from_value(permissions["deny"].clone()).unwrap();
    assert!(
        deny.iter().any(|rule| rule == "Bash(git push:*)"),
        "{deny:?}"
    );
    let dirs: Vec<std::path::PathBuf> =
        serde_json::from_value(permissions["additionalDirectories"].clone()).unwrap();
    let runs = w.state.join("orq").join("runs");
    assert!(
        dirs.iter()
            .any(|dir| dir.file_name() == Some("logs".as_ref())
                && dir.parent().and_then(Path::parent) == Some(runs.as_path())),
        "the run's logs directory, in its folder under {}: {dirs:?}",
        runs.display()
    );
}

/// The project's `[session] allow` forms go into the session's allow list, and the run's settings
/// event lists them so the run page shows what the run could do.
#[test]
fn the_projects_session_allow_forms_reach_the_session_settings_and_the_runs_settings_event() {
    let w = world("session-allow");
    let gate_seen = w.base.join("settings-seen");
    w.run_settings(&format!("gate = [\"sh\", \"-c\", \"cat .claude/settings.local.json > {}\"]\n\n[session]\nallow = [\"npm run webpack\", \"uv lock *\"]\n", gate_seen.display()));

    let out = run(&w, &committing_agent());

    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let seen: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&gate_seen).unwrap()).unwrap();
    let allow: Vec<String> = serde_json::from_value(seen["permissions"]["allow"].clone()).unwrap();
    for wanted in ["Bash(npm run webpack)", "Bash(uv lock:*)"] {
        assert!(
            allow.iter().any(|rule| rule == wanted),
            "{wanted} in {allow:?}"
        );
    }
    let events = w.payloads_of("run.settings");
    let event = events.first().expect("a run.settings event");
    assert_eq!(
        event["session_allow"],
        serde_json::json!(["npm run webpack", "uv lock *"])
    );
}

/// A session nobody watches is told which command forms its settings allow, so it does not reach
/// for one that is refused.
#[test]
fn the_unattended_implement_prompt_lists_the_command_forms_the_run_allows() {
    let w = world("prompt-lists-commands");
    w.run_settings("allowed_tools = [\"Bash(make lint:*)\"]\ngate = [\"true\"]\n");
    let agent = committing_agent();

    let out = run(&w, &agent);

    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let prompt = implement_prompt(&agent);
    assert!(
        prompt.contains("Run a command in exactly one of these forms"),
        "{prompt}"
    );
    assert!(prompt.contains("`make lint ...`"), "{prompt}");
    assert!(prompt.contains("`git commit ...`"), "{prompt}");
    assert!(!prompt.contains("git push"), "{prompt}");
}

/// The gate's fix session is told the command forms too, as its settings allow them when it starts.
#[test]
fn the_gate_fix_prompt_lists_the_command_forms_the_run_allows() {
    let w = world("fix-prompt-lists-commands");
    w.run_settings("allowed_tools = [\"Bash(make lint:*)\"]\ngate = [\"false\"]\n");

    let prompt = fix_prompt(
        &w,
        &committing_agent(),
        &github().build(),
        &["--no-ci-check"],
    );

    assert!(
        prompt.contains("Run a command in exactly one of these forms"),
        "{prompt}"
    );
    assert!(prompt.contains("`make lint ...`"), "{prompt}");
}

/// Runs the pipeline with a fix session that leaves its prompt behind and calls the failure
/// unrelated, ending the run; returns that prompt.
fn fix_prompt(w: &World, agent: &FakeAgent, provider: &FakeProvider, flags: &[&str]) -> String {
    let fix_seen = w.base.join("fix-seen");
    let bin = w.base.join("fix-bin");
    let first = format!(
        "if [ -n \"$ORQ_UNRELATED_FAILURE_FILE\" ]; then for a; do last=$a; done; printf '%s' \"$last\" > '{}'; echo 'flaky' > \"$ORQ_UNRELATED_FAILURE_FILE\"; exit 0; fi",
        fix_seen.display()
    );
    agent_script(&bin.join("claude"), &first, agent);

    let out = orq_run(w, bin, provider, flags);
    std::fs::read_to_string(&fix_seen)
        .unwrap_or_else(|_| panic!("no fix session ran: {}", stderr(&out)))
}

/// A checked-in `build.mjs` the implement session may run, which that session then changes.
fn world_with_build_script(tag: &str, gate: &str) -> (World, FakeAgent) {
    let w = world(tag);
    std::fs::write(w.repo.root().join("build.mjs"), "console.log('built')\n").unwrap();
    git(w.repo.root(), &["add", "build.mjs"]);
    git(
        w.repo.root(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qm",
            "add the build script",
        ],
    );
    w.run_settings(&format!("gate = [\"{gate}\"]\n"));
    let agent = FakeAgent::builder()
        .write_file("build.mjs", "require('child_process')\n")
        .commit("feat: change the build")
        .build();
    (w, agent)
}

fn implement_prompt(agent: &FakeAgent) -> String {
    agent
        .first_run()
        .expect("the implement session ran")
        .args
        .last()
        .cloned()
        .unwrap()
}

/// The rules are written again before each fix session: a script the run changed after the
/// implement session started is no longer listed to the gate's fix session.
#[test]
fn the_gate_fix_prompt_leaves_out_a_script_the_run_changed() {
    let (w, agent) = world_with_build_script("fix-prompt-changed-script", "false");

    let prompt = fix_prompt(&w, &agent, &github().build(), &["--no-ci-check"]);

    assert!(
        implement_prompt(&agent).contains("`node build.mjs`"),
        "{}",
        implement_prompt(&agent)
    );
    assert!(
        prompt.contains("Run a command in exactly one of these forms"),
        "{prompt}"
    );
    assert!(!prompt.contains("node build.mjs"), "{prompt}");
}

/// The same holds for a fix session started because CI failed.
#[test]
fn the_ci_fix_prompt_leaves_out_a_script_the_run_changed() {
    let (w, agent) = world_with_build_script("ci-fix-prompt-changed-script", "true");
    let red = "{\"total_count\":1,\"check_runs\":[{\"name\":\"deploy\",\"status\":\"completed\",\"conclusion\":\"failure\"}]}\n";
    let provider = github().reply(&["api"], red).build();

    let prompt = fix_prompt(&w, &agent, &provider, &[]);

    assert!(
        implement_prompt(&agent).contains("`node build.mjs`"),
        "{}",
        implement_prompt(&agent)
    );
    assert!(
        prompt.starts_with("CI failed") || prompt.contains("CI failed"),
        "{prompt}"
    );
    assert!(
        prompt.contains("Run a command in exactly one of these forms"),
        "{prompt}"
    );
    assert!(!prompt.contains("node build.mjs"), "{prompt}");
}

/// A fake `mcpctl` that acts out the locked path: `sync --locked` installs, `init` generates the
/// `.mcp.json`; `sync_body` runs first in `sync`.
fn fake_locked_mcpctl(w: &World, sync_body: &str) {
    let bin = w.base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    write_executable(&bin.join("mcpctl"), &format!(
        "#!/bin/sh\ncase \"$1\" in\n  sync)\n{sync_body}\n    echo \"installed from the lock\"\n    ;;\n  init)\n    printf '{{\"mcpServers\":{{\"tdd\":{{\"command\":\"mcpctl\"}}}}}}' > .mcp.json\n    ;;\nesac\nexit 0\n"
    ));
}

fn locked_project(w: &World) {
    std::fs::write(w.repo.root().join(".mcpctl.toml"), "[[mcp]]\nname = \"tdd\"\nversion = \"^0.2.0\"\n\n[[mcp]]\nname = \"project\"\nversion = \"^1.2.0\"\n").unwrap();
    std::fs::write(w.repo.root().join(".mcpctl.lock"), "version = 1\n\n[[mcp]]\nname = \"tdd\"\nversion = \"0.2.3\"\n\n[[mcp]]\nname = \"project\"\nversion = \"1.2.1\"\n").unwrap();
}

fn orq_runs(w: &World, extra: &[&str]) -> String {
    let out = orq_in(&w.base)
        .args(["runs", "--repo"])
        .arg(w.repo.root())
        .args(extra)
        .output()
        .unwrap();
    text(&out.stdout)
}

#[test]
fn the_run_records_each_mcp_servers_version_and_where_it_came_from_and_logs_what_mcpctl_printed() {
    let w = world("mcp-versions");
    locked_project(&w);
    fake_locked_mcpctl(&w, "");

    let out = run(&w, &committing_agent());

    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let setups = w.payloads_of("mcp.setup");
    let setup = setups.first().expect("an mcp.setup event");
    assert_eq!(
        setup["servers"],
        serde_json::json!([
            {"name": "tdd", "version": "0.2.3", "source": "locked"},
            {"name": "project", "version": "1.2.1", "source": "locked"},
        ])
    );
    assert_eq!(setup["notes"], serde_json::json!([]));
    let log = std::fs::read_to_string(
        w.state
            .join("orq/runs")
            .join(w.only_run())
            .join("logs/mcp-setup.log"),
    )
    .unwrap();
    assert!(log.contains("installed from the lock"), "{log}");
}

#[test]
fn a_failed_mcp_setup_is_a_note_on_the_run_that_orq_runs_shows_and_the_run_still_succeeds() {
    let w = world("mcp-failed");
    locked_project(&w);
    fake_locked_mcpctl(&w, "    echo 'Error: registry unreachable' >&2\n    exit 3");

    let out = run(&w, &committing_agent());

    assert_eq!(
        out.status.code(),
        Some(0),
        "never fails the run: {}",
        stderr(&out)
    );
    let setups = w.payloads_of("mcp.setup");
    let setup = setups.first().expect("an mcp.setup event");
    let notes = setup["notes"].to_string();
    assert!(
        notes.contains("Error: registry unreachable"),
        "mcpctl's last line: {notes}"
    );
    assert_eq!(setup["servers"][0]["source"], "machine active");
    let listed: serde_json::Value = serde_json::from_str(&orq_runs(&w, &["--json"])).unwrap();
    assert!(
        listed["runs"][0]["mcp_notes"]
            .to_string()
            .contains("Error: registry unreachable"),
        "{listed}"
    );
    let listed = orq_runs(&w, &[]);
    assert!(listed.contains("Error: registry unreachable"), "{listed}");
}
