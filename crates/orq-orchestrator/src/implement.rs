//! The implement-and-review stage: run the implementer harness in the run's
//! worktree and record what happened as stage events.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::acp_servers::settings_env;
use crate::acp_session::{place, resumable, start_arguments, Conversation, Streams};
use crate::agent_home::AgentHome;
use crate::store::{Event, RunStore, StoreError};

const STAGE: &str = "implement_and_review";
/// How long a session nobody is at may work before it is ended. Fixed: no setting changes it.
const SESSION_LIMIT: Duration = Duration::from_secs(4 * 60 * 60);
const SESSION_LIMIT_REASON: &str = "the session reached the 4-hour limit and was ended; its work is kept in the worktree and the run can be resumed";
/// What a harness needs to find its tools and its own configuration; the
/// rest of the caller's environment (tokens, CI variables) is not passed on.
const REQUIRED_ENV: [&str; 3] = ["PATH", "HOME", "TERM"];

/// One implementer session to run.
pub struct ImplementSession<'a> {
    pub program: &'a str,
    pub args: &'a [String],
    /// Extra variables beyond the required ones.
    pub env: &'a [(String, String)],
    pub cwd: &'a Path,
    pub session_id: Option<&'a str>,
    pub log: &'a Path,
    /// Attach to the invoking terminal instead of capturing output in the log.
    pub terminal: bool,
    /// A file the session writes as its last step: once it exists the session is closed by orq and the
    /// stage counts as finished. A file already there when the session starts is removed first.
    pub exit_marker: Option<&'a Path>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplementOutcome {
    pub success: bool,
    /// `None` when the program could not be started or was killed by a signal.
    pub exit_code: Option<i32>,
    /// What the session said went wrong, cleaned for the run's events, when it reported a problem.
    pub reported: Option<String>,
}

pub fn run_implement_stage(
    store: &RunStore,
    run_id: &str,
    session: &ImplementSession<'_>,
) -> Result<ImplementOutcome, StoreError> {
    run_session_stage(store, run_id, session, STAGE, 1)
}

/// [`run_implement_stage`] with another working-time limit, so a test need not wait for the real one.
#[doc(hidden)]
pub fn run_implement_stage_within(
    store: &RunStore,
    run_id: &str,
    session: &ImplementSession<'_>,
    limit: Duration,
) -> Result<ImplementOutcome, StoreError> {
    run_session(
        store,
        run_id,
        session,
        STAGE,
        1,
        serde_json::json!({}),
        limit,
    )
}

/// Run one harness session as `stage`, recording `stage.started` and
/// `stage.completed` / `stage.failed` events numbered `attempt`.
pub(crate) fn run_session_stage(
    store: &RunStore,
    run_id: &str,
    session: &ImplementSession<'_>,
    stage: &str,
    attempt: u32,
) -> Result<ImplementOutcome, StoreError> {
    run_session_stage_with(
        store,
        run_id,
        session,
        stage,
        attempt,
        serde_json::json!({}),
    )
}

/// [`run_session_stage`], with the fields of `fields` (an object) on every event it records.
pub(crate) fn run_session_stage_with(
    store: &RunStore,
    run_id: &str,
    session: &ImplementSession<'_>,
    stage: &str,
    attempt: u32,
    fields: serde_json::Value,
) -> Result<ImplementOutcome, StoreError> {
    run_session(
        store,
        run_id,
        session,
        stage,
        attempt,
        fields,
        SESSION_LIMIT,
    )
}

/// [`run_session_stage_with`], ending a session that has worked for `limit`. A session on a terminal
/// has a person at it and no limit.
fn run_session(
    store: &RunStore,
    run_id: &str,
    session: &ImplementSession<'_>,
    stage: &str,
    attempt: u32,
    fields: serde_json::Value,
    limit: Duration,
) -> Result<ImplementOutcome, StoreError> {
    let record = store.load(run_id)?;
    let log = open_log(session.log)?;
    let event = |kind: &str, extra: serde_json::Value| {
        let mut payload = serde_json::json!({
            "session_id": session.session_id,
            "log": session.log.to_string_lossy(),
        });
        if let (Some(map), Some(more)) = (payload.as_object_mut(), fields.as_object()) {
            map.extend(more.clone());
        }
        if let (Some(map), Some(more)) = (payload.as_object_mut(), extra.as_object()) {
            map.extend(more.clone());
        }
        Event {
            schema_version: 1,
            event_id: next_event_id(run_id),
            run_id: record.run_id.clone(),
            project_id: record.project_id.clone(),
            feature_id: record.feature_id.clone(),
            kind: kind.to_string(),
            stage: Some(stage.to_string()),
            attempt,
            occurred_at: now_rfc3339(),
            payload,
        }
    };
    let started = match log_line_count(&log) {
        Some((lines, bytes)) => serde_json::json!({ "log_line": lines, "log_offset": bytes }),
        None => serde_json::json!({}),
    };
    store.append_event(&event("stage.started", started))?;

    // A plug-in's session is held by orq itself: what its arguments order is for orq, not for the agent, and
    // nobody can be at it on a terminal.
    let mut plugin = orq_agents::plugin_session(session.args);
    let mut conversation = None;
    let held = plugin.is_some();
    let terminal = session.terminal && !held;
    let arguments = match &plugin {
        Some(order) => start_arguments(order),
        None => session.args.to_vec(),
    };
    let mut command = Command::new(session.program);
    command.args(arguments).current_dir(session.cwd).env_clear();
    for name in REQUIRED_ENV {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    if held {
        // Claude reads these from the settings by itself.
        command.envs(settings_env(session.cwd));
    }
    command.envs(session.env.iter().map(|(name, value)| (name, value)));
    // Unique to this start, so ending one session never reaches another's processes.
    let mark = next_event_id(run_id);
    command.env(SESSION_MARK, &mark);
    let mut held_at = plugin.as_ref().map(|order| {
        let given = command.get_envs().filter_map(|(name, value)| {
            let value = value?.to_string_lossy().into_owned();
            Some((name.to_string_lossy().into_owned(), value))
        });
        let env: Vec<(String, String)> = given.collect();
        place(order, session.cwd, &env, session.exit_marker)
    });
    // Kept until the session has ended.
    let mut agent_home = None;
    let mut prepared = Ok(());
    if let Some(order) = &plugin {
        command.envs(order.plugin.env.iter().copied());
        if let Some(own) = &order.plugin.own_settings {
            let mut given = command.get_envs();
            let home = given.find_map(|(name, value)| value.filter(|_| name == "HOME"));
            let home = home.map(PathBuf::from).unwrap_or_default();
            // Not in the folder of the logs, where a session may write.
            let folder = store.run_dir(run_id)?.join("agent-home");
            match AgentHome::make(folder, &home, own) {
                Ok(made) => {
                    command.env("HOME", made.path());
                    if let Some(held_at) = &mut held_at {
                        held_at.home = made.path().to_path_buf();
                    }
                    agent_home = Some(made);
                }
                Err(error) => prepared = Err(error),
            }
        }
    }
    // A session on the terminal writes nothing to its log, so orq writes there how it started and ended.
    let mut terminal_log = None;
    let mut progress_log = None;
    let mut to_agent = None;
    if held {
        let (reader, writer) = std::io::pipe()?;
        command
            .stdin(reader)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        to_agent = Some(writer);
        progress_log = Some(log);
    } else if terminal {
        command
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        terminal_log = Some(log);
    } else {
        // Stdout goes through orq, which writes each step of the session as a readable line.
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(log.try_clone()?);
        progress_log = Some(log);
    }

    // A marker left by an earlier session must not close this one; if it cannot be cleared the stage fails.
    let cleared = match session.exit_marker {
        Some(marker) => match fs::remove_file(marker) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        },
        None => Ok(()),
    };
    // A session runs in a process group of its own, so ending it ends its descendants too. On the
    // terminal it also takes the foreground, and orq takes it back afterwards.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
        if terminal {
            // SAFETY: only async-signal-safe calls (signal, isatty, tcsetpgrp, getpid) run between fork and exec.
            unsafe {
                command.pre_exec(|| {
                    if libc::isatty(0) == 1 {
                        // The new group is in the background until it takes the terminal; SIGTTOU is ignored meanwhile.
                        let old = libc::signal(libc::SIGTTOU, libc::SIG_IGN);
                        libc::tcsetpgrp(0, libc::getpid());
                        libc::signal(libc::SIGTTOU, old);
                    }
                    Ok(())
                });
            }
        }
    }
    // A session closed by orq never gets to undo what it did to the terminal, so orq does.
    #[cfg(unix)]
    let terminal_settings = terminal.then(saved_terminal_settings).flatten();
    let status = cleared
        .and(prepared)
        .and_then(|()| crate::child_groups::spawn(&mut command))
        .and_then(|mut child| {
            let progress = match (child.take_output(), progress_log.take()) {
                ((Some(stdout), Some(stderr)), Some(log)) => {
                    // orq's own copy of the pipe's other end: the agent's is the only one left open.
                    command.stdin(Stdio::null());
                    if let (Some(order), Some(place), Some(stdin)) =
                        (plugin.take(), held_at.take(), to_agent.take())
                    {
                        let streams = Streams {
                            stdin,
                            stdout,
                            stderr,
                        };
                        conversation = Some(Conversation::start(order, place, streams, log));
                    }
                    None
                }
                ((Some(stdout), None), Some(log)) => Some(spawn_progress(stdout, log)),
                _ => None,
            };
            if let Some(log) = &terminal_log {
                log_line(
                    log,
                    &format!(
                        "started {} (pid {}) in {}",
                        session.program,
                        child.id(),
                        session.cwd.display()
                    ),
                );
            }
            let limit = (!terminal).then_some(limit);
            let marker = session.exit_marker;
            let end = match &mut conversation {
                Some(conversation) => {
                    wait_for_conversation(child, conversation, marker, limit, &mark)
                }
                None => wait_for_session(child, marker, limit, &mark),
            };
            // The rest of the output is written before the log is read, and nothing after the stage ends.
            if let Some(progress) = progress {
                progress.finish();
            }
            #[cfg(unix)]
            if let Some(settings) = &terminal_settings {
                // A session that exited by itself has put its screen away and left its last words
                // on it; one orq closed, or one a signal killed, still has its screen up.
                let screen_left_up =
                    !matches!(&end, Ok(SessionEnd::Exited(status)) if status.code().is_some());
                restore_terminal(settings, screen_left_up);
            }
            end
        });
    drop(agent_home);
    let status = match status {
        Err(err) if held => Ok(SessionEnd::Stopped(resumable(&format!(
            "could not start {}: {err}",
            session.program
        )))),
        status => status,
    };
    let marker = session.exit_marker.and_then(marker_report);
    let (reported, notes, tasks) = match marker {
        Some(Marker::Problem(problem)) => (Some(problem), None, Vec::new()),
        Some(Marker::Finished { notes, tasks }) => (None, notes, tasks),
        None => (None, None, Vec::new()),
    };
    // A session that failed by its exit status has already failed, whatever its marker says.
    let finished = match &status {
        Ok(SessionEnd::Closed) => true,
        Ok(SessionEnd::Exited(status)) => status.success(),
        Ok(SessionEnd::TimedOut | SessionEnd::Stopped(_)) | Err(_) => false,
    };
    let signal = match &status {
        Ok(SessionEnd::Exited(status)) => exit_signal(status),
        _ => None,
    };
    let ended = match &status {
        Ok(SessionEnd::Closed) => {
            format!(
                "{} was closed by orq after it wrote its exit marker",
                session.program
            )
        }
        Ok(SessionEnd::Exited(status)) => match status.code() {
            Some(code) => format!("{} exited with status {code}", session.program),
            None => format!(
                "{} was stopped by {}",
                session.program,
                describe_signal(signal)
            ),
        },
        Ok(SessionEnd::TimedOut) => SESSION_LIMIT_REASON.to_string(),
        Ok(SessionEnd::Stopped(reason)) => reason.clone(),
        Err(err) => format!("could not start {}: {err}", session.program),
    };
    let ended_part_way = matches!(status, Ok(SessionEnd::TimedOut | SessionEnd::Stopped(_)));
    let (outcome, reason) = match status {
        _ if finished && reported.is_some() => (
            ImplementOutcome {
                success: false,
                exit_code: Some(0),
                reported: reported.clone(),
            },
            reported.map(|problem| format!("the session reported a problem: {problem}")),
        ),
        Ok(SessionEnd::Closed) => (
            ImplementOutcome {
                success: true,
                exit_code: Some(0),
                reported: None,
            },
            None,
        ),
        Ok(SessionEnd::Exited(status)) if status.success() => (
            ImplementOutcome {
                success: true,
                exit_code: status.code(),
                reported: None,
            },
            None,
        ),
        // How a session that failed ended is the reason it failed.
        Ok(SessionEnd::Exited(status)) => (
            ImplementOutcome {
                success: false,
                exit_code: status.code(),
                reported: None,
            },
            Some(ended.clone()),
        ),
        Ok(SessionEnd::TimedOut | SessionEnd::Stopped(_)) | Err(_) => (
            ImplementOutcome {
                success: false,
                exit_code: None,
                reported: None,
            },
            Some(ended.clone()),
        ),
    };
    if let Some(log) = &terminal_log {
        log_line(log, &ended);
        // A reason the end line does not already give, such as a problem the session reported.
        if let Some(reason) = reason.as_ref().filter(|reason| **reason != ended) {
            log_line(log, reason);
        }
    }
    let mut closing = match reason {
        None => event(
            "stage.completed",
            serde_json::json!({ "exit_code": outcome.exit_code }),
        ),
        Some(reason) => {
            let mut payload =
                serde_json::json!({ "exit_code": outcome.exit_code, "reason": reason });
            if let Some(signal) = signal {
                payload["signal"] = serde_json::json!(signal);
            }
            event("stage.failed", payload)
        }
    };
    // No field here may say "token": a value under such a name is stored as a hidden secret.
    if let Some(tokens) = conversation.and_then(|held| held.into_ended().tokens) {
        closing.payload["usage"] = serde_json::json!({
            "input": tokens.input,
            "cached_input": tokens.cached_input,
            "output": tokens.output,
        });
    }
    store.append_event(&closing)?;
    // An error, not an outcome: no caller may go on to judge the work of a session ended part-way.
    if ended_part_way {
        return Err(StoreError::SessionLimit(ended));
    }
    // Notes from a session that finished are kept for the report; a failed stage already says why.
    if let Some(notes) = notes.filter(|_| outcome.success) {
        store.append_event(&event(
            "session.notes",
            serde_json::json!({ "notes": notes }),
        ))?;
    }
    // Tasks a finished session left for a person go on with the run, to its page, review and report.
    if outcome.success && !tasks.is_empty() {
        store.append_event(&event(
            "session.tasks_for_you",
            serde_json::json!({ "tasks": tasks }),
        ))?;
    }
    Ok(outcome)
}

/// Writes one timestamped line of orq's own to a session log. The log is a record for people, so a
/// write that fails does not fail the stage.
fn log_line(mut log: &fs::File, text: &str) {
    let _ = writeln!(log, "[orq {}] {text}", now_rfc3339());
}

/// How long the stage waits, once the session has ended, for the rest of its output to be written.
const PROGRESS_DRAIN: std::time::Duration = std::time::Duration::from_secs(2);
/// How often a reader waiting for output looks whether it has been told to stop.
const PROGRESS_POLL_MS: i32 = 100;
/// The most of a summary that goes on a progress line.
const PROGRESS_SUMMARY_LIMIT: usize = 160;

/// The thread writing a session's stdout to its log.
struct Progress {
    finished: std::sync::mpsc::Receiver<()>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Progress {
    /// Waits a little for the rest of the output, then stops the reader and waits for it to have
    /// stopped, so nothing is written to the log once the stage has ended: a descendant that escaped
    /// the session's group may hold its stdout open for ever.
    fn finish(self) {
        if self.finished.recv_timeout(PROGRESS_DRAIN).is_err() {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = self.finished.recv_timeout(PROGRESS_DRAIN);
        }
    }
}

/// Writes the session's stdout to `log` on a thread of its own, one readable line per step of a
/// stream-json session.
fn spawn_progress(stdout: std::process::ChildStdout, log: fs::File) -> Progress {
    let (done, finished) = std::sync::mpsc::channel();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let told = std::sync::Arc::clone(&stop);
    std::thread::spawn(move || {
        write_progress(stdout, &log, &told);
        let _ = done.send(());
    });
    Progress { finished, stop }
}

/// Reads `output` line by line and appends what each line says to `log`, until the output ends or
/// `stop` is set. A line that is not a stream-json event is written as it is.
fn write_progress(
    mut output: std::process::ChildStdout,
    log: &fs::File,
    stop: &std::sync::atomic::AtomicBool,
) {
    let stopped = || stop.load(std::sync::atomic::Ordering::SeqCst);
    let mut tools = std::collections::HashMap::new();
    let mut pending = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    // The log is a record for people: once a write fails the output is still drained, unwritten.
    let mut writable = true;
    loop {
        if stopped() {
            return;
        }
        if !readable(&output) {
            continue;
        }
        let read = match output.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        // Only the new bytes can hold a line end: what was pending already had none.
        let mut start = 0;
        let mut from = pending.len();
        pending.extend_from_slice(&chunk[..read]);
        while let Some(at) = pending[from..].iter().position(|&byte| byte == b'\n') {
            let end = from + at + 1;
            from = end;
            if writable && !stopped() {
                writable = write_progress_line(&pending[start..end], log, &mut tools).is_ok();
            }
            start = end;
        }
        pending.drain(..start);
    }
    // A last line without a line end.
    if writable && !pending.is_empty() && !stopped() {
        let _ = write_progress_line(&pending, log, &mut tools);
    }
}

/// Writes what one line of output says to `log`.
fn write_progress_line(
    line: &[u8],
    mut log: &fs::File,
    tools: &mut std::collections::HashMap<String, String>,
) -> std::io::Result<()> {
    let text = String::from_utf8_lossy(line);
    match progress_event(text.trim_end_matches(['\n', '\r']), tools) {
        Some(lines) => log.write_all(lines.as_bytes()),
        None => log.write_all(line),
    }
}

/// Whether `output` has something to read (or has ended) within `PROGRESS_POLL_MS`, so a read
/// does not block a reader that may be told to stop.
#[cfg(unix)]
pub(crate) fn readable(output: &impl std::os::unix::io::AsRawFd) -> bool {
    let mut poll = libc::pollfd {
        fd: output.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid pollfd, for a descriptor `output` keeps open.
    unsafe { libc::poll(&mut poll, 1, PROGRESS_POLL_MS) > 0 }
}

#[cfg(not(unix))]
fn readable(_output: &std::process::ChildStdout) -> bool {
    true
}

/// The log lines for one stream-json event, or `None` when `line` is not one. `tools` maps each tool
/// call's id to its tool's name, so a result can be told apart by the tool it answers.
fn progress_event(
    line: &str,
    tools: &mut std::collections::HashMap<String, String>,
) -> Option<String> {
    let event: serde_json::Value = serde_json::from_str(line).ok()?;
    let kind = event.get("type")?.as_str()?;
    let content = || {
        event
            .pointer("/message/content")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
    };
    let clock = &now_rfc3339()[11..19];
    let mut out = String::new();
    match kind {
        "assistant" => {
            for item in content() {
                match item.get("type").and_then(serde_json::Value::as_str) {
                    Some("text") => {
                        let said = summary(item.get("text").and_then(serde_json::Value::as_str));
                        if !said.is_empty() {
                            out.push_str(&format!("{clock} said {said}\n"));
                        }
                    }
                    Some("tool_use") => {
                        let name = item
                            .get("name")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("tool");
                        if let Some(id) = item.get("id").and_then(serde_json::Value::as_str) {
                            tools.insert(id.to_string(), name.to_string());
                        }
                        let name = summary(Some(name));
                        // Redacted by key first: a value under a secret name looks like any other.
                        let input = item.get("input").map(|input| {
                            let redacted =
                                orq_core::redact::redact_bytes(input.to_string().as_bytes());
                            serde_json::from_slice(&redacted).unwrap_or(serde_json::Value::Null)
                        });
                        let about = summary(input.as_ref().and_then(tool_argument));
                        let line = format!("{clock} tool {name} {about}");
                        out.push_str(line.trim_end());
                        out.push('\n');
                    }
                    _ => {}
                }
            }
        }
        "user" => {
            for item in content() {
                if item.get("type").and_then(serde_json::Value::as_str) != Some("tool_result") {
                    continue;
                }
                let tool = item
                    .get("tool_use_id")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|id| tools.remove(id));
                let failed =
                    item.get("is_error").and_then(serde_json::Value::as_bool) == Some(true);
                let is_tests =
                    tool.is_some_and(|name| name == "run_tests" || name.ends_with("__run_tests"));
                // Most results are a successful step's output, shown nowhere: not even read.
                if !failed && !is_tests {
                    continue;
                }
                let text = result_text(item.get("content"));
                let tests = is_tests.then(|| test_counts(&text)).flatten();
                let line = match tests {
                    Some((passed, failed_tests, millis)) => {
                        let state = if failed || failed_tests > 0 {
                            "error"
                        } else {
                            "ok"
                        };
                        let took = millis
                            .map(|ms| format!(" in {:.1}s", ms as f64 / 1000.0))
                            .unwrap_or_default();
                        format!("{state} passed {passed}, failed {failed_tests}{took}")
                    }
                    None if failed => format!("error {}", summary(Some(&text))),
                    // A test run whose counts cannot be read still says how it went.
                    None => format!("ok {}", summary(Some(&text))),
                };
                out.push_str(&format!("{clock} result {}", line.trim_end()));
                out.push('\n');
            }
        }
        // The raw event first, so the session's usage can still be read from the log, then its final
        // answer as the log's last line, as a session in text mode prints it.
        "result" => {
            out.push_str(line);
            out.push('\n');
            if let Some(answer) = event.get("result").and_then(serde_json::Value::as_str) {
                out.push_str(answer);
                if !answer.ends_with('\n') {
                    out.push('\n');
                }
            }
        }
        "system" | "stream_event" | "rate_limit_event" => {}
        _ => return None,
    }
    Some(out)
}

/// What a tool call is about: its description (a command's, not the command itself), else the file
/// or search it names, else its first text argument.
pub(crate) fn tool_argument(input: &serde_json::Value) -> Option<&str> {
    const KEYS: [&str; 8] = [
        "description",
        "file_path",
        "notebook_path",
        "pattern",
        "path",
        "query",
        "url",
        "command",
    ];
    let input = input.as_object()?;
    KEYS.iter()
        .find_map(|key| input.get(*key).and_then(serde_json::Value::as_str))
        .or_else(|| input.values().find_map(serde_json::Value::as_str))
}

/// The text of a tool result, whether given as a string or as a list of text parts.
pub(crate) fn result_text(content: Option<&serde_json::Value>) -> String {
    match content {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(serde_json::Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(serde_json::Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The passed and failed counts and the duration in milliseconds of a `run_tests` result.
pub(crate) fn test_counts(text: &str) -> Option<(u64, u64, Option<u64>)> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let result = value.get("testResult").unwrap_or(&value);
    let passed = result.get("passed")?.as_u64()?;
    let failed = result.get("failed")?.as_u64()?;
    Some((
        passed,
        failed,
        result.get("durationMs").and_then(serde_json::Value::as_u64),
    ))
}

/// The first non-blank line of `text`, redacted, with control characters as spaces and cut to
/// `PROGRESS_SUMMARY_LIMIT` characters.
pub(crate) fn summary(text: Option<&str>) -> String {
    let first = text
        .unwrap_or("")
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    // Only the line shown is redacted: a tool's whole output can be large.
    orq_core::redact::redact(first)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(PROGRESS_SUMMARY_LIMIT)
        .collect()
}

/// The signal that stopped a session, when one did.
fn exit_signal(status: &std::process::ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.signal()
    }
    #[cfg(not(unix))]
    {
        let _ = status;
        None
    }
}

/// `signal 9 (SIGKILL) — often the kernel's out-of-memory killer; check dmesg`, or `a signal` when unknown.
fn describe_signal(signal: Option<i32>) -> String {
    let Some(number) = signal else {
        return "a signal".to_string();
    };
    match signal_name(number) {
        Some(name @ "SIGKILL") => {
            format!(
                "signal {number} ({name}) — often the kernel's out-of-memory killer; check dmesg"
            )
        }
        Some(name) => format!("signal {number} ({name})"),
        None => format!("signal {number}"),
    }
}

fn signal_name(number: i32) -> Option<&'static str> {
    #[cfg(unix)]
    {
        const NAMES: [(i32, &str); 15] = [
            (libc::SIGHUP, "SIGHUP"),
            (libc::SIGINT, "SIGINT"),
            (libc::SIGQUIT, "SIGQUIT"),
            (libc::SIGILL, "SIGILL"),
            (libc::SIGTRAP, "SIGTRAP"),
            (libc::SIGABRT, "SIGABRT"),
            (libc::SIGBUS, "SIGBUS"),
            (libc::SIGFPE, "SIGFPE"),
            (libc::SIGKILL, "SIGKILL"),
            (libc::SIGUSR1, "SIGUSR1"),
            (libc::SIGSEGV, "SIGSEGV"),
            (libc::SIGUSR2, "SIGUSR2"),
            (libc::SIGPIPE, "SIGPIPE"),
            (libc::SIGALRM, "SIGALRM"),
            (libc::SIGTERM, "SIGTERM"),
        ];
        NAMES
            .iter()
            .find(|(n, _)| *n == number)
            .map(|(_, name)| *name)
    }
    #[cfg(not(unix))]
    {
        let _ = number;
        None
    }
}

/// A marker is read only this far: it is a short note, and nothing limits what a session writes there.
const MARKER_READ_LIMIT: u64 = 4096;
/// The most of a report that goes into the run's events: room for a few paragraphs of what went wrong.
const MARKER_REPORT_LIMIT: usize = 2000;

/// What a session's finish marker says. The first line decides: `OK` (or nothing at all) is finished,
/// with anything after `OK` (on its line after a colon or a space, or on the lines after it) kept as
/// notes, up to a `For you:` line whose following lines are tasks left for a person (the work is still
/// done); `PROBLEM` is a failure with the text after it as the reason;
/// anything else is a failure with the whole text as the reason.
#[derive(Debug, PartialEq, Eq)]
enum Marker {
    Finished {
        notes: Option<String>,
        tasks: Vec<String>,
    },
    Problem(String),
}

impl Marker {
    #[cfg(test)]
    fn into_problem(self) -> Option<String> {
        match self {
            Marker::Problem(text) => Some(text),
            Marker::Finished { .. } => None,
        }
    }
}

/// What the session wrote into its marker, `None` when there is no marker.
fn marker_report(marker: &Path) -> Option<Marker> {
    marker_report_with(marker, || {})
}

/// `marker_report`, running `between` just before the path is opened, so a test can swap the path at
/// exactly that point.
fn marker_report_with(marker: &Path, between: impl FnOnce()) -> Option<Marker> {
    const NOT_PLAIN: &str = "its finish marker is not a plain file";
    let mut open = fs::OpenOptions::new();
    open.read(true);
    // Whatever the path is by now: a link is not followed, which would copy another file's contents
    // into the run's events, and a pipe cannot block orq.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    between();
    let file = match open.open(marker) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
        #[cfg(unix)]
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
            return Some(Marker::Problem(NOT_PLAIN.to_string()))
        }
        Err(err) => {
            return Some(Marker::Problem(format!(
                "its finish marker could not be read: {err}"
            )))
        }
    };
    match file.metadata() {
        Ok(found) if found.is_file() => {}
        Ok(_) => return Some(Marker::Problem(NOT_PLAIN.to_string())),
        Err(err) => {
            return Some(Marker::Problem(format!(
                "its finish marker could not be read: {err}"
            )))
        }
    }
    let mut bytes = Vec::new();
    if let Err(err) = file.take(MARKER_READ_LIMIT).read_to_end(&mut bytes) {
        return Some(Marker::Problem(format!(
            "its finish marker could not be read: {err}"
        )));
    }
    let redacted = orq_core::redact::redact(&String::from_utf8_lossy(&bytes));
    let text = redacted.trim_start();
    if text.is_empty() {
        // Blanks up to the read limit say nothing about what comes after them, so that is not a finish.
        return Some(if bytes.len() as u64 >= MARKER_READ_LIMIT {
            Marker::Problem(
                "its finish marker holds more than orq reads, and the part it read is blank"
                    .to_string(),
            )
        } else {
            Marker::Finished {
                notes: None,
                tasks: Vec::new(),
            }
        });
    }
    let (first, after) = text.split_once('\n').unwrap_or((text, ""));
    let first = first.trim();
    // `OK` alone, or followed by notes on the same line (after a colon or a space) or the lines after it.
    let ok_rest = first
        .strip_prefix("OK")
        .filter(|rest| rest.is_empty() || rest.starts_with([' ', ':']));
    if let Some(rest) = ok_rest {
        // Read up to the limit with no line end seen, the line may go on past it ("OK tests are failing").
        if after.is_empty() && !text.contains('\n') && bytes.len() as u64 >= MARKER_READ_LIMIT {
            return Some(Marker::Problem(
                "its finish marker holds more than orq reads, and its first line is cut"
                    .to_string(),
            ));
        }
        let (after, tasks) = split_tasks_for_you(after);
        let notes = clean(&format!("{} {after}", rest.trim_start_matches(':')));
        return Some(Marker::Finished {
            notes: (!notes.is_empty()).then_some(notes),
            tasks,
        });
    }
    // `PROBLEM` alone, or followed by the reason on the same line or the lines after it.
    let reason = first
        .strip_prefix("PROBLEM")
        .filter(|rest| rest.is_empty() || rest.starts_with([' ', ':']))
        .map(|rest| clean(&format!("{} {after}", rest.trim_start_matches(':'))));
    Some(Marker::Problem(match reason {
        Some(reason) if reason.is_empty() => {
            "it reported a problem without saying what".to_string()
        }
        Some(reason) => reason,
        None => clean(text),
    }))
}

/// The most tasks for a person one finish marker records.
const MAX_TASKS_FOR_YOU: usize = 20;

/// The lines after an `OK` first line split at a `For you:` line: the notes before it, and each task
/// after it (one per line, a leading `-` or `*` dropped, blank lines skipped). No such line, no tasks.
fn split_tasks_for_you(after: &str) -> (String, Vec<String>) {
    let mut lines = after.lines();
    let mut notes = Vec::new();
    for line in lines.by_ref() {
        let Some(first) = for_you_heading(line) else {
            notes.push(line);
            continue;
        };
        let tasks = std::iter::once(first)
            .chain(lines)
            .map(|task| clean(task.trim().trim_start_matches(['-', '*'])))
            .filter(|task| !task.is_empty())
            .take(MAX_TASKS_FOR_YOU)
            .collect();
        return (notes.join("\n"), tasks);
    }
    (notes.join("\n"), Vec::new())
}

/// What follows `For you:` on its own line (any case), `None` when `line` is not that heading.
fn for_you_heading(line: &str) -> Option<&str> {
    let line = line.trim();
    let heading = line.get(..8)?;
    heading.eq_ignore_ascii_case("for you:").then(|| &line[8..])
}

/// The tasks for a person the run's sessions left in their finish markers, each once, in the order recorded.
/// A run that took over a finished implement session from a run it resumed has that run's tasks too, in
/// their place; a resumed run whose events cannot be read adds none.
pub fn tasks_for_you(store: &RunStore, run_id: &str) -> Result<Vec<String>, StoreError> {
    Ok(left_for_later(store, run_id, &store.events(run_id)?).tasks_for_you)
}

/// What a run left for later: [`tasks_for_you`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeftForLater {
    pub tasks_for_you: Vec<String>,
}

/// [`LeftForLater`] of the run `run_id` whose `events` the caller has read already: each run it resumed is
/// read once.
pub fn left_for_later(store: &RunStore, run_id: &str, events: &[Event]) -> LeftForLater {
    let mut found = Gathered::default();
    found.add_run(store, run_id, events);
    LeftForLater {
        tasks_for_you: found.tasks.listed,
    }
}

/// Texts gathered over a run and the runs it resumed: each text once, each run read once.
#[derive(Default)]
struct Gathered {
    tasks: Listed,
    runs: std::collections::HashSet<String>,
}

/// One list's texts, each once, in the order found.
#[derive(Default)]
struct Listed {
    listed: Vec<String>,
    known: std::collections::HashSet<String>,
}

impl Listed {
    /// Adds the texts `payload` lists under `key`; anything there that is not text, or is empty, is not one.
    fn add(&mut self, payload: &serde_json::Value, key: &str) {
        let listed = payload[key].as_array().into_iter().flatten();
        for text in listed.filter_map(|text| text.as_str()) {
            if !text.is_empty() && self.known.insert(text.to_string()) {
                self.listed.push(text.to_string());
            }
        }
    }
}

impl Gathered {
    fn add_run(&mut self, store: &RunStore, run_id: &str, events: &[Event]) {
        self.runs.insert(run_id.to_string());
        for event in events {
            match event.kind.as_str() {
                "session.tasks_for_you" => self.tasks.add(&event.payload, "tasks"),
                "stage.completed" => {
                    let Some(from) = event.payload["resumed_from"].as_str() else {
                        continue;
                    };
                    if !self.runs.contains(from) {
                        let events = store.events(from).unwrap_or_default();
                        self.add_run(store, from, &events);
                    }
                }
                _ => {}
            }
        }
    }
}

/// `text` as one line of at most `MARKER_REPORT_LIMIT` characters, with control characters as spaces.
fn clean(text: &str) -> String {
    let spaced: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    spaced.trim().chars().take(MARKER_REPORT_LIMIT).collect()
}

enum SessionEnd {
    Exited(std::process::ExitStatus),
    /// The marker appeared and orq closed the session.
    Closed,
    /// The session had worked for its limit and orq ended it.
    TimedOut,
    /// A plug-in's session could not go on, for this reason.
    Stopped(String),
}

/// The most one look at a running session adds to its working time. Looks are far closer together
/// than this while the machine is awake, so a longer gap is time it was asleep, which some clocks
/// count, a virtual machine's among them.
const LONGEST_STEP: Duration = Duration::from_secs(1);

/// How long a session has been working, from the looks at it.
#[doc(hidden)]
pub struct WorkingTime {
    worked: Duration,
    last: Instant,
}

impl WorkingTime {
    pub fn since(start: Instant) -> Self {
        Self {
            worked: Duration::ZERO,
            last: start,
        }
    }

    /// The working time as of a look at `now`.
    pub fn at(&mut self, now: Instant) -> Duration {
        self.worked += now.saturating_duration_since(self.last).min(LONGEST_STEP);
        self.last = now;
        self.worked
    }
}

/// How long a session is given to end by itself once it has written its marker.
const MARKER_GRACE: std::time::Duration = std::time::Duration::from_millis(500);

/// Waits for `child`; with a marker, closes it once the marker exists and a short grace has passed.
fn wait_for_session(
    child: crate::child_groups::TrackedChild,
    marker: Option<&Path>,
    limit: Option<Duration>,
    mark: &str,
) -> std::io::Result<SessionEnd> {
    let mut seen: Option<std::time::Instant> = None;
    let mut working = WorkingTime::since(Instant::now());
    loop {
        let worked = working.at(Instant::now());
        // Looking does not reap, so the leader's id stays reserved until the group has been signalled.
        match child.has_exited() {
            Ok(false) => {}
            Ok(true) => {
                end_group(child.id());
                return child.reap().map(SessionEnd::Exited);
            }
            // Dropping the child ends the session; the terminal has to come back first.
            Err(err) => {
                end_group(child.id());
                return Err(err);
            }
        }
        if marker.is_some_and(Path::exists) {
            let since = *seen.get_or_insert_with(std::time::Instant::now);
            if since.elapsed() >= MARKER_GRACE {
                end_group(child.id());
                let _ = child.reap();
                return Ok(SessionEnd::Closed);
            }
        } else if limit.is_some_and(|limit| worked >= limit) {
            #[cfg(unix)]
            end_started(child.id(), mark);
            end_group(child.id());
            let _ = child.reap();
            return Ok(SessionEnd::TimedOut);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// How long a plug-in's agent is given to end its turn once it has written its marker: the answer that ends
/// the turn has its token counts.
const TURN_GRACE: Duration = Duration::from_secs(10);
/// How long the rest of what an agent said is read once its program has ended.
const LAST_WORDS: Duration = Duration::from_secs(2);

/// Waits for the end of a plug-in's session, then ends its agent `child` and everything it started: an agent
/// does not end by itself when its work is done.
fn wait_for_conversation(
    child: crate::child_groups::TrackedChild,
    conversation: &mut Conversation,
    marker: Option<&Path>,
    limit: Option<Duration>,
    mark: &str,
) -> std::io::Result<SessionEnd> {
    let mut seen: Option<Instant> = None;
    let mut working = WorkingTime::since(Instant::now());
    let mut timed_out = false;
    let mut gone = None;
    loop {
        let worked = working.at(Instant::now());
        if conversation.has_ended() {
            break;
        }
        if child.has_exited().unwrap_or(true) {
            // A program it left behind can hold its output open, so that no end is ever heard.
            if !conversation.finish(LAST_WORDS) && !marker.is_some_and(Path::exists) {
                gone = Some(conversation.gone());
            }
            break;
        }
        if marker.is_some_and(Path::exists) {
            if seen.get_or_insert_with(Instant::now).elapsed() >= TURN_GRACE {
                conversation.finish(Duration::ZERO);
                break;
            }
        } else if limit.is_some_and(|limit| worked >= limit) {
            conversation.finish(Duration::ZERO);
            timed_out = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    #[cfg(unix)]
    end_started(child.id(), mark);
    end_group(child.id());
    let _ = child.reap();
    Ok(match conversation.problem().or(gone) {
        _ if timed_out => SessionEnd::TimedOut,
        Some(problem) => SessionEnd::Stopped(problem),
        None => SessionEnd::Closed,
    })
}

/// Names, in a session's environment, the processes it started.
const SESSION_MARK: &str = "ORQ_SESSION_MARK";

/// Ends the processes a session started, those outside its own group too: a tool's command runs in
/// a group of its own, and a daemon has no parent left to be found by. Each is stopped as it is
/// found, so none starts another unseen, then all are killed. The leader must not have been reaped.
///
/// Not every process can be found. A detached one that started with a clean environment does not
/// carry the session's mark, and on macOS (no mark is read there) no reparented one is found. Such a
/// process keeps running, and can still write to the worktree after the session has ended.
///
/// On Linux a process outside the session's group is also left running when no pidfd can be opened
/// for it (no kernel support, a syscall filter, or no free descriptors): it is not signalled by pid.
#[cfg(unix)]
fn end_started(leader: u32, mark: &str) {
    let leader = leader as libc::pid_t;
    let mut found: Vec<libc::pid_t> = Vec::new();
    let mut held: Vec<Held> = Vec::new();
    // SAFETY: the session leads a group of its own, so its pid names that group.
    unsafe { libc::killpg(leader, libc::SIGSTOP) };
    loop {
        let new: Vec<libc::pid_t> = started_processes(leader, &found, mark)
            .into_iter()
            .filter(|pid| !found.contains(pid))
            .collect();
        let before = found.len();
        for pid in new {
            if let Some(process) = hold(pid, leader, &found, &held, mark) {
                signal(&process, libc::SIGSTOP);
                found.push(pid);
                held.push(process);
            }
        }
        if found.len() == before {
            break;
        }
    }
    for process in &held {
        signal(process, libc::SIGKILL);
    }
}

/// A discovered process, by a pidfd: it never comes to mean another process that gets the same pid.
#[cfg(target_os = "linux")]
type Held = std::os::fd::OwnedFd;

/// Takes a handle on `pid` if it is still the session's: the process that was listed may be gone and
/// its pid reused, so membership is checked again once the handle is open.
#[cfg(target_os = "linux")]
fn hold(
    pid: libc::pid_t,
    leader: libc::pid_t,
    found: &[libc::pid_t],
    held: &[Held],
    mark: &str,
) -> Option<Held> {
    use std::os::fd::{FromRawFd, RawFd};
    // SAFETY: plain system call.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return None;
    }
    // SAFETY: the call returned a new descriptor that nothing else owns.
    let process = unsafe { Held::from_raw_fd(fd as RawFd) };
    // A held parent's pid may have been reused since. It was still the parent's when the candidate's
    // parent was read if the parent has not been reaped even now, which signal 0 tells.
    let held_parent = |parent: libc::pid_t| {
        let mut parents = found.iter().zip(held);
        parents.any(|(&id, handle)| id == parent && signal(handle, 0))
    };
    let ours = carries_mark(pid, mark)
        || parent_of(pid).is_some_and(|parent| parent == leader || held_parent(parent));
    ours.then_some(process)
}

/// Whether the process was still there to take the signal.
#[cfg(target_os = "linux")]
fn signal(process: &Held, signal: libc::c_int) -> bool {
    use std::os::fd::AsRawFd;
    let no_info = std::ptr::null::<libc::siginfo_t>();
    // SAFETY: the descriptor is open, and a null siginfo asks for the one `kill` would send.
    let sent = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            process.as_raw_fd(),
            signal,
            no_info,
            0,
        )
    };
    sent == 0
}

#[cfg(target_os = "linux")]
fn carries_mark(pid: libc::pid_t, mark: &str) -> bool {
    let entry = format!("{SESSION_MARK}={mark}");
    fs::read(format!("/proc/{pid}/environ"))
        .is_ok_and(|all| all.split(|byte| *byte == 0).any(|v| v == entry.as_bytes()))
}

#[cfg(target_os = "linux")]
fn parent_of(pid: libc::pid_t) -> Option<libc::pid_t> {
    let stat = fs::read(format!("/proc/{pid}/stat")).ok()?;
    // The command name is in parentheses and may hold any byte; the state and parent follow it.
    let end = stat.iter().rposition(|byte| *byte == b')')?;
    let rest = std::str::from_utf8(&stat[end + 1..]).ok()?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// Without pidfds a discovered process is known only by its pid. A narrow window remains: one that
/// exits and is reaped before it is signalled may have its pid reused by an unrelated process.
#[cfg(all(unix, not(target_os = "linux")))]
type Held = libc::pid_t;

#[cfg(all(unix, not(target_os = "linux")))]
fn hold(pid: libc::pid_t, _: libc::pid_t, _: &[libc::pid_t], _: &[Held], _: &str) -> Option<Held> {
    Some(pid)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn signal(process: &Held, signal: libc::c_int) -> bool {
    // SAFETY: plain system call.
    unsafe { libc::kill(*process, signal) == 0 }
}

/// The children of `leader` and of those already `found`, and on Linux every process that carries
/// the session's mark.
#[cfg(unix)]
fn started_processes(leader: libc::pid_t, found: &[libc::pid_t], mark: &str) -> Vec<libc::pid_t> {
    let listed = Command::new("ps")
        .args(["-A", "-o", "pid=,ppid="])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default();
    let processes = listed.lines().filter_map(|line| {
        let mut ids = line
            .split_whitespace()
            .map(str::parse::<libc::pid_t>)
            .map_while(Result::ok);
        Some((ids.next()?, ids.next()?))
    });
    #[cfg(target_os = "linux")]
    let marked = |pid: libc::pid_t| carries_mark(pid, mark);
    #[cfg(not(target_os = "linux"))]
    let marked = {
        let _ = mark;
        |_: libc::pid_t| false
    };
    processes
        .filter(|&(pid, parent)| {
            pid != leader && (parent == leader || found.contains(&parent) || marked(pid))
        })
        .map(|(pid, _)| pid)
        .collect()
}

/// Ends every process still in the session's own group, so none outlives the stage.
fn end_group(leader: u32) {
    #[cfg(unix)]
    {
        take_back_terminal();
        // SAFETY: the session leads a group of its own, so its pid names that group.
        unsafe { libc::killpg(leader as libc::pid_t, libc::SIGKILL) };
    }
    #[cfg(not(unix))]
    let _ = leader;
}

/// Makes orq's own process group the terminal's foreground group again, when stdin is a terminal.
#[cfg(unix)]
fn take_back_terminal() {
    // SAFETY: plain libc calls on orq's own process; SIGTTOU is ignored only for the duration of the call.
    unsafe {
        if libc::isatty(0) == 1 {
            let old = libc::signal(libc::SIGTTOU, libc::SIG_IGN);
            libc::tcsetpgrp(0, libc::getpgrp());
            libc::signal(libc::SIGTTOU, old);
        }
    }
}

/// The terminal's settings, when stdin is a terminal.
#[cfg(unix)]
fn saved_terminal_settings() -> Option<libc::termios> {
    // SAFETY: an all-zero termios is valid for tcgetattr to fill in.
    let mut settings: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: `settings` is valid for the call.
    (unsafe { libc::isatty(0) == 1 && libc::tcgetattr(0, &mut settings) == 0 }).then_some(settings)
}

/// Undoes the screen modes an agent's own screen turns on: its alternate screen, a hidden cursor,
/// bracketed paste, focus and mouse reports, and its keyboard mode. Then clears the screen, so what
/// orq prints next is not drawn over what the session left.
#[cfg(unix)]
const SCREEN_RESET: &str = "\x1b[?1049l\x1b[?25h\x1b[?2004l\x1b[?1004l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[<u\x1b[H\x1b[2J";

/// Puts back settings taken by `saved_terminal_settings`: a session killed in raw mode would
/// otherwise leave Enter unable to end a line. With `reset_screen`, also resets the screen, when
/// stdout is a terminal.
#[cfg(unix)]
fn restore_terminal(settings: &libc::termios, reset_screen: bool) {
    // SAFETY: plain libc calls; SIGTTOU is ignored only for the duration of the calls.
    unsafe {
        let old = libc::signal(libc::SIGTTOU, libc::SIG_IGN);
        libc::tcsetattr(0, libc::TCSANOW, settings);
        if reset_screen && libc::isatty(1) == 1 {
            use std::io::Write;
            let mut stdout = std::io::stdout().lock();
            let _ = stdout
                .write_all(SCREEN_RESET.as_bytes())
                .and_then(|()| stdout.flush());
        }
        libc::signal(libc::SIGTTOU, old);
    }
}

/// Open a stage log for appending. Output can hold source and credentials, so
/// the file is owner-only, and a symlink is never followed: a new file is
/// created exclusively, an existing one must be a regular file and the very
/// file that was inspected.
pub(crate) fn open_log(path: &Path) -> std::io::Result<fs::File> {
    open_log_with(path, || {})
}

/// `open_log`, running `between` after the path is inspected and before it is
/// opened, so a test can swap the path at exactly that point.
fn open_log_with(path: &Path, between: impl FnOnce()) -> std::io::Result<fs::File> {
    let refuse = |what: &str| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is {what}", path.display()),
        )
    };
    let mut open = fs::OpenOptions::new();
    // Read too, so the lines already in it can be counted through the very handle that was checked.
    open.append(true).read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // No symlink is followed, and a FIFO swapped in cannot block the open.
        open.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            between();
            // `create_new` is O_EXCL: it fails rather than follow a link planted meanwhile.
            open.create_new(true).open(path)
        }
        Err(err) => Err(err),
        Ok(meta) if !meta.is_file() => Err(refuse("not a regular file")),
        #[cfg(unix)]
        Ok(meta) => {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            between();
            let file = open.open(path)?;
            let opened = file.metadata()?;
            if !opened.is_file() {
                return Err(refuse("not a regular file"));
            }
            if opened.dev() != meta.dev() || opened.ino() != meta.ino() {
                return Err(refuse("not the file that was inspected"));
            }
            // Tighten one from earlier runs through the handle, so a swapped path cannot redirect it.
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
            Ok(file)
        }
        // Without no-follow opening and handle identity checks an existing file cannot be trusted.
        #[cfg(not(unix))]
        Ok(_) => Err(refuse(
            "an existing file, which cannot be opened safely on this platform",
        )),
    }
}

/// How many lines and bytes the log open as `log` holds now, read from its start without moving its
/// offset; `None` when it cannot be read. A stage start records both, so the part of an appended log a
/// later attempt wrote can be told from an earlier one's and read from where it starts.
pub(crate) fn log_line_count(log: &fs::File) -> Option<(u64, u64)> {
    let mut buffer = [0u8; 64 * 1024];
    let mut at = 0u64;
    let mut lines = 0u64;
    loop {
        #[cfg(unix)]
        let read = std::os::unix::fs::FileExt::read_at(log, &mut buffer, at).ok()?;
        #[cfg(not(unix))]
        let read = std::os::windows::fs::FileExt::seek_read(log, &mut buffer, at).ok()?;
        if read == 0 {
            return Some((lines, at));
        }
        lines += buffer[..read].iter().filter(|&&byte| byte == b'\n').count() as u64;
        at += read as u64;
    }
}

pub(crate) fn next_event_id(run_id: &str) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        "{run_id}-{nanos}-{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

/// The current UTC time as `YYYY-MM-DDTHH:MM:SSZ`.
pub(crate) fn now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Command;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn a_log_swapped_for_a_fifo_after_inspection_is_refused_without_blocking() {
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-open-log-fifo-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let log = dir.join("stage.log");
        fs::write(&log, "old\n").unwrap();
        let (sender, receiver) = mpsc::channel();
        let path = log.clone();
        std::thread::spawn(move || {
            let swap = || {
                fs::remove_file(&path).unwrap();
                assert!(Command::new("mkfifo")
                    .arg(&path)
                    .status()
                    .unwrap()
                    .success());
            };
            let _ = sender.send(open_log_with(&path, swap).is_err());
        });

        let refused = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("open_log blocked on the FIFO");

        assert!(refused);
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-open-log-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_log_swapped_for_a_symlink_after_inspection_is_refused_and_the_target_untouched() {
        let dir = scratch("link");
        let log = dir.join("stage.log");
        let victim = dir.join("victim");
        fs::write(&log, "old\n").unwrap();
        fs::write(&victim, "precious\n").unwrap();

        let result = open_log_with(&log, || {
            fs::remove_file(&log).unwrap();
            std::os::unix::fs::symlink(&victim, &log).unwrap();
        });

        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "precious\n");
    }

    #[test]
    fn a_log_swapped_for_another_regular_file_after_inspection_is_refused() {
        let dir = scratch("other");
        let log = dir.join("stage.log");
        let other = dir.join("other");
        fs::write(&log, "old\n").unwrap();
        fs::write(&other, "other\n").unwrap();

        let result = open_log_with(&log, || {
            // Renaming over the log keeps both inodes alive, so none can be reused.
            fs::rename(&other, &log).unwrap();
        });

        assert!(result.is_err(), "a different inode than the inspected one");
    }

    #[test]
    fn a_log_planted_before_exclusive_creation_is_not_adopted() {
        let dir = scratch("planted");
        let log = dir.join("stage.log");
        let victim = dir.join("victim");
        fs::write(&victim, "precious\n").unwrap();

        let result = open_log_with(&log, || std::os::unix::fs::symlink(&victim, &log).unwrap());

        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "precious\n");
    }

    #[test]
    fn a_marker_swapped_after_it_was_inspected_is_not_followed_and_does_not_block() {
        let dir = orq_test_support::process_temp_dir()
            .join(format!("orq-marker-swap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (marker, secret) = (dir.join("done"), dir.join("secret"));
        fs::write(&secret, "the contents of another file").unwrap();

        fs::write(&marker, "").unwrap();
        let report = marker_report_with(&marker, || {
            fs::remove_file(&marker).unwrap();
            std::os::unix::fs::symlink(&secret, &marker).unwrap();
        })
        .and_then(Marker::into_problem)
        .expect("a link is a problem to report");
        assert!(!report.contains("another file"), "{report}");

        let fifo = dir.join("pipe");
        fs::write(&fifo, "").unwrap();
        let (sender, answer) = std::sync::mpsc::channel();
        let path = fifo.clone();
        std::thread::spawn(move || {
            let report = marker_report_with(&path, || {
                fs::remove_file(&path).unwrap();
                let name = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
                // Safety: plain system call on a path this test owns.
                assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
            });
            let _ = sender.send(report);
        });
        let report = answer
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the read blocked on a pipe");
        assert!(
            report.and_then(Marker::into_problem).is_some(),
            "a pipe is a problem to report"
        );
    }
}
