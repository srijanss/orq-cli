//! Ask orq: a chat with Claude Code about one project, run on this machine in the project's main checkout.
//! Each message is one detached `claude -p` turn whose raw stream-json is kept under `<state>/chats/<chat>/`;
//! the chats and their turns are rows in orq.db. The web reads a chat back as items, each text redacted.

use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::remote_inbox::{ProjectsProvider, Response, StepUp};
use crate::storage::StorageRoots;

/// How long one turn may run before it is stopped.
pub const TIME_LIMIT: Duration = Duration::from_secs(30 * 60);
/// The most characters one message may hold.
pub const MAX_TEXT: usize = 20_000;
/// The most bytes a chat action's body may hold: a message of [`MAX_TEXT`] characters, each up to four bytes,
/// escaped in JSON.
pub const MAX_BODY: usize = 128 * 1024;
/// The most bytes of a tool's result an item keeps.
const MAX_RESULT: usize = 4096;
/// The most characters a title keeps of the first message.
const TITLE_CHARS: usize = 80;
/// Most replies written at once on the machine, across every project's chats.
const MAX_RUNNING: i64 = 2;

/// Where a chat of a project runs and how its turns start.
#[derive(Clone, Debug)]
pub struct ChatPlace {
    /// The project's main checkout: each turn's working directory.
    pub root: PathBuf,
    /// The git project id the project's runs are recorded under.
    pub project: String,
    /// The `claude` program a turn starts.
    pub program: PathBuf,
    /// How long a turn may run.
    pub time_limit: Duration,
}

fn reply(status: u16, body: Value) -> Response {
    Response { status, body }
}

fn error(status: u16, message: &str) -> Response {
    reply(status, json!({ "error": message }))
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// The project id and what follows `/chats` in `/api/projects/{id}/chats[/...]`, when the path has that shape.
pub fn target(path: &str) -> Option<(&str, Vec<&str>)> {
    let rest = path.strip_prefix("/api/projects/")?;
    let mut parts = rest.split('/');
    let id = parts.next().filter(|id| !id.is_empty())?;
    if parts.next()? != "chats" {
        return None;
    }
    let tail: Vec<&str> = parts.collect();
    if tail.iter().any(|part| part.is_empty()) {
        return None;
    }
    Some((id, tail))
}

/// The project chat `chat` is about, as its routes name it; `None` when there is no such chat.
pub fn chat_project(roots: &StorageRoots, chat: &str) -> Result<Option<String>, String> {
    let conn = open(roots)?;
    conn.query_row(
        "SELECT project FROM ask_orq_chats WHERE id = ?1",
        params![chat],
        |row| row.get(0),
    )
    .optional()
    .map_err(|_| "the chats could not be read".to_string())
}

/// Stores a proposal of chat `chat`'s `orq` server: action `kind` with `args`, said in plain words by `summary`,
/// waiting for the person to confirm or dismiss it. Its id.
pub fn propose(
    roots: &StorageRoots,
    chat: &str,
    kind: &str,
    args: &Value,
    summary: &str,
) -> Result<String, String> {
    let failed = |_| "the proposal could not be stored".to_string();
    let conn = open(roots)?;
    let id = CHOSEN_PROPOSAL_ID
        .with(|chosen| chosen.borrow_mut().take())
        .unwrap_or_else(|| format!("prop-{}", &uuid()[..18]));
    let stamp = now();
    // Shown after the turn that made it: the chat's latest.
    let stored = conn
        .execute(
            "INSERT INTO ask_orq_proposals (id, chat_id, turn, kind, args, summary, state, created_at, updated_at)
             SELECT ?1, ?2, (SELECT COALESCE(MAX(n), 0) FROM ask_orq_turns WHERE chat_id = ?2), ?3, ?4, ?5, 'waiting', ?6, ?6
             WHERE EXISTS (SELECT 1 FROM ask_orq_chats WHERE id = ?2)",
            params![id, chat, kind, args.to_string(), summary, stamp],
        )
        .map_err(failed)?;
    if stored != 1 {
        return Err("this chat is not there any more".to_string());
    }
    Ok(id)
}

thread_local! {
    /// The id the next proposal made on this thread takes, chosen by a chip's tap before it proposes, so the chip
    /// names its card before the card exists.
    static CHOSEN_PROPOSAL_ID: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// The chips being tapped in this process, by chat and chip id. Serve alone taps chips, so a chip left proposing
/// that is not here is one whose tap stopped part way (orq stopped).
static TAPPING: std::sync::Mutex<std::collections::BTreeSet<(String, String)>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

/// Chip `chip` of chat `chat` held as being tapped until dropped.
struct Tapping((String, String));

impl Tapping {
    /// The chip held, or None while another tap holds it.
    fn start(chat: &str, chip: &str) -> Option<Tapping> {
        let key = (chat.to_string(), chip.to_string());
        let mut tapping = TAPPING
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Made only once the chip is held: a Tapping dropped here would lock TAPPING again and free another tap's chip.
        if tapping.insert(key.clone()) {
            Some(Tapping(key))
        } else {
            None
        }
    }
}

impl Drop for Tapping {
    fn drop(&mut self) {
        TAPPING
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.0);
    }
}

/// Most suggested actions one reply of a chat may end with.
pub const MOST_CHIPS: usize = 3;
/// Most characters of a chip's label.
pub const MAX_CHIP_LABEL_CHARS: usize = 40;

/// Records the suggestions chat `chat`'s agent ends its reply with, `{"suggestions": [{label, tool, arguments}]}`:
/// each a proposal tool with filled arguments, shown under the reply as a chip that makes its proposal card when
/// tapped. Nothing is proposed or changed now. A reply ends with at most [`MOST_CHIPS`]: suggestions past that, or
/// one not well formed, are refused and none of the call's is stored.
pub fn suggest(roots: &StorageRoots, chat: &str, arguments: &Value) -> Result<Value, String> {
    let suggestions = match &arguments["suggestions"] {
        Value::Array(suggestions) if !suggestions.is_empty() => suggestions,
        _ => return Err("suggestions must be a list of 1 to 3 suggested actions".to_string()),
    };
    if suggestions.len() > MOST_CHIPS {
        return Err(format!(
            "a reply may end with at most {MOST_CHIPS} suggested actions; {} were given",
            suggestions.len()
        ));
    }
    let mut chips = Vec::new();
    for suggestion in suggestions {
        let label = suggestion["label"].as_str().map(str::trim).unwrap_or("");
        if label.is_empty() || label.chars().count() > MAX_CHIP_LABEL_CHARS {
            return Err(format!(
                "each suggestion needs a label of 1 to {MAX_CHIP_LABEL_CHARS} characters"
            ));
        }
        let tool = suggestion["tool"].as_str().unwrap_or("");
        if !crate::ask_orq_tools::PROPOSAL_TOOLS.contains(&tool) {
            return Err(format!(
                "{tool:?} is not a proposal tool; a suggestion names one of {}",
                crate::ask_orq_tools::PROPOSAL_TOOLS.join(", ")
            ));
        }
        let arguments = match &suggestion["arguments"] {
            Value::Null => json!({}),
            arguments @ Value::Object(_) => arguments.clone(),
            _ => return Err("a suggestion's arguments must be an object".to_string()),
        };
        chips.push((label.to_string(), tool.to_string(), arguments));
    }
    let failed = |_| "the suggestions could not be stored".to_string();
    let mut conn = open(roots)?;
    // One write transaction, so two calls at once cannot both pass the count.
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(failed)?;
    let turn: Option<i64> = tx
        .query_row(
            "SELECT (SELECT COALESCE(MAX(n), 0) FROM ask_orq_turns WHERE chat_id = ?1) FROM ask_orq_chats WHERE id = ?1",
            params![chat],
            |row| row.get(0),
        )
        .optional()
        .map_err(failed)?;
    let Some(turn) = turn else {
        return Err("this chat is not there any more".to_string());
    };
    let offered: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM ask_orq_chips WHERE chat_id = ?1 AND turn = ?2",
            params![chat, turn],
            |row| row.get(0),
        )
        .map_err(failed)?;
    if offered as usize + chips.len() > MOST_CHIPS {
        return Err(format!(
            "this reply already ends with {offered} suggested actions; a reply may end with at most {MOST_CHIPS}"
        ));
    }
    let stamp = now();
    let mut ids = Vec::new();
    for (label, tool, arguments) in &chips {
        let id = format!("chip-{}", &uuid()[..18]);
        tx.execute(
            "INSERT INTO ask_orq_chips (id, chat_id, turn, label, tool, arguments, state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'offered', ?7, ?7)",
            params![id, chat, turn, label, tool, arguments.to_string(), stamp],
        )
        .map_err(failed)?;
        ids.push(id);
    }
    tx.commit().map_err(failed)?;
    Ok(json!({
        "chips": ids,
        "message": "Shown under your reply as chips. Nothing is proposed until the person taps one, which makes its proposal card, refused or waiting for Confirm.",
    }))
}

/// One suggested action of a chat as its row holds it.
struct Chip {
    id: String,
    turn: i64,
    label: String,
    tool: String,
    arguments: Value,
    /// `offered`, `proposing` while a tap makes its proposal, `proposed` or `refused`.
    state: String,
    proposal: Option<String>,
    refusal: Option<String>,
}

/// The chips of chat `chat`, oldest first.
fn chips(conn: &Connection, chat: &str) -> Result<Vec<Chip>, Response> {
    conn.prepare(
        "SELECT id, turn, label, tool, arguments, state, proposal, refusal FROM ask_orq_chips
         WHERE chat_id = ?1 ORDER BY created_at, rowid",
    )
    .and_then(|mut statement| {
        statement
            .query_map(params![chat], chip_row)?
            .collect::<rusqlite::Result<Vec<_>>>()
    })
    .map_err(|_| error(500, "the chat could not be read"))
}

fn chip_row(row: &rusqlite::Row) -> rusqlite::Result<Chip> {
    Ok(Chip {
        id: row.get(0)?,
        turn: row.get(1)?,
        label: row.get(2)?,
        tool: row.get(3)?,
        arguments: serde_json::from_str(&row.get::<_, String>(4)?).unwrap_or(Value::Null),
        state: row.get(5)?,
        proposal: row.get(6)?,
        refusal: row.get(7)?,
    })
}

impl Chip {
    /// The chip as it shows under its reply, every text in it redacted.
    fn json(&self) -> Value {
        redacted(&json!({
            "id": self.id,
            "label": self.label,
            "tool": self.tool,
            "arguments": self.arguments,
            "state": self.state,
            "proposal": self.proposal,
            "refusal": self.refusal,
        }))
    }
}

/// The chips of turn `turn` as one chat item; `current` when no newer reply exists, so they may still be tapped.
fn chips_item(turn: i64, current: bool, chips: &[&Chip]) -> Value {
    json!({
        "type": "chips",
        "turn": turn,
        "current": current,
        "chips": chips.iter().map(|chip| chip.json()).collect::<Vec<_>>(),
    })
}

/// One proposal of a chat as its row holds it.
struct Proposal {
    id: String,
    turn: i64,
    kind: String,
    args: Value,
    summary: String,
    state: String,
    outcome: Value,
    /// Whether the agent has been told how it ended.
    told: bool,
}

/// The proposals of chat `chat`, oldest first.
fn proposals(conn: &Connection, chat: &str) -> Result<Vec<Proposal>, Response> {
    conn.prepare(
        "SELECT id, turn, kind, args, summary, state, outcome, told FROM ask_orq_proposals WHERE chat_id = ?1 ORDER BY created_at, rowid",
    )
    .and_then(|mut statement| {
        statement
            .query_map(params![chat], |row| {
                let json = |text: Option<String>| {
                    text.and_then(|text| serde_json::from_str(&text).ok())
                        .unwrap_or(Value::Null)
                };
                Ok(Proposal {
                    id: row.get(0)?,
                    turn: row.get(1)?,
                    kind: row.get(2)?,
                    args: json(row.get(3)?),
                    summary: row.get(4)?,
                    state: row.get(5)?,
                    outcome: json(row.get(6)?),
                    told: row.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
    })
    .map_err(|_| error(500, "the chat could not be read"))
}

impl Proposal {
    /// The proposal as a chat item: what it will do, its arguments and how it stands, every text in it (however
    /// deep: a feature list, an endpoint's refusal) redacted. The stored arguments stay as they are for the action.
    fn item(&self) -> Value {
        let mut item = json!({
            "type": "proposal",
            "id": self.id,
            "kind": self.kind,
            "summary": self.summary,
            "state": self.state,
            "outcome": self.outcome,
        });
        if let Value::Object(args) = &self.args {
            for (key, value) in args {
                // A draft's own `kind` (tdd, chore, ...) must not replace the proposal's kind.
                let key = if key == "kind" { "ledger_kind" } else { key };
                item[key] = value.clone();
            }
        }
        redacted(&item)
    }
}

/// One answer of a read tool the person ran from the web's tools menu, as its row holds it.
struct Card {
    id: String,
    turn: i64,
    tool: String,
    arguments: Value,
    result: Value,
}

/// The tool cards of chat `chat`, oldest first.
fn cards(conn: &Connection, chat: &str) -> Result<Vec<Card>, Response> {
    cards_of(conn, chat, false)
}

/// The tool cards of chat `chat`, oldest first: all of them, or with `untold` only those its agent has not been
/// given yet, so a chat's next turn reads only its new cards however long its history is. The untold read names
/// `told = 0` itself, so the `(chat_id, told, created_at)` index seeks straight to them past the given ones.
fn cards_of(conn: &Connection, chat: &str, untold: bool) -> Result<Vec<Card>, Response> {
    let sql = if untold {
        "SELECT id, turn, tool, arguments, result FROM ask_orq_cards
         WHERE chat_id = ?1 AND told = 0 ORDER BY created_at, rowid"
    } else {
        "SELECT id, turn, tool, arguments, result FROM ask_orq_cards
         WHERE chat_id = ?1 ORDER BY created_at, rowid"
    };
    conn.prepare(sql)
        .and_then(|mut statement| {
            statement
                .query_map(params![chat], |row| {
                    let json = |text: String| serde_json::from_str(&text).unwrap_or(Value::Null);
                    Ok(Card {
                        id: row.get(0)?,
                        turn: row.get(1)?,
                        tool: row.get(2)?,
                        arguments: json(row.get(3)?),
                        result: json(row.get(4)?),
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(|_| error(500, "the chat could not be read"))
}

impl Card {
    /// The card as a chat item: the tool's plain name, its arguments and its answer, every text in it redacted.
    fn item(&self) -> Value {
        redacted(&json!({
            "type": "tool_card",
            "id": self.id,
            "tool": self.tool,
            "title": crate::ask_orq_tools::title(&self.tool),
            "arguments": self.arguments,
            "result": self.result,
        }))
    }
}

/// Runs read tool `tool` of chat `chat` straight from the web, with the body's `arguments`, and adds its answer
/// to the chat as a card, which the agent is given in its next turn. A tool that cannot answer stores nothing.
#[allow(clippy::too_many_arguments)]
fn run_tool(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    conn: &Connection,
    project: &str,
    chat: &str,
    tool: &str,
    body: &[u8],
) -> Response {
    let arguments = match body_arguments(body) {
        Ok(arguments) => arguments,
        Err(refusal) => return refusal,
    };
    let chat = match found(conn, project, chat) {
        Ok(chat) => chat,
        Err(refusal) => return refusal,
    };
    let result = match crate::ask_orq_tools::call_read(roots, provider, &chat.id, tool, &arguments)
    {
        Ok(result) => result,
        Err(why) => return error(422, &why),
    };
    let card = Card {
        id: format!("card-{}", &uuid()[..18]),
        turn: 0,
        tool: tool.to_string(),
        arguments,
        result,
    };
    // Shown after the chat's latest turn, as a proposal made then is.
    let stored = conn.execute(
        "INSERT INTO ask_orq_cards (id, chat_id, turn, tool, arguments, result, created_at)
         SELECT ?1, ?2, (SELECT COALESCE(MAX(n), 0) FROM ask_orq_turns WHERE chat_id = ?2), ?3, ?4, ?5, ?6
         WHERE EXISTS (SELECT 1 FROM ask_orq_chats WHERE id = ?2)",
        params![
            card.id,
            chat.id,
            card.tool,
            card.arguments.to_string(),
            card.result.to_string(),
            now()
        ],
    );
    match stored {
        Ok(1) => reply(200, json!({ "card": card.item() })),
        Ok(_) => error(404, "not found"),
        Err(_) => error(500, "the card could not be stored"),
    }
}

/// The `arguments` object a tool's or an action's body holds; `{}` when it has none.
fn body_arguments(body: &[u8]) -> Result<Value, Response> {
    let fields = body_fields(body, &["arguments"])?;
    match &fields["arguments"] {
        Value::Null => Ok(json!({})),
        arguments @ Value::Object(_) => Ok(arguments.clone()),
        _ => Err(error(400, "the request body is not one this action takes")),
    }
}

/// Proposal `id` of chat `chat` as a chat item, as a read of the chat shows it.
fn proposal_item(conn: &Connection, chat: &str, id: &str) -> Result<Value, Response> {
    proposals(conn, chat)?
        .iter()
        .find(|proposal| proposal.id == id)
        .map(Proposal::item)
        .ok_or_else(|| error(404, "not found"))
}

/// Proposal tool `tool` of chat `chat` started by the person from the web's Actions form, with the body's
/// `arguments`: the same checks and the same card as the agent's call of it, waiting for Confirm. A proposal
/// refused when made stores nothing and answers with the refusal.
#[allow(clippy::too_many_arguments)]
fn run_action(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    conn: &Connection,
    project: &str,
    chat: &str,
    tool: &str,
    body: &[u8],
) -> Response {
    let arguments = match body_arguments(body) {
        Ok(arguments) => arguments,
        Err(refusal) => return refusal,
    };
    let chat = match found(conn, project, chat) {
        Ok(chat) => chat,
        Err(refusal) => return refusal,
    };
    let id = match crate::ask_orq_tools::call_proposal(roots, provider, &chat.id, tool, &arguments)
    {
        Ok(id) => id,
        // A refusal can name what it was given, so it is redacted as the chat shows it.
        Err(why) => return error(422, &crate::redact::redact(&why)),
    };
    match proposal_item(conn, &chat.id, &id) {
        Ok(item) => reply(200, json!({ "proposal": item })),
        Err(refusal) => refusal,
    }
}

/// Chip `chip` of chat `chat` tapped by the person: its proposal made, with the same checks when it is made and the
/// same card as the agent's call of it, waiting for Confirm. A refusal is kept on the chip, shown in place of the
/// card. Only the latest reply's chips may be tapped, and a chip makes at most one card.
#[allow(clippy::too_many_arguments)]
fn tap_chip(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    conn: &Connection,
    project: &str,
    chat: &str,
    chip: &str,
    body: &[u8],
) -> Response {
    if let Err(refusal) = body_fields(body, &[]) {
        return refusal;
    }
    let chat = match found(conn, project, chat) {
        Ok(chat) => chat,
        Err(refusal) => return refusal,
    };
    let load = |conn: &Connection| {
        conn.query_row(
            "SELECT id, turn, label, tool, arguments, state, proposal, refusal FROM ask_orq_chips
             WHERE id = ?1 AND chat_id = ?2",
            params![chip, chat.id],
            chip_row,
        )
        .optional()
    };
    // One tap of a chip at a time in this process; a second while it runs is refused.
    let Some(_tapping) = Tapping::start(&chat.id, chip) else {
        return error(409, "this chip is making its proposal already");
    };
    let tapped = match load(conn) {
        Ok(Some(tapped)) => tapped,
        Ok(None) => return error(404, "not found"),
        Err(_) => return error(500, "the chat could not be read"),
    };
    // A chip still proposing that no tap holds is one whose tap stopped part way: if the card it named was made,
    // the chip made its proposal; if not, this tap proposes again.
    if tapped.state == "proposing" {
        if let Some(made) = &tapped.proposal {
            let exists = conn
                .query_row(
                    "SELECT 1 FROM ask_orq_proposals WHERE id = ?1 AND chat_id = ?2",
                    params![made, chat.id],
                    |_| Ok(()),
                )
                .optional();
            match exists {
                Ok(Some(())) => {
                    let settled = conn.execute(
                        "UPDATE ask_orq_chips SET state = 'proposed', refusal = NULL, updated_at = ?3
                         WHERE id = ?1 AND chat_id = ?2 AND state = 'proposing'",
                        params![tapped.id, chat.id, now()],
                    );
                    return match settled {
                        Ok(_) => error(409, "this chip has made its proposal already"),
                        Err(_) => error(500, "the chip could not be tapped"),
                    };
                }
                Ok(None) => {}
                Err(_) => return error(500, "the chat could not be read"),
            }
        }
    }
    // Claimed in one statement naming the card it will make, so a reply that came since wins, and a tap that stops
    // part way leaves the chip naming its card.
    let chosen = format!("prop-{}", &uuid()[..18]);
    let claimed = conn.execute(
        "UPDATE ask_orq_chips SET state = 'proposing', proposal = ?3, refusal = NULL, updated_at = ?4
         WHERE id = ?1 AND chat_id = ?2 AND state IN ('offered', 'refused', 'proposing')
         AND turn = (SELECT COALESCE(MAX(n), 0) FROM ask_orq_turns WHERE chat_id = ?2)",
        params![tapped.id, chat.id, chosen, now()],
    );
    match claimed {
        Ok(1) => {}
        Ok(_) if tapped.state == "proposed" => {
            return error(409, "this chip has made its proposal already")
        }
        Ok(_) => {
            return error(
                409,
                "a newer reply has come; this chip can no longer be tapped",
            )
        }
        Err(_) => return error(500, "the chip could not be tapped"),
    }
    CHOSEN_PROPOSAL_ID.with(|next| *next.borrow_mut() = Some(chosen));
    let made = crate::ask_orq_tools::call_proposal(
        roots,
        provider,
        &chat.id,
        &tapped.tool,
        &tapped.arguments,
    );
    // A proposal refused before it was stored leaves the chosen id unused; the thread's next proposal must not take it.
    CHOSEN_PROPOSAL_ID.with(|next| next.borrow_mut().take());
    let (state, proposal, refusal) = match &made {
        Ok(id) => ("proposed", Some(id.as_str()), None),
        Err(why) => ("refused", None, Some(why.as_str())),
    };
    if conn
        .execute(
            "UPDATE ask_orq_chips SET state = ?3, proposal = ?4, refusal = ?5, updated_at = ?6
             WHERE id = ?1 AND chat_id = ?2",
            params![tapped.id, chat.id, state, proposal, refusal, now()],
        )
        .is_err()
    {
        return error(500, "the chip could not be tapped");
    }
    let chip = match load(conn) {
        Ok(Some(chip)) => chip.json(),
        _ => return error(500, "the chat could not be read"),
    };
    match made {
        Ok(id) => match proposal_item(conn, &chat.id, &id) {
            Ok(item) => reply(200, json!({ "proposal": item, "chip": chip })),
            Err(refusal) => refusal,
        },
        Err(why) => reply(
            422,
            json!({ "error": crate::redact::redact(&why), "chip": chip }),
        ),
    }
}

/// `value` with every string in it, at any depth, redacted.
fn redacted(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(crate::redact::redact(text)),
        Value::Array(items) => Value::Array(items.iter().map(redacted).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, value)| (key.clone(), redacted(value)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// What the agent of chat `chat` has not been told yet of its proposals that ended (done, refused or
/// dismissed), as the lines its next turn starts with, and their ids; no lines when there is nothing new.
fn proposal_news(conn: &Connection, chat: &str) -> (String, Vec<String>) {
    let ended: Vec<Proposal> = proposals(conn, chat)
        .unwrap_or_default()
        .into_iter()
        .filter(|proposal| {
            !proposal.told && matches!(proposal.state.as_str(), "done" | "refused" | "dismissed")
        })
        .collect();
    if ended.is_empty() {
        return (String::new(), Vec::new());
    }
    let mut news =
        "[Ask orq] What the person did with your proposals since your last reply:\n".to_string();
    for proposal in &ended {
        let item = proposal.item();
        let detail = match (proposal.state.as_str(), &item["outcome"]) {
            ("done", outcome) if outcome["run"].is_string() => {
                format!(", new run {}", outcome["run"].as_str().unwrap_or_default())
            }
            ("refused", outcome) => format!(
                " ({})",
                crate::redact::redact(outcome["error"].as_str().unwrap_or("refused"))
            ),
            _ => String::new(),
        };
        news.push_str(&format!(
            "- {}: {}: {}{detail}\n",
            proposal.id,
            item["summary"].as_str().unwrap_or_default(),
            proposal.state
        ));
    }
    news.push('\n');
    (
        news,
        ended.into_iter().map(|proposal| proposal.id).collect(),
    )
}

/// The tool cards of chat `chat` its agent has not been given yet, as the lines its next turn starts with (each
/// card's title, arguments and redacted result), and their ids; no lines when there is none.
fn card_news(conn: &Connection, chat: &str) -> (String, Vec<String>) {
    let new = cards_of(conn, chat, true).unwrap_or_default();
    if new.is_empty() {
        return (String::new(), Vec::new());
    }
    let mut news = "[Ask orq] The person ran these orq tools since your last reply; their results are part of this chat:\n".to_string();
    for card in &new {
        let item = card.item();
        news.push_str(&format!(
            "- {} ({} {}): {}\n",
            item["title"].as_str().unwrap_or_default(),
            card.tool,
            item["arguments"],
            item["result"]
        ));
    }
    news.push('\n');
    (news, new.into_iter().map(|card| card.id).collect())
}

/// Opens orq.db with the chat tables in it.
fn open(roots: &StorageRoots) -> Result<Connection, String> {
    // The store's own migrations run first, so the chat tables never land in a database it would refuse.
    crate::store::Store::open(&roots.database())
        .map_err(|_| "the chats could not be read".to_string())?;
    let mut conn = Connection::open(roots.database())
        .map_err(|_| "the chats could not be read".to_string())?;
    conn.busy_timeout(Duration::from_secs(10))
        .map_err(|_| "the chats could not be read".to_string())?;
    // `ask_orq_rules` holds the rules an older orq let a person allow in a chat; nothing adds to it any more, and
    // a chat's next turn or its deletion deletes them.
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS ask_orq_chats (
            id TEXT PRIMARY KEY,
            project TEXT NOT NULL,
            title TEXT NOT NULL,
            session_id TEXT NOT NULL,
            model TEXT NOT NULL,
            effort TEXT,
            context_kind TEXT,
            context_target TEXT,
            created_at INTEGER NOT NULL,
            last_message_at INTEGER
        );
        CREATE TABLE IF NOT EXISTS ask_orq_turns (
            chat_id TEXT NOT NULL,
            n INTEGER NOT NULL,
            text TEXT NOT NULL,
            state TEXT NOT NULL,
            reason TEXT,
            pid INTEGER,
            started_at INTEGER NOT NULL,
            ended_at INTEGER,
            PRIMARY KEY (chat_id, n)
        );
        CREATE TABLE IF NOT EXISTS ask_orq_rules (
            chat_id TEXT NOT NULL,
            rule TEXT NOT NULL,
            scope TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            PRIMARY KEY (chat_id, rule)
        );
        CREATE TABLE IF NOT EXISTS ask_orq_proposals (
            id TEXT PRIMARY KEY,
            chat_id TEXT NOT NULL,
            turn INTEGER NOT NULL,
            kind TEXT NOT NULL,
            args TEXT NOT NULL,
            summary TEXT NOT NULL,
            state TEXT NOT NULL,
            outcome TEXT,
            told INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS ask_orq_cards (
            id TEXT PRIMARY KEY,
            chat_id TEXT NOT NULL,
            turn INTEGER NOT NULL,
            tool TEXT NOT NULL,
            arguments TEXT NOT NULL,
            result TEXT NOT NULL,
            told INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS ask_orq_cards_chat ON ask_orq_cards (chat_id, told, created_at);
        CREATE TABLE IF NOT EXISTS ask_orq_chips (
            id TEXT PRIMARY KEY,
            chat_id TEXT NOT NULL,
            turn INTEGER NOT NULL,
            label TEXT NOT NULL,
            tool TEXT NOT NULL,
            arguments TEXT NOT NULL,
            state TEXT NOT NULL,
            proposal TEXT,
            refusal TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS ask_orq_chips_chat ON ask_orq_chips (chat_id, turn);
        CREATE TABLE IF NOT EXISTS ask_orq_migrations (
            name TEXT PRIMARY KEY
        );",
    )
    .map_err(|_| "the chats could not be read".to_string())?;
    migrate_approval_kind(&mut conn).map_err(|_| "the chats could not be read".to_string())?;
    Ok(conn)
}

/// The name `ask_orq_migrations` records once an older orq's approvals are renamed.
const APPROVAL_KIND_MIGRATION: &str = "approval-kind";

/// Renames the proposals an older orq stored as an approval under the kind 'approve' to 'approval', once: after
/// that, an open only reads that it was done, so it takes no write lock and scans no proposals.
fn migrate_approval_kind(conn: &mut Connection) -> rusqlite::Result<()> {
    let done = |conn: &Connection| {
        conn.query_row(
            "SELECT 1 FROM ask_orq_migrations WHERE name = ?1",
            params![APPROVAL_KIND_MIGRATION],
            |_| Ok(()),
        )
        .optional()
        .map(|row| row.is_some())
    };
    if done(conn)? {
        return Ok(());
    }
    // Re-checked inside the write lock, so two opens at once rename the proposals only once.
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if !done(&tx)? {
        tx.execute(
            "UPDATE ask_orq_proposals SET kind = 'approval' WHERE kind = 'approve'",
            [],
        )?;
        tx.execute(
            "INSERT INTO ask_orq_migrations (name) VALUES (?1)",
            params![APPROVAL_KIND_MIGRATION],
        )?;
    }
    tx.commit()
}

/// A fresh random UUID (version 4).
fn uuid() -> String {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .is_err()
    {
        use std::hash::{BuildHasher, Hasher};
        for (i, chunk) in bytes.chunks_mut(8).enumerate() {
            let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
            hasher.write_usize(i);
            hasher.write_u128(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_nanos()),
            );
            chunk.copy_from_slice(&hasher.finish().to_le_bytes());
        }
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// The folder a chat's turn files are kept in.
fn chat_dir(roots: &StorageRoots, chat: &str) -> PathBuf {
    roots.state.join("chats").join(chat)
}

fn turn_file(roots: &StorageRoots, chat: &str, n: i64) -> PathBuf {
    chat_dir(roots, chat).join(format!("turn-{n}.jsonl"))
}

/// One chat's row.
struct Chat {
    id: String,
    title: String,
    session_id: String,
    model: String,
    effort: Option<String>,
    context_kind: Option<String>,
    context_target: Option<String>,
    created_at: i64,
    last_message_at: Option<i64>,
}

const CHAT_COLUMNS: &str = "id, title, session_id, model, effort, context_kind, context_target, created_at, last_message_at";

fn chat_row(row: &rusqlite::Row) -> rusqlite::Result<Chat> {
    Ok(Chat {
        id: row.get(0)?,
        title: row.get(1)?,
        session_id: row.get(2)?,
        model: row.get(3)?,
        effort: row.get(4)?,
        context_kind: row.get(5)?,
        context_target: row.get(6)?,
        created_at: row.get(7)?,
        last_message_at: row.get(8)?,
    })
}

impl Chat {
    fn json(&self, running: bool) -> Value {
        let context = self
            .context_kind
            .as_ref()
            .map(|kind| json!({ "kind": kind, "target": self.context_target }));
        json!({
            "id": self.id,
            "title": crate::redact::redact(&self.title),
            "session_id": self.session_id,
            "model": self.model,
            "effort": self.effort,
            "context": context,
            "created_at": self.created_at,
            "last_message_at": self.last_message_at,
            "running": running,
        })
    }
}

fn load_chat(conn: &Connection, project: &str, chat: &str) -> Result<Option<Chat>, String> {
    conn.query_row(
        &format!("SELECT {CHAT_COLUMNS} FROM ask_orq_chats WHERE project = ?1 AND id = ?2"),
        params![project, chat],
        chat_row,
    )
    .optional()
    .map_err(|_| "the chat could not be read".to_string())
}

/// Chat `chat` of project `project`, or the reply saying it is not there or could not be read.
fn found(conn: &Connection, project: &str, chat: &str) -> Result<Chat, Response> {
    match load_chat(conn, project, chat) {
        Ok(Some(chat)) => Ok(chat),
        Ok(None) => Err(error(404, "not found")),
        Err(why) => Err(error(500, &why)),
    }
}

fn running(conn: &Connection, chat: &str) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM ask_orq_turns WHERE chat_id = ?1 AND state = 'running'",
        params![chat],
        |row| row.get::<_, i64>(0),
    )
    .unwrap_or(0)
        > 0
}

/// The global Ask orq agent: its model and effort, `None` when none is set.
fn agent(roots: &StorageRoots) -> Option<(String, Option<String>)> {
    let settings = crate::remote_inbox::public_settings(&roots.config_file()).ok()?;
    let agent = &settings["ask_orq_agent"];
    let model = agent["model"].as_str()?.to_string();
    Some((model, agent["effort"].as_str().map(str::to_string)))
}

/// Answers a request on `/api/projects/{id}/chats` and below (`tail` is what follows `/chats`). Every route needs
/// a passkey session (`confirm` is its step-up check), since replies can quote files; a change also needs remote
/// actions on. Each message, stop, delete and proposal decision leaves an audit line, allowed or refused.
#[allow(clippy::too_many_arguments)]
pub fn route(
    roots: &StorageRoots,
    provider: Option<&dyn ProjectsProvider>,
    id: &str,
    tail: &[&str],
    method: &str,
    body: &[u8],
    confirm: Option<StepUp>,
) -> Response {
    let audited = match (tail, method) {
        ([chat, "messages"], "POST") => Some(("chat.message", *chat)),
        ([chat, "stop"], "POST") => Some(("chat.stop", *chat)),
        ([chat], "DELETE") => Some(("chat.delete", *chat)),
        ([chat, "proposals", _, "confirm"], "POST") => Some(("chat.proposal_confirm", *chat)),
        ([chat, "proposals", _, "dismiss"], "POST") => Some(("chat.proposal_dismiss", *chat)),
        _ => None,
    };
    let Some((action, chat)) = audited else {
        return answer(roots, provider, id, tail, method, body, confirm);
    };
    // The message's first characters, or for a stop or delete the chat's title (its first message's).
    let note = match action {
        "chat.message" => serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|fields| fields["text"].as_str().map(preview)),
        // The proposal's plain words, so the log says what was confirmed.
        "chat.proposal_confirm" | "chat.proposal_dismiss" => open(roots).ok().and_then(|conn| {
            let [_, _, proposal, _] = tail else {
                return None;
            };
            conn.query_row(
                "SELECT summary FROM ask_orq_proposals WHERE id = ?1 AND chat_id = ?2",
                params![proposal, chat],
                |row| row.get::<_, String>(0),
            )
            .ok()
            .map(|summary| preview(&summary))
        }),
        _ => open(roots)
            .ok()
            .and_then(|conn| load_chat(&conn, id, chat).ok().flatten())
            .map(|chat| chat.title),
    };
    let response = answer(roots, provider, id, tail, method, body, confirm);
    let refusal =
        (response.status >= 400).then(|| response.body["error"].as_str().unwrap_or("refused"));
    audit(
        roots,
        action,
        id,
        chat,
        refusal.or(note.as_deref()),
        refusal.is_none(),
    );
    response
}

fn audit(
    roots: &StorageRoots,
    action: &str,
    project: &str,
    chat: &str,
    reason: Option<&str>,
    allowed: bool,
) {
    use crate::remote_audit::{record, Attempt, Outcome};
    let outcome = if allowed {
        Outcome::Allowed
    } else {
        Outcome::Refused
    };
    let _ = record(
        roots,
        &Attempt {
            identity: "web",
            action,
            project,
            run: Some(chat),
            outcome,
            reason,
        },
        now() as u64,
    );
}

#[allow(clippy::too_many_arguments)]
fn answer(
    roots: &StorageRoots,
    provider: Option<&dyn ProjectsProvider>,
    id: &str,
    tail: &[&str],
    method: &str,
    body: &[u8],
    confirm: Option<StepUp>,
) -> Response {
    if confirm.is_none() {
        return error(403, "Chats need a passkey sign-in");
    }
    let read = matches!(method, "GET" | "HEAD");
    if !read && !crate::remote_inbox::remote_actions_on(roots) {
        return error(403, "Remote actions are off");
    }
    let Some(provider) = provider else {
        return error(404, "not found");
    };
    let place = match provider.chat_place(id) {
        Ok(Some(place)) => place,
        Ok(None) => return error(404, "not found"),
        Err(_) => return error(500, "the project could not be read"),
    };
    let conn = match open(roots) {
        Ok(conn) => conn,
        Err(why) => return error(500, &why),
    };
    match (tail, read, method) {
        ([], true, _) => list(&conn, id),
        ([], false, "POST") => create(roots, provider, &conn, id, body),
        ([chat], true, _) => read_chat(roots, &conn, &place.root, id, chat),
        ([chat, "messages"], false, "POST") => send(roots, provider, &conn, &place, id, chat, body),
        // A chat has no rules of its own to allow or remove: its tools are the `orq` server's alone.
        ([_, "allow"], _, _) => error(404, "not found"),
        ([chat, "stop"], false, "POST") => stop(roots, &conn, id, chat, body),
        ([chat], false, "DELETE") => delete(roots, &conn, id, chat, body),
        ([chat, "proposals", proposal, "confirm"], false, "POST") => {
            confirm_proposal(roots, provider, &conn, id, chat, proposal, body, confirm)
        }
        ([chat, "proposals", proposal, "dismiss"], false, "POST") => {
            dismiss_proposal(&conn, id, chat, proposal, body)
        }
        ([chat, "tools", tool], false, "POST") => {
            run_tool(roots, provider, &conn, id, chat, tool, body)
        }
        ([chat, "actions", tool], false, "POST") => {
            run_action(roots, provider, &conn, id, chat, tool, body)
        }
        ([chat, "chips", chip, "tap"], false, "POST") => {
            tap_chip(roots, provider, &conn, id, chat, chip, body)
        }
        _ => error(405, "this action is not one a chat takes"),
    }
}

/// The token of the requests a confirmed proposal makes to the web's own endpoint in this process; it never
/// leaves it.
const IN_PROCESS_TOKEN: &str = "ask-orq-proposal-in-process-request";

/// The web endpoints (path and body), in order, that take proposal `proposal` of a chat of project `project`.
fn proposal_steps(project: &str, proposal: &Proposal) -> Option<Vec<(String, Value)>> {
    let base = format!("/api/projects/{project}");
    let args = &proposal.args;
    if proposal.kind == "approval" {
        // Each draft promoted in turn, then, when asked, all of them queued in the order given.
        let features = args["features"].as_array()?;
        let mut steps = features
            .iter()
            .map(|feature| {
                let feature = feature.as_str()?;
                Some((format!("{base}/features/{feature}/promote"), Value::Null))
            })
            .collect::<Option<Vec<_>>>()?;
        if args["queue"] == true {
            steps.push((
                format!("{base}/queue"),
                json!({ "features": args["features"] }),
            ));
        }
        return Some(steps);
    }
    proposal_endpoint(&base, proposal).map(|step| vec![step])
}

/// The one web endpoint (path and body), under project path `base`, that takes proposal `proposal`.
fn proposal_endpoint(base: &str, proposal: &Proposal) -> Option<(String, Value)> {
    let args = &proposal.args;
    let run = || args["run"].as_str();
    Some(match proposal.kind.as_str() {
        "run_resume" => (
            format!("{base}/runs/{}/resume", run()?),
            json!({ "answer": args["answer"] }),
        ),
        "run_stop" => (format!("{base}/runs/{}/stop", run()?), Value::Null),
        "queue_add" => (
            format!("{base}/queue"),
            json!({ "features": args["features"] }),
        ),
        "queue_remove" => (
            format!("{base}/queue/remove"),
            json!({ "feature": args["feature"] }),
        ),
        "queue_pause" => (format!("{base}/queue/pause"), Value::Null),
        "queue_resume" => (format!("{base}/queue/resume"), Value::Null),
        // The web editor's add, with the fields checked when proposed.
        "draft" => (format!("{base}/features"), json!({ "fields": args })),
        _ => return None,
    })
}

/// Confirms proposal `proposal` of chat `chat`, with the person's step-up (a fresh passkey answer for the
/// `chat.proposal` purpose in `{assertion}`, or the session's recent step-up): takes the action through the web's
/// own endpoint for it, in this process, and records what came of it. Only a waiting proposal can be confirmed,
/// and only once.
#[allow(clippy::too_many_arguments)]
fn confirm_proposal(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    conn: &Connection,
    project: &str,
    chat: &str,
    proposal: &str,
    body: &[u8],
    confirm: Option<StepUp>,
) -> Response {
    let fields = match body_fields(body, &["assertion"]) {
        Ok(fields) => fields,
        Err(refusal) => return refusal,
    };
    if !confirm.is_some_and(|confirm| confirm(&fields["assertion"])) {
        return error(401, "step_up_required");
    }
    let stored = match take_waiting(conn, project, chat, proposal, "confirming", "confirmed") {
        Ok(stored) => stored,
        Err(refusal) => return refusal,
    };
    if stored.kind == "ledger_remove" {
        return remove_ledger_entry(roots, provider, conn, project, chat, stored);
    }
    if stored.kind == "worktree_remove" {
        return remove_worktree(roots, provider, conn, project, chat, stored);
    }
    if stored.kind == "worktree_clean" {
        return clean_worktree(roots, provider, conn, project, chat, stored);
    }
    if stored.kind == "mcp_sync" {
        return sync_mcp(roots, provider, conn, chat, stored);
    }
    let Some(steps) = proposal_steps(project, &stored) else {
        return settle_proposal(
            conn,
            stored,
            "refused",
            json!({ "error": "this proposal is not one orq can take" }),
        );
    };
    let authorization = format!("Bearer {IN_PROCESS_TOKEN}");
    let mut outcome = json!({});
    for (done, (path, action)) in steps.iter().enumerate() {
        let response = crate::remote_inbox::handle_with_confirm(
            roots,
            &crate::remote_inbox::RemoteConfig {
                token: IN_PROCESS_TOKEN.to_string(),
            },
            "",
            "",
            &crate::remote_inbox::Request {
                method: "POST",
                path,
                peer: std::net::Ipv4Addr::LOCALHOST.into(),
                authorization: Some(&authorization),
            },
            // An action that takes no body is sent none.
            if action.is_null() {
                Vec::new()
            } else {
                action.to_string().into_bytes()
            }
            .as_slice(),
            provider,
            confirm,
        );
        if !(200..300).contains(&response.status) {
            let mut why = response.body["error"].as_str().map_or_else(
                || format!("the action failed ({})", response.status),
                str::to_string,
            );
            // A later step's refusal says the earlier ones were taken: they are not undone.
            if done > 0 {
                why = format!(
                    "{why} (after {done} of its {} steps were done)",
                    steps.len()
                );
            }
            return settle_proposal(conn, stored, "refused", json!({ "error": why }));
        }
        if let Some(run) = response.body.get("run") {
            outcome = json!({ "run": run });
        }
    }
    settle_proposal(conn, stored, "done", outcome)
}

/// The file, under orq's state, that keeps project `project`'s ledger as it was before a `ledger_remove`
/// proposal named `file` (see [`ledger_backup_file`]) took its entry out.
pub(crate) fn ledger_backup_path(roots: &StorageRoots, project: &str, file: &str) -> PathBuf {
    roots.state.join("ledger-backups").join(project).join(file)
}

/// A new backup file name for removing entry `feature`: when it was proposed, the entry and a random part.
pub(crate) fn ledger_backup_file(feature: &str) -> String {
    format!("{}-{feature}-{}.json", now(), &uuid()[..8])
}

/// Takes confirmed `ledger_remove` proposal `stored` of chat `chat`: the provider removes the entry after writing
/// the ledger to the backup the card named, checked again now, and an audit line says how it went.
fn remove_ledger_entry(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    conn: &Connection,
    project: &str,
    chat: &str,
    stored: Proposal,
) -> Response {
    let feature = stored.args["feature"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    // The backup is only ever the file this project's proposal named under orq's state.
    let backup = stored.args["backup"]
        .as_str()
        .map(Path::new)
        .and_then(|named| {
            let file = named.file_name()?.to_str()?;
            let backup = ledger_backup_path(roots, project, file);
            (backup == named && file.ends_with(".json")).then_some(backup)
        });
    let (state, outcome, reason) = match backup {
        None => (
            "refused",
            "this proposal is not one orq can take".to_string(),
            None,
        ),
        Some(backup) => match provider.remove_feature(project, &feature, &backup) {
            Ok(None) => ("done", String::new(), Some(feature.clone())),
            Ok(Some(why)) => ("refused", why, None),
            // The reason can name a path on this machine, so the card only says it failed.
            Err(_) => ("refused", format!("{feature} could not be removed"), None),
        },
    };
    let allowed = state == "done";
    audit(
        roots,
        "feature.remove",
        project,
        chat,
        Some(reason.as_deref().unwrap_or(&outcome)),
        allowed,
    );
    let outcome = if allowed {
        json!({})
    } else {
        json!({ "error": outcome })
    };
    settle_proposal(conn, stored, state, outcome)
}

/// Takes confirmed `worktree_remove` proposal `stored` of chat `chat` as `orq worktree remove` does: the provider
/// deletes the kept worktree and its branch only if it is still what was proposed and nothing in it would be lost,
/// checked again now, and an audit line says how it went.
fn remove_worktree(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    conn: &Connection,
    project: &str,
    chat: &str,
    stored: Proposal,
) -> Response {
    use crate::remote_inbox::WorktreeDelete;
    let branch = stored.args["branch"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let version = stored.args["version"].as_str().unwrap_or_default();
    let ended = match provider.delete_kept_worktree(project, &branch, version, false) {
        Ok(WorktreeDelete::Deleted(_)) => Ok(stored.args["bytes"].as_u64().unwrap_or(0)),
        Ok(WorktreeDelete::Refused(why)) => Err(why),
        Ok(WorktreeDelete::Unknown) => Err(format!("there is no kept worktree on {branch} now")),
        // The reason can name a path on this machine, so the card only says it failed.
        Err(_) => Err(format!("the worktree of {branch} could not be removed")),
    };
    settle_worktree(
        roots,
        provider,
        conn,
        project,
        chat,
        stored,
        "worktree.remove",
        ended,
    )
}

/// Takes confirmed `worktree_clean` proposal `stored` of chat `chat`: the provider deletes the build output
/// folders the card named, nothing else, keeping the worktree, only while no active run holds it, checked again
/// now.
fn clean_worktree(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    conn: &Connection,
    project: &str,
    chat: &str,
    stored: Proposal,
) -> Response {
    let branch = stored.args["branch"].as_str().unwrap_or_default();
    let worktree = stored.args["worktree"].as_str().unwrap_or_default();
    let folders: Vec<&str> = stored.args["folders"]
        .as_array()
        .map(|folders| folders.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let ended = match provider.clean_worktree(project, branch, worktree, &folders) {
        Ok(ended) => ended,
        // The reason can name a path on this machine, so the card only says it failed.
        Err(_) => Err(format!("the build output of {branch} could not be deleted")),
    };
    settle_worktree(
        roots,
        provider,
        conn,
        project,
        chat,
        stored,
        "worktree.clean",
        ended,
    )
}

/// Takes confirmed `mcp_sync` proposal `stored` of chat `chat`: each project on its card is synced in turn, an
/// audit line for each saying how it went. Done when any project was synced; each project's line says how.
fn sync_mcp(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    conn: &Connection,
    chat: &str,
    stored: Proposal,
) -> Response {
    let (synced, outcome) = crate::ask_orq_tools::mcp::sync(roots, provider, &stored.args);
    for line in outcome["projects"].as_array().into_iter().flatten() {
        let project = line["project"].as_str().unwrap_or_default();
        let done = line["state"] == "synced";
        let reason = if done {
            stored.args["mcp"].as_str()
        } else {
            line["error"].as_str()
        };
        audit(roots, "mcp.sync", project, chat, reason, done);
    }
    let state = if synced { "done" } else { "refused" };
    settle_proposal(conn, stored, state, outcome)
}

/// Records how confirmed worktree proposal `stored` of chat `chat` ended: `Ok` with the bytes it freed, with the
/// disk's free space after, or `Err` with why it was refused; an audit line of `action` says which.
#[allow(clippy::too_many_arguments)]
fn settle_worktree(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    conn: &Connection,
    project: &str,
    chat: &str,
    stored: Proposal,
    action: &str,
    ended: Result<u64, String>,
) -> Response {
    let branch = stored.args["branch"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    match ended {
        Ok(freed) => {
            audit(roots, action, project, chat, Some(&branch), true);
            let free_disk_gb = provider
                .storage_status(project)
                .ok()
                .flatten()
                .map_or(Value::Null, |status| status["free_disk_gb"].clone());
            let outcome = json!({
                "freed_bytes": freed,
                "freed": crate::retention::human_bytes(freed),
                "free_disk_gb": free_disk_gb,
            });
            settle_proposal(conn, stored, "done", outcome)
        }
        Err(why) => {
            audit(roots, action, project, chat, Some(&why), false);
            settle_proposal(conn, stored, "refused", json!({ "error": why }))
        }
    }
}

/// Dismisses waiting proposal `proposal` of chat `chat`: it is never taken, and cannot be confirmed after.
fn dismiss_proposal(
    conn: &Connection,
    project: &str,
    chat: &str,
    proposal: &str,
    body: &[u8],
) -> Response {
    if let Err(refusal) = body_fields(body, &[]) {
        return refusal;
    }
    match take_waiting(conn, project, chat, proposal, "dismissed", "dismissed") {
        Ok(stored) => reply(200, json!({ "proposal": stored.item() })),
        Err(refusal) => refusal,
    }
}

/// Moves waiting proposal `proposal` of chat `chat` to state `to` and gives it back as it now stands; a
/// proposal no longer waiting is refused (409, it cannot be `verb`). One statement, so two requests at once
/// cannot both take it.
fn take_waiting(
    conn: &Connection,
    project: &str,
    chat: &str,
    proposal: &str,
    to: &str,
    verb: &str,
) -> Result<Proposal, Response> {
    let chat = found(conn, project, chat)?;
    let taken = conn
        .execute(
            "UPDATE ask_orq_proposals SET state = ?3, updated_at = ?4 WHERE id = ?1 AND chat_id = ?2 AND state = 'waiting'",
            params![proposal, chat.id, to, now()],
        )
        .map_err(|_| error(500, "the proposal could not be read"))?;
    let stored = proposals(conn, &chat.id)?
        .into_iter()
        .find(|stored| stored.id == proposal)
        .ok_or_else(|| error(404, "not found"))?;
    if taken != 1 {
        return Err(error(
            409,
            &format!(
                "this proposal is {}; only a waiting one can be {verb}",
                stored.state
            ),
        ));
    }
    Ok(stored)
}

/// Records how confirmed proposal `stored` ended (`state` done or refused, with `outcome`) and answers with it:
/// 200 when done, else 409 with the endpoint's reason.
fn settle_proposal(
    conn: &Connection,
    mut stored: Proposal,
    state: &str,
    outcome: Value,
) -> Response {
    let saved = conn.execute(
        "UPDATE ask_orq_proposals SET state = ?2, outcome = ?3, updated_at = ?4 WHERE id = ?1",
        params![stored.id, state, outcome.to_string(), now()],
    );
    if saved.is_err() {
        return error(500, "the proposal's outcome could not be recorded");
    }
    stored.state = state.to_string();
    stored.outcome = outcome;
    let item = stored.item();
    if state == "done" {
        reply(200, json!({ "proposal": item }))
    } else {
        reply(
            409,
            json!({ "error": item["outcome"]["error"], "proposal": item }),
        )
    }
}

fn list(conn: &Connection, project: &str) -> Response {
    let chats = conn
        .prepare(&format!("SELECT {CHAT_COLUMNS} FROM ask_orq_chats WHERE project = ?1 ORDER BY created_at DESC, rowid DESC"))
        .and_then(|mut statement| statement.query_map(params![project], chat_row)?.collect::<rusqlite::Result<Vec<Chat>>>());
    match chats {
        Ok(chats) => reply(
            200,
            json!({ "chats": chats.iter().map(|chat| chat.json(running(conn, &chat.id))).collect::<Vec<_>>() }),
        ),
        Err(_) => error(500, "the chats could not be read"),
    }
}

fn body_fields(body: &[u8], allowed: &[&str]) -> Result<Value, Response> {
    if body.len() > MAX_BODY {
        return Err(error(413, "the request body is too large"));
    }
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(json!({}));
    }
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(fields)) if fields.keys().all(|key| allowed.contains(&key.as_str())) => {
            Ok(Value::Object(fields))
        }
        _ => Err(error(400, "the request body is not one this action takes")),
    }
}

/// Whether `target` names a run (`kind` "run") or a feature of project `project`.
fn belongs(provider: &dyn ProjectsProvider, project: &str, kind: &str, target: &str) -> bool {
    match kind {
        "run" => {
            crate::storage::check_run_id(target).is_ok()
                && matches!(provider.run_timeline(project, target, None), Ok(Some(_)))
        }
        _ => features_of(provider, project)
            .iter()
            .any(|entry| entry["name"] == target),
    }
}

/// The project's ledger entries, none when they cannot be read.
fn features_of(provider: &dyn ProjectsProvider, project: &str) -> Vec<Value> {
    provider
        .features(project)
        .ok()
        .flatten()
        .and_then(|features| features.as_array().cloned())
        .unwrap_or_default()
}

fn create(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    conn: &Connection,
    project: &str,
    body: &[u8],
) -> Response {
    let fields = match body_fields(body, &["title", "context", "model"]) {
        Ok(fields) => fields,
        Err(refusal) => return refusal,
    };
    let context = match &fields["context"] {
        Value::Null => None,
        Value::Object(context) => match (
            context.get("kind").and_then(Value::as_str),
            context.get("target").and_then(Value::as_str),
        ) {
            (Some(kind @ ("run" | "feature")), Some(target)) if !target.is_empty() => {
                Some((kind.to_string(), Some(target.to_string())))
            }
            (Some(kind @ ("queue" | "project")), _) => Some((kind.to_string(), None)),
            _ => return error(400, "the context is not one a chat takes"),
        },
        _ => return error(400, "the context is not one a chat takes"),
    };
    if let Some((kind, Some(target))) = &context {
        if !belongs(provider, project, kind, target) {
            return error(422, &format!("that {kind} is not one of this project's"));
        }
    }
    let Some((mut model, effort)) = agent(roots) else {
        return error(409, "set the Ask orq agent in Settings");
    };
    match &fields["model"] {
        Value::Null => {}
        Value::String(picked) => {
            let options = provider
                .setting_options()
                .ok()
                .flatten()
                .unwrap_or(Value::Null);
            if !crate::remote_inbox::offered(&options, "claude", picked) {
                return error(422, "a chat takes only a Claude model from orq models");
            }
            model = picked.clone();
        }
        _ => return error(400, "the request body is not one this action takes"),
    }
    let title = preview(fields["title"].as_str().unwrap_or(""));
    let chat = format!("chat-{}", &uuid()[..18]);
    let dir = chat_dir(roots, &chat);
    use std::os::unix::fs::DirBuilderExt;
    if std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .is_err()
        || std::fs::write(dir.join("settings.json"), chat_settings(roots)).is_err()
    {
        return error(500, "the chat could not be created");
    }
    let created = conn.execute(
        "INSERT INTO ask_orq_chats (id, project, title, session_id, model, effort, context_kind, context_target, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![chat, project, title, uuid(), model, effort, context.as_ref().map(|(kind, _)| kind), context.as_ref().and_then(|(_, target)| target.as_ref()), now()],
    );
    if created.is_err() {
        return error(500, "the chat could not be created");
    }
    match load_chat(conn, project, &chat) {
        Ok(Some(chat)) => reply(200, json!({ "chat": chat.json(false) })),
        _ => error(500, "the chat could not be created"),
    }
}

/// The names a turn knows the `orq` server's tools by (`orq ask-tools --chat <id>`): the only tools a chat's
/// turns have. A chat has no shell and nothing to read files with.
fn chat_tools() -> Vec<String> {
    use crate::ask_orq_tools::{SERVER, TOOLS};
    TOOLS
        .iter()
        .map(|tool| format!("mcp__{SERVER}__{tool}"))
        .collect()
}

/// The `orq` program a turn's MCP server runs: this one when it is orq (`orq serve`), else the one on the PATH,
/// which a turn inherits.
fn orq_program() -> String {
    std::env::current_exe()
        .ok()
        .map(|exe| exe.display().to_string())
        // The binary replaced under a running server (an upgrade) is named with this suffix: its path now holds
        // the new one.
        .map(|exe| exe.strip_suffix(" (deleted)").unwrap_or(&exe).to_string())
        .filter(|exe| Path::new(exe).file_name().is_some_and(|name| name == "orq"))
        .unwrap_or_else(|| "orq".to_string())
}

/// The MCP configuration of a turn of `chat`: only the `orq` server, for that chat.
fn mcp_config(chat: &str) -> String {
    json!({ "mcpServers": { crate::ask_orq_tools::SERVER: {
        "type": "stdio",
        "command": orq_program(),
        "args": ["ask-tools", "--chat", chat],
    } } })
    .to_string()
}

/// The commands a chat may never run, denied as a second guard behind its tools.
const DENIED_COMMANDS: [&str; 6] = [
    "git push",
    "cargo publish",
    "npm publish",
    "rm -rf",
    "orq serve",
    "sudo",
];

/// What a chat may never do, a second guard behind its tools: publish, run orq's server, act as root, or read orq's
/// secrets.
fn deny_rules(roots: &StorageRoots) -> Vec<String> {
    let mut rules: Vec<String> = DENIED_COMMANDS
        .iter()
        .map(|command| format!("Bash({command}:*)"))
        .collect();
    for secret in [
        crate::remote_inbox::RemoteConfig::token_path(roots),
        crate::passkey_store::PasskeyStore::path(roots),
    ] {
        rules.push(format!("Read(/{})", secret.display()));
    }
    rules.extend(
        [
            "Read(~/.claude/.credentials.json)",
            "Read(**/.env)",
            "Read(**/.env.*)",
        ]
        .map(str::to_string),
    );
    rules
}

/// The chat's Claude settings: don't-ask mode, the `orq` server's tools and nothing else, and the denies, which
/// stay as a second guard.
fn chat_settings(roots: &StorageRoots) -> String {
    json!({ "permissions": { "defaultMode": "dontAsk", "allow": chat_tools(), "deny": deny_rules(roots) } })
        .to_string()
}

/// Writes the settings of the chat's next turn, then deletes any rules an older orq allowed in the chat: a chat
/// has no rules of its own any more, so they are ignored.
fn settle_turn_settings(roots: &StorageRoots, conn: &Connection, chat: &str) -> Result<(), String> {
    std::fs::write(
        chat_dir(roots, chat).join("settings.json"),
        chat_settings(roots),
    )
    .map_err(|error| error.to_string())?;
    conn.execute(
        "DELETE FROM ask_orq_rules WHERE chat_id = ?1",
        params![chat],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

fn read_chat(
    roots: &StorageRoots,
    conn: &Connection,
    root: &Path,
    project: &str,
    chat: &str,
) -> Response {
    let chat = match found(conn, project, chat) {
        Ok(chat) => chat,
        Err(refusal) => return refusal,
    };
    let turns = conn
        .prepare("SELECT n, text, state, reason FROM ask_orq_turns WHERE chat_id = ?1 ORDER BY n")
        .and_then(|mut statement| {
            statement
                .query_map(params![chat.id], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()
        });
    let Ok(turns) = turns else {
        return error(500, "the chat could not be read");
    };
    let proposals = match proposals(conn, &chat.id) {
        Ok(proposals) => proposals,
        Err(refusal) => return refusal,
    };
    // Each proposal goes after the turn that made it; one whose turn is gone goes last. Grouped once, so a read
    // stays linear in the turns and proposals.
    let mut by_turn: std::collections::HashMap<i64, Vec<&Proposal>> =
        std::collections::HashMap::new();
    for proposal in &proposals {
        by_turn.entry(proposal.turn).or_default().push(proposal);
    }
    // A tool card goes after the proposals of the turn before it was run, one run before any turn goes first, and
    // one whose turn is gone goes last.
    let cards = match cards(conn, &chat.id) {
        Ok(cards) => cards,
        Err(refusal) => return refusal,
    };
    let mut cards_by_turn: std::collections::HashMap<i64, Vec<&Card>> =
        std::collections::HashMap::new();
    for card in &cards {
        cards_by_turn.entry(card.turn).or_default().push(card);
    }
    // A reply's chips go right under it; only the latest reply's may still be tapped.
    let chips = match chips(conn, &chat.id) {
        Ok(chips) => chips,
        Err(refusal) => return refusal,
    };
    let mut chips_by_turn: std::collections::HashMap<i64, Vec<&Chip>> =
        std::collections::HashMap::new();
    for chip in &chips {
        chips_by_turn.entry(chip.turn).or_default().push(chip);
    }
    let latest = turns.last().map_or(0, |turn| turn.0);
    let mut items: Vec<Value> = cards_by_turn
        .remove(&0)
        .unwrap_or_default()
        .into_iter()
        .map(Card::item)
        .collect();
    for (n, text, state, reason) in &turns {
        items.push(json!({ "type": "user", "turn": n, "text": crate::redact::redact(text), "state": state, "reason": reason }));
        let raw = std::fs::read_to_string(turn_file(roots, &chat.id, *n)).unwrap_or_default();
        items.extend(turn_items(&raw, root));
        if let Some(chips) = chips_by_turn.get(n) {
            items.push(chips_item(*n, *n == latest, chips));
        }
        items.extend(
            by_turn
                .remove(n)
                .unwrap_or_default()
                .into_iter()
                .map(Proposal::item),
        );
        items.extend(
            cards_by_turn
                .remove(n)
                .unwrap_or_default()
                .into_iter()
                .map(Card::item),
        );
    }
    items.extend(
        proposals
            .iter()
            .filter(|proposal| by_turn.contains_key(&proposal.turn))
            .map(Proposal::item),
    );
    items.extend(
        cards
            .iter()
            .filter(|card| cards_by_turn.contains_key(&card.turn))
            .map(Card::item),
    );
    reply(
        200,
        json!({ "chat": chat.json(running(conn, &chat.id)), "items": items, "running": running(conn, &chat.id) }),
    )
}

/// The items one turn's stream-json holds: assistant texts, tool calls with their results, and the result. A
/// refused call carries the narrowest rule that would allow it; `root` is where relative paths start.
pub fn turn_items(raw: &str, root: &Path) -> Vec<Value> {
    let mut items: Vec<Value> = Vec::new();
    let mut tools: Vec<(String, usize, Value)> = Vec::new();
    for line in raw.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match event["type"].as_str() {
            Some("assistant") => {
                for part in event["message"]["content"].as_array().into_iter().flatten() {
                    match part["type"].as_str() {
                        Some("text") => items.push(json!({ "type": "assistant", "text": crate::redact::redact(part["text"].as_str().unwrap_or("")) })),
                        Some("tool_use") => {
                            tools.push((
                                part["id"].as_str().unwrap_or("").to_string(),
                                items.len(),
                                part.clone(),
                            ));
                            items.push(json!({ "type": "tool", "name": crate::redact::redact(part["name"].as_str().unwrap_or("")), "input": input_summary(&part["input"]), "status": "running", "result": null }));
                        }
                        _ => {}
                    }
                }
            }
            Some("user") => {
                for part in event["message"]["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|part| part["type"] == "tool_result")
                {
                    let Some((_, at, _)) = tools
                        .iter()
                        .find(|(id, _, _)| part["tool_use_id"] == id.as_str())
                    else {
                        continue;
                    };
                    let at = *at;
                    let result = result_text(&part["content"]);
                    let status = if part["is_error"] == true {
                        if refused(&result) {
                            "refused"
                        } else {
                            "error"
                        }
                    } else {
                        "ok"
                    };
                    items[at]["status"] = json!(status);
                    items[at]["result"] = json!(cut(&crate::redact::redact(&result), MAX_RESULT));
                    if status == "ok" {
                        if let Some(todo) = todo_card(&items[at]["name"], &result) {
                            items[at]["todo"] = todo;
                        }
                    }
                }
            }
            Some("result") => {
                // Claude Code lists the calls its permissions refused; their results may not say so.
                for denial in event["permission_denials"].as_array().into_iter().flatten() {
                    if let Some((_, at, _)) = tools
                        .iter()
                        .find(|(id, _, _)| denial["tool_use_id"] == id.as_str())
                    {
                        items[*at]["status"] = json!("refused");
                    }
                }
                let error = (event["is_error"] == true).then(|| {
                    crate::redact::redact(
                        event["result"]
                            .as_str()
                            .or(event["subtype"].as_str())
                            .unwrap_or("the turn failed"),
                    )
                });
                items.push(json!({ "type": "result", "cost": event["total_cost_usd"], "duration_ms": event["duration_ms"], "error": error }));
            }
            _ => {}
        }
    }
    for (_, at, call) in &tools {
        if items[*at]["status"] == "refused" {
            let rule = narrowest_rule(call["name"].as_str().unwrap_or(""), &call["input"], root);
            items[*at]["rule"] = json!(rule.map(|rule| crate::redact::redact(&rule)));
        }
    }
    items
}

/// The Todo item a call of the `orq` server's `create_todo` or `edit_todo` (`name`) answered with in `result`, as
/// its id and name, for the chat to show as a card; none for any other call.
fn todo_card(name: &Value, result: &str) -> Option<Value> {
    if !matches!(
        name.as_str(),
        Some("mcp__orq__create_todo" | "mcp__orq__edit_todo")
    ) {
        return None;
    }
    let answer: Value = serde_json::from_str(result).ok()?;
    let todo = &answer["todo"];
    let id = todo["id"].as_i64()?;
    let name = todo["name"].as_str()?;
    Some(json!({ "id": id, "name": crate::redact::redact(name) }))
}

/// Characters that make a command more than one simple command, or a rule mean more than it says.
const NOT_SIMPLE: [char; 14] = [
    ';', '&', '|', '<', '>', '$', '`', '\n', '(', ')', '{', '}', '\\', '*',
];

/// The rule that would allow exactly the call of tool `name` with `input`, or none when no rule that narrow can
/// say it: a command's first words (two or three, never fewer than two before a wildcard, or the whole command),
/// one file for an edit or a read, or the tool's own name for any other tool.
fn narrowest_rule(name: &str, input: &Value, root: &Path) -> Option<String> {
    match name {
        "Bash" => {
            let command = input["command"].as_str()?;
            if command.contains(NOT_SIMPLE) || command.contains("::") {
                return None;
            }
            let words: Vec<&str> = command.split_whitespace().collect();
            let plain = |word: &&str| {
                !word.starts_with('-')
                    && word
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            };
            let prefix: Vec<&str> = words.iter().copied().take(3).take_while(plain).collect();
            match (prefix.len(), words.len()) {
                (_, 0) => None,
                (2.., _) => Some(format!("Bash({}:*)", prefix.join(" "))),
                _ => Some(format!("Bash({})", words.join(" "))),
            }
        }
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "Read" => {
            let path = input["file_path"]
                .as_str()
                .or(input["notebook_path"].as_str())?;
            let path = absolute(root, path)?;
            let tool = if name == "Read" { "Read" } else { "Edit" };
            Some(format!("{tool}(/{})", path.display()))
        }
        _ if !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') =>
        {
            Some(name.to_string())
        }
        _ => None,
    }
}

/// `path` made absolute from `root` with its `.` and `..` resolved, or none when it holds a character a rule's
/// path would read as a pattern.
fn absolute(root: &Path, path: &str) -> Option<PathBuf> {
    if path.is_empty() || path.contains(['*', '?', '[', ']', '{', '}', '(', ')', '\\', '\n']) {
        return None;
    }
    let mut resolved = PathBuf::from("/");
    for part in root.join(path).components() {
        match part {
            std::path::Component::ParentDir => {
                resolved.pop();
            }
            std::path::Component::Normal(name) => resolved.push(name),
            _ => {}
        }
    }
    Some(resolved)
}

/// Whether a tool's error says Claude Code's permissions refused the call.
fn refused(text: &str) -> bool {
    let text = text.to_lowercase();
    text.contains("permission") || text.contains("denied") || text.contains("haven't granted")
}

/// A tool result's text: a string, or the texts of its parts.
fn result_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// One line saying what a tool was given: its path, pattern, command or address when it has one.
fn input_summary(input: &Value) -> String {
    let named = [
        "file_path",
        "path",
        "pattern",
        "command",
        "url",
        "query",
        "description",
    ]
    .iter()
    .find_map(|key| input[key].as_str().map(str::to_string));
    let text = named.unwrap_or_else(|| {
        if input.is_null() {
            String::new()
        } else {
            input.to_string()
        }
    });
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // Redacted whole first: a key the cut ends inside would no longer be recognised.
    cut(&crate::redact::redact(&line), 200)
}

/// A title or audit note from `text`: its first characters, redacted before it is cut so a key the cut ends inside
/// is not shown in part.
fn preview(text: &str) -> String {
    crate::redact::redact(text)
        .chars()
        .take(TITLE_CHARS)
        .collect()
}

/// `text` cut to at most `max` bytes, at a character boundary.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// What the chat was opened on, said before the person's first message so it needs nothing else; empty for a
/// chat with no context. The run's facts come from the provider and its record, each text redacted.
fn context_prefix(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    project: &str,
    chat: &Chat,
) -> String {
    let Some(kind) = chat.context_kind.as_deref() else {
        return String::new();
    };
    let target = chat.context_target.as_deref().unwrap_or_default();
    let page = if target.is_empty() {
        format!("the project's {kind} page")
    } else {
        format!("the {kind} page of {target}")
    };
    let mut lines = vec![format!(
        "[Ask orq] This chat was opened on {page}. What orq knows about it:"
    )];
    match kind {
        "run" => lines.extend(run_context(roots, provider, project, target)),
        "feature" => lines.extend(feature_context(provider, project, target)),
        "queue" => lines.extend(queue_context(provider, project)),
        _ => lines.extend(project_context(
            provider,
            project,
            &chat_place_root(provider, project),
        )),
    }
    let text = lines.join("\n");
    format!("{}\n\n", crate::redact::redact(&text))
}

/// The lines saying what run `run` of project `project` is.
fn run_context(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    project: &str,
    run: &str,
) -> Vec<String> {
    if crate::storage::check_run_id(run).is_err() {
        return Vec::new();
    }
    let shown = provider
        .run_timeline(project, run, None)
        .ok()
        .flatten()
        .map(|timeline| timeline["run"].clone())
        .unwrap_or(Value::Null);
    let dir = roots.state.join("runs").join(run);
    let record: Value = std::fs::read_to_string(dir.join("run.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null);
    let text = |value: &Value| value.as_str().map(str::to_string);
    let mut lines = vec![format!("run: {run}")];
    if let Some(feature) = text(&shown["feature"]).or_else(|| text(&record["feature_id"])) {
        lines.push(format!("feature: {feature}"));
    }
    let members = group_members(&dir.join("events.jsonl"));
    if !members.is_empty() {
        lines.push(format!("group members: {}", members.join(", ")));
    }
    for (label, key) in [("state", "state"), ("stage", "stage")] {
        if let Some(value) = text(&shown[key]) {
            lines.push(format!("{label}: {value}"));
        }
    }
    lines.push(format!(
        "events file: {}",
        dir.join("events.jsonl").display()
    ));
    lines.push(format!("logs folder: {}", roots.logs().join(run).display()));
    if let Some(worktree) = text(&record["worktree"]) {
        lines.push(format!("worktree: {worktree}"));
    }
    if let Some(reason) = text(&shown["ending_reason"]) {
        lines.push(format!("why it ended: {reason}"));
    }
    if let Some(from) = text(&shown["resumed_from"]) {
        lines.push(format!("continued from run: {from}"));
    }
    if let Some(into) = text(&shown["resumed_as"]) {
        lines.push(format!("continued into run: {into}"));
    }
    lines
}

fn chat_place_root(provider: &dyn ProjectsProvider, project: &str) -> String {
    provider
        .chat_place(project)
        .ok()
        .flatten()
        .map(|place| place.root.display().to_string())
        .unwrap_or_default()
}

/// The project's runs, newest first, as the runs page lists them.
fn runs_of(provider: &dyn ProjectsProvider, project: &str) -> Vec<Value> {
    provider
        .runs(project)
        .ok()
        .flatten()
        .and_then(|runs| runs.as_array().cloned())
        .unwrap_or_default()
}

fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}

/// The lines saying what feature `feature` is and how its latest runs went.
fn feature_context(provider: &dyn ProjectsProvider, project: &str, feature: &str) -> Vec<String> {
    let features = features_of(provider, project);
    let mut lines = vec![format!("feature: {feature}")];
    if let Some(entry) = features.iter().find(|entry| entry["name"] == feature) {
        lines.push(format!("status: {}", field(entry, "status")));
        if let Some(kind) = entry["kind"].as_str() {
            lines.push(format!("kind: {kind}"));
        }
    }
    let runs: Vec<String> = runs_of(provider, project)
        .iter()
        .filter(|run| run["feature"] == feature)
        .take(5)
        .map(|run| format!("{} ({})", field(run, "run_id"), field(run, "state")))
        .collect();
    lines.push(format!(
        "latest runs: {}",
        if runs.is_empty() {
            "none".to_string()
        } else {
            runs.join(", ")
        }
    ));
    lines
}

/// The lines saying what the project's queue holds and whether it is paused.
fn queue_context(provider: &dyn ProjectsProvider, project: &str) -> Vec<String> {
    let queue = provider
        .queue(project)
        .ok()
        .flatten()
        .unwrap_or(Value::Null);
    let entries: Vec<String> = queue["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| format!("{} ({})", field(entry, "feature"), field(entry, "state")))
        .collect();
    vec![
        format!(
            "queue: {}",
            if entries.is_empty() {
                "empty".to_string()
            } else {
                entries.join(", ")
            }
        ),
        format!(
            "paused: {}",
            if queue["paused"] == true {
                "yes, the queue is paused"
            } else {
                "no"
            }
        ),
    ]
}

/// The lines saying where the project is and which of its runs are active.
fn project_context(provider: &dyn ProjectsProvider, project: &str, root: &str) -> Vec<String> {
    let active: Vec<String> = runs_of(provider, project)
        .iter()
        .filter(|run| {
            matches!(
                field(run, "state"),
                "running" | "pause_requested" | "accepting"
            )
        })
        .map(|run| {
            format!(
                "{} ({}, {})",
                field(run, "run_id"),
                field(run, "feature"),
                field(run, "state")
            )
        })
        .collect();
    vec![
        format!("project path: {root}"),
        format!(
            "active runs: {}",
            if active.is_empty() {
                "none".to_string()
            } else {
                active.join(", ")
            }
        ),
    ]
}

/// The features a group run's last `run.grouped` event names, in order.
fn group_members(events: &std::path::Path) -> Vec<String> {
    let text = std::fs::read_to_string(events).unwrap_or_default();
    let grouped = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["type"] == "run.grouped")
        .next_back();
    grouped
        .and_then(|event| {
            event["payload"]["features"].as_array().map(|features| {
                features
                    .iter()
                    .filter_map(|feature| feature.as_str().map(str::to_string))
                    .collect()
            })
        })
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
fn send(
    roots: &StorageRoots,
    provider: &dyn ProjectsProvider,
    conn: &Connection,
    place: &ChatPlace,
    project: &str,
    chat: &str,
    body: &[u8],
) -> Response {
    let fields = match body_fields(body, &["text"]) {
        Ok(fields) => fields,
        Err(refusal) => return refusal,
    };
    let Some(text) = fields["text"].as_str() else {
        return error(400, "the request body is not one this action takes");
    };
    let length = text.chars().count();
    if text.trim().is_empty() || length > MAX_TEXT {
        return error(422, &format!("a message is 1 to {MAX_TEXT} characters"));
    }
    let chat = match found(conn, project, chat) {
        Ok(chat) => chat,
        Err(refusal) => return refusal,
    };
    let stamp = now();
    let n = match claim_turn(conn, &chat.id, text, stamp) {
        Ok(Claim::Turn(n)) => n,
        Ok(Claim::ChatBusy) => return error(409, "a reply is still being written"),
        Ok(Claim::MachineBusy(count)) => return error(409, &format!("{count} replies are already being written on this machine; at most {MAX_RUNNING} at once")),
        Ok(Claim::Gone) => return error(404, "not found"),
        Err(_) => return error(500, "the message could not be sent"),
    };
    let title = preview(text);
    let _ = conn.execute("UPDATE ask_orq_chats SET last_message_at = ?2, title = CASE WHEN title = '' THEN ?3 ELSE title END WHERE id = ?1", params![chat.id, stamp, title]);
    let (proposal_lines, told) = proposal_news(conn, &chat.id);
    let (card_lines, given) = card_news(conn, &chat.id);
    let news = format!("{proposal_lines}{card_lines}");
    let stdin = if n == 1 {
        format!(
            "{news}{}{text}",
            context_prefix(roots, provider, project, &chat)
        )
    } else {
        format!("{news}{text}")
    };
    if settle_turn_settings(roots, conn, &chat.id).is_err() {
        end_turn(
            roots,
            &chat.id,
            n,
            "failed",
            Some("the chat's settings could not be written"),
        );
        return error(500, "the chat's settings could not be written");
    }
    match start_turn(roots, place, &chat, n, stdin) {
        Ok(pid) => {
            let _ = conn.execute(
                "UPDATE ask_orq_turns SET pid = ?3 WHERE chat_id = ?1 AND n = ?2",
                params![chat.id, n, pid],
            );
            for id in &told {
                let _ = conn.execute(
                    "UPDATE ask_orq_proposals SET told = 1 WHERE id = ?1 AND chat_id = ?2",
                    params![id, chat.id],
                );
            }
            for id in &given {
                let _ = conn.execute(
                    "UPDATE ask_orq_cards SET told = 1 WHERE id = ?1 AND chat_id = ?2",
                    params![id, chat.id],
                );
            }
            reply(202, json!({ "turn": n }))
        }
        Err(_) => {
            end_turn(
                roots,
                &chat.id,
                n,
                "failed",
                Some("the reply could not be started"),
            );
            error(500, "the reply could not be started")
        }
    }
}

/// Ends the chat's running turn: records it as stopped, then kills its process group.
fn stop(
    roots: &StorageRoots,
    conn: &Connection,
    project: &str,
    chat: &str,
    body: &[u8],
) -> Response {
    if let Err(refusal) = body_fields(body, &[]) {
        return refusal;
    }
    let chat = match found(conn, project, chat) {
        Ok(chat) => chat,
        Err(refusal) => return refusal,
    };
    let turn = conn
        .query_row(
            "SELECT n, pid FROM ask_orq_turns WHERE chat_id = ?1 AND state = 'running'",
            params![chat.id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<u32>>(1)?)),
        )
        .optional();
    match turn {
        Ok(Some((n, pid))) => {
            end_turn(roots, &chat.id, n, "stopped", Some("stopped from the web"));
            // A turn whose pid is not stored yet is killed by its watcher, which sees it is no longer running.
            if let Some(pid) = pid {
                kill_group(pid);
            }
            reply(200, json!({ "turn": n, "state": "stopped" }))
        }
        Ok(None) => error(409, "no reply is being written"),
        Err(_) => error(500, "the chat could not be read"),
    }
}

/// Deletes a chat with no reply being written: its row, its turns, rules, proposals and tool cards, and its folder of turn
/// files. The Claude
/// transcript under ~/.claude is left alone.
fn delete(
    roots: &StorageRoots,
    conn: &Connection,
    project: &str,
    chat: &str,
    body: &[u8],
) -> Response {
    if let Err(refusal) = body_fields(body, &[]) {
        return refusal;
    }
    let chat = match found(conn, project, chat) {
        Ok(chat) => chat,
        Err(refusal) => return refusal,
    };
    // One statement, so a message cannot start a turn between the check and the delete.
    let deleted = conn.execute(
        "DELETE FROM ask_orq_chats WHERE id = ?1 AND project = ?2 AND NOT EXISTS (SELECT 1 FROM ask_orq_turns WHERE chat_id = ?1 AND state = 'running')",
        params![chat.id, project],
    );
    match deleted {
        Ok(1) => {
            let _ = conn.execute(
                "DELETE FROM ask_orq_turns WHERE chat_id = ?1",
                params![chat.id],
            );
            let _ = conn.execute(
                "DELETE FROM ask_orq_rules WHERE chat_id = ?1",
                params![chat.id],
            );
            let _ = conn.execute(
                "DELETE FROM ask_orq_proposals WHERE chat_id = ?1",
                params![chat.id],
            );
            let _ = conn.execute(
                "DELETE FROM ask_orq_cards WHERE chat_id = ?1",
                params![chat.id],
            );
            let _ = conn.execute(
                "DELETE FROM ask_orq_chips WHERE chat_id = ?1",
                params![chat.id],
            );
            match std::fs::remove_dir_all(chat_dir(roots, &chat.id)) {
                Ok(()) => reply(200, json!({ "deleted": chat.id })),
                Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => {
                    reply(200, json!({ "deleted": chat.id }))
                }
                Err(_) => error(500, "the chat's files could not be deleted"),
            }
        }
        Ok(_) if running(conn, &chat.id) => error(409, "a reply is still being written"),
        Ok(_) => error(404, "not found"),
        Err(_) => error(500, "the chat could not be deleted"),
    }
}

enum Claim {
    Turn(i64),
    ChatBusy,
    MachineBusy(i64),
    Gone,
}

/// Records the chat's next turn as running, unless the chat or the machine is already writing as many replies as
/// it may. One statement, so two requests at once cannot both pass the checks.
fn claim_turn(conn: &Connection, chat: &str, text: &str, stamp: i64) -> rusqlite::Result<Claim> {
    let inserted = conn.execute(
        "INSERT INTO ask_orq_turns (chat_id, n, text, state, started_at)
         SELECT ?1, (SELECT COALESCE(MAX(n), 0) + 1 FROM ask_orq_turns WHERE chat_id = ?1), ?2, 'running', ?3
         WHERE EXISTS (SELECT 1 FROM ask_orq_chats WHERE id = ?1)
           AND NOT EXISTS (SELECT 1 FROM ask_orq_turns WHERE chat_id = ?1 AND state = 'running')
           AND (SELECT COUNT(*) FROM ask_orq_turns WHERE state = 'running') < ?4",
        params![chat, text, stamp, MAX_RUNNING],
    )?;
    if inserted == 1 {
        return conn
            .query_row(
                "SELECT MAX(n) FROM ask_orq_turns WHERE chat_id = ?1",
                params![chat],
                |row| row.get(0),
            )
            .map(Claim::Turn);
    }
    if !conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM ask_orq_chats WHERE id = ?1)",
        params![chat],
        |row| row.get::<_, bool>(0),
    )? {
        return Ok(Claim::Gone);
    }
    if running(conn, chat) {
        return Ok(Claim::ChatBusy);
    }
    conn.query_row(
        "SELECT COUNT(*) FROM ask_orq_turns WHERE state = 'running'",
        [],
        |row| row.get(0),
    )
    .map(Claim::MachineBusy)
}

/// The argv of turn `n` of `chat`, after the program.
fn turn_args(roots: &StorageRoots, place: &ChatPlace, chat: &Chat, n: i64) -> Vec<String> {
    let mut args: Vec<String> = ["-p", "--output-format", "stream-json", "--verbose"]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
    args.extend([
        if n == 1 { "--session-id" } else { "--resume" }.to_string(),
        chat.session_id.clone(),
    ]);
    args.extend(["--model".to_string(), chat.model.clone()]);
    if let Some(effort) = &chat.effort {
        args.extend(["--effort".to_string(), effort.clone()]);
    }
    for dir in [
        roots.state.join("runs"),
        roots.logs(),
        place.root.join(".claude").join("worktrees"),
    ] {
        args.extend(["--add-dir".to_string(), dir.display().to_string()]);
    }
    args.extend([
        "--settings".to_string(),
        chat_dir(roots, &chat.id)
            .join("settings.json")
            .display()
            .to_string(),
    ]);
    args.extend(["--permission-mode".to_string(), "dontAsk".to_string()]);
    // The tools a chat has at all, so settings it inherits from the user or the project cannot widen them, and
    // no MCP server but the chat's own `orq` one.
    args.extend([
        "--tools".to_string(),
        chat_tools().join(","),
        "--mcp-config".to_string(),
        mcp_config(&chat.id),
        "--strict-mcp-config".to_string(),
    ]);
    args
}

/// Starts turn `n` of `chat` detached in its own process group, its stdout kept in the turn's file, and watches
/// it until it ends or runs out of time. The pid of the turn's process.
fn start_turn(
    roots: &StorageRoots,
    place: &ChatPlace,
    chat: &Chat,
    n: i64,
    text: String,
) -> Result<u32, String> {
    let out =
        std::fs::File::create(turn_file(roots, &chat.id, n)).map_err(|error| error.to_string())?;
    let mut child = Command::new(&place.program)
        .args(turn_args(roots, place, chat, n))
        .current_dir(&place.root)
        .stdin(Stdio::piped())
        .stdout(out)
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|error| error.to_string())?;
    let pid = child.id();
    let (roots, chat_id, limit) = (roots.clone(), chat.id.clone(), place.time_limit);
    // The message goes in on a thread of its own: a process that never reads it must not hold up the watcher,
    // whose time limit then kills it (which ends the write too).
    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            let _ = stdin.write_all(text.as_bytes());
        });
    }
    std::thread::spawn(move || {
        let deadline = Instant::now() + limit;
        for poll in 1u64.. {
            match child.try_wait() {
                Ok(Some(status)) => {
                    match ended(status) {
                        None => end_turn(&roots, &chat_id, n, "done", None),
                        Some(reason) => end_turn(&roots, &chat_id, n, "failed", Some(&reason)),
                    }
                    return;
                }
                Err(_) => {
                    end_turn(
                        &roots,
                        &chat_id,
                        n,
                        "failed",
                        Some("the reply could not be watched"),
                    );
                    kill_group(pid);
                    let _ = child.wait();
                    return;
                }
                Ok(None) if Instant::now() >= deadline => {
                    end_turn(
                        &roots,
                        &chat_id,
                        n,
                        "stopped",
                        Some("the reply ran out of time"),
                    );
                    kill_group(pid);
                    let _ = child.wait();
                    return;
                }
                // Stopped (or marked interrupted) by someone else: make sure the process is gone too.
                Ok(None) if poll % 10 == 0 && !turn_running(&roots, &chat_id, n) => {
                    kill_group(pid);
                    let _ = child.wait();
                    return;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    });
    Ok(pid)
}

/// Why a turn's process that exited did not finish its reply; `None` when it exited cleanly. Only the status is
/// said: what the agent printed on stderr can quote anything.
fn ended(status: std::process::ExitStatus) -> Option<String> {
    use std::os::unix::process::ExitStatusExt;
    match (status.code(), status.signal()) {
        (Some(0), _) => None,
        (Some(code), _) => Some(format!(
            "the reply ended with an error (exit status {code})"
        )),
        (None, Some(signal)) => Some(format!("the reply was ended by signal {signal}")),
        (None, None) => Some("the reply ended with an error".to_string()),
    }
}

/// Kills the process group led by `pid`.
fn kill_group(pid: u32) {
    // SAFETY: killpg only sends a signal; a group that is gone is an error it returns.
    unsafe {
        libc::killpg(pid as libc::pid_t, libc::SIGKILL);
    }
}

/// Marks every turn still recorded as running as interrupted: called when the server starts, since the server
/// that watched them is gone. Their processes are left alone, as a pid recorded then may name another process now.
pub fn interrupt_running(roots: &StorageRoots) -> Result<usize, String> {
    // No orq.db means no chats: starting a server never creates one.
    if !roots.database().exists() {
        return Ok(0);
    }
    let conn = open(roots)?;
    conn.execute("UPDATE ask_orq_turns SET state = 'interrupted', reason = 'the server restarted while the reply was being written', ended_at = ?1 WHERE state = 'running'", params![now()])
        .map_err(|_| "the chats could not be updated".to_string())
}

/// Whether turn `n` of `chat` is still recorded as running; true when that cannot be read, so a watcher keeps going.
fn turn_running(roots: &StorageRoots, chat: &str, n: i64) -> bool {
    let Ok(conn) = open(roots) else { return true };
    conn.query_row(
        "SELECT state FROM ask_orq_turns WHERE chat_id = ?1 AND n = ?2",
        params![chat, n],
        |row| row.get::<_, String>(0),
    )
    .map_or(true, |state| state == "running")
}

/// Records how turn `n` of `chat` ended, unless something else already did.
fn end_turn(roots: &StorageRoots, chat: &str, n: i64, state: &str, reason: Option<&str>) {
    if let Ok(conn) = open(roots) {
        let _ = conn.execute("UPDATE ask_orq_turns SET state = ?3, reason = ?4, ended_at = ?5 WHERE chat_id = ?1 AND n = ?2 AND state = 'running'", params![chat, n, state, reason, now()]);
    }
}
