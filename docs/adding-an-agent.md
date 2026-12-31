# Adding an agent

A coding agent that speaks the [Agent Client Protocol](https://agentclientprotocol.com) (ACP) can build orq's
features. It needs one description, an `AgentPlugin` in `PLUGINS` in `crates/orq-agents/src/lib.rs`, and no other
change in orq. Descriptions are part of orq's code: none is read from a file or a project, because a description
decides what may run on this machine.

A plug-in only builds: it cannot give the second look at a delivery review, advise on a stopped run or draft with
orq, and its pull request is described from its commits. claude and pi are not plug-ins and stay as they are.

The first plug-in is Google Antigravity, `agy`, and it is the example below. It can also be a run's reviewer. That is
not part of its description: orq starts it for a review in a lock of its own, as it did before it could build.

## Before you add it

Try the real program by hand first. A stand-in written from its manual takes whatever orq gives it, and hides a start
command that the real one refuses.

1. Run the exact start command you mean to put in `start`, with its flags in that order, and send it `initialize` and
   `session/new`, one JSON message a line. It has to answer both and not end.
2. Look in the answer to `session/new` for the options of the model and the thinking level. The current values have to
   be the ones you started it with. If they are not, the agent ignores them at the start: leave them out of `start`.
3. Set another model and another level with `session/set_config_option`, and check that the answer shows them.

Then make the stand-in in the tests refuse and ignore what the real program does, as `write_agy_agent` in
`crates/orq-test-support/src/acp_agent.rs` does for `agy`.

## What to fill in

| Field | What it says | For `agy` |
| --- | --- | --- |
| `name` | The harness name that profiles and settings use. Not one orq already knows. | `agy` |
| `program` | The program to find on `PATH`. | `agy` |
| `start` | The arguments that make it speak ACP on its stdin and stdout. `{model}` and `{thinking}` stand for the run's choice. Leave them out when the agent takes them in the session; orq sets them there. Write an option and its level as one argument, `--thinking={thinking}`: orq leaves that argument out when no level was chosen. Never an option that makes the agent approve by itself. | `--no-server acp`. Without `--no-server` it could use a server that already runs, with settings orq does not know. It refuses that flag after `acp`, and ignores a model or a level given at the start, so orq sets both in the session. |
| `env` | Variables its sessions get beyond those every session has. | `SSH_CONNECTION`, as it reads its sign-in without a keyring only in an SSH session. |
| `own_settings` | Its settings in the person's home folder that could allow something orq refuses, or start something by themselves. See below. | Its permission rules, MCP servers, hooks and plug-ins under `.gemini`. |
| `own_files` | Two folders in the home folder that hold the agent's own files, if it asks before it uses them: one with a folder for each MCP server that describes its tools, one with a folder for each session's notes. A session may read the descriptions of the servers it was given, and read and write its own notes. | `mcp` and `brain` in `.gemini/antigravity-cli` |
| `thinking_levels` | The levels it takes, lowest first, as the agent itself names them. | `low`, `medium`, `high` |
| `list_models` | The arguments that make it print its models. | `models` |
| `offered_models` | Which of the printed models orq offers. | Google's own that take all three levels, each once and without the level in its name. It also prints Claude models. |
| `takes_model` | Whether orq runs it with this model. A person can write any model into a profile, also one that is not offered. | Only a name that starts with `gemini`, so no Claude model. |
| `tokens` | The token counts in an answer to `session/prompt`. `protocol_tokens` reads the protocol's own `usage`. | `protocol_tokens` |
| `tokens_are_totals` | Whether each answer counts the whole session so far, and not only its own turn. | `true` |
| `quota_errors` | Texts, in lower case, in its error when the quota is used up. orq looks for them in the error's message, its code (as `code 404`) and its data. | `resource_exhausted`, for example |
| `sign_in_errors` | The same when nobody is signed in. | `not signed in`, for example |
| `passing_errors` | The same for an error that goes away when the request is sent again. orq tries three more times. | `not_found` and `code 404`: Google at times answers this for a model it knows. |

`crates/orq-agents/tests/agents/plugins.rs` shows how a description is tested. Add a test for what is the agent's
own: which models it offers and how its counts and errors are read. For `agy`, `crates/orq-cli/tests/cli/agy_builder.rs`
also runs a feature from start to delivery with a stand-in for the program.

### The person's own settings

An agent usually reads rules, servers and hooks from the home folder too, and one of them could allow what orq
refuses. With `own_settings` the session gets a home folder of its own, in the run's folder and removed when the
session ends. Everything in the person's home folder is there as a link, the sign-in too, but for what
`own_settings` names:

- `folders`: the folders that hold the settings, from the home folder.
- `left_out`: the names left out of each of those folders.
- `replaced`: files orq writes itself, in the place of the person's.

The project's MCP servers still get the person's real home folder.

What the agent reads from the project is the project's: its `AGENTS.md` and the skills in `.agents/skills`. orq
refuses the agent's edits to the files there that set rules, servers or hooks.

## What orq does with it

- It starts the program in the run's worktree, with the run's environment and that of the project's Claude settings.
  Claude's own variables (`ANTHROPIC_*`, `CLAUDE_CODE_*`) in those settings are left out.
- It gives the session the MCP servers of `.mcp.json` that the project's settings approve. A server the agent cannot
  connect to is left out, and the log says so.
- It answers each permission request from the rules of the run's Claude settings: allowed and refused commands, and
  edits only inside the worktree and in the session's notes that `own_files` names. It then asks the project's `PreToolUse` hooks, the TDD edit guard among them.
  Other hooks, `PostToolUse` for example, are not run. What no rule allows is refused, and orq only ever allows or
  refuses once. The command `true` needs no rule, so `ls folder || true` is decided by `ls folder`.
- When a turn ends because of a refusal, it tells the agent what was refused and to go on. After three such turns in
  a row without progress, the run stops.
- When the agent reports an action as completed that the rules do not allow without a question, and it did not ask or
  orq refused it, the session ends and the run stops. So does a command that ran and failed without a question, and
  an action in progress that is another one than orq allowed for that call. One in progress before any question may
  still be asked for. One in progress after orq refused it does not end the session, as agy says so before it says
  that the action failed: only `completed` tells orq that a refused action was done.

An allowed command can do what the project's scripts can do. There is no lock around the agent.

## What to try with the real agent

orq's own tests use a small stand-in, so the first run with the real agent shows what they cannot. Sign in to the
agent, make a throwaway project with one small feature, add a profile for the agent, and start a run:

```
orq run <feature> --implementer <profile>
```

Then read the run's log, and check that:

1. The agent asks before every command, file change, MCP call and read outside the worktree. If it does not, look for
   its setting that makes it ask, and put that in `start`. Without it every run stops at the first action.
2. A request names what it is about: the command line, or the file's path. orq refuses what it cannot read, and the
   log shows what that was.
3. The model and thinking level are the ones you chose. A model or level the agent does not offer stops the run and
   lists the ones it does. An agent that answers with another one than orq set stops the run too.
4. A refused command does not end the build. Ask for one in the feature's description, `git push` for example.
5. The project's MCP servers are used, and their calls are allowed as in a Claude session.
6. The token counts on the run's page are close to what the agent itself says.
7. Signed out, the run stops and says to sign in. Do the same for a used-up quota when you meet one, and copy the
   exact words into the description.
8. Stopping the run from its page ends the agent and everything it started.
9. With `own_settings`: the agent is still signed in, and a rule, server or hook of your own does not show up in the
   run.
