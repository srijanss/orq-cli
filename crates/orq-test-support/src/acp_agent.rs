use std::path::Path;

use crate::write_executable;

/// What a turn of [`write_acp_agent`] can use. Texts go into JSON as they are, so they may hold no quote,
/// backslash or line end.
const FUNCTIONS: &str = r#"
log=$0.log
turn=0
calls=0
send() { printf '%s\n' "$1"; }
answer() { send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$1}"; }
fail() { send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":$1,\"message\":\"$2\"}}"; }
update() { send "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"s-1\",\"update\":$1}}"; }
say() { update "{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"$1\"}}"; }
end_turn() { answer "{\"stopReason\":\"${1:-end_turn}\"}"; }
status() { update "{\"sessionUpdate\":\"tool_call_update\",\"toolCallId\":\"call-$calls\",\"status\":\"$1\"}"; }
# ask <kind> <title> <rawInput> [more fields]: true when orq allows it.
ask() {
  calls=$((calls + 1))
  call="\"toolCallId\":\"call-$calls\",\"kind\":\"$1\",\"title\":\"$2\",\"rawInput\":$3$4"
  update "{\"sessionUpdate\":\"tool_call\",\"status\":\"pending\",$call}"
  send "{\"jsonrpc\":\"2.0\",\"id\":$((1000 + calls)),\"method\":\"session/request_permission\",\"params\":{\"sessionId\":\"s-1\",\"toolCall\":{$call},\"options\":[{\"optionId\":\"always\",\"name\":\"Always\",\"kind\":\"allow_always\"},{\"optionId\":\"yes\",\"name\":\"Yes\",\"kind\":\"allow_once\"},{\"optionId\":\"no\",\"name\":\"No\",\"kind\":\"reject_once\"}]}}"
  IFS= read -r reply || exit 0
  printf '%s\n' "$reply" >> "$log"
  case "$reply" in *'"yes"'*) status in_progress; return 0;; esac
  status failed
  return 1
}
# command <command line>: asks, and runs it when allowed.
command_line() {
  ask execute "$1" "{\"command\":\"$1\"}" || return 1
  sh -c "$1" >/dev/null 2>&1 </dev/null
  status completed
}
# edit <path> <text>: asks, and writes the file when allowed.
edit() {
  ask edit "Write $1" "{\"file_path\":\"$1\"}" ",\"content\":[{\"type\":\"diff\",\"path\":\"$1\",\"oldText\":null,\"newText\":\"$2\"}]" || return 1
  printf '%s\n' "$2" > "$1"
  status completed
}
"#;

const LOOP: &str = r#"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$log"
  id=${line#*\"id\":}
  id=${id%%[,\}]*}
  case "$line" in
    *'"method":"initialize"'*) on_initialize;;
    *'"method":"session/new"'*) on_new_session;;
    *'"method":"session/set_'*) answer '{"configOptions":[]}';;
    *'"method":"session/prompt"'*) turn=$((turn + 1)); on_prompt;;
  esac
done
"#;

/// Writes the program `path`: a coding agent that speaks the Agent Client Protocol and does in each turn what
/// the shell lines `turns` say, with `$turn` the turn's number and `$line` its request. They can use the
/// functions above: `say`, `command_line`, `edit`, `ask`, `status`, `update`, `end_turn`, `answer`, `fail`.
/// `before` runs first and may define `on_initialize` and `on_new_session` anew. Everything orq sends it goes
/// to `<path>.log`.
pub fn write_acp_agent(path: &Path, before: &str, turns: &str) {
    write_executable(
        path,
        &format!(
            r#"#!/bin/bash
{FUNCTIONS}
on_initialize() {{ answer '{{"protocolVersion":1,"agentCapabilities":{{}}}}'; }}
on_new_session() {{ answer '{{"sessionId":"s-1","configOptions":[{{"id":"model","name":"Model","category":"model","type":"select","currentValue":"small","options":[{{"value":"small","name":"Small"}},{{"value":"large","name":"Large"}}]}},{{"id":"effort","name":"Effort","category":"thought_level","type":"select","currentValue":"low","options":[{{"value":"low","name":"Low"}},{{"value":"high","name":"High"}}]}}]}}'; }}
{before}
on_prompt() {{
:
{turns}
}}
{LOOP}"#
        ),
    );
}
