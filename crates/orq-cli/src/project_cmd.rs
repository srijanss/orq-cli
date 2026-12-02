//! `orq project setup --repo <path> [--language rust|python|js] [--yes]`: gets an existing
//! repository ready for orq: its MCPs through `mcpctl setup --all`, `.tdd-config.json`'s adapter
//! and test folder, an empty ledger and the local-tooling `.gitignore` lines. Nothing is installed
//! and nothing is committed.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use crate::{fail, pipeline::find_program, printable, usage_error};

const CONFIG: &str = ".tdd-config.json";
const LEDGER: &str = ".tdd-features.json";
const GITIGNORE: &str = ".gitignore";
const MCPCTL_CONFIG: &str = ".mcpctl.toml";
const MCPCTL_LOCK: &str = ".mcpctl.lock";
/// The longest piece of mcpctl's output a failure quotes.
const MAX_LINE: usize = 300;

/// The local-tooling lines orq-cli's own `.gitignore` carries, under its heading.
const GITIGNORE_HEADING: &str = "# Local AI tooling config (kept per-machine, not shared)";
const GITIGNORE_LINES: [&str; 10] = [
    ".agents/",
    ".claude/",
    ".codex/",
    ".pi/",
    ".project-mcp/",
    ".mcp.json",
    ".tdd-*.json",
    ".tdd-*.lock",
    ".tdd-session.log",
    ".mcpctl.*",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Language {
    Rust,
    Python,
    Js,
}

impl Language {
    fn name(self) -> &'static str {
        match self {
            Language::Rust => "rust",
            Language::Python => "python",
            Language::Js => "js",
        }
    }

    fn adapter(self) -> &'static str {
        match self {
            Language::Rust => "cargo-adapter",
            Language::Python => "pytest-adapter",
            Language::Js => "vitest-adapter",
        }
    }

    fn parse(name: &str) -> Option<Language> {
        match name {
            "rust" => Some(Language::Rust),
            "python" => Some(Language::Python),
            "js" => Some(Language::Js),
            _ => None,
        }
    }

    /// A typed answer to the language question: a name in any case, `ts` or `js/ts` too.
    fn from_answer(answer: &str) -> Option<Language> {
        match answer.trim().to_ascii_lowercase().as_str() {
            "js/ts" | "ts" => Some(Language::Js),
            other => Language::parse(other),
        }
    }

    /// The tools a setup needs: git, mcpctl and uv (the MCPs are Python) always, then the
    /// language's own.
    fn tools(self) -> Vec<&'static str> {
        let own: &[&str] = match self {
            Language::Rust => &["cargo"],
            Language::Python => &[],
            Language::Js => &["node", "npm"],
        };
        ["git", "mcpctl", "uv"].iter().chain(own).copied().collect()
    }

    /// The language a repository's manifest names: `Cargo.toml`, `pyproject.toml`, `package.json`.
    fn detect(root: &Path) -> Option<Language> {
        [
            ("Cargo.toml", Language::Rust),
            ("pyproject.toml", Language::Python),
            ("package.json", Language::Js),
        ]
        .into_iter()
        .find(|(manifest, _)| root.join(manifest).is_file())
        .map(|(_, language)| language)
    }
}

/// Asks for the language on the terminal, offering `detected` as the default an empty answer
/// takes; an error when nothing is chosen or the answer names no language.
fn ask_language(detected: Option<Language>) -> Result<Language, String> {
    use std::io::{BufRead, Read, Write};
    let default = detected.map_or(String::new(), |language| format!(" [{}]", language.name()));
    eprint!("Language: Rust, Python, JS/TS (rust|python|js){default}: ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin()
        .lock()
        .take(256)
        .read_line(&mut answer)
        .map_err(|err| format!("cannot read the answer: {err}"))?;
    if answer.trim().is_empty() {
        return detected.ok_or_else(|| {
            "no language chosen and none detected: pass --language rust|python|js".to_string()
        });
    }
    Language::from_answer(&answer).ok_or_else(|| {
        format!(
            "{} is not a language orq sets up: answer rust, python or js",
            answer.trim()
        )
    })
}

/// What to install to get `tool`; orq installs nothing itself.
fn install_hint(tool: &str) -> &'static str {
    match tool {
        "git" => "install git (https://git-scm.com)",
        "mcpctl" => "install mcpctl, the MCP manager, and put it on PATH",
        "uv" => "install uv (https://docs.astral.sh/uv/), which runs the MCPs",
        "cargo" => "install Rust with rustup (https://rustup.rs)",
        "node" | "npm" => "install Node.js, which brings npm (https://nodejs.org)",
        _ => "install it",
    }
}

fn missing_tool(tool: &str) -> String {
    format!(
        "{tool} is not on PATH: {}; orq installs nothing",
        install_hint(tool)
    )
}

/// Checks every tool the language needs is on PATH and returns where mcpctl is; otherwise the
/// first one missing and what to install.
fn check_tools(language: Language) -> Result<PathBuf, String> {
    let mut mcpctl = None;
    for tool in language.tools() {
        let Some(program) = find_program(tool) else {
            return Err(missing_tool(tool));
        };
        if tool == "mcpctl" {
            mcpctl = Some(program);
        }
    }
    Ok(mcpctl.expect("mcpctl is one of every language's tools"))
}

/// What the setup did, for the closing summary.
#[derive(Default)]
struct Report {
    written: Vec<String>,
    kept: Vec<String>,
}

pub(crate) fn project_setup(args: &[OsString]) -> ExitCode {
    let mut repo: Option<PathBuf> = None;
    let mut chosen: Option<Language> = None;
    let mut yes = false;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.to_str() {
            Some("--repo") => match rest.next() {
                Some(path) => repo = Some(PathBuf::from(path)),
                None => return usage_error(),
            },
            Some("--language") => match rest
                .next()
                .and_then(|v| v.to_str())
                .and_then(Language::parse)
            {
                Some(language) => chosen = Some(language),
                None => return usage_error(),
            },
            Some("--yes") => yes = true,
            _ => return usage_error(),
        }
    }
    let Some(repo) = repo else {
        return usage_error();
    };
    // git reads the repository, so it is looked for first.
    if find_program("git").is_none() {
        return fail(missing_tool("git"));
    }
    let project = match orq_git::resolve_project(&repo) {
        Ok(project) => project,
        Err(orq_git::ResolveError::NotARepository { path }) => {
            return fail(format!(
                "{} is not a git repository: run git init there first",
                path.display()
            ))
        }
        Err(orq_git::ResolveError::GitUnavailable { path, message }) => {
            return fail(format!(
                "cannot read the git repository at {}: {message}",
                path.display()
            ))
        }
    };
    if project.is_linked_worktree {
        let main = orq_git::main_checkout_root(&project).map_or_else(
            || "its main checkout".to_string(),
            |p| p.display().to_string(),
        );
        return fail(format!(
            "{} is a linked worktree: run orq project setup in the main checkout ({main})",
            project.root.display()
        ));
    }
    let root = project.root;
    let language = match (chosen, Language::detect(&root)) {
        (Some(language), _) => language,
        (None, detected) if !yes => match ask_language(detected) {
            Ok(language) => language,
            Err(message) => return fail(message),
        },
        (None, Some(detected)) => detected,
        (None, None) => {
            return fail(
                "no language detected (no Cargo.toml, pyproject.toml or package.json): \
                 pass --language rust|python|js",
            )
        }
    };
    let mcpctl = match check_tools(language) {
        Ok(mcpctl) => mcpctl,
        Err(message) => return fail(message),
    };
    if let Err(message) = check_regular_files(&root) {
        return fail(message);
    }
    // The config as it is, byte for byte, so it can be put back whatever mcpctl's scaffold does.
    let config_bytes = match read_bytes(&root.join(CONFIG)) {
        Ok(bytes) => bytes,
        Err(err) => return fail(format!("cannot read {CONFIG}: {err}")),
    };
    let config_before = match config_bytes.as_deref().map(parse_config).transpose() {
        Ok(config) => config,
        Err(message) => return fail(message),
    };
    let mut report = Report::default();

    let ran_mcpctl = !root.join(MCPCTL_CONFIG).exists();
    // The lock as it is, so a failed mcpctl run that rewrote it leaves its pins as they were. It
    // is read only when it is a regular file: a FIFO there would block the read forever.
    let lock_before = if ran_mcpctl {
        if let Err(message) = check_regular_file(&root, MCPCTL_LOCK) {
            return fail(message);
        }
        match read_bytes(&root.join(MCPCTL_LOCK)) {
            Ok(bytes) => bytes,
            Err(err) => return fail(format!("cannot read {MCPCTL_LOCK}: {err}")),
        }
    } else {
        None
    };
    // A failed setup puts the config and lock back and takes away what this run's mcpctl made,
    // so the next run sets the MCPs up again instead of keeping a half-made `.mcpctl.toml`.
    let undo = |message: String| {
        let mut message = message;
        let config = root.join(CONFIG);
        let put_back = match &config_bytes {
            Some(bytes) => write_replacing(&config, bytes),
            None if ran_mcpctl => remove_if_there(&config),
            None => Ok(()),
        };
        match put_back {
            Ok(()) if config_bytes.is_some() => {
                message.push_str(&format!("; {CONFIG} was put back as it was"))
            }
            Ok(()) => {}
            Err(err) => message.push_str(&format!("; {CONFIG} could not be put back: {err}")),
        }
        if ran_mcpctl {
            if let Err(err) = remove_if_there(&root.join(MCPCTL_CONFIG)) {
                message.push_str(&format!("; {MCPCTL_CONFIG} could not be removed: {err}"));
            }
            let lock = root.join(MCPCTL_LOCK);
            match &lock_before {
                Some(bytes) => {
                    if let Err(err) = write_replacing(&lock, bytes) {
                        message.push_str(&format!("; {MCPCTL_LOCK} could not be put back: {err}"));
                    }
                }
                None => {
                    if let Err(err) = remove_if_there(&lock) {
                        message.push_str(&format!("; {MCPCTL_LOCK} could not be removed: {err}"));
                    }
                }
            }
        }
        fail(message)
    };

    if ran_mcpctl {
        if let Err(message) = run_mcpctl(&mcpctl, &root) {
            return undo(message);
        }
        report
            .written
            .push(format!("{MCPCTL_CONFIG} (mcpctl setup --all)"));
    } else {
        report
            .kept
            .push(format!("{MCPCTL_CONFIG} (mcpctl setup not run)"));
    }

    let adapter = match write_config(&root, language, config_before.as_ref(), &mut report) {
        Ok(adapter) => adapter,
        Err(message) => return undo(message),
    };

    match write_ledger(&root) {
        Ok(true) => report.written.push(LEDGER.to_string()),
        Ok(false) => report.kept.push(LEDGER.to_string()),
        Err(err) => return fail(format!("cannot write {LEDGER}: {err}")),
    }

    match append_gitignore(&root) {
        Ok(true) => report.written.push(GITIGNORE.to_string()),
        Ok(false) => report
            .kept
            .push(format!("{GITIGNORE} (its lines were there)")),
        Err(err) => return fail(format!("cannot write {GITIGNORE}: {err}")),
    }

    let none = |list: &[String]| {
        if list.is_empty() {
            "none".to_string()
        } else {
            list.join(", ")
        }
    };
    println!("language: {}", language.name());
    println!("adapter: {}", printable(&adapter));
    println!("MCP versions locked: {}", none(&locked_versions(&root)));
    println!("written: {}", none(&report.written));
    println!("kept: {}", none(&report.kept));
    if report.written.iter().any(|name| name == GITIGNORE) {
        println!("orq commits nothing: commit {GITIGNORE} yourself");
    }
    ExitCode::SUCCESS
}

/// Writes `.tdd-features.json` as an empty ledger when there is none; `false` when one was kept.
fn write_ledger(root: &Path) -> std::io::Result<bool> {
    use std::io::Write;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(LEDGER))
    {
        Ok(mut file) => file.write_all(b"[]\n").map(|()| true),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(err) => Err(err),
    }
}

/// Runs `mcpctl setup --all` in the repository; on failure, the error carries its last line.
fn run_mcpctl(mcpctl: &Path, root: &Path) -> Result<(), String> {
    let output = Command::new(mcpctl)
        .args(["setup", "--all"])
        .current_dir(root)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("mcpctl setup --all could not be started: {err}"))?;
    if output.status.success() {
        return Ok(());
    }
    let last_line = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes)
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty())
            .map(|line| line.chars().take(MAX_LINE).collect::<String>())
    };
    match last_line(&output.stderr).or_else(|| last_line(&output.stdout)) {
        Some(line) => Err(format!("mcpctl setup --all failed: {line}")),
        None => Err(format!("mcpctl setup --all failed ({})", output.status)),
    }
}

type ConfigObject = serde_json::Map<String, serde_json::Value>;

fn remove_if_there(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// A file's bytes, `None` when there is none.
fn read_bytes(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn parse_config(bytes: &[u8]) -> Result<ConfigObject, String> {
    match serde_json::from_slice::<serde_json::Value>(bytes) {
        Ok(serde_json::Value::Object(object)) => Ok(object),
        Ok(_) => Err(format!("{CONFIG} is not a JSON object")),
        Err(err) => Err(format!("{CONFIG} is not valid JSON: {err}")),
    }
}

/// The repository's `.tdd-config.json` as it is, `None` when there is none.
fn read_config(root: &Path) -> Result<Option<ConfigObject>, String> {
    read_bytes(&root.join(CONFIG))
        .map_err(|err| format!("cannot read {CONFIG}: {err}"))?
        .as_deref()
        .map(parse_config)
        .transpose()
}

/// Fills what `.tdd-config.json` is missing of the adapter and test folder, keeping every key it
/// has, and returns the adapter it ends with. `before` is the config as it was before mcpctl ran:
/// its keys win over what mcpctl's scaffold wrote.
fn write_config(
    root: &Path,
    language: Language,
    before: Option<&ConfigObject>,
    report: &mut Report,
) -> Result<String, String> {
    let path = root.join(CONFIG);
    let scaffolded = read_config(root)?;
    let mut object = scaffolded.clone().unwrap_or_default();
    if let Some(before) = before {
        object.extend(before.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    // A Rust workspace keeps each crate's tests beside it, and sweeps only what a change touches.
    let workspace = language == Language::Rust && root.join("crates").is_dir();
    let mut wanted = vec![("adapter", language.adapter())];
    if workspace {
        wanted.push(("defaultTestDir", "crates/*/tests/"));
        wanted.push(("regressionScopeDefault", "changed"));
    } else {
        wanted.push(("defaultTestDir", "tests/"));
    }
    for (key, value) in wanted {
        // A key the repository had before is its own; one only the scaffold wrote is set.
        if !before.is_some_and(|before| before.contains_key(key)) {
            object.insert(key.into(), value.into());
        }
    }
    let adapter = match &object["adapter"] {
        serde_json::Value::String(adapter) => adapter.clone(),
        other => other.to_string(),
    };
    if before.is_some_and(|before| before.contains_key("adapter")) {
        report
            .kept
            .push(format!("{CONFIG} adapter {}", printable(&adapter)));
    }
    if scaffolded.as_ref() != Some(&object) {
        let mut text = serde_json::to_string_pretty(&object).expect("a JSON value serializes");
        text.push('\n');
        write_replacing(&path, text.as_bytes())
            .map_err(|err| format!("cannot write {CONFIG}: {err}"))?;
    }
    if before != Some(&object) {
        report.written.push(CONFIG.to_string());
    }
    Ok(adapter)
}

/// Appends the local-tooling lines `.gitignore` does not have yet, under their heading; `false`
/// when every line was already there.
fn append_gitignore(root: &Path) -> std::io::Result<bool> {
    let path = root.join(GITIGNORE);
    let mut text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };
    let present: std::collections::HashSet<&str> = text.lines().map(str::trim).collect();
    let missing: Vec<&str> = GITIGNORE_LINES
        .into_iter()
        .filter(|line| !present.contains(line))
        .collect();
    if missing.is_empty() {
        return Ok(false);
    }
    let heading = !present.contains(GITIGNORE_HEADING);
    let mut block = String::new();
    if !text.is_empty() && !text.ends_with('\n') {
        block.push('\n');
    }
    if !text.is_empty() && heading {
        block.push('\n');
    }
    if heading {
        block.push_str(GITIGNORE_HEADING);
        block.push('\n');
    }
    for line in missing {
        block.push_str(line);
        block.push('\n');
    }
    text.push_str(&block);
    write_replacing(&path, text.as_bytes())?;
    Ok(true)
}

/// The files setup writes must be regular files of the repository's own, never symlinks that
/// would carry a write outside it.
fn check_regular_files(root: &Path) -> Result<(), String> {
    [CONFIG, LEDGER, GITIGNORE]
        .into_iter()
        .try_for_each(|name| check_regular_file(root, name))
}

/// `name` in the repository is a regular file of its own, or there is none.
fn check_regular_file(root: &Path, name: &str) -> Result<(), String> {
    match std::fs::symlink_metadata(root.join(name)) {
        Ok(meta) if meta.file_type().is_symlink() => Err(format!(
            "{name} is a symlink: orq project setup writes only regular files in the \
             repository; replace it with a regular file"
        )),
        Ok(meta) if !meta.is_file() => Err(format!("{name} is not a regular file")),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("cannot read {name}: {err}")),
    }
}

/// Creates an empty file beside `path`, under an unpredictable name, with the permissions of the
/// regular file at `path` (0600 when there is none), so nothing written to it is ever readable by
/// anyone `path` does not let read it.
fn create_temp_beside(path: &Path) -> std::io::Result<(std::fs::File, PathBuf)> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mode = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => meta.permissions().mode() & 0o777,
        _ => 0o600,
    };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut attempts = 0;
    loop {
        let suffix =
            orq_core::passkey_challenge::random_b64url(12).map_err(std::io::Error::other)?;
        let temp = path.with_file_name(format!("{name}.{suffix}.orq-setup"));
        // Created this narrow: the umask can only take bits off `mode`, never add any.
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temp)
        {
            Ok(file) => {
                // Put back bits the umask took off, never more than `path` itself has.
                if let Err(err) = file.set_permissions(std::fs::Permissions::from_mode(mode)) {
                    let _ = std::fs::remove_file(&temp);
                    return Err(err);
                }
                return Ok((file, temp));
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && attempts < 8 => {
                attempts += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

/// Writes `bytes` to a new file beside `path` and renames it over `path`, so the write replaces
/// what is at `path` (keeping a regular file's permissions) and never follows a symlink there.
fn write_replacing(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let (mut file, temp) = create_temp_beside(path)?;
    let written = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

/// `name version` of each MCP in `.mcpctl.lock`.
fn locked_versions(root: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(root.join(MCPCTL_LOCK)) else {
        return Vec::new();
    };
    let Ok(doc) = text.parse::<toml_edit::DocumentMut>() else {
        return Vec::new();
    };
    let Some(mcps) = doc.get("mcp").and_then(|item| item.as_array_of_tables()) else {
        return Vec::new();
    };
    mcps.iter()
        .filter_map(|mcp| {
            let name = mcp.get("name")?.as_str()?;
            let version = mcp.get("version")?.as_str()?;
            Some(printable(&format!("{name} {version}")))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::create_temp_beside;
    use orq_test_support::TempDir;
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &std::path::Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn the_temporary_file_has_the_original_files_permissions_before_anything_is_written() {
        let dir = TempDir::new("orq-setup-temp");
        for (original, expected) in [(Some(0o600), 0o600), (Some(0o640), 0o640), (None, 0o600)] {
            let path = dir.join(".tdd-config.json");
            let _ = std::fs::remove_file(&path);
            if let Some(original) = original {
                std::fs::write(&path, "{\"token\": \"secret\"}\n").unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(original)).unwrap();
            }

            let (_file, temp) = create_temp_beside(&path).unwrap();

            assert_eq!(temp.parent(), path.parent(), "{original:?}");
            assert_ne!(temp, path, "{original:?}");
            assert_eq!(mode(&temp), expected, "{original:?}");
            assert_eq!(std::fs::metadata(&temp).unwrap().len(), 0, "{original:?}");
            std::fs::remove_file(&temp).unwrap();
        }
    }

    #[test]
    fn temporary_files_beside_one_file_get_unpredictable_names() {
        let dir = TempDir::new("orq-setup-temp");
        let path = dir.join(".tdd-config.json");

        let (_one, first) = create_temp_beside(&path).unwrap();
        let (_two, second) = create_temp_beside(&path).unwrap();

        assert_ne!(first, second);
        for temp in [&first, &second] {
            let name = temp.file_name().unwrap().to_string_lossy().into_owned();
            // `.tdd-config.json.<random>.orq-setup`, the random part long enough not to be guessed.
            let random = name
                .strip_prefix(".tdd-config.json.")
                .and_then(|rest| rest.strip_suffix(".orq-setup"))
                .unwrap_or_else(|| panic!("{name}"));
            assert!(random.len() >= 16, "{name}");
        }
    }
}
