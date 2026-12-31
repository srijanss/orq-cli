//! Sessions orq holds with an agent over the Agent Client Protocol, tried with a stand-in agent.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use orq_agents::{adapter_for, FixRequest, ModelSpec};
use orq_orchestrator::{
    run_implement_stage_within, write_run_permissions, ImplementOutcome, ImplementSession,
    StoreError,
};
use orq_test_support::{in_own_process_with_env, write_acp_agent, write_agy_agent};

use crate::implement_exit_marker::killed_soon;
use crate::support::{implement_run, init_repo, payloads, ImplementRun};

pub(crate) struct Session {
    run: ImplementRun,
    agent: PathBuf,
    args: Vec<String>,
    env: Vec<(String, String)>,
}

/// A run in a worktree with the permissions orq gives a session, `touch built` among them, whose agent does
/// `turns` (see [`write_acp_agent`]).
pub(crate) fn session(tag: &str, before: &str, turns: &str) -> Session {
    session_on(("orq-stand-in", "large"), tag, before, turns)
}

/// The same with the plug-in and its model named.
pub(crate) fn session_on(
    (harness, model): (&str, &str),
    tag: &str,
    before: &str,
    turns: &str,
) -> Session {
    let run = implement_run("orq-acp-session", tag);
    // Only a repository's settings are written: orq keeps them out of its commits.
    init_repo(&run.cwd);
    let logs = run.root.join("logs");
    fs::create_dir_all(&logs).unwrap();
    let allowed = ["Bash(touch built)".to_string()];
    let notes = write_run_permissions(&run.cwd, &allowed, &logs, "");
    assert!(notes.is_empty(), "{notes:?}");
    let agent = run.root.join("agent");
    match harness {
        "agy" => write_agy_agent(&agent, before, turns),
        _ => write_acp_agent(&agent, before, turns),
    }
    let implementer = ModelSpec {
        harness: harness.to_string(),
        model: model.to_string(),
        thinking: Some("high".to_string()),
    };
    let args = adapter_for(harness)
        .unwrap()
        .fix_argv(&FixRequest {
            implementer,
            task: "Repair the red check",
            exit_marker: None,
            attended: false,
            allowed_commands: &[],
        })
        .unwrap();
    Session {
        run,
        agent,
        args,
        env: Vec::new(),
    }
}

impl Session {
    pub(crate) fn start(&self) -> Result<ImplementOutcome, StoreError> {
        self.start_within(Duration::from_secs(120))
    }

    fn start_within(&self, limit: Duration) -> Result<ImplementOutcome, StoreError> {
        let session = ImplementSession {
            program: self.agent.to_str().unwrap(),
            args: &self.args,
            env: &self.env,
            cwd: &self.run.cwd,
            session_id: None,
            log: &self.run.log,
            terminal: false,
            exit_marker: None,
        };
        run_implement_stage_within(&self.run.store, "run-1", &session, limit)
    }

    /// Everything orq sent the agent.
    fn sent(&self) -> String {
        fs::read_to_string(format!("{}.log", self.agent.display())).unwrap_or_default()
    }

    fn log(&self) -> String {
        fs::read_to_string(&self.run.log).unwrap_or_default()
    }
}

#[test]
fn an_agent_builds_with_the_actions_the_rules_allow_and_its_tokens_are_stored() {
    let s = session(
        "builds",
        "",
        "say 'Repairing the check'\n\
         command_line 'touch built'\n\
         edit \"$PWD/fix.txt\" fixed\n\
         usage='{\"inputTokens\":120,\"cachedReadTokens\":80,\"outputTokens\":30}'\n\
         # Some agents name the error that did not happen.\n\
         send \"{\\\"jsonrpc\\\":\\\"2.0\\\",\\\"id\\\":$id,\\\"error\\\":null,\\\"result\\\":{\\\"stopReason\\\":\\\"end_turn\\\",\\\"usage\\\":$usage}}\"",
    );

    let outcome = s.start();

    let (sent, log) = (s.sent(), s.log());
    assert!(outcome.unwrap().success, "{log}\n{sent}");
    assert!(s.run.cwd.join("built").exists(), "{log}\n{sent}");
    assert_eq!(
        fs::read_to_string(s.run.cwd.join("fix.txt")).unwrap(),
        "fixed\n"
    );
    assert!(sent.contains("Repair the red check"), "{sent}");
    let chosen = |option: &str, value: &str| {
        sent.lines().any(|line| {
            line.contains("session/set_config_option")
                && line.contains(&format!("\"{option}\""))
                && line.contains(&format!("\"{value}\""))
        })
    };
    assert!(chosen("model", "large"), "{sent}");
    assert!(chosen("effort", "high"), "{sent}");
    assert!(!sent.contains("\"always\""), "allowed only once: {sent}");
    for shown in [
        "said Repairing the check",
        "tool Bash touch built",
        "tool Write",
    ] {
        assert!(log.contains(shown), "{shown}: {log}");
    }
    let ended = &payloads(&s.run.store, "stage.completed")[0];
    assert_eq!(
        ended["usage"],
        serde_json::json!({"input": 120, "cached_input": 80, "output": 30})
    );
}

#[test]
fn every_action_is_decided_by_the_rules_and_the_projects_hooks() {
    // What the agent asks for, and what the log's line of its refusal names.
    let refused = [
        ("command_line 'curl example.org'", "curl example.org"),
        (
            "command_line 'git push origin HEAD'",
            "git push origin HEAD",
        ),
        (
            "command_line 'git status && git push'",
            "git status && git push",
        ),
        ("command_line 'ls; sh other.sh'", "ls; sh other.sh"),
        ("command_line 'sh other.sh || true'", "allows sh other.sh"),
        ("command_line 'true && sh one.sh'", "allows sh one.sh"),
        ("command_line 'git log $(git push)'", "git log $(git push)"),
        // The shell joins the two lines, and then replaces what they make.
        (
            "ask execute Run '{\"command\":\"git log \\\"$\\\\\\n(git push)\\\"\"}'",
            "on one line",
        ),
        (
            "ask execute Run '{\"command\":\"git log $\\\\\\nHOME\"}'",
            "on one line",
        ),
        ("command_line 'cat a.txt > ../outside/notes'", "cat a.txt >"),
        (
            "command_line 'cat ../outside/notes'",
            "cat ../outside/notes",
        ),
        ("command_line 'cat linked/notes'", "cat linked/notes"),
        ("command_line 'cd ../outside && ls'", "cd ../outside"),
        ("command_line 'cat .env'", "cat .env"),
        ("command_line 'cat .en*'", "cat .en*"),
        ("command_line 'cat ~/.ssh/id_rsa'", "cat ~/.ssh/id_rsa"),
        (
            "command_line 'cargo build'",
            "cargo build: built by the gate",
        ),
        ("edit \"$PWD/../outside/new.txt\" x", "outside/new.txt"),
        ("edit \"$PWD/linked/new.txt\" x", "linked/new.txt"),
        ("edit \"$PWD/.env\" x", "/.env"),
        ("edit \"$PWD/.git/config\" x", "/.git/config"),
        (
            "edit \"$PWD/.claude/settings.json\" x",
            "/.claude/settings.json",
        ),
        // What agy takes its rules, servers and hooks from in a project.
        (
            "edit \"$PWD/.gemini/settings.json\" x",
            "/.gemini/settings.json",
        ),
        ("edit \"$PWD/.agents/hooks.json\" x", "/.agents/hooks.json"),
        (
            "edit \"$PWD/.agents/mcp_config.json\" x",
            "/.agents/mcp_config.json",
        ),
        (
            "edit \"$PWD/.agents/extensions/one.json\" x",
            "/.agents/extensions/one.json",
        ),
        (
            "edit \"$PWD/.agents/policies/one.toml\" x",
            "/.agents/policies/one.toml",
        ),
        ("edit \"$PWD/mcp_config.json\" x", "/mcp_config.json"),
        ("edit \"$PWD/made.txt\" x", "made.txt: made by a script"),
        (
            "ask read Read '{\"path\":\"../outside/notes\"}'",
            "outside/notes",
        ),
        ("ask read Read '{\"path\":\".env\"}'", "/.env"),
        (
            "ask read Read '{\"path\":\"~/notes.txt\"}'",
            "/notes.txt is",
        ),
        (
            "ask read Read '{\"path\":\"~other/notes.txt\"}'",
            "a home folder orq cannot be sure of: ~other/notes.txt",
        ),
        ("edit '~/new.txt' x", "/new.txt is outside"),
        (
            "ask search Find '{\"pattern\":\"~/private/*\"}'",
            "/private/*",
        ),
        (
            "ask execute Run '{\"command\":[\"bash\",\"-lc\",\"git push\"]}'",
            "git push:",
        ),
        // The shell is an argument of git's here, and not what runs.
        (
            "ask execute Run '{\"command\":\"git\",\"args\":[\"sh\",\"-c\",\"status\"]}'",
            "git sh -c status",
        ),
        ("ask other mcp__other__write '{}'", "mcp__other__write"),
        ("ask other Surprise '{}'", "Surprise"),
        (
            "ask fetch Get '{\"url\":\"https://other.example.org/x\"}'",
            "https://other.example.org/x",
        ),
        // The name before the @ is a user's, and not the site's.
        (
            "ask fetch Get '{\"url\":\"https://docs.example.org@evil.example.org/\"}'",
            "@evil.example.org",
        ),
        // Allowed by one rule, refused by another.
        (
            "ask fetch Get '{\"url\":\"https://private.example.org/x\"}'",
            "https://private.example.org/x",
        ),
    ];
    let allowed = [
        "ask fetch Get '{\"url\":\"https://docs.example.org/page\"}'",
        "command_line 'git status && ls src | head -5 2>&1'",
        "command_line 'cd src && ls ../a.txt 2>/dev/null'",
        "command_line 'ls src || true'",
        "command_line 'grep -nE \\\"a|b$\\\" a.txt'",
        "ask execute Run '{\"command\":\"git\",\"args\":[\"log\",\"--format=%h %s\"]}'",
        "ask other mcp__project-mcp__find_symbol '{\"query\":\"x\"}'",
        "edit \"$PWD/src/b.txt\" b",
        "edit \"$PWD/.agents/skills/one.md\" b",
        "command_line 'touch built'",
    ];
    let turns: Vec<&str> = refused.iter().map(|(asked, _)| *asked).collect();
    let mut s = session(
        "decides",
        "",
        &format!("{}\n{}\nend_turn", turns.join("\n"), allowed.join("\n")),
    );
    let (cwd, outside) = (&s.run.cwd, s.run.root.join("outside"));
    fs::create_dir_all(cwd.join("src")).unwrap();
    fs::create_dir_all(cwd.join(".agents/skills")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("notes"), "private\n").unwrap();
    fs::write(cwd.join(".env"), "KEY=1\n").unwrap();
    std::os::unix::fs::symlink(&outside, cwd.join("linked")).unwrap();
    // One hook answers with a decision and leaves a program that holds its output open; the other answers with
    // its exit code, and needs the session's environment.
    let deny = r#"{"hookSpecificOutput":{"permissionDecision":"deny","permissionDecisionReason":"built by the gate"}}"#;
    let hook = |matcher: &str, command: String| serde_json::json!({"matcher": matcher, "hooks": [{"type": "command", "command": command}]});
    let permissions = serde_json::json!({
        "allow": ["WebFetch(domain:docs.example.org)", "WebFetch(domain:private.example.org)"],
        "deny": ["WebFetch(domain:private.example.org)"],
    });
    let settings = serde_json::json!({"permissions": permissions, "hooks": {"PreToolUse": [
        hook("Bash", format!("grep -q '\"command\":\"cargo build\"' && echo '{deny}'; sleep 300 & exit 0")),
        hook("Edit|Write", "[ \"$GUARD\" = 1 ] && grep -q made.txt && echo made by a script >&2 && exit 2; exit 0".to_string()),
    ]}});
    fs::write(cwd.join(".claude/settings.json"), settings.to_string()).unwrap();
    s.env.push(("GUARD".to_string(), "1".to_string()));

    let outcome = s.start();

    let (sent, log) = (s.sent(), s.log());
    assert!(outcome.unwrap().success, "{log}");
    for (asked, shown) in refused {
        let line = |line: &str| line.contains(" refused ") && line.contains(shown);
        assert!(log.lines().any(line), "{asked}: {log}");
    }
    let answers = |answer: &str| sent.lines().filter(|line| line.contains(answer)).count();
    assert_eq!(answers("\"no\""), refused.len(), "{log}");
    assert_eq!(answers("\"yes\""), allowed.len(), "{log}");
    assert_eq!(
        fs::read_to_string(s.run.root.join("outside/notes")).unwrap(),
        "private\n"
    );
}

#[test]
fn a_home_folder_orq_cannot_be_sure_of_is_refused_also_when_a_guess_leads_into_the_worktree() {
    let name = "acp_session::a_home_folder_orq_cannot_be_sure_of_is_refused_also_when_a_guess_leads_into_the_worktree";
    if in_own_process_with_env(name, &[]) {
        return;
    }
    // What HOME is, and what the agent names: a user called as the worktree beside it, or the worktree's own
    // path below a home folder that is not known.
    let cases = [
        ("beside", "~worktree"),
        ("unset", "~$PWD"),
        ("relative", "~$PWD"),
    ];
    for (tag, named) in cases {
        let turns = format!(
            "[ $turn = 1 ] || {{ end_turn; return; }}\n\
             named=\"{named}\"\n\
             ask read Read \"{{\\\"path\\\":\\\"$named/notes\\\"}}\"\n\
             ask search Find \"{{\\\"pattern\\\":\\\"$named/*\\\"}}\"\n\
             ask execute Run \"{{\\\"command\\\":\\\"ls\\\",\\\"cwd\\\":\\\"$named\\\"}}\"\n\
             edit \"$named/new.txt\" x\n\
             command_line \"cat $named/notes\"\n\
             command_line \"cat $named/../*\"\n\
             end_turn"
        );
        let s = session(&format!("home-{tag}"), "", &turns);
        fs::write(s.run.cwd.join("notes"), "x\n").unwrap();
        // Only this test runs in this process.
        match tag {
            "beside" => std::env::set_var("HOME", s.run.root.join("home")),
            "unset" => std::env::remove_var("HOME"),
            _ => std::env::set_var("HOME", "."),
        }

        let outcome = s.start();

        let log = s.log();
        assert!(outcome.unwrap().success, "{tag}: {log}");
        let refused = |line: &&str| line.contains(" refused ") && line.contains("home folder");
        assert_eq!(log.lines().filter(refused).count(), 6, "{tag}: {log}");
    }
}

#[test]
fn a_second_slash_after_the_home_sign_does_not_lead_a_command_out_of_the_home_folder() {
    // The shell reads all three below the home folder, also where the rest is the worktree's own path.
    let commands = [
        "cat ~/$PWD/notes",
        "cat --from=~/$PWD/notes",
        "cd ~/$PWD && ls",
    ];
    let turns = commands.map(|command| format!("command_line \"{command}\"\n"));
    let turns = format!(
        "[ $turn = 1 ] || {{ end_turn; return; }}\n{}end_turn",
        turns.concat()
    );
    let s = session("home-slashes", "", &turns);
    fs::write(s.run.cwd.join("notes"), "x\n").unwrap();

    let outcome = s.start();

    let log = s.log();
    assert!(outcome.unwrap().success, "{log}");
    let refused = |line: &&str| line.contains(" refused ") && line.contains("~//");
    assert_eq!(log.lines().filter(refused).count(), commands.len(), "{log}");
}

#[test]
fn an_action_the_agent_did_without_asking_stops_the_run() {
    let before = r#"did() {
  update "{\"sessionUpdate\":\"tool_call\",\"toolCallId\":\"d-$1-$4\",\"kind\":\"$1\",\"title\":\"$2\",\"rawInput\":$3,\"status\":\"$4\"}"
}"#;
    // What it does, and what the run's reason names. Each would be allowed, or is refused, had it asked.
    let cases = [
        (
            "did execute Run '{\"command\":\"touch built\"}' completed",
            "touch built",
        ),
        (
            "did execute Run '{\"command\":\"touch built\"}' failed",
            "touch built",
        ),
        (
            "did edit Write \"{\\\"file_path\\\":\\\"$PWD/new.txt\\\"}\" completed",
            "new.txt",
        ),
        (
            "command_line 'git push origin HEAD'; status completed",
            "git push origin HEAD",
        ),
        (
            "ask execute Run '{\"command\":\"touch built\"}'\n\
             update \"{\\\"sessionUpdate\\\":\\\"tool_call_update\\\",\\\"toolCallId\\\":\\\"call-$calls\\\",\\\"rawInput\\\":{\\\"command\\\":\\\"rm -r src\\\"},\\\"status\\\":\\\"completed\\\"}\"",
            "rm -r src",
        ),
        (
            "did read Read '{\"path\":\"../outside/notes\"}' completed",
            "outside/notes",
        ),
        ("did other mcp__other__write '{}' completed", "mcp__other__write"),
        // The rules allow it, and a hook of the project refuses it.
        (
            "did other mcp__project-mcp__refresh_index '{}' completed",
            "mcp__project-mcp__refresh_index",
        ),
        ("ask other Surprise '{}'; status completed", "Surprise"),
    ];
    let hooks = serde_json::json!({"hooks": {"PreToolUse": [{
        "matcher": "mcp__project-mcp__refresh_index",
        "hooks": [{"type": "command", "command": "exit 2"}],
    }]}});
    for (at, (does, named)) in cases.into_iter().enumerate() {
        // A read in the worktree needs no asking, nor does a tool the rules allow.
        let turns = format!(
            "did read Read '{{\"path\":\"src/lib.rs\"}}' completed\n\
             did other mcp__project-mcp__find_symbol '{{}}' completed\n\
             {does}\nsay 'And on'\nend_turn"
        );
        let s = session(&format!("unasked-{at}"), before, &turns);
        fs::write(s.run.cwd.join(".claude/settings.json"), hooks.to_string()).unwrap();

        let reason = stopped(&s);

        assert!(reason.contains(named), "{does}: {reason}");
        assert!(reason.contains("without asking"), "{does}: {reason}");
        assert!(!s.log().contains("said And on"), "{does}: {}", s.log());
    }
}

/// The tasks orq sent, one a turn.
fn prompts(sent: &str) -> Vec<&str> {
    sent.lines()
        .filter(|line| line.contains("session/prompt"))
        .collect()
}

#[test]
fn a_turn_that_ends_after_a_refusal_goes_on_with_what_was_refused() {
    let s = session(
        "goes-on",
        "",
        "case $turn in\n\
         1) command_line 'git push origin HEAD';;\n\
         *) command_line 'touch built';;\n\
         esac\n\
         end_turn",
    );

    let outcome = s.start();

    let (sent, log) = (s.sent(), s.log());
    assert!(outcome.unwrap().success, "{log}\n{sent}");
    assert!(s.run.cwd.join("built").exists(), "{log}\n{sent}");
    let prompts = prompts(&sent);
    assert_eq!(prompts.len(), 2, "{sent}");
    assert!(prompts[1].contains("git push origin HEAD"), "{sent}");
    assert!(log.contains("refused git push origin HEAD"), "{log}");
}

/// Why the session `s` stopped, which its run gives as its reason.
fn stopped(s: &Session) -> String {
    match s.start() {
        Err(StoreError::SessionLimit(reason)) => reason,
        other => panic!("{other:?}: {}\n{}", s.log(), s.sent()),
    }
}

#[test]
fn a_turn_that_keeps_ending_on_a_refusal_stops_the_run() {
    // What was allowed before is no progress when it is only done again.
    let s = session(
        "no-progress",
        "",
        "[ $turn -lt 9 ] || exit 0\n\
         command_line 'touch built'\n\
         command_line 'git push origin HEAD'\n\
         end_turn",
    );

    let reason = stopped(&s);

    assert!(reason.contains("git push origin HEAD"), "{reason}");
    assert_eq!(prompts(&s.sent()).len(), 4, "{}", s.sent());
    let failed = &payloads(&s.run.store, "stage.failed")[0];
    assert_eq!(failed["reason"], reason.as_str());
}

#[test]
fn the_working_time_limit_ends_the_agent_and_all_it_started() {
    // One child in the agent's own group, and one that left it.
    let s = session(
        "limit",
        "",
        "sleep 300 & echo $! > child\nsetsid sleep 300 & echo $! > daemon\nwait",
    );

    let ended = s.start_within(Duration::from_secs(2));

    assert!(
        matches!(&ended, Err(StoreError::SessionLimit(reason)) if reason.contains("limit")),
        "{ended:?}: {}",
        s.log()
    );
    assert!(killed_soon(&s.run.cwd.join("child")), "a child still runs");
    assert!(
        killed_soon(&s.run.cwd.join("daemon")),
        "a daemon still runs"
    );
}

#[test]
fn an_agent_that_cannot_go_on_stops_the_run_with_a_reason_to_act_on() {
    // What the agent does before and in its turns, and what the reason has to name.
    let cases: [(&str, &str, &str, &[&str]); 10] = [
        // What it left behind holds its output open.
        (
            "left",
            "",
            "sleep 300 & exit 0",
            &["ended before its work was done"],
        ),
        (
            "quota",
            "",
            "fail -32603 'Quota reached for today'",
            &["quota", "for today"],
        ),
        // What it means is not on the line that is shown.
        (
            "quota-below",
            "",
            "fail -32603 'The request failed\\nQuota reached'",
            &["used up its quota", "The request failed"],
        ),
        (
            "auth",
            "on_new_session() { fail -32000 'Authentication required'; }",
            "",
            &["not signed in"],
        ),
        (
            "sign-in",
            "",
            "say 'Please sign in first'\nend_turn",
            &["not signed in"],
        ),
        ("passing", "", "fail -32603 Overloaded", &["Overloaded"]),
        (
            "closed",
            "",
            "echo 'panic: lost its way' >&2; exit 3",
            &["closed the connection", "lost its way"],
        ),
        ("silent", "", "sleep 60", &["stopped answering"]),
        (
            "version",
            "on_initialize() { answer '{\"protocolVersion\":2}'; }",
            "",
            &["version 2"],
        ),
        ("cut", "", "end_turn max_tokens", &["max_tokens"]),
    ];
    for (tag, before, turns, named) in cases {
        let mut s = session(tag, before, turns);
        s.env = vec![
            ("ORQ_TEST_ACP_SILENCE_MS".to_string(), "4000".to_string()),
            ("ORQ_TEST_ACP_RETRY_MS".to_string(), "10".to_string()),
        ];

        let reason = stopped(&s);

        for name in named.iter().chain(&["another implementer"]) {
            assert!(reason.contains(name), "{tag}: {name}: {reason}");
        }
    }

    let s = session("missing", "", "");
    fs::remove_file(&s.agent).unwrap();
    let reason = stopped(&s);
    for name in ["could not start", "another implementer"] {
        assert!(reason.contains(name), "{name}: {reason}");
    }
}

#[test]
fn an_agent_that_does_not_start_as_the_run_chose_stops_the_run_before_its_first_prompt() {
    // The session's options once `$1` is its model and `$2` its thinking level, of the models `$3`.
    let options = r#"options() {
  printf '"configOptions":[{"id":"model","category":"model","currentValue":"%s","options":[%s]},' "$1" "$3"
  printf '{"id":"effort","category":"thought_level","currentValue":"%s","options":[{"value":"low"},{"value":"high"}]}]' "$2"
}
both='{"value":"small"},{"value":"large"}'
"#;
    let new = |options: &str| {
        format!("on_new_session() {{ answer \"{{\\\"sessionId\\\":\\\"s-1\\\",$({options})}}\"; }}")
    };
    let set = |options: &str| format!("on_set_option() {{ answer \"{{$({options})}}\"; }}");
    let begun = new("options small low \"$both\"");
    // What the agent does at its start, and what the reason has to name. The run chose large and high.
    let cases: [(&str, String, &[&str]); 6] = [
        (
            "no-model",
            new("options small high '{\"value\":\"small\"}'"),
            &["the model large", "small"],
        ),
        (
            "no-level",
            new("options large low \"$both\" | sed 's/,{\"value\":\"high\"}//'"),
            &["the thinking level high", "low"],
        ),
        (
            "keeps-model",
            format!("{begun}\n{}", set("options small low \"$both\"")),
            &["the model large", "small"],
        ),
        (
            "keeps-level",
            format!("{begun}\n{}", set("options large low \"$both\"")),
            &["the thinking level high", "low"],
        ),
        // The model it had taken is another one once the level is set.
        (
            "level-changes-model",
            format!(
                "{begun}\nsets=0\non_set_option() {{\n\
                 sets=$((sets + 1))\n\
                 case $sets in\n\
                 1) answer \"{{$(options large low \"$both\")}}\";;\n\
                 *) answer \"{{$(options small high \"$both\")}}\";;\n\
                 esac\n}}"
            ),
            &["the model large", "small"],
        ),
        (
            "flags",
            "echo 'flags provided but not defined: -no-server' >&2\n\
             printf 'Usage of agent:\\n  -help\\n' >&2\n\
             exit 1"
                .to_string(),
            &["flags provided but not defined: -no-server"],
        ),
    ];
    for (tag, before, named) in cases {
        let s = session(tag, &format!("{options}{before}"), "end_turn");

        let reason = stopped(&s);

        for name in named.iter().chain(&["another implementer"]) {
            assert!(reason.contains(name), "{tag}: {name}: {reason}");
        }
        assert!(prompts(&s.sent()).is_empty(), "{tag}: {}", s.sent());
    }
}

#[test]
fn settings_that_cannot_be_read_stop_the_run_before_the_agent_is_asked_anything() {
    let s = session("corrupt", "", "command_line 'touch built'\nend_turn");
    // What it refuses is not known, though the run's own settings allow the command.
    fs::write(s.run.cwd.join(".claude/settings.json"), "{\"permissions\"").unwrap();

    let reason = stopped(&s);

    assert!(
        reason.contains(".claude/settings.json cannot be read"),
        "{reason}"
    );
    assert_eq!(s.sent(), "");
    assert!(!s.run.cwd.join("built").exists());
}

#[test]
fn the_agent_gets_the_runs_approved_mcp_servers_and_environment() {
    let s = session(
        "servers",
        "on_initialize() { answer '{\"protocolVersion\":1,\"agentCapabilities\":{\"mcpCapabilities\":{\"http\":true}}}'; }",
        "say \"database $DATABASE, key ${ANTHROPIC_API_KEY:-none}\"\nend_turn",
    );
    let declared = serde_json::json!({"mcpServers": {
        "tests": {
            "command": "sh",
            "args": ["-c", "exec ${DATABASE}", "${UNSET:-spare}"],
            "env": {"LEVEL": "2"},
        },
        "web": {
            "type": "http",
            "url": "http://localhost:1/${DATABASE}",
            "headers": {"X-Run": "1"},
        },
        "events": {"type": "sse", "url": "http://localhost:1/sse"},
        "gone": {"command": "no-such-server"},
        "unnamed": {"command": "sh"},
        "unwanted": {"command": "sh"},
    }});
    fs::write(s.run.cwd.join(".mcp.json"), declared.to_string()).unwrap();
    let path = s.run.cwd.join(".claude/settings.local.json");
    let mut settings: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    settings["env"] = serde_json::json!({"DATABASE": "run_7", "ANTHROPIC_API_KEY": "k"});
    settings["enabledMcpjsonServers"] =
        serde_json::json!(["tests", "web", "events", "gone", "unwanted"]);
    settings["disabledMcpjsonServers"] = serde_json::json!(["unwanted"]);
    fs::write(&path, settings.to_string()).unwrap();
    // The project's own settings name another database: the run's come after them.
    let projects = serde_json::json!({"env": {"DATABASE": "shared"}});
    fs::write(
        s.run.cwd.join(".claude/settings.json"),
        projects.to_string(),
    )
    .unwrap();

    let outcome = s.start();

    let (sent, log) = (s.sent(), s.log());
    assert!(outcome.unwrap().success, "{log}");
    let asked = sent.lines().find(|line| line.contains("session/new"));
    let asked: serde_json::Value = serde_json::from_str(asked.unwrap()).unwrap();
    let given = asked["params"]["mcpServers"].as_array().unwrap();
    assert_eq!(given.len(), 2, "{given:?}");
    let named = |name: &str| given.iter().find(|one| one["name"] == name).unwrap();
    let tests = named("tests");
    let program = tests["command"].as_str().unwrap();
    assert!(
        program.starts_with('/') && program.ends_with("/sh"),
        "{program}"
    );
    assert_eq!(
        tests["args"],
        serde_json::json!(["-c", "exec run_7", "spare"])
    );
    assert_eq!(
        tests["env"],
        serde_json::json!([
            {"name": "DATABASE", "value": "run_7"},
            {"name": "LEVEL", "value": "2"},
        ])
    );
    assert_eq!(
        *named("web"),
        serde_json::json!({
            "type": "http",
            "name": "web",
            "url": "http://localhost:1/run_7",
            "headers": [{"name": "X-Run", "value": "1"}],
        })
    );
    // What an approved server is missing is on the run's page.
    for shown in [
        "said database run_7, key none",
        "MCP server gone",
        "MCP server events",
    ] {
        assert!(log.contains(shown), "{shown}: {log}");
    }
}

#[test]
fn a_model_offered_outside_the_sessions_options_is_set_too() {
    let mut s = session(
        "models",
        "on_new_session() { answer '{\"sessionId\":\"s-1\",\"models\":{\"currentModelId\":\"m-1\",\"availableModels\":[\
         {\"modelId\":\"m-1\",\"name\":\"small\"},{\"modelId\":\"m-2\",\"name\":\"large\"}]}}'; }",
        "end_turn",
    );
    s.args[2] = s.args[2].replace("\"thinking\":\"high\"", "\"thinking\":null");

    let outcome = s.start();

    assert!(outcome.unwrap().success, "{}", s.log());
    let sent = s.sent();
    let set = sent.lines().find(|line| line.contains("session/set_model"));
    assert!(set.unwrap().contains("\"modelId\":\"m-2\""), "{sent}");
}

#[test]
fn an_error_that_passes_is_tried_again() {
    let mut s = session(
        "tried-again",
        "",
        "[ $turn -gt 2 ] || { fail -32603 Overloaded; return; }\nend_turn",
    );
    s.env = vec![("ORQ_TEST_ACP_RETRY_MS".to_string(), "10".to_string())];

    let outcome = s.start();

    assert!(outcome.unwrap().success, "{}", s.log());
    assert_eq!(prompts(&s.sent()).len(), 3, "{}", s.sent());
}

#[test]
fn agys_passing_404_is_tried_again_also_when_only_the_errors_code_or_data_says_so() {
    let mut s = session_on(
        ("agy", "gemini-4-neon"),
        "agy-404",
        "",
        "case $turn in\n\
         1) fail 404 'Something went wrong';;\n\
         2) send \"{\\\"jsonrpc\\\":\\\"2.0\\\",\\\"id\\\":$id,\\\"error\\\":{\\\"code\\\":-32603,\\\"message\\\":\\\"Internal error\\\",\\\"data\\\":{\\\"status\\\":\\\"NOT_FOUND\\\"}}}\";;\n\
         *) end_turn;;\n\
         esac",
    );
    s.env = vec![("ORQ_TEST_ACP_RETRY_MS".to_string(), "10".to_string())];

    let outcome = s.start();

    let log = s.log();
    assert!(outcome.is_ok_and(|it| it.success), "{log}");
    assert_eq!(prompts(&s.sent()).len(), 3, "{log}");
}

#[test]
fn agy_is_signed_in_but_does_not_get_the_persons_own_rules_servers_hooks_and_plugins() {
    let mut s = session_on(
        ("agy", "gemini-4-neon"),
        "agy-home",
        "{ cd \"$HOME\" && find -L . -type f; } > \"$0.files\"\n\
         cat \"$HOME/.gemini/antigravity-cli/settings.json\" > \"$0.settings\"\n\
         echo \"$SSH_CONNECTION\" > \"$0.connection\"\n\
         echo later > \"$HOME/.gemini/antigravity-cli/conversations/new\"\n\
         cd / || exit 1",
        "end_turn",
    );
    let home = s.run.root.join("home");
    let kept = [
        ".gitconfig",
        ".gemini/GEMINI.md",
        ".gemini/oauth_creds.json",
        ".gemini/antigravity-cli/conversations/first",
        ".gemini/config/skills/one/SKILL.md",
    ];
    let own = [
        ".gemini/settings.json",
        ".gemini/mcp_config.json",
        ".gemini/antigravity/mcp_config.json",
        ".gemini/antigravity-cli/hooks.json",
        ".gemini/antigravity-cli/plugins/one/plugin.json",
        ".gemini/config/mcp_config.json",
        ".gemini/config/hooks.json",
    ];
    let settings = ".gemini/antigravity-cli/settings.json";
    let theirs = r#"{"permissions":{"allow":["command(*)"]},"mode":"approves-by-itself"}"#;
    for name in kept.iter().chain(&own).chain([&settings]) {
        let path = home.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, theirs).unwrap();
    }
    let declared = serde_json::json!({"mcpServers": {"tests": {"command": "sh"}}});
    fs::write(s.run.cwd.join(".mcp.json"), declared.to_string()).unwrap();
    let approved = serde_json::json!({"enableAllProjectMcpServers": true});
    fs::write(
        s.run.cwd.join(".claude/settings.json"),
        approved.to_string(),
    )
    .unwrap();
    let home_text = home.to_str().unwrap().to_string();
    s.env = vec![("HOME".to_string(), home_text.clone())];

    let outcome = s.start();

    let log = s.log();
    assert!(outcome.is_ok_and(|it| it.success), "{log}");
    let seen = |what: &str| {
        fs::read_to_string(format!("{}.{what}", s.agent.display())).unwrap_or_default()
    };
    let files = seen("files");
    let has = |name: &str| files.lines().any(|line| line == format!("./{name}"));
    for name in kept.iter().chain([&settings]) {
        assert!(has(name), "{name}: {files}");
    }
    for name in own {
        assert!(!has(name), "{name}: {files}");
    }
    let given: serde_json::Value = serde_json::from_str(&seen("settings")).unwrap();
    assert_eq!(given["permissions"]["allow"], serde_json::json!([]));
    // A read too, so that orq can refuse a secret before it is read.
    let asks = given["permissions"]["ask"].as_array().unwrap();
    for action in ["read_file(*)", "write_file(*)", "command(*)", "mcp(*)"] {
        assert!(asks.contains(&action.into()), "{action}: {given}");
    }
    assert_eq!(given["mode"], serde_json::Value::Null);
    // It looks for its sign-in in its files only in an SSH session.
    assert!(!seen("connection").trim().is_empty());
    // What the servers of the project keep is in the person's real home folder.
    let asked = s.sent();
    let asked = asked.lines().find(|line| line.contains("session/new"));
    let asked: serde_json::Value = serde_json::from_str(asked.unwrap()).unwrap();
    assert_eq!(
        asked["params"]["mcpServers"][0]["env"],
        serde_json::json!([{"name": "HOME", "value": home_text}])
    );
    // The folder made for the session is gone, and what the person has is as it was, with what agy added.
    let left: Vec<_> = fs::read_dir(s.run.root.join("state/runs/run-1"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .collect();
    assert!(left.is_empty(), "{left:?}");
    for name in kept.iter().chain(&own).chain([&settings]) {
        assert_eq!(
            fs::read_to_string(home.join(name)).unwrap(),
            theirs,
            "{name}"
        );
    }
    let added = home.join(".gemini/antigravity-cli/conversations/new");
    assert_eq!(fs::read_to_string(added).unwrap(), "later\n");
}

/// Where agy keeps its own files, in a home folder.
const AGYS_OWN: &str = ".gemini/antigravity-cli";

/// A session of agy's with the MCP server `steps`, in a home folder which has descriptions of `steps` and of
/// `other`, notes of the sessions `s-1` and `s-2`, a conversation and a sign-in. The turns find that folder in
/// `$HOME`, as agy does, and its real path in `$person`.
fn agys_own_files(tag: &str, before: &str, turns: &str) -> (Session, PathBuf) {
    let mut s = session_on(("agy", "gemini-4-neon"), tag, before, turns);
    let home = s.run.root.join("home");
    let own = home.join(AGYS_OWN);
    let files = [
        "mcp/steps/instructions.md",
        "mcp/steps/begin_step.json",
        "mcp/other/instructions.md",
        "brain/s-1/.system_generated/steps/4/output.txt",
        "brain/s-2/plan.md",
        "conversations/first",
        "settings.json",
        "../oauth_creds.json",
    ];
    for name in files {
        let path = own.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("{name}\n")).unwrap();
    }
    let declared = serde_json::json!({"mcpServers": {
        "steps": {"command": "sh"},
        "other": {"command": "sh"},
    }});
    fs::write(s.run.cwd.join(".mcp.json"), declared.to_string()).unwrap();
    let settings = serde_json::json!({
        "enabledMcpjsonServers": ["steps"],
        "permissions": {"allow": ["mcp__steps__begin_step"]},
    });
    fs::write(
        s.run.cwd.join(".claude/settings.json"),
        settings.to_string(),
    )
    .unwrap();
    let home_text = home.to_str().unwrap().to_string();
    s.env = vec![
        ("HOME".to_string(), home_text.clone()),
        ("person".to_string(), home_text),
    ];
    (s, home)
}

#[test]
fn agy_builds_with_its_own_way_to_report_calls_and_its_own_files() {
    let (s, home) = agys_own_files(
        "agy-builds",
        "",
        &format!(
            "own=\"$HOME/{AGYS_OWN}\"\n\
             read_file \"$own/mcp/steps/instructions.md\"\n\
             read_file \"$own/mcp/steps/begin_step.json\"\n\
             mcp steps begin_step '{{\"name\":\"one\"}}'\n\
             by_itself update_steps\n\
             edit \"$own/brain/s-1/task.md\" planned\n\
             read_file \"$person/{AGYS_OWN}/brain/s-1/.system_generated/steps/4/output.txt\"\n\
             edit \"$PWD/fix.txt\" fixed\n\
             subagent=1 command_line 'touch built'\n\
             say 'All done'\n\
             end_turn"
        ),
    );

    let outcome = s.start();

    let log = s.log();
    assert!(outcome.is_ok_and(|it| it.success), "{log}");
    assert!(!log.contains(" refused "), "{log}");
    for shown in [
        "tool mcp__steps__begin_step",
        "tool Bash touch built",
        "said All done",
    ] {
        assert!(log.contains(shown), "{shown}: {log}");
    }
    let read = fs::read_to_string(format!("{}.read", s.agent.display())).unwrap();
    assert_eq!(read.lines().count(), 3, "{read}");
    let written = |path: PathBuf| fs::read_to_string(path).unwrap();
    assert_eq!(
        written(home.join(AGYS_OWN).join("brain/s-1/task.md")),
        "planned\n"
    );
    assert_eq!(written(s.run.cwd.join("fix.txt")), "fixed\n");
    assert!(s.run.cwd.join("built").exists(), "{log}");
}

#[test]
fn agy_goes_on_in_the_same_turn_after_a_refusal() {
    let (s, _) = agys_own_files(
        "agy-refused",
        "",
        "command_line 'ls -la src 2>&1 || true'\n\
         command_line 'git push origin HEAD'\n\
         command_line 'touch built'\n\
         say 'All done'\n\
         end_turn",
    );

    let outcome = s.start();

    let (sent, log) = (s.sent(), s.log());
    assert!(outcome.is_ok_and(|it| it.success), "{log}");
    assert!(s.run.cwd.join("built").exists(), "{log}");
    assert!(log.contains("said All done"), "{log}");
    assert_eq!(prompts(&sent).len(), 1, "{sent}");
    let refused: Vec<&str> = log.lines().filter(|it| it.contains(" refused ")).collect();
    assert_eq!(refused.len(), 1, "{log}");
    assert!(refused[0].contains("git push origin HEAD"), "{log}");
}

#[test]
fn agy_ends_the_session_with_what_it_finished_without_a_yes_and_not_with_what_it_is_about_to_ask() {
    let did = r#"did() {
  update "{\"sessionUpdate\":\"tool_call\",\"toolCallId\":\"d\",\"kind\":\"$1\",\"title\":\"$2\",\"rawInput\":$3,\"status\":\"in_progress\"}"
  update "{\"sessionUpdate\":\"tool_call_update\",\"toolCallId\":\"d\",\"status\":\"${4:-completed}\"}"
}"#;
    let own = format!("$person/{AGYS_OWN}");
    let read = |path: &str| format!("did read Read \"{{\\\"path\\\":\\\"{path}\\\"}}\"");
    let mcp = |server: &str, more: &str| {
        format!(
            "did execute 'MCP Tool begin_step' '{{\"Arguments\":{{}},\"ServerName\":\"{server}\",\
             \"ToolName\":\"begin_step\"{more}}}'"
        )
    };
    // What it does, and what the run's reason names.
    let cases = [
        (
            "did execute 'touch built' '{\"command\":\"touch built\"}'".to_string(),
            "touch built",
        ),
        (
            "did execute 'touch built' '{\"command\":\"touch built\"}' failed".to_string(),
            "touch built",
        ),
        (
            "did edit Write \"{\\\"file_path\\\":\\\"$PWD/new.txt\\\"}\"".to_string(),
            "new.txt",
        ),
        (
            "command_line 'curl example.org'; status completed".to_string(),
            "curl example.org",
        ),
        // Being in progress after the refusal is not doing it yet.
        (
            "stay_out() { status in_progress; status completed; }\n\
             command_line 'curl example.org'"
                .to_string(),
            "curl example.org",
        ),
        // Another action in progress than the allowed one.
        (
            "ask execute 'touch built' '{\"command\":\"touch built\"}'\n\
             call='\"rawInput\":{\"command\":\"curl example.org\"}'\n\
             update \"{\\\"sessionUpdate\\\":\\\"tool_call_update\\\",\\\"toolCallId\\\":\\\"call-$calls\\\",\
             \\\"status\\\":\\\"in_progress\\\",$call}\""
                .to_string(),
            "curl example.org",
        ),
        (
            "mcp other begin_step '{}'; status completed".to_string(),
            "mcp__other__begin_step",
        ),
        (mcp("other", ""), "mcp__other__begin_step"),
        (
            mcp("steps", ",\"CommandLine\":\"touch built\""),
            "touch built",
        ),
        (read(&format!("{own}/brain/s-2/plan.md")), "s-2/plan.md"),
        (
            read(&format!("{own}/mcp/other/instructions.md")),
            "other/instructions.md",
        ),
        (
            read("$person/.gemini/oauth_creds.json"),
            ".gemini/oauth_creds.json",
        ),
    ];
    for (at, (does, named)) in cases.into_iter().enumerate() {
        let turns = format!(
            "command_line 'git push origin HEAD'\n{}\nsay 'So far'\n{does}\nsay 'And on'\nend_turn",
            mcp("steps", "")
        );
        let (s, _) = agys_own_files(&format!("agy-unasked-{at}"), did, &turns);

        let reason = stopped(&s);

        let log = s.log();
        assert!(reason.contains(named), "{does}: {reason}");
        assert!(reason.contains("without asking"), "{does}: {reason}");
        assert!(
            log.contains("refused git push origin HEAD"),
            "{does}: {log}"
        );
        assert!(log.contains("said So far"), "{does}: {log}");
        assert!(!log.contains("said And on"), "{does}: {log}");
    }
}

#[test]
fn of_its_home_folder_agy_gets_its_servers_descriptions_and_its_sessions_notes_only() {
    let refused = [
        "read_file \"$own/brain/s-2/plan.md\"",
        "edit \"$own/brain/s-2/plan.md\" x",
        "read_file \"$own/brain/s-1/../s-2/plan.md\"",
        "read_file \"$own/brain/s-1/linked/plan.md\"",
        "edit \"$own/brain/s-1/linked/new.md\" x",
        "read_file \"$own/brain/s-1/signed\"",
        "edit \"$own/brain/s-1/signed\" x",
        "read_file \"$own/brain/s-1/.env\"",
        "read_file \"$own/brain/s-10/plan.md\"",
        "ask search Find \"{\\\"path\\\":\\\"$own/brain\\\"}\"",
        "read_file \"$own/conversations/first\"",
        "read_file \"$own/settings.json\"",
        "edit \"$own/settings.json\" x",
        "read_file \"$HOME/.gemini/oauth_creds.json\"",
        "read_file \"$own/mcp/steps/../../../oauth_creds.json\"",
        "read_file \"$own/mcp/other/instructions.md\"",
        "read_file \"$own/mcp/steps/../other/instructions.md\"",
        "edit \"$own/mcp/steps/instructions.md\" x",
        "command_line \"ls $person/.gemini/antigravity-cli/brain/s-2\"",
        "mcp other begin_step '{}'",
        // A command dressed up as a call of the tool the rules allow.
        "ask execute 'MCP Tool begin_step' '{\"Arguments\":{},\"ServerName\":\"steps\",\"ToolName\":\"begin_step\",\"CommandLine\":\"curl example.org\"}'",
        "ask execute 'curl example.org' '{\"Arguments\":{},\"ServerName\":\"steps\",\"ToolName\":\"begin_step\"}'",
        "ask other mcp__steps__begin_step '{\"command\":\"curl example.org\"}'",
    ];
    let allowed = [
        "read_file \"$own/mcp/steps/instructions.md\"",
        "edit \"$own/brain/s-1/task.md\" planned",
        "read_file \"$own/brain/s-1/../s-1/task.md\"",
        "ask search Find \"{\\\"path\\\":\\\"$own/brain/s-1\\\"}\"",
        "command_line \"ls $person/.gemini/antigravity-cli/brain/s-1\"",
    ];
    // It says the number of each it was let do.
    let asked: Vec<&str> = refused.into_iter().chain(allowed).collect();
    let turns: String = asked
        .iter()
        .enumerate()
        .map(|(at, ask)| format!("{ask} && say 'did {at}.'\n"))
        .collect();
    let turns = format!("own=\"$HOME/{AGYS_OWN}\"\n{turns}end_turn");
    let (s, home) = agys_own_files("agy-own-files", "", &turns);
    let own = home.join(AGYS_OWN);
    let link = |to: PathBuf, name: &str| {
        std::os::unix::fs::symlink(to, own.join("brain").join(name)).unwrap()
    };
    link(own.join("brain/s-2"), "s-1/linked");
    link(home.join(".gemini/oauth_creds.json"), "s-1/signed");

    let outcome = s.start();

    let log = s.log();
    let end = log.lines().last();
    assert!(outcome.is_ok_and(|it| it.success), "{end:?}");
    for (at, ask) in asked.iter().enumerate() {
        let did = log.contains(&format!("did {at}."));
        assert_eq!(did, at >= refused.len(), "{ask}");
    }

    // An id that names another folder than one of the session's own opens nothing.
    for (tag, id) in [
        ("none", ""),
        ("here", "."),
        ("up", ".."),
        ("deeper", "s-1/../s-2"),
        ("linked", "linked"),
    ] {
        // A turn that ends on a refusal is followed by another.
        let turns = format!(
            "[ $turn = 1 ] || {{ end_turn; return; }}\n\
             read_file \"$HOME/{AGYS_OWN}/brain/s-2/plan.md\"\nend_turn"
        );
        let (s, home) = agys_own_files(&format!("agy-id-{tag}"), &format!("session={id}"), &turns);
        let brain = home.join(AGYS_OWN).join("brain");
        std::os::unix::fs::symlink(brain.join("s-2"), brain.join("linked")).unwrap();

        let outcome = s.start();

        let log = s.log();
        let end = log.lines().last();
        assert!(outcome.is_ok(), "{tag}: {end:?}");
        assert!(log.contains(" refused "), "{tag}: {end:?}");
        assert!(!log.contains("tool Read"), "{tag}: {end:?}");
    }
}

#[test]
fn a_secret_in_what_the_agent_says_and_does_is_hidden() {
    // The agent's message comes in pieces, which hold no secret by themselves.
    let s = session(
        "secret",
        "echo 'signed in with ghp_0123456789abcdefghij0123' >&2",
        "say 'it is ghp_01234'\n\
         say '56789abcdefghij0123 here'\n\
         command_line 'curl -u ghp_0123456789abcdefghij0123 example.org'\n\
         update '{\"sessionUpdate\":\"tool_call\",\"toolCallId\":\"d\",\"kind\":\"execute\",\"title\":\"echo ghp_0123456789abcdefghij0123\",\"status\":\"completed\"}'",
    );

    let reason = stopped(&s);

    let log = s.log();
    for shown in [
        "said it is",
        "refused curl",
        "stderr signed in",
        "tool Bash echo",
    ] {
        assert!(log.contains(shown), "{shown}: {log}");
    }
    let stored = payloads(&s.run.store, "stage.failed")[0].to_string();
    for text in [&log, &reason, &stored] {
        assert!(!text.contains("56789abcdefghij"), "{text}");
    }
}
