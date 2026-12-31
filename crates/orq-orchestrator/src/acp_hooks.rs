//! The project's hooks that check a tool call before it happens, asked about an ACP agent's actions as Claude
//! asks them: the same input on stdin, the same answers.

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// How long a hook that names no time of its own may take, as with Claude.
const HOOK_LIMIT: Duration = Duration::from_secs(600);
/// The most read of what a hook prints.
const OUTPUT_LIMIT: u64 = 1024 * 1024;

struct Hook {
    /// The tools it checks, as its settings name them.
    matcher: String,
    /// The shell command it runs; none for a hook of a kind orq cannot run.
    command: Option<String>,
    limit: Duration,
}

/// The hooks of one session.
pub(crate) struct Hooks {
    hooks: Vec<Hook>,
    cwd: PathBuf,
    env: Vec<(String, String)>,
}

impl Hooks {
    /// No hooks yet, for a session in `cwd` whose agent has the environment `env`.
    pub(crate) fn new(cwd: PathBuf, env: &[(String, String)]) -> Hooks {
        Hooks {
            hooks: Vec::new(),
            cwd,
            env: env.to_vec(),
        }
    }

    /// Adds the hooks `settings` has before a tool call.
    pub(crate) fn add(&mut self, settings: &Value) {
        let groups = settings["hooks"]["PreToolUse"].as_array();
        for group in groups.into_iter().flatten() {
            for hook in group["hooks"].as_array().into_iter().flatten() {
                let runs = hook["type"] == "command";
                let command = hook["command"].as_str().filter(|_| runs);
                self.hooks.push(Hook {
                    matcher: group["matcher"].as_str().unwrap_or("").to_string(),
                    command: command.map(str::to_string),
                    limit: hook["timeout"]
                        .as_u64()
                        .map_or(HOOK_LIMIT, Duration::from_secs),
                });
            }
        }
    }

    /// Asks every hook that checks one of `tools`, the names Claude could do the action under, each with its
    /// input: once, under the first name it checks. An error is why the action is refused.
    pub(crate) fn ask(
        &self,
        tools: &[(String, Value)],
        session: &str,
        stop: &AtomicBool,
    ) -> Result<(), String> {
        for hook in &self.hooks {
            let Some((tool, input)) = tools.iter().find(|(tool, _)| checks(&hook.matcher, tool))
            else {
                continue;
            };
            let Some(command) = &hook.command else {
                return Err(format!(
                    "a hook of the project checks {tool}, and orq cannot run a hook of its kind"
                ));
            };
            let asked = json!({
                "session_id": session,
                "transcript_path": "",
                "cwd": self.cwd,
                "permission_mode": "acceptEdits",
                "hook_event_name": "PreToolUse",
                "tool_name": tool,
                "tool_input": input,
            });
            // As with Claude, a hook that could not say anything refuses nothing.
            if let Some(said) = self.run(command, asked.to_string(), hook.limit, stop)? {
                said.decision()?;
            }
        }
        Ok(())
    }

    /// Runs one hook to its end; nothing when it did not start or ran out of time.
    fn run(
        &self,
        command: &str,
        input: String,
        limit: Duration,
        stop: &AtomicBool,
    ) -> Result<Option<Said>, String> {
        let Ok((stdin, mut to_hook)) = std::io::pipe() else {
            return Ok(None);
        };
        let mut shell = Command::new("sh");
        shell
            .args(["-c", command])
            .current_dir(&self.cwd)
            .env_clear()
            .envs(self.env.iter().map(|(name, value)| (name, value)))
            .env("CLAUDE_PROJECT_DIR", &self.cwd)
            .process_group(0)
            .stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let Ok(mut child) = crate::child_groups::spawn(&mut shell) else {
            return Ok(None);
        };
        // Closes orq's copy of the hook's end, so a hook that reads nothing does not leave the writer waiting.
        drop(shell);
        std::thread::spawn(move || {
            let _ = to_hook.write_all(input.as_bytes());
        });
        let (stdout, stderr) = child.take_output();
        let (stdout, stderr) = (stdout.map(read_all), stderr.map(read_all));
        let deadline = Instant::now() + limit;
        while !child.has_exited().unwrap_or(true) {
            if stop.load(Ordering::SeqCst) {
                return Err("the session is being ended".to_string());
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // First, as a program the hook left would hold its output open and what it said would not be read.
        child.end_group();
        let text = |from: Option<Receiver<String>>| {
            from.and_then(|from| from.recv_timeout(Duration::from_secs(1)).ok())
                .unwrap_or_default()
        };
        let (stdout, stderr) = (text(stdout), text(stderr));
        let status = child.reap().ok().and_then(|status| status.code());
        Ok(Some(Said {
            status,
            stdout,
            stderr,
        }))
    }
}

/// Reads `stream` to its end on a thread of its own.
fn read_all(stream: impl Read + Send + 'static) -> Receiver<String> {
    let (send, text) = channel();
    std::thread::spawn(move || {
        let mut read = Vec::new();
        let _ = stream.take(OUTPUT_LIMIT).read_to_end(&mut read);
        let _ = send.send(String::from_utf8_lossy(&read).into_owned());
    });
    text
}

/// What a hook answered.
struct Said {
    status: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Said {
    fn decision(&self) -> Result<(), String> {
        let why = |reason: &str| match reason.trim() {
            "" => "a hook of the project refused it".to_string(),
            reason => reason.to_string(),
        };
        if self.status == Some(2) {
            return Err(why(&self.stderr));
        }
        let answer: Value = match serde_json::from_str(self.stdout.trim()) {
            Ok(answer) if self.status == Some(0) => answer,
            _ => return Ok(()),
        };
        let text = |value: &Value| why(value.as_str().unwrap_or(""));
        let decided = &answer["hookSpecificOutput"];
        // Nobody is there to be asked.
        if matches!(decided["permissionDecision"].as_str(), Some("deny" | "ask")) {
            return Err(text(&decided["permissionDecisionReason"]));
        }
        if answer["decision"] == "block" {
            return Err(text(&answer["reason"]));
        }
        if answer["continue"] == false {
            return Err(text(&answer["stopReason"]));
        }
        // The protocol has no way to change what the agent asked for.
        if decided["updatedInput"].is_object() {
            return Err(format!(
                "a hook of the project wants it done as {} instead",
                decided["updatedInput"]
            ));
        }
        Ok(())
    }
}

/// Whether the hook matcher `matcher` checks the tool `tool`. A pattern orq cannot read checks every tool.
fn checks(matcher: &str, tool: &str) -> bool {
    matcher.is_empty()
        || matcher.split('|').any(|name| {
            let name = name.trim().replace(".*", "*");
            let plain = |c: char| c.is_ascii_alphanumeric() || "_-*".contains(c);
            !name.chars().all(plain) || crate::session_settings::glob_matches(&name, tool)
        })
}
