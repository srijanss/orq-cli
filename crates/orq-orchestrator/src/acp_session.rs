//! A session orq holds with a plug-in's agent over the Agent Client Protocol: JSON-RPC, one message a line, on
//! the agent's stdin and stdout. orq sends the task, answers every permission the agent asks for from the
//! run's rules, and writes what happens to the session's log.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, ChildStdout};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use orq_agents::{AgentFailure, PluginSession, TokenCounts};
use serde_json::{json, Value};

use crate::acp_rules::{action_of, Action, Rules};
use crate::acp_servers::Servers;
use crate::implement::{now_rfc3339, result_text, summary, test_counts, tool_argument};

/// The version of the protocol orq speaks.
const PROTOCOL_VERSION: u64 = 1;
/// How long the agent may take over each step before its first turn.
const START_WAIT: Duration = Duration::from_secs(120);
/// How long nothing may be heard from the agent in a turn: longer than the longest test run it waits for.
const SILENCE: Duration = Duration::from_secs(45 * 60);
/// How long to wait before a request that met a passing error is sent again, and how often that is done.
const RETRY_WAIT: Duration = Duration::from_secs(30);
const RETRIES: u32 = 3;
/// How long the last lines on a closed agent's stderr are waited for.
const LAST_COMPLAINT: Duration = Duration::from_millis(500);
/// How many of an agent's first lines its reason names when it ends without an answer.
const FIRST_WORDS: usize = 3;
/// The error code of an agent nobody is signed in to.
const AUTH_REQUIRED: i64 = -32000;
/// How many turns in a row may end on a refusal without the work getting further.
const STUCK_TURNS: u32 = 3;
/// How often a wait looks whether the session is being ended.
const TICK: Duration = Duration::from_millis(100);
/// The longest line read from the agent; a file's whole text can be in one.
const LINE_LIMIT: usize = 64 * 1024 * 1024;

/// The three streams of a started agent.
pub(crate) struct Streams {
    pub(crate) stdin: std::io::PipeWriter,
    pub(crate) stdout: ChildStdout,
    pub(crate) stderr: ChildStderr,
}

/// Where a session is held and what its agent was given.
pub(crate) struct Place {
    pub(crate) cwd: PathBuf,
    /// The file the agent was told to write once its work is done.
    pub(crate) marker: Option<PathBuf>,
    /// The agent's home folder.
    pub(crate) home: PathBuf,
    /// What the agent may do, or why that is not known.
    rules: Result<Rules, String>,
    servers: Servers,
    waits: Waits,
}

/// How long the session waits for its agent.
struct Waits {
    start: Duration,
    silence: Duration,
    retry: Duration,
}

impl Waits {
    /// orq's own waits, or the shorter ones a test gives its session.
    fn of(env: &[(String, String)]) -> Waits {
        let wait = |name: &str, default: Duration| {
            let given = env.iter().find(|(known, _)| known == name);
            given
                .and_then(|(_, millis)| millis.parse().ok())
                .map_or(default, |millis| default.min(Duration::from_millis(millis)))
        };
        Waits {
            start: wait("ORQ_TEST_ACP_SILENCE_MS", START_WAIT),
            silence: wait("ORQ_TEST_ACP_SILENCE_MS", SILENCE),
            retry: wait("ORQ_TEST_ACP_RETRY_MS", RETRY_WAIT),
        }
    }
}

/// What came of a session.
#[derive(Debug, Default)]
pub(crate) struct Ended {
    /// Why it could not finish its work, for a person.
    pub(crate) problem: Option<String>,
    pub(crate) tokens: Option<TokenCounts>,
}

/// The thread that holds the session.
pub(crate) struct Conversation {
    agent: &'static str,
    result: Receiver<Ended>,
    stop: Arc<AtomicBool>,
    ended: Option<Ended>,
}

impl Conversation {
    pub(crate) fn start(
        order: PluginSession,
        place: Place,
        streams: Streams,
        log: File,
    ) -> Conversation {
        let agent = order.plugin.name;
        let stop = Arc::new(AtomicBool::new(false));
        let (done, result) = channel();
        let told = Arc::clone(&stop);
        std::thread::spawn(move || {
            let (heard, from_agent) = channel();
            read_lines(streams.stdout, Heard::Message, &heard, &told);
            read_lines(streams.stderr, Heard::Complaint, &heard, &told);
            // The readers hold the only senders: once both have ended, nothing more is waited for.
            drop(heard);
            let to_agent = write_lines(streams.stdin);
            let talk = Talk {
                order,
                place,
                to_agent,
                from_agent,
                log,
                stop: told,
                last_id: 0,
                session: String::new(),
                choices: Vec::new(),
                chosen: Vec::new(),
                calls: HashMap::new(),
                refused: Vec::new(),
                refused_last: false,
                done: HashSet::new(),
                progressed: false,
                saying: String::new(),
                complaint: String::new(),
                answered: false,
                first_words: Vec::new(),
                tokens: None,
            };
            let _ = done.send(talk.hold());
        });
        Conversation {
            agent,
            result,
            stop,
            ended: None,
        }
    }

    /// Whether the session has come to its end.
    pub(crate) fn has_ended(&mut self) -> bool {
        if self.ended.is_none() {
            self.ended = self.result.try_recv().ok();
        }
        self.ended.is_some()
    }

    /// Gives the session `patience` to end by itself, then ends it. Nothing is written to its log afterwards.
    /// Whether it ended by itself.
    pub(crate) fn finish(&mut self, patience: Duration) -> bool {
        if self.has_ended() {
            return true;
        }
        self.ended = self.result.recv_timeout(patience).ok();
        if self.ended.is_some() {
            return true;
        }
        self.stop.store(true, Ordering::SeqCst);
        self.ended = self.result.recv_timeout(Duration::from_secs(5)).ok();
        false
    }

    /// Why a session is over whose agent's program ended before its work did.
    pub(crate) fn gone(&self) -> String {
        resumable(&format!("{} ended before its work was done", self.agent))
    }

    /// Why the ended session could not finish its work.
    pub(crate) fn problem(&self) -> Option<String> {
        self.ended.as_ref()?.problem.clone()
    }

    pub(crate) fn into_ended(self) -> Ended {
        self.ended.unwrap_or_default()
    }
}

/// What a reader of the agent's streams passes on.
enum Heard {
    Message(String),
    /// A line on its stderr.
    Complaint(String),
    /// The agent closed its stdout.
    Closed,
}

/// Passes on each line of `stream` as `heard` makes it, on a thread that ends with the stream or once `stop`
/// is set: a program the agent started may hold the stream open for ever.
fn read_lines<R>(
    mut stream: R,
    heard: fn(String) -> Heard,
    to: &Sender<Heard>,
    stop: &Arc<AtomicBool>,
) where
    R: Read + AsRawFd + Send + 'static,
{
    let (to, stop) = (to.clone(), Arc::clone(stop));
    std::thread::spawn(move || {
        let mut pending: Vec<u8> = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        while !stop.load(Ordering::SeqCst) {
            if !crate::implement::readable(&stream) {
                continue;
            }
            let read = match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => read,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            // Only the new bytes can hold a line end.
            let mut from = pending.len();
            let mut start = 0;
            pending.extend_from_slice(&chunk[..read]);
            while let Some(at) = pending[from..].iter().position(|&byte| byte == b'\n') {
                let end = from + at;
                let line = String::from_utf8_lossy(&pending[start..end]).into_owned();
                if to.send(heard(line)).is_err() {
                    return;
                }
                start = end + 1;
                from = start;
            }
            pending.drain(..start);
            if pending.len() > LINE_LIMIT {
                break;
            }
        }
        if matches!(heard(String::new()), Heard::Message(_)) {
            let _ = to.send(Heard::Closed);
        }
    });
}

/// Writes each line sent to it on a thread of its own, so an agent that reads nothing never blocks orq.
fn write_lines(mut stdin: std::io::PipeWriter) -> Sender<String> {
    let (send, lines) = channel::<String>();
    std::thread::spawn(move || {
        for line in lines {
            if stdin.write_all(line.as_bytes()).is_err() {
                return;
            }
        }
    });
    send
}

/// Why the session goes no further.
enum Stop {
    /// orq is ending it.
    Told,
    Problem(String),
}

/// What is known of one of the agent's tool calls.
#[derive(Default)]
struct Call {
    /// Everything the agent has said about it, the latest value of each field.
    fields: Value,
    /// What orq allowed it to do.
    allowed: Option<Action>,
    refused: bool,
    shown: bool,
}

impl Call {
    fn finished(&self) -> bool {
        matches!(self.fields["status"].as_str(), Some("completed" | "failed"))
    }
}

struct Talk {
    order: PluginSession,
    place: Place,
    to_agent: Sender<String>,
    from_agent: Receiver<Heard>,
    log: File,
    stop: Arc<AtomicBool>,
    last_id: u64,
    session: String,
    /// The session's options the agent offers, its model among them.
    choices: Vec<Value>,
    /// The values the session was given, each with its option's category.
    chosen: Vec<(&'static str, String)>,
    calls: HashMap<String, Call>,
    /// What was refused in this turn, each with why.
    refused: Vec<String>,
    /// Whether the last action asked for was refused.
    refused_last: bool,
    /// Every action allowed in the session, by its hash.
    done: HashSet<u64>,
    /// Whether this turn did something allowed that no turn had done.
    progressed: bool,
    /// The agent's message so far: it comes in pieces.
    saying: String,
    /// The last line the agent wrote on its stderr.
    complaint: String,
    /// Whether the agent has answered a request.
    answered: bool,
    /// The first lines the agent printed before it answered one: an agent that refuses its arguments says so
    /// first, and may show its usage after it.
    first_words: Vec<String>,
    tokens: Option<TokenCounts>,
}

impl Talk {
    fn hold(mut self) -> Ended {
        let result = self.converse();
        self.said();
        let problem = match result {
            Ok(()) | Err(Stop::Told) => None,
            Err(Stop::Problem(problem)) => {
                let problem = orq_core::redact::redact(&problem);
                self.write(&format!("stopped {}", summary(Some(&problem))));
                Some(problem)
            }
        };
        Ended {
            problem,
            tokens: self.tokens,
        }
    }

    fn converse(&mut self) -> Result<(), Stop> {
        if let Err(unknown) = &self.place.rules {
            return Err(Stop::Problem(unknown.clone()));
        }
        let agent = self.order.plugin.name;
        let start_wait = self.place.waits.start;
        let started = self.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                // orq offers no files and no terminals: what the agent does, it does itself after asking.
                "clientCapabilities": {
                    "fs": {"readTextFile": false, "writeTextFile": false},
                    "terminal": false,
                },
                "clientInfo": {"name": "orq", "title": "orq", "version": env!("CARGO_PKG_VERSION")},
            }),
            start_wait,
        )?;
        let version = &started["protocolVersion"];
        if *version != PROTOCOL_VERSION {
            return Err(Stop::Problem(resumable(&format!(
                "{agent} speaks version {version} of the Agent Client Protocol and orq speaks version \
                 {PROTOCOL_VERSION}, so one of them needs another release"
            ))));
        }
        let (servers, missing) = self.place.servers.given(&started["agentCapabilities"]);
        for line in missing {
            self.write(&summary(Some(&line)));
        }
        let session = self.request(
            "session/new",
            json!({"cwd": self.place.cwd, "mcpServers": servers}),
            start_wait,
        )?;
        let Some(id) = session["sessionId"].as_str() else {
            return Err(Stop::Problem(resumable(&format!(
                "{agent} started no session"
            ))));
        };
        self.session = id.to_string();
        if let (Some(own), Ok(rules)) = (&self.order.plugin.own_files, &mut self.place.rules) {
            let servers = servers.iter().filter_map(|server| server["name"].as_str());
            rules.open_own(own, &self.place.home, servers, id);
        }
        self.offer(&session);
        self.choose("model", "{model}", &self.order.model.clone())?;
        if let Some(thinking) = self.order.thinking.clone() {
            self.choose("thought_level", "{thinking}", &thinking)?;
        }
        let mut prompt = self.order.prompt.clone();
        let mut stuck = 0;
        loop {
            self.refused.clear();
            self.progressed = false;
            let answer = self.request(
                "session/prompt",
                json!({"sessionId": self.session, "prompt": [{"type": "text", "text": prompt}]}),
                self.place.waits.silence,
            )?;
            self.count(&answer);
            let last_said = self.saying.clone();
            self.said();
            if !self.gave_up() {
                return self.done_with(answer["stopReason"].as_str().unwrap_or(""), &last_said);
            }
            stuck = if self.progressed { 0 } else { stuck + 1 };
            if stuck == STUCK_TURNS {
                return Err(Stop::Problem(format!(
                    "{} ended {STUCK_TURNS} turns in a row on something this run does not allow, without getting \
                     further. Last refused: {}. Allow it for the project if the work needs it, then resume the run",
                    agent,
                    self.refused.join("; ")
                )));
            }
            prompt = go_on(&self.refused);
        }
    }

    /// Whether the agent wrote that its work is done.
    fn marked_done(&self) -> bool {
        self.place.marker.as_ref().is_some_and(|it| it.exists())
    }

    /// Whether the turn that just ended did so on a refusal and not because the work is done.
    fn gave_up(&self) -> bool {
        // Without a marker only a refusal at the very end says the work was given up.
        let ended_early = self.refused_last || self.place.marker.is_some();
        !self.marked_done() && !self.refused.is_empty() && ended_early
    }

    /// Whether the last turn, which ended with `stop_reason` on the message `said`, ended the work.
    fn done_with(&self, stop_reason: &str, said: &str) -> Result<(), Stop> {
        if self.marked_done() {
            return Ok(());
        }
        let plugin = self.order.plugin;
        if ["refusal", "max_tokens", "max_turn_requests", "cancelled"].contains(&stop_reason) {
            return Err(Stop::Problem(resumable(&format!(
                "{} ended its turn before the work was done ({stop_reason})",
                plugin.name
            ))));
        }
        // An agent may say as a message that it cannot work, and call that a turn.
        let cannot_work = matches!(
            plugin.failure(said),
            AgentFailure::Quota | AgentFailure::SignIn
        );
        if self.calls.is_empty() && cannot_work {
            return Err(self.failed("said", said, &Value::Null));
        }
        Ok(())
    }

    /// What the agent's `message` means, with the `error` of the protocol it came in, if any: an agent may name
    /// the reason only in the error's code or data.
    fn failure(&self, message: &str, error: &Value) -> AgentFailure {
        let (code, data) = (&error["code"], &error["data"]);
        let told = format!("{message}\ncode {code}\n{data}");
        self.order.plugin.failure(&told)
    }

    /// The reason for an error of the agent's: what it did, its `message` and the `error` it came in, if any.
    fn failed(&self, did: &str, message: &str, error: &Value) -> Stop {
        let agent = self.order.plugin.name;
        let failure = self.failure(message, error);
        let message = summary(Some(message));
        let means = match failure {
            AgentFailure::Quota => format!("{agent} has used up its quota. It {did}: {message}"),
            AgentFailure::Passing => format!("{agent} kept failing. It {did}: {message}"),
            AgentFailure::Other if error["code"] != AUTH_REQUIRED => {
                format!("{agent} {did}: {message}")
            }
            AgentFailure::SignIn | AgentFailure::Other => format!(
                "{agent} is not signed in on this machine. Sign in to it as the user orq runs as. It {did}: \
                 {message}"
            ),
        };
        Stop::Problem(resumable(&means))
    }

    /// Takes in the options an answer of the agent's offers, if it has any.
    fn offer(&mut self, answer: &Value) {
        match answer["configOptions"].as_array() {
            Some(options) if !options.is_empty() => self.choices = options.clone(),
            _ => {}
        }
        // An older way to offer the models, made into an option without an id.
        if let Some(models) = answer["models"]["availableModels"].as_array() {
            let option = |model: &Value| json!({"value": model["modelId"], "name": model["name"]});
            self.choices.push(json!({
                "category": "model",
                "currentValue": answer["models"]["currentModelId"],
                "options": models.iter().map(option).collect::<Vec<_>>(),
            }));
        }
    }

    /// Sets the session's option of `category` to `wanted`, by its value or its name, unless the agent was
    /// started with it in the place of `named`.
    fn choose(&mut self, category: &'static str, named: &str, wanted: &str) -> Result<(), Stop> {
        let plugin = self.order.plugin;
        if plugin.start.iter().any(|argument| argument.contains(named)) {
            return Ok(());
        }
        let option = self
            .choices
            .iter()
            .find(|option| is_choice_of(option, category))
            .cloned()
            .unwrap_or_default();
        let offered = offered(&option);
        let Some((value, _)) = offered
            .iter()
            .find(|(value, name)| value == wanted || name.eq_ignore_ascii_case(wanted))
        else {
            let what = choice_name(category);
            let values: Vec<&str> = offered.iter().map(|(value, _)| value.as_str()).collect();
            let values = match values.is_empty() {
                true => "none to choose from".to_string(),
                false => values.join(", "),
            };
            return Err(Stop::Problem(resumable(&format!(
                "{} does not offer the {what} {wanted}. It offers: {values}",
                plugin.name
            ))));
        };
        self.chosen.push((category, value.clone()));
        if option["currentValue"] == value.as_str() {
            return Ok(());
        }
        let (method, params) = match option["id"].is_null() {
            true => (
                "session/set_model",
                json!({"sessionId": self.session, "modelId": value}),
            ),
            false => (
                "session/set_config_option",
                json!({"sessionId": self.session, "configId": option["id"], "value": value}),
            ),
        };
        let answer = self.request(method, params, self.place.waits.start)?;
        // The thinking levels can depend on the model.
        self.offer(&answer);
        self.took(&answer)
    }

    /// Whether the session has every value set so far, as far as the agent's `answer` shows its options. Setting
    /// one can change another.
    fn took(&self, answer: &Value) -> Result<(), Stop> {
        for option in answer["configOptions"].as_array().into_iter().flatten() {
            for (category, value) in &self.chosen {
                let current = option["currentValue"].as_str().unwrap_or(value);
                if is_choice_of(option, category) && current != value {
                    let what = choice_name(category);
                    return Err(Stop::Problem(resumable(&format!(
                        "{} was asked for the {what} {value} and uses {current} instead",
                        self.order.plugin.name
                    ))));
                }
            }
        }
        Ok(())
    }

    fn count(&mut self, answer: &Value) {
        let Some(counted) = (self.order.plugin.tokens)(answer) else {
            return;
        };
        let before = match self.tokens {
            Some(before) if !self.order.plugin.tokens_are_totals => before,
            _ => TokenCounts::default(),
        };
        self.tokens = Some(TokenCounts {
            input: before.input.saturating_add(counted.input),
            cached_input: before.cached_input.saturating_add(counted.cached_input),
            output: before.output.saturating_add(counted.output),
        });
    }

    fn send(&self, message: &Value) {
        // An agent that is gone is heard as a closed connection.
        let _ = self.to_agent.send(format!("{message}\n"));
    }

    /// Sends a request, a few times when the agent answers with an error that passes, and gives its result.
    /// `silence` is the longest nothing may be heard from the agent meanwhile.
    fn request(&mut self, method: &str, params: Value, silence: Duration) -> Result<Value, Stop> {
        let mut tried = 0;
        loop {
            let error = match self.exchange(method, &params, silence)? {
                Ok(result) => return Ok(result),
                Err(error) => error,
            };
            let message = error["message"].as_str().unwrap_or("");
            if tried == RETRIES || self.failure(message, &error) != AgentFailure::Passing {
                let did = format!("answered {method} with an error");
                return Err(self.failed(&did, message, &error));
            }
            tried += 1;
            self.said();
            self.write(&format!("trying again after: {}", summary(Some(message))));
            let from = Instant::now();
            while from.elapsed() < self.place.waits.retry {
                if self.stop.load(Ordering::SeqCst) {
                    return Err(Stop::Told);
                }
                std::thread::sleep(TICK.min(self.place.waits.retry));
            }
        }
    }

    /// Shows a line of the agent's stderr.
    fn complained(&mut self, line: &str) {
        let line = summary(Some(line));
        if !line.is_empty() {
            self.write(&format!("stderr {line}"));
            self.printed(&line);
            self.complaint = line;
        }
    }

    /// Keeps a line that is no message of the protocol, if it is one of the first.
    fn printed(&mut self, line: &str) {
        let line = summary(Some(line));
        if !self.answered && !line.is_empty() && self.first_words.len() < FIRST_WORDS {
            self.first_words.push(line);
        }
    }

    /// Why an agent that closed the connection did so, as far as it said.
    fn closed(&mut self) -> Stop {
        // The readers also end, as if at a closed connection, once orq ends the session.
        if self.marked_done() || self.stop.load(Ordering::SeqCst) {
            return Stop::Told;
        }
        let from = Instant::now();
        while let Some(left) = LAST_COMPLAINT.checked_sub(from.elapsed()) {
            match self.from_agent.recv_timeout(left) {
                Ok(Heard::Complaint(line)) => self.complained(&line),
                Ok(_) => {}
                Err(_) => break,
            }
        }
        if !self.answered && !self.first_words.is_empty() {
            let said = self.first_words.join("; ");
            return self.failed("ended before it answered and said", &said, &Value::Null);
        }
        match self.complaint.is_empty() {
            true => Stop::Problem(resumable(&format!(
                "{} closed the connection",
                self.order.plugin.name
            ))),
            false => self.failed(
                "closed the connection, and its last line was",
                &self.complaint,
                &Value::Null,
            ),
        }
    }

    /// Sends a request once and handles what the agent says until it answers, with a result or an error.
    fn exchange(
        &mut self,
        method: &str,
        params: &Value,
        silence: Duration,
    ) -> Result<Result<Value, Value>, Stop> {
        self.last_id += 1;
        let id = self.last_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let mut last_heard = Instant::now();
        loop {
            if self.stop.load(Ordering::SeqCst) {
                return Err(Stop::Told);
            }
            let line = match self.from_agent.recv_timeout(TICK) {
                Ok(Heard::Message(line)) => line,
                Ok(Heard::Complaint(line)) => {
                    self.complained(&line);
                    continue;
                }
                Ok(Heard::Closed) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(self.closed());
                }
                Err(RecvTimeoutError::Timeout) if last_heard.elapsed() < silence => continue,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(Stop::Problem(resumable(&format!(
                        "{} stopped answering: nothing was heard from it for {} seconds after {method}",
                        self.order.plugin.name,
                        silence.as_secs()
                    ))));
                }
            };
            last_heard = Instant::now();
            // Not a message of the protocol: a program's stray print.
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                self.printed(&line);
                continue;
            };
            if message["method"].is_string() {
                self.hear(&message)?;
            } else if message["id"] == id {
                self.answered = true;
                return Ok(
                    match message.get("error").filter(|error| !error.is_null()) {
                        Some(error) => Err(error.clone()),
                        None => Ok(message["result"].clone()),
                    },
                );
            }
        }
    }

    /// Handles a request or a notification of the agent's.
    fn hear(&mut self, message: &Value) -> Result<(), Stop> {
        let params = &message["params"];
        match message["method"].as_str().unwrap_or("") {
            "session/update" => return self.update(&params["update"]),
            "session/request_permission" => {
                let outcome = self.permission(params);
                self.send(&json!({
                    "jsonrpc": "2.0",
                    "id": message["id"],
                    "result": {"outcome": outcome},
                }));
            }
            // A request orq does not offer; a notification needs no answer.
            other if message.get("id").is_some() => self.send(&json!({
                "jsonrpc": "2.0",
                "id": message["id"],
                "error": {"code": -32601, "message": format!("{other} is not offered")},
            })),
            _ => {}
        }
        Ok(())
    }

    fn update(&mut self, update: &Value) -> Result<(), Stop> {
        match update["sessionUpdate"].as_str().unwrap_or("") {
            "agent_message_chunk" => {
                self.saying
                    .push_str(update["content"]["text"].as_str().unwrap_or(""));
            }
            "tool_call" | "tool_call_update" => {
                self.said();
                return self.tool_call(update);
            }
            _ => {}
        }
        Ok(())
    }

    /// Takes in what the agent says about a tool call, and shows it once it is done. A call that did what the
    /// agent had to ask for ends the session. One in progress does so only when it is another one than orq
    /// allowed for that call: before the question it may still be asked for, and a refused one may yet fail.
    fn tool_call(&mut self, update: &Value) -> Result<(), Stop> {
        let id = update["toolCallId"].as_str().unwrap_or("").to_string();
        let mut call = self.calls.remove(&id).unwrap_or_default();
        if update["sessionUpdate"] == "tool_call" && call.finished() {
            // An agent may count its calls anew each turn.
            call = Call::default();
        }
        merge(&mut call.fields, update);
        let status = call.fields["status"].as_str().unwrap_or("").to_string();
        let action = action_of(&call.fields, &self.place.cwd);
        // A refused call fails, and so does an edit that finds no place in its file; a command that failed
        // without a refusal ran.
        let did = match status.as_str() {
            "completed" => true,
            "failed" => !call.refused && matches!(action, Action::Command { .. }),
            // Said now, and not before the question. agy says it of a refused call too, which it does not do.
            "in_progress" => update["status"] == "in_progress" && call.allowed.is_some(),
            _ => false,
        };
        let mut result = Ok(());
        if did || (status == "failed" && !call.refused) {
            self.show(&mut call, &action);
            self.show_result(&call, &action, &status);
        }
        if did && self.had_to_ask(&mut call, &action) {
            result = Err(Stop::Problem(format!(
                "{} did this without asking{}, so orq ended the session: {} {}. Look at what it did in the \
                 worktree, then resume the run, also with another implementer",
                self.order.plugin.name,
                if call.refused { ", though it was refused" } else { "" },
                action.tool(),
                summary(Some(&action.about()))
            )));
        }
        self.calls.insert(id, call);
        result
    }

    /// Whether `action`, which `call` did, is one the agent had to ask for and orq did not allow it.
    fn had_to_ask(&self, call: &mut Call, action: &Action) -> bool {
        if call.refused {
            return true;
        }
        if call.allowed.as_ref().is_some_and(|it| it.covers(action)) {
            return false;
        }
        let allowed = match (action, &self.place.rules) {
            (Action::Think | Action::Unknown(_), _) => return false,
            (Action::Command { .. } | Action::Change { .. }, _) | (_, Err(_)) => false,
            // The project's hooks are not asked about a read, which needs no asking in the worktree.
            (Action::Read { .. }, Ok(rules)) => rules.allows(action).is_ok(),
            // A session being ended has no answer of the hooks', and ends for that reason.
            (_, Ok(rules)) => {
                rules.decide(action, &self.session, &self.stop).is_ok()
                    || self.stop.load(Ordering::SeqCst)
            }
        };
        // Its next update asks the hooks no second time.
        if allowed {
            call.allowed = Some(action.clone());
        }
        !allowed
    }

    /// Answers a request for permission: allowed once or refused once, never more.
    fn permission(&mut self, params: &Value) -> Value {
        self.said();
        let asked = &params["toolCall"];
        let id = asked["toolCallId"].as_str().unwrap_or("").to_string();
        let mut call = self.calls.remove(&id).unwrap_or_default();
        if call.finished() {
            call = Call::default();
        }
        merge(&mut call.fields, asked);
        let action = action_of(&call.fields, &self.place.cwd);
        let option = |kind: &str| {
            params["options"]
                .as_array()?
                .iter()
                .find(|option| option["kind"] == kind)
                .map(|option| json!({"outcome": "selected", "optionId": option["optionId"]}))
        };
        let decided = match &self.place.rules {
            Ok(rules) => rules.decide(&action, &self.session, &self.stop),
            Err(unknown) => Err(unknown.clone()),
        };
        let decided = decided.and_then(|()| {
            option("allow_once").ok_or_else(|| "it cannot be allowed only once".to_string())
        });
        let outcome = match decided {
            Ok(outcome) => {
                self.show(&mut call, &action);
                self.refused_last = false;
                // The same action over again brings the work no further.
                let mut done = DefaultHasher::new();
                format!("{action:?}").hash(&mut done);
                self.progressed |= self.done.insert(done.finish());
                call.refused = false;
                call.allowed = Some(action);
                outcome
            }
            Err(reason) => {
                call.refused = true;
                call.allowed = None;
                self.refused_last = true;
                self.refused.push(format!("{}: {reason}", action.about()));
                self.write(&format!(
                    "refused {}: {}",
                    summary(Some(&action.about())),
                    summary(Some(&reason))
                ));
                option("reject_once").unwrap_or_else(|| json!({"outcome": "cancelled"}))
            }
        };
        self.calls.insert(id, call);
        outcome
    }

    fn write(&mut self, text: &str) {
        // The log is a record for people: a write that fails does not end the session.
        let _ = writeln!(self.log, "{} {text}", &now_rfc3339()[11..19]);
    }

    /// Shows the message the agent has been saying, now that something else follows it.
    fn said(&mut self) {
        let said = summary(Some(&std::mem::take(&mut self.saying)));
        if !said.is_empty() {
            self.write(&format!("said {said}"));
        }
    }

    /// Shows a tool call, once.
    fn show(&mut self, call: &mut Call, action: &Action) {
        if std::mem::replace(&mut call.shown, true) {
            return;
        }
        // Redacted by key first: a value under a secret name looks like any other.
        let about = match action {
            Action::Mcp { input, .. } => {
                let redacted = orq_core::redact::redact_bytes(input.to_string().as_bytes());
                let input: Value = serde_json::from_slice(&redacted).unwrap_or(Value::Null);
                tool_argument(&input).unwrap_or("").to_string()
            }
            _ => action.about(),
        };
        let line = format!(
            "tool {} {}",
            summary(Some(&action.tool())),
            summary(Some(&about))
        );
        self.write(line.trim_end());
    }

    /// Shows how a tool call ended: that it failed, and what a test run counted.
    fn show_result(&mut self, call: &Call, action: &Action, status: &str) {
        let tests = action.tool().ends_with("__run_tests");
        if status == "in_progress" || (status == "completed" && !tests) {
            return;
        }
        let text = call_text(&call.fields);
        let state = if status == "failed" { "error" } else { "ok" };
        let line = match tests.then(|| test_counts(&text)).flatten() {
            Some((passed, failed, _)) => {
                let state = if failed > 0 { "error" } else { state };
                format!("result {state} passed {passed}, failed {failed}")
            }
            None => format!("result {state} {}", summary(Some(&text))),
        };
        self.write(line.trim_end());
    }
}

/// `why` a plug-in's session ended, with what a person can do then.
pub(crate) fn resumable(why: &str) -> String {
    let why = why.trim_end_matches('.');
    format!("{why}. Resume the run once that is settled, or with another implementer")
}

/// The prompt after a turn that ended on the refusals `refused`.
fn go_on(refused: &[String]) -> String {
    let list: String = refused.iter().map(|one| format!("- {one}\n")).collect();
    format!(
        "orq refused these actions, each with why:\n{list}\nThey stay refused: do not ask for them again, and do \
         not reach the same result by a way around them. Go on with the task and do the rest of it with what \
         is allowed. If all of it is done, or it cannot be done without them, finish as the task says."
    )
}

/// Whether `option` of a session is the one of `category`. The protocol lets an agent leave the category out,
/// and then only the option's id says it.
fn is_choice_of(option: &Value, category: &str) -> bool {
    match option["category"].as_str() {
        Some(named) => named == category,
        None => option["id"] == category,
    }
}

/// What a person calls the options of `category`.
fn choice_name(category: &str) -> &str {
    match category {
        "thought_level" => "thinking level",
        other => other,
    }
}

/// The values a select option offers, each with its name, those in groups included.
fn offered(option: &Value) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for entry in option["options"].as_array().into_iter().flatten() {
        let grouped = entry["options"].as_array();
        for item in grouped.map_or(std::slice::from_ref(entry), Vec::as_slice) {
            if let Some(value) = item["value"].as_str() {
                let name = item["name"].as_str().unwrap_or(value);
                found.push((value.to_string(), name.to_string()));
            }
        }
    }
    found
}

/// Takes the fields of `update` into `fields`; one the update leaves out keeps its value.
fn merge(fields: &mut Value, update: &Value) {
    if !fields.is_object() {
        *fields = json!({});
    }
    for (key, value) in update.as_object().into_iter().flatten() {
        if !value.is_null() {
            fields[key] = value.clone();
        }
    }
}

/// What a tool call printed.
fn call_text(call: &Value) -> String {
    let shown: Vec<&str> = call["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| part["content"]["text"].as_str())
        .collect();
    if !shown.is_empty() {
        return shown.join("\n");
    }
    let output = &call["rawOutput"];
    match output["content"].is_null() {
        true => result_text(Some(output)),
        false => result_text(Some(&output["content"])),
    }
}

/// The arguments that start `order`'s agent, with the run's model and thinking level where they are named. One
/// that names the level is left out when none was chosen.
pub(crate) fn start_arguments(order: &PluginSession) -> Vec<String> {
    let filled = |argument: &&str| {
        let argument = match &order.thinking {
            Some(thinking) => argument.replace("{thinking}", thinking),
            None if argument.contains("{thinking}") => return None,
            None => argument.to_string(),
        };
        // Last, as a model's name is any text.
        Some(argument.replace("{model}", &order.model))
    };
    order.plugin.start.iter().filter_map(filled).collect()
}

/// The place of `order`'s session in `cwd`, which has the environment `env` and ends its work by writing
/// `marker`. Made before its agent starts, which could change the rules read here.
pub(crate) fn place(
    order: &PluginSession,
    cwd: &Path,
    env: &[(String, String)],
    marker: Option<&Path>,
) -> Place {
    let cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    // The servers are not the agent's: they keep the person's home folder when it gets one of its own.
    let own_home = order.plugin.own_settings.is_some();
    let servers_env = env.iter().filter(|(name, _)| own_home && name == "HOME");
    let home = env.iter().find(|(name, _)| name == "HOME");
    Place {
        home: home
            .map(|(_, home)| PathBuf::from(home))
            .unwrap_or_default(),
        rules: Rules::read(&cwd, &order.allowed, env),
        servers: Servers::read(&cwd, env, servers_env.cloned().collect()),
        waits: Waits::of(env),
        cwd,
        marker: marker.map(Path::to_path_buf),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orq_agents::AgentPlugin;

    #[test]
    fn the_start_command_names_the_runs_choice_as_it_is_and_no_level_that_was_not_chosen() {
        // Written out: a release build has no stand-in agent to take the rest from.
        static PLUGIN: AgentPlugin = AgentPlugin {
            name: "named",
            program: "named-agent",
            start: &["acp", "--model={model}", "--thinking={thinking}"],
            env: &[],
            own_settings: None,
            own_files: None,
            thinking_levels: &["high"],
            list_models: &[],
            offered_models: |_| Vec::new(),
            takes_model: |_| true,
            tokens: |_| None,
            tokens_are_totals: false,
            quota_errors: &[],
            sign_in_errors: &[],
            passing_errors: &[],
        };
        let arguments = |model: &str, thinking: Option<&str>| {
            start_arguments(&PluginSession {
                plugin: &PLUGIN,
                model: model.to_string(),
                thinking: thinking.map(str::to_string),
                allowed: Vec::new(),
                prompt: String::new(),
            })
        };

        assert_eq!(
            arguments("odd{thinking}", Some("high")),
            ["acp", "--model=odd{thinking}", "--thinking=high"]
        );
        assert_eq!(arguments("large", None), ["acp", "--model=large"]);
    }
}
