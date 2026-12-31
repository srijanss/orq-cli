//! What an agent on the Agent Client Protocol may do: each action it asks for is read from what it says about
//! the tool call, and decided by the rules a Claude session of the same run has. What orq cannot read for
//! certain is refused.

use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;

use orq_agents::OwnFiles;
use serde_json::{json, Map, Value};

use crate::acp_commands::{parts, Word};
use crate::acp_hooks::Hooks;
use crate::allows_command;
use crate::conflict_fix::shell_words;
use crate::session_settings::glob_matches;

/// One thing the agent wants to do, or did.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Action {
    Command {
        line: String,
        /// The folder it runs in, when the agent names one.
        folder: Option<PathBuf>,
    },
    /// Files written, moved or deleted.
    Change {
        files: Vec<Changed>,
    },
    Read {
        paths: Vec<PathBuf>,
    },
    Fetch {
        url: String,
    },
    Mcp {
        server: String,
        tool: String,
        input: Value,
    },
    /// The agent's own thinking, which touches nothing.
    Think,
    /// Something orq cannot tell apart, by its title.
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Changed {
    pub(crate) path: PathBuf,
    /// The text before and after, as far as the agent says.
    pub(crate) old: Option<String>,
    pub(crate) new: Option<String>,
}

impl Action {
    /// The name of the tool a Claude session does the same with.
    pub(crate) fn tool(&self) -> String {
        match self {
            Action::Command { .. } => "Bash".to_string(),
            Action::Change { files } => {
                let whole = |file: &Changed| file.old.is_none() && file.new.is_some();
                if files.iter().all(whole) {
                    "Write".to_string()
                } else {
                    "Edit".to_string()
                }
            }
            Action::Read { .. } => "Read".to_string(),
            Action::Fetch { .. } => "WebFetch".to_string(),
            Action::Mcp { server, tool, .. } => format!("mcp__{server}__{tool}"),
            Action::Think => "think".to_string(),
            Action::Unknown(_) => "other".to_string(),
        }
    }

    /// Whether `done` is no more than this action, which was allowed. An agent may leave out a command's folder
    /// and a file's texts in what it did.
    pub(crate) fn covers(&self, done: &Action) -> bool {
        match (self, done) {
            (
                Action::Command { line, folder },
                Action::Command {
                    line: ran,
                    folder: ran_in,
                },
            ) => line == ran && (ran_in.is_none() || folder == ran_in),
            (Action::Change { files }, Action::Change { files: changed }) => {
                let allowed = |one: &Changed| files.iter().any(|file| file.path == one.path);
                !changed.is_empty() && changed.iter().all(allowed)
            }
            _ => self == done,
        }
    }

    /// What it is about, in a few words.
    pub(crate) fn about(&self) -> String {
        let list = |paths: Vec<&PathBuf>| {
            let paths: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
            paths.join(", ")
        };
        match self {
            Action::Command { line, .. } => line.clone(),
            Action::Change { files } => list(files.iter().map(|file| &file.path).collect()),
            Action::Read { paths } => list(paths.iter().collect()),
            Action::Fetch { url } => url.clone(),
            Action::Mcp { .. } => self.tool(),
            Action::Think => String::new(),
            Action::Unknown(title) => title.clone(),
        }
    }
}

/// The names agents give the field with a command.
const COMMAND_KEYS: [&str; 4] = ["command", "cmd", "commandline", "script"];
/// The names agents give the field with the folder a command runs in.
const FOLDER_KEYS: [&str; 5] = ["cwd", "workdir", "workingdirectory", "directory", "dir"];
/// The names agents give the field with what a search looks for or in.
const PATTERN_KEYS: [&str; 3] = ["pattern", "glob", "include"];

/// A field's name without its case and separators: agents write `file_path`, `filePath` and `FilePath`.
fn plain_key(key: &str) -> String {
    key.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// The text of the first field of `input` with one of the names `keys`.
fn text_of<'a>(input: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    input
        .iter()
        .filter(|(key, _)| keys.contains(&plain_key(key).as_str()))
        .find_map(|(_, value)| value.as_str())
}

/// The home folder of who orq runs as.
fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// The path `text` names in `cwd`. A tool of the agent's may read a leading `~` as a shell does, as a home
/// folder. One orq cannot be sure of, another user's or one below a home that is not known, stays as it is
/// written: a relative path, which [`Rules::real`] refuses.
fn path_in(cwd: &Path, text: &str) -> PathBuf {
    let Some(named) = text.strip_prefix('~') else {
        return cwd.join(text);
    };
    let (user, rest) = named.split_once('/').unwrap_or((named, ""));
    let home = home();
    if !user.is_empty() || !home.is_absolute() {
        return PathBuf::from(text);
    }
    // A second `/` would begin a new path.
    home.join(rest.trim_start_matches('/'))
}

/// What a tool call, as the agent described it, does. Relative paths are in `cwd`.
pub(crate) fn action_of(call: &Value, cwd: &Path) -> Action {
    let kind = call["kind"].as_str().unwrap_or("other");
    let title = call["title"].as_str().unwrap_or("").trim();
    let none = Map::new();
    let input = call["rawInput"].as_object().unwrap_or(&none);
    let changes = matches!(kind, "edit" | "delete" | "move");
    if !changes {
        if let Some(action) = mcp_call(title, kind, input) {
            return action;
        }
    }
    if let Some(line) = command_of(input, kind, title) {
        let folder = text_of(input, &FOLDER_KEYS).map(|folder| path_in(cwd, folder));
        return Action::Command { line, folder };
    }
    let files = changed_files(call, input, cwd);
    if changes || files.iter().any(|file| file.new.is_some()) {
        return Action::Change { files };
    }
    let mut paths: Vec<PathBuf> = files.into_iter().map(|file| file.path).collect();
    match kind {
        "search" => {
            // What is searched for is a path only when it names one that matters.
            let looked_for = input
                .iter()
                .filter(|(key, _)| PATTERN_KEYS.contains(&plain_key(key).as_str()))
                .filter_map(|(_, value)| value.as_str())
                .filter(|text| {
                    let path = Path::new(text);
                    let from_home = *text == "~" || (text.starts_with('~') && text.contains('/'));
                    from_home || path.is_absolute() || goes_up(path) || is_secret(path)
                });
            paths.extend(looked_for.map(|text| path_in(cwd, text)));
            Action::Read { paths }
        }
        "read" if !paths.is_empty() => Action::Read { paths },
        "fetch" => Action::Fetch {
            url: text_of(input, &["url", "uri"]).unwrap_or(title).to_string(),
        },
        "think" => Action::Think,
        _ => Action::Unknown(title.to_string()),
    }
}

/// The command line a call runs: a call that names one runs it, whatever its kind says.
fn command_of(input: &Map<String, Value>, kind: &str, title: &str) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    for (key, value) in input {
        if !COMMAND_KEYS.contains(&plain_key(key).as_str()) {
            continue;
        }
        let mut line = match value.as_array() {
            Some(list) => line_of(list),
            None => value.as_str().unwrap_or("").to_string(),
        };
        // Some agents give a program and its arguments apart.
        if let Some(arguments) = input.get("args").and_then(Value::as_array) {
            line = format!("{line} {}", shell_words(&words_of(arguments)));
        }
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    if lines.is_empty() && kind == "execute" {
        lines.push(title.trim_matches('`').to_string());
    }
    // Each of them is decided, as orq cannot know which one the agent runs.
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The command line that runs the words `list`: the one a shell among them is given, when that is all it does.
fn line_of(list: &[Value]) -> String {
    match words_of(list).as_slice() {
        [shell, option, line]
            if ["sh", "bash", "zsh"].contains(&shell.rsplit('/').next().unwrap_or(shell))
                && ["-c", "-lc"].contains(&option.as_str()) =>
        {
            line.clone()
        }
        words => shell_words(words),
    }
}

fn words_of(list: &[Value]) -> Vec<String> {
    let text = |word: &Value| word.as_str().map(str::to_string);
    list.iter()
        .map(|word| text(word).unwrap_or_else(|| word.to_string()))
        .collect()
}

/// The files a call names, with the texts of its diffs.
fn changed_files(call: &Value, input: &Map<String, Value>, cwd: &Path) -> Vec<Changed> {
    let mut files: Vec<Changed> = Vec::new();
    let mut add = |path: &str, old: Option<&str>, new: Option<&str>| {
        let path = path_in(cwd, path.strip_prefix("file://").unwrap_or(path));
        if new.is_none() && files.iter().any(|file| file.path == path) {
            return;
        }
        files.push(Changed {
            path,
            old: old.map(str::to_string),
            new: new.map(str::to_string),
        });
    };
    for part in call["content"].as_array().into_iter().flatten() {
        if let (true, Some(path)) = (part["type"] == "diff", part["path"].as_str()) {
            add(
                path,
                part["oldText"].as_str(),
                Some(part["newText"].as_str().unwrap_or("")),
            );
        }
    }
    for location in call["locations"].as_array().into_iter().flatten() {
        if let Some(path) = location["path"].as_str() {
            add(path, None, None);
        }
    }
    for (key, value) in input {
        let key = plain_key(key);
        let names_a_file = ["path", "file", "filename", "uri", "paths", "files"]
            .iter()
            .any(|end| key.ends_with(end))
            || ["source", "destination", "src", "dst", "dest", "folder"].contains(&key.as_str())
            || (call["kind"] == "search" && FOLDER_KEYS.contains(&key.as_str()));
        if !names_a_file {
            continue;
        }
        let one = std::slice::from_ref(value);
        for path in value.as_array().map_or(one, Vec::as_slice) {
            if let Some(path) = path.as_str() {
                add(path, None, None);
            }
        }
    }
    files
}

/// The call of an MCP tool: by the title `mcp__server__tool` or `tool (server MCP Server)`, or by its input. One
/// that names a command is none, whatever else it says.
fn mcp_call(title: &str, kind: &str, input: &Map<String, Value>) -> Option<Action> {
    let runs = |key: &String| COMMAND_KEYS.contains(&plain_key(key).as_str());
    if input.keys().any(runs) {
        return None;
    }
    let titled = title
        .strip_prefix("mcp__")
        .and_then(|name| name.split_once("__"))
        .or_else(|| {
            let (tool, server) = title.strip_suffix(" MCP Server)")?.split_once(" (")?;
            Some((server, tool))
        })
        .map(|(server, tool)| (server, tool, input));
    let named = || {
        let server = text_of(input, &["server", "servername", "mcpserver"])?;
        let tool = text_of(input, &["tool", "toolname"])?;
        let arguments = input.iter().find(|(key, _)| plain_key(key) == "arguments");
        let arguments = arguments.and_then(|(_, value)| value.as_object());
        Some((server, tool, arguments.unwrap_or(input)))
    };
    let (server, tool, input) = match kind {
        // The title of anything else that is executed can be the command itself.
        "execute" => named().filter(|(_, tool, _)| title == format!("MCP Tool {tool}"))?,
        _ => titled.or_else(named)?,
    };
    let plain = |name: &str| {
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    (plain(server) && plain(tool)).then(|| Action::Mcp {
        server: server.to_string(),
        tool: tool.to_string(),
        input: Value::Object(input.clone()),
    })
}

/// Whether a component of `path` is `..`.
fn goes_up(path: &Path) -> bool {
    path.components().any(|part| part == Component::ParentDir)
}

/// Whether `path`, relative to the folder it was found in, is a file that holds a sign-in or secrets.
fn is_secret(path: &Path) -> bool {
    let names: Vec<String> = path
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_string_lossy().to_lowercase()),
            _ => None,
        })
        .collect();
    let Some((name, folders)) = names.split_last() else {
        return false;
    };
    let secret_folder =
        |name: &String| [".ssh", ".gnupg", ".aws", ".kube", ".docker"].contains(&name.as_str());
    let config = names
        .windows(2)
        .any(|two| two[0] == ".config" && (two[1] == "gh" || two[1] == "gcloud"));
    if config || names.iter().any(secret_folder) {
        return true;
    }
    let example = [".example", ".sample", ".template", ".dist"]
        .iter()
        .any(|end| name.ends_with(end));
    let environment = name == ".env" || (name.starts_with(".env.") && !example);
    let key = name.starts_with("id_") && ["rsa", "dsa", "ecdsa", "ed25519"].contains(&&name[3..]);
    environment
        || key
        || [
            ".netrc",
            ".git-credentials",
            ".credentials.json",
            "credentials",
            "credentials.json",
            "oauth_creds.json",
        ]
        .contains(&name.as_str())
        || [".pem", ".key", ".p12", ".pfx"]
            .iter()
            .any(|end| name.ends_with(end))
        || (name == "auth.json" && folders.iter().any(|folder| folder.starts_with('.')))
}

/// Whether a change of `path`, relative to the worktree, changes what git, orq or a tool runs later.
fn is_protected(path: &Path) -> bool {
    let mut names = path
        .components()
        .map(|part| part.as_os_str().to_string_lossy());
    let Some(first) = names.next() else {
        return true;
    };
    let own = ["commands", "agents", "skills", "worktrees"];
    match first.as_ref() {
        ".claude" => names
            .next()
            .is_none_or(|name| !own.contains(&name.as_ref())),
        // The skills and instructions there may be changed, but not what sets the agent's own rules.
        ".agents" | ".agent" | "_agents" | "_agent" => names.next().is_none_or(|name| {
            [
                "settings.json",
                "mcp_config.json",
                "hooks.json",
                "hooks",
                "plugins",
                "extensions",
                "policies",
            ]
            .contains(&name.as_ref())
        }),
        ".gemini" | ".antigravity" | ".antigravitycli" => true,
        ".git" | ".vscode" | ".idea" | ".husky" => true,
        ".gitconfig" | ".gitmodules" | ".mcp.json" | "mcp_config.json" | ".claude.json"
        | ".bashrc" | ".bash_profile" | ".profile" | ".zshrc" | ".zprofile" | ".zshenv" => true,
        _ => false,
    }
}

/// Where the absolute `path` really leads: every link in it followed, as far as it exists. `None` for one
/// that goes through a link leading nowhere, as what is written there is made somewhere else.
fn real_path(path: &Path) -> Option<PathBuf> {
    let mut real = PathBuf::from("/");
    for part in path.components() {
        match part {
            Component::Normal(name) => {
                let next = real.join(name);
                real = match next.canonicalize() {
                    Ok(found) => found,
                    Err(_) if next.is_symlink() => return None,
                    Err(_) => next,
                };
            }
            Component::ParentDir => {
                real.pop();
            }
            _ => {}
        }
    }
    Some(real)
}

/// `path` as seen from the one of `folders` it is in. All are real paths.
fn within<'a>(folders: &[PathBuf], path: &'a Path) -> Option<&'a Path> {
    folders
        .iter()
        .find_map(|folder| path.strip_prefix(folder).ok())
}

/// Whether the path `names` is what `pattern` names, or is in a folder it names. `**` is any folders.
fn path_fits(pattern: &[&str], names: &[&str]) -> bool {
    match (pattern.split_first(), names.split_first()) {
        (None, _) => true,
        (Some((&"**", rest)), None) => path_fits(rest, names),
        (Some((&"**", rest)), Some((_, deeper))) => {
            path_fits(rest, names) || path_fits(pattern, deeper)
        }
        (Some(_), None) => false,
        (Some((first, rest)), Some((name, deeper))) => {
            glob_matches(first, name) && path_fits(rest, deeper)
        }
    }
}

/// The most files a pattern in a command may stand for.
const MOST_FILES: usize = 10_000;

/// The files the shell puts in place of `pattern`, an absolute path. It may find more than the shell: a
/// `?` and a `[...]` stand for any text here.
fn files_fitting(pattern: &Path) -> Result<Vec<PathBuf>, String> {
    let mut found = vec![PathBuf::from("/")];
    for part in pattern.components() {
        let name = match part {
            Component::Normal(name) => name.to_string_lossy(),
            Component::ParentDir => "..".into(),
            _ => continue,
        };
        if name == "**" {
            return Err(
                "it uses **: name the folders, or let the program find the files".to_string(),
            );
        }
        if !name.contains(['*', '?', '[']) {
            for path in &mut found {
                path.push(name.as_ref());
            }
            found.retain(|path| path.symlink_metadata().is_ok());
            continue;
        }
        let mut wide = name.replace('?', "*");
        if let (Some(from), Some(to)) = (wide.find('['), wide.rfind(']')) {
            if from < to {
                wide.replace_range(from..=to, "*");
            }
        }
        let mut next = Vec::new();
        for folder in &found {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let entry = entry.file_name();
                let entry = entry.to_string_lossy();
                if entry.starts_with('.') && !name.starts_with(['.', '[']) {
                    continue;
                }
                if glob_matches(&wide, &entry) {
                    next.push(folder.join(entry.as_ref()));
                }
            }
            if next.len() > MOST_FILES {
                return Err("a pattern in it stands for too many files: name fewer".to_string());
            }
        }
        found = next;
    }
    Ok(found)
}

const NOT_ALLOWED: &str = "no rule of this run allows it";

/// The rules of one session, read before its agent starts so nothing it writes changes them.
pub(crate) struct Rules {
    /// The real path of the worktree, and of the other folders its settings open.
    folders: Vec<PathBuf>,
    /// The real paths of the agent's own folders that it may read, and of those it may write too.
    descriptions: Vec<PathBuf>,
    notes: Vec<PathBuf>,
    home: PathBuf,
    allow: Vec<String>,
    deny: Vec<String>,
    hooks: Hooks,
}

impl Rules {
    /// The rules in the settings of `worktree`, a real path, with `extra` allowed too. `env` is the session's
    /// environment, for the hooks. Fails when settings cannot be read, as what they refuse is not known then.
    pub(crate) fn read(
        worktree: &Path,
        extra: &[String],
        env: &[(String, String)],
    ) -> Result<Rules, String> {
        let home = home();
        let mut project = Vec::new();
        for name in ["settings.json", "settings.local.json"] {
            project.push(settings(&worktree.join(".claude").join(name))?);
        }
        let mut rules = Rules {
            folders: vec![worktree.to_path_buf()],
            descriptions: Vec::new(),
            notes: Vec::new(),
            allow: extra.to_vec(),
            // What the owner of this machine refuses everywhere is refused here too.
            deny: rules_in(&settings(&home.join(".claude/settings.json"))?, "deny"),
            home,
            hooks: Hooks::new(worktree.to_path_buf(), env),
        };
        for settings in &project {
            rules.allow.extend(rules_in(settings, "allow"));
            rules.deny.extend(rules_in(settings, "deny"));
            // Nobody is there to be asked.
            rules.deny.extend(rules_in(settings, "ask"));
            for folder in rules_in(settings, "additionalDirectories") {
                let folder = match folder.strip_prefix("~/") {
                    Some(rest) => rules.home.join(rest),
                    None => worktree.join(folder),
                };
                rules.folders.extend(folder.canonicalize());
            }
        }
        // One settings file can turn off the hooks of both.
        if !project.iter().any(|one| one["disableAllHooks"] == true) {
            project.iter().for_each(|one| rules.hooks.add(one));
        }
        Ok(rules)
    }

    /// Opens what the session `session` needs of the agent's `own` files in the home folder `home`: the
    /// descriptions of the MCP servers `servers` and its own notes.
    pub(crate) fn open_own<'a>(
        &mut self,
        own: &OwnFiles,
        home: &Path,
        servers: impl Iterator<Item = &'a str>,
        session: &str,
    ) {
        // Only what holds the folder is followed: one that is a link itself would open what it leads to.
        let folder = |of: &str, name: &str| {
            let mut parts = Path::new(name).components();
            let one = matches!(parts.next(), Some(Component::Normal(_))) && parts.next().is_none();
            let of = home.join(of);
            (one && of.is_absolute())
                .then(|| real_path(&of))
                .flatten()
                .map(|of| of.join(name))
        };
        self.descriptions
            .extend(servers.filter_map(|server| folder(own.descriptions, server)));
        self.notes.extend(folder(own.notes, session));
    }

    /// Whether the agent may do `action` in the session `session`, by the rules and then the project's hooks,
    /// or why not. `stop` ends the wait for a hook.
    pub(crate) fn decide(
        &self,
        action: &Action,
        session: &str,
        stop: &AtomicBool,
    ) -> Result<(), String> {
        self.allows(action)?;
        for tools in self.as_claude_tools(action) {
            self.hooks.ask(&tools, session, stop)?;
        }
        Ok(())
    }

    /// Whether the rules allow `action`, or why not.
    pub(crate) fn allows(&self, action: &Action) -> Result<(), String> {
        match action {
            Action::Command { line, folder } => self.allows_line(line, folder.as_deref()),
            Action::Change { files } if files.is_empty() => {
                Err("it does not say which file it changes".to_string())
            }
            Action::Change { files } => files
                .iter()
                .try_for_each(|file| self.may_change(&file.path)),
            Action::Read { paths } => paths
                .iter()
                .try_for_each(|path| self.may_read(&self.real(path)?)),
            Action::Fetch { url } => self.may_fetch(url),
            Action::Mcp { server, .. } => {
                let (whole, name) = (format!("mcp__{server}"), action.tool());
                let names = |rules: &[String]| {
                    rules.iter().any(|rule| {
                        *rule == whole || (rule.starts_with("mcp__") && glob_matches(rule, &name))
                    })
                };
                if names(&self.allow) && !names(&self.deny) {
                    Ok(())
                } else {
                    Err(NOT_ALLOWED.to_string())
                }
            }
            Action::Think => Ok(()),
            Action::Unknown(_) => Err("orq cannot tell what it does".to_string()),
        }
    }

    /// The tools Claude could do `action` with, each with its input: hooks may check any of them. One list
    /// for each file changed or read.
    fn as_claude_tools(&self, action: &Action) -> Vec<Vec<(String, Value)>> {
        let one = |input: Value| vec![vec![(action.tool(), input)]];
        match action {
            Action::Command { line, .. } => one(json!({"command": line})),
            Action::Change { files } => files
                .iter()
                .map(|file| {
                    let path = real_path(&file.path).unwrap_or_else(|| file.path.clone());
                    let new = file.new.as_deref().unwrap_or("");
                    let old = file.old.as_deref().unwrap_or("");
                    let write = json!({"file_path": path, "content": new});
                    let edit = json!({"file_path": path, "old_string": old, "new_string": new});
                    let mut tools = vec![("Write".to_string(), write), ("Edit".to_string(), edit)];
                    if action.tool() == "Edit" {
                        tools.reverse();
                    }
                    tools
                })
                .collect(),
            Action::Read { paths } => paths
                .iter()
                .map(|path| vec![(action.tool(), json!({"file_path": path}))])
                .collect(),
            Action::Fetch { url } => one(json!({"url": url})),
            Action::Mcp { input, .. } => one(input.clone()),
            Action::Think | Action::Unknown(_) => Vec::new(),
        }
    }

    fn denies(&self, tool: &str) -> bool {
        self.deny.iter().any(|rule| rule == tool)
    }

    /// Whether every command of `line` is allowed, and the files it names may be read.
    fn allows_line(&self, line: &str, folder: Option<&Path>) -> Result<(), String> {
        let mut here = match folder {
            Some(folder) => self.open_folder(&self.real(folder)?)?,
            None => self.folders[0].clone(),
        };
        let parts = parts(line)?;
        // Only what runs in any case, before all else, is known to have moved the shell.
        let mut only_moved = true;
        for (at, part) in parts.iter().enumerate() {
            if part.words[0].text == "cd" {
                let last = at + 1 == parts.len();
                let [_, target] = part.words.as_slice() else {
                    return Err("it uses cd without naming one folder".to_string());
                };
                if !only_moved || !(part.then || last) {
                    return Err(
                        "it changes the folder after another command: put cd first".to_string()
                    );
                }
                here = self.open_folder(&self.real(&self.named(
                    &target.text,
                    target.home,
                    &here,
                )?)?)?;
                continue;
            }
            only_moved = false;
            // It does nothing, and agents end a line with it: `ls folder || true`.
            let does_nothing = part.words[0].text == "true";
            for command in [part.raw(), part.text()] {
                let allowed = does_nothing
                    || allows_command(&self.allow, &command)
                    || self.allow.iter().any(|rule| rule == "Bash");
                if self.denies("Bash") || allows_command(&self.deny, &command) || !allowed {
                    return Err(match parts.len() {
                        1 => NOT_ALLOWED.to_string(),
                        _ => format!("no rule of this run allows {command}"),
                    });
                }
            }
            for word in &part.words[1..] {
                self.may_name(word, &here)?;
            }
        }
        Ok(())
    }

    /// `folder`, a real path, when a command may run in it.
    fn open_folder(&self, folder: &Path) -> Result<PathBuf, String> {
        if self.inside(folder).is_some() && folder.is_dir() {
            Ok(folder.to_path_buf())
        } else {
            Err(format!(
                "{} is not a folder in the worktree",
                folder.display()
            ))
        }
    }

    /// The path that `text` names in the folder `here`; `home` when the shell reads a leading `~` in it.
    fn named(&self, text: &str, home: bool, here: &Path) -> Result<PathBuf, String> {
        match text.strip_prefix('~').filter(|_| home) {
            None => Ok(here.join(text)),
            Some("") => Ok(self.home.clone()),
            Some(rest) => match rest.strip_prefix('/') {
                // A second `/` would begin a new path.
                Some(rest) => Ok(self.home.join(rest.trim_start_matches('/'))),
                None => Err(format!("it names the home folder of another user: {text}")),
            },
        }
    }

    /// Where `path` really leads. A relative one is refused: every path is made absolute but one in a home
    /// folder that is not known.
    fn real(&self, path: &Path) -> Result<PathBuf, String> {
        if !path.is_absolute() {
            return Err(format!(
                "it names a home folder orq cannot be sure of: {}",
                path.display()
            ));
        }
        real_path(path)
            .ok_or_else(|| format!("{} goes through a link that leads nowhere", path.display()))
    }

    /// Whether a command may have `word` as an argument: every path it can name must be one the agent may
    /// read. A program can take a path by itself, after an option's `=` or letter, or after a `:`.
    fn may_name(&self, word: &Word, here: &Path) -> Result<(), String> {
        let text = word.text.as_str();
        let mut named = vec![(text, word.home)];
        if let Some((_, value)) = text.split_once('=') {
            named.push((value, value.starts_with('~')));
        }
        if let Some((_, value)) = text.rsplit_once(':') {
            named.push((value, false));
        }
        let mut letters = text.chars();
        if letters.next() == Some('-') && letters.next().is_some_and(|letter| letter != '-') {
            named.push((letters.as_str(), false));
        }
        for (text, home) in named {
            if text.is_empty() || text == "/dev/null" {
                continue;
            }
            let path = self.named(text, home, here)?;
            let real = self.real(&path)?;
            if word.pattern {
                for file in files_fitting(&path)? {
                    self.may_read(&self.real(&file)?)?;
                }
            }
            // An argument that only looks like a path, as a web address's does, names nothing that is there.
            let new_file = Path::new(text).is_absolute()
                && real
                    .parent()
                    .is_some_and(|folder| folder.parent().is_some() && folder.exists());
            let a_path = home || goes_up(Path::new(text)) || new_file || real.exists();
            if a_path || self.inside(&real).is_some() {
                self.may_read(&real)?;
            }
        }
        Ok(())
    }

    /// `path`, a real one, as seen from the open folder it is in.
    fn inside<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        within(&self.folders, path)
    }

    /// Whether a rule for one of `tools` in `rules` names `path`, a real one.
    fn names(&self, rules: &[String], tools: &[&str], path: &Path) -> bool {
        let Some(path) = path.to_str() else {
            return false;
        };
        let names: Vec<&str> = path.split('/').filter(|name| !name.is_empty()).collect();
        rules.iter().any(|rule| {
            let Some((tool, pattern)) = rule.strip_suffix(')').and_then(|r| r.split_once('('))
            else {
                return false;
            };
            tools.contains(&tool) && {
                let pattern = self.absolute(pattern).replace('?', "*");
                let pattern: Vec<&str> =
                    pattern.split('/').filter(|name| !name.is_empty()).collect();
                path_fits(&pattern, &names)
            }
        })
    }

    /// A rule's path pattern from the root on: `//` begins one, `~/` is in the home folder, `/` and `./` in
    /// the worktree, and a name alone is anywhere in the worktree.
    fn absolute(&self, pattern: &str) -> String {
        if let Some(rest) = pattern.strip_prefix("//") {
            return format!("/{rest}");
        }
        if let Some(rest) = pattern.strip_prefix("~/") {
            return format!("{}/{rest}", self.home.display());
        }
        let worktree = self.folders[0].display();
        let anywhere = !pattern.trim_end_matches('/').contains('/');
        let pattern = pattern.strip_prefix("./").unwrap_or(pattern);
        match anywhere {
            true => format!("{worktree}/**/{pattern}"),
            false => format!("{worktree}/{pattern}"),
        }
    }

    /// Whether the agent may read `path`, a real one.
    fn may_read(&self, path: &Path) -> Result<(), String> {
        let inside = self
            .inside(path)
            .or_else(|| within(&self.descriptions, path))
            .or_else(|| within(&self.notes, path));
        self.not_secret(path, inside)?;
        if self.denies("Read") || self.names(&self.deny, &["Read"], path) {
            return Err(format!(
                "the project's rules refuse reading {}",
                path.display()
            ));
        }
        // What may be edited may be read, as the file a session ends its work with.
        if inside.is_some() || self.names(&self.allow, &["Read", "Edit", "Write"], path) {
            return Ok(());
        }
        Err(format!(
            "{} is outside the worktree and no rule of this run allows reading it",
            path.display()
        ))
    }

    fn not_secret(&self, path: &Path, inside: Option<&Path>) -> Result<(), String> {
        if is_secret(inside.unwrap_or(path)) {
            return Err(format!(
                "{} can hold a sign-in or secrets, which no agent may read or change",
                path.display()
            ));
        }
        Ok(())
    }

    /// Whether the agent may write, move or delete the file `path`.
    fn may_change(&self, path: &Path) -> Result<(), String> {
        const TOOLS: [&str; 2] = ["Edit", "Write"];
        let path = &self.real(path)?;
        let inside = self.inside(path);
        let note = within(&self.notes, path);
        self.not_secret(path, inside.or(note))?;
        if inside.is_some_and(is_protected) {
            return Err(format!(
                "{} sets what git, orq or an editor runs, which no agent may change",
                path.display()
            ));
        }
        if path.is_dir() {
            return Err(format!(
                "{} is a folder: change its files one by one",
                path.display()
            ));
        }
        let every = |rules: &[String]| {
            TOOLS
                .iter()
                .any(|tool| rules.iter().any(|rule| rule == tool))
        };
        if every(&self.deny) || self.names(&self.deny, &TOOLS, path) {
            return Err(format!(
                "the project's rules refuse changing {}",
                path.display()
            ));
        }
        let open = note.is_some() || (inside.is_some() && every(&self.allow));
        if open || self.names(&self.allow, &TOOLS, path) {
            return Ok(());
        }
        Err(match inside {
            Some(_) => NOT_ALLOWED.to_string(),
            None => format!("{} is outside the worktree", path.display()),
        })
    }

    fn may_fetch(&self, url: &str) -> Result<(), String> {
        let host = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
            .and_then(|rest| rest.split(['/', '?', '#', '\\']).next())
            .map(|host| host.rsplit('@').next().unwrap_or(host))
            .map(|host| host.split(':').next().unwrap_or(host).to_lowercase());
        let names = |rules: &[String]| {
            rules.iter().any(|rule| {
                rule == "WebFetch"
                    || host
                        .as_ref()
                        .is_some_and(|host| *rule == format!("WebFetch(domain:{host})"))
            })
        };
        if host.is_some() && names(&self.allow) && !names(&self.deny) {
            Ok(())
        } else {
            Err(NOT_ALLOWED.to_string())
        }
    }
}

/// The settings in `path`; nothing when there is no such file.
pub(crate) fn settings(path: &Path) -> Result<Value, String> {
    let cannot = |why: String| {
        format!(
            "{} cannot be read ({why}), so orq does not know what this session may do. Repair it, then resume \
             the run",
            path.display()
        )
    };
    match std::fs::read(path) {
        Ok(text) => serde_json::from_slice(&text).map_err(|error| cannot(error.to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Value::Null),
        Err(error) => Err(cannot(error.to_string())),
    }
}

/// The texts in the list `list` of the permissions in `settings`.
fn rules_in(settings: &Value, list: &str) -> Vec<String> {
    let rules = settings["permissions"][list].as_array();
    let texts = rules.into_iter().flatten().filter_map(Value::as_str);
    texts.map(str::to_string).collect()
}
