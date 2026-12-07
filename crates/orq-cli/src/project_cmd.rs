//! `orq project setup --repo <path> [--language rust|python|js] [--yes] [--no-check]`: gets an
//! existing repository ready for orq: its MCPs through `mcpctl setup --all`, `.tdd-config.json`'s
//! adapter and test folder, an empty ledger and the local-tooling `.gitignore` lines, then runs
//! the adapter once to prove the tests run (unless `--no-check`). Nothing is installed and
//! nothing is committed.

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
    let mut check = true;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.to_str() {
            Some("--no-check") => check = false,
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
    match set_up(&root, language, &mcpctl) {
        Ok(done) => {
            print_setup(language, &done, &root);
            if done.report.written.iter().any(|name| name == GITIGNORE) {
                println!("orq commits nothing: commit {GITIGNORE} yourself");
            }
            if !check {
                return ExitCode::SUCCESS;
            }
            check_adapter(&mcpctl, &root, &done.adapter, NoTests::Note)
        }
        Err(message) => fail(message),
    }
}

/// What a check that finds no tests means.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NoTests {
    /// An existing repository may have none yet: a note.
    Note,
    /// A new project's starter has one: an error.
    Error,
}

/// Runs the project's adapter once and says how it went: success when its tests pass, or when
/// it finds none and `no_tests` is only a note; the files written stay either way.
fn check_adapter(mcpctl: &Path, root: &Path, adapter: &str, no_tests: NoTests) -> ExitCode {
    match prove_adapter(mcpctl, root, adapter) {
        Ok(Proof::Ready(passed)) => {
            println!(
                "ready: {passed} tests passed through {}",
                printable(adapter)
            );
            ExitCode::SUCCESS
        }
        Ok(Proof::NoTests(test_dir)) if no_tests == NoTests::Note => {
            println!(
                "set up, no tests found running {} through {}",
                printable(&test_dir),
                printable(adapter)
            );
            ExitCode::SUCCESS
        }
        Ok(Proof::NoTests(test_dir)) => fail(format!(
            "no tests found running {test_dir} through {adapter}: the starter's test should run"
        )),
        Err(message) => fail(message),
    }
}

/// The installed MCP whose adapters run a project's tests.
const TDD_MCP: &str = "outside-in-tdd-mcp";

/// What one run of the project's adapter showed.
enum Proof {
    /// This many tests passed and none failed.
    Ready(u64),
    /// No test ran for this target, the project's `defaultTestDir`.
    NoTests(String),
}

/// Runs the project's adapter once, as outside-in-tdd does: the `run.sh <defaultTestDir> <repo>`
/// of the install `adapter_script` finds, reading the JSON result it prints.
fn prove_adapter(mcpctl: &Path, root: &Path, adapter: &str) -> Result<Proof, String> {
    let config = read_config(root)?;
    let test_dir = match config
        .as_ref()
        .and_then(|config| config.get("defaultTestDir"))
    {
        Some(serde_json::Value::String(dir)) => dir.clone(),
        _ => return Err(format!("{CONFIG} names no defaultTestDir to run")),
    };
    let script = adapter_script(mcpctl, root, adapter)?;
    let output = run_adapter(
        &script,
        &test_dir,
        root,
        adapter,
        adapter_timeout(config.as_ref()),
    )?;
    let result = serde_json::from_slice::<serde_json::Value>(&output.stdout)
        .ok()
        .filter(|_| output.status.success());
    let Some(result) = result else {
        return Err(failed_run(
            &format!("the {adapter} adapter could not run the tests"),
            &output,
        ));
    };
    let count = |key: &str| result.get(key).and_then(serde_json::Value::as_u64);
    match (count("passed"), count("failed")) {
        (Some(0), Some(0)) => Ok(Proof::NoTests(test_dir)),
        (Some(passed), Some(0)) => Ok(Proof::Ready(passed)),
        (_, Some(failed)) if failed > 0 => {
            let first = result
                .get("failures")
                .and_then(serde_json::Value::as_array)
                .and_then(|failures| failures.first());
            let field = |key: &str| {
                first
                    .and_then(|failure| failure.get(key))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
            };
            Err(format!(
                "{failed} test(s) failed through {adapter}; the first, {}: {}",
                shown(field("name")),
                shown(field("message"))
            ))
        }
        _ => Err(format!("the {adapter} adapter's run failed")),
    }
}

/// How long the check gives the adapter when the project's config names no
/// `maxAdapterTimeoutSeconds`: outside-in-tdd's own default.
const ADAPTER_TIMEOUT_SECONDS: u64 = 600;

/// The adapter's time limit: the project's `maxAdapterTimeoutSeconds`, as outside-in-tdd's own
/// runs use it, else `ADAPTER_TIMEOUT_SECONDS`.
fn adapter_timeout(config: Option<&ConfigObject>) -> std::time::Duration {
    let seconds = config
        .and_then(|config| config.get("maxAdapterTimeoutSeconds"))
        .and_then(serde_json::Value::as_u64)
        .filter(|seconds| *seconds > 0)
        .unwrap_or(ADAPTER_TIMEOUT_SECONDS);
    std::time::Duration::from_secs(seconds)
}

/// Runs `script <test_dir> <root>` in `root` within `timeout`, which covers the whole run,
/// including a descendant that keeps the output open after the script exits. Whatever the
/// outcome, nothing the script started is left running.
fn run_adapter(
    script: &Path,
    test_dir: &str,
    root: &Path,
    adapter: &str,
    timeout: std::time::Duration,
) -> Result<std::process::Output, String> {
    // Before the adapter starts, so a limit too large to keep never leaves it running.
    let deadline = std::time::Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| {
            format!(
                "maxAdapterTimeoutSeconds {} in {CONFIG} is too large; set a smaller limit",
                timeout.as_secs()
            )
        })?;
    let mut command = Command::new(script);
    // Its own process group, so everything the adapter started can be stopped together.
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command
        .arg(test_dir)
        .arg(root)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("the {adapter} adapter could not be started: {err}"))?;
    let stdout = drain(child.stdout.take(), MAX_RESULT);
    let stderr = drain(child.stderr.take(), MAX_DIAGNOSTICS);
    let timed_out = || {
        format!(
            "the {adapter} adapter did not finish within {} seconds; set maxAdapterTimeoutSeconds \
             in {CONFIG} for a longer limit, or pass --no-check",
            timeout.as_secs()
        )
    };
    let outcome = (|| {
        loop {
            match crate::process_group::exited(&child) {
                Ok(true) => break,
                Ok(false) if std::time::Instant::now() >= deadline => return Err(timed_out()),
                Ok(false) => std::thread::sleep(std::time::Duration::from_millis(25)),
                Err(err) => return Err(format!("the {adapter} adapter's run failed: {err}")),
            }
        }
        let collected = |output: &std::sync::mpsc::Receiver<Drained>| {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            output.recv_timeout(left).map_err(|_| timed_out())
        };
        let stdout = collected(&stdout)?;
        if stdout.overflowed {
            return Err(format!(
                "the {adapter} adapter printed more than {} MiB, where its result is one JSON object",
                MAX_RESULT >> 20
            ));
        }
        Ok((stdout.bytes, collected(&stderr)?.bytes))
    })();
    // The adapter is still unreaped here (`exited` only observes its exit).
    let status = crate::process_group::end_and_reap(&mut child);
    let (stdout, stderr) = outcome?;
    Ok(std::process::Output {
        status: status.map_err(|err| format!("the {adapter} adapter's run failed: {err}"))?,
        stdout,
        stderr,
    })
}

/// The most the adapter may print on stdout, where its JSON result goes.
const MAX_RESULT: usize = 16 << 20;

/// The most of the adapter's stderr kept: its end, where the line a failure quotes is.
const MAX_DIAGNOSTICS: usize = 64 << 10;

/// What was read from one of the adapter's pipes.
struct Drained {
    /// The last `limit` bytes read.
    bytes: Vec<u8>,
    /// More than `limit` bytes came.
    overflowed: bool,
}

/// Reads `pipe` to its end on a thread of its own, keeping only its last `limit` bytes, so a
/// flood neither fills memory nor stalls the adapter on a full pipe. The thread is left behind on
/// a timeout: it ends when the pipe closes.
fn drain(
    pipe: Option<impl std::io::Read + Send + 'static>,
    limit: usize,
) -> std::sync::mpsc::Receiver<Drained> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut overflowed = false;
        let mut chunk = [0u8; 64 << 10];
        if let Some(mut pipe) = pipe {
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => bytes.extend_from_slice(&chunk[..read]),
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
                if bytes.len() > limit {
                    overflowed = true;
                    // Dropped in batches, so the front is not moved on every read.
                    if bytes.len() > 2 * limit {
                        bytes.drain(..bytes.len() - limit);
                    }
                }
            }
        }
        if bytes.len() > limit {
            bytes.drain(..bytes.len() - limit);
        }
        let _ = sender.send(Drained { bytes, overflowed });
    });
    receiver
}

/// `what` happened, with the last line of the run's output as `shown`, else its exit status.
fn failed_run(what: &str, output: &std::process::Output) -> String {
    match last_line(&output.stderr).or_else(|| last_line(&output.stdout)) {
        Some(line) => format!("{what}: {}", shown(&line)),
        None => format!("{what} ({})", output.status),
    }
}

/// The longest piece of a test's name or message a failed check quotes.
const MAX_FAILURE: usize = 500;

/// Adapter output as a summary may show it: secrets redacted, cut to `MAX_FAILURE` characters.
fn shown(text: &str) -> String {
    orq_core::redact::redact(text.trim())
        .chars()
        .take(MAX_FAILURE)
        .collect()
}

/// One installed version of outside-in-tdd-mcp, as `mcpctl info` describes it.
struct Install {
    version: String,
    active: bool,
    /// The folder it is installed in, when `mcpctl info` gave an absolute one.
    path: Option<PathBuf>,
}

/// The installed versions `mcpctl info` printed, in turn: each starts at its `version:` line and
/// has `active: yes` or `no` and the `install_path:` it is in. Its `source:` line, the checkout
/// an install was made from, is never read: that is not the code the project runs.
fn installs(info: &str) -> Vec<Install> {
    let mut installs: Vec<Install> = Vec::new();
    for line in info.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match (key.trim(), installs.last_mut()) {
            ("version", _) => installs.push(Install {
                version: value.to_string(),
                active: false,
                path: None,
            }),
            ("active", Some(install)) => install.active = value == "yes",
            ("install_path", Some(install)) => {
                install.path = Some(PathBuf::from(value)).filter(|path| path.is_absolute());
            }
            _ => {}
        }
    }
    installs
}

/// The `source/adapters/<adapter>/run.sh` of the outside-in-tdd-mcp install `mcpctl run` starts
/// for this project: the version its `.mcpctl.lock` pins, else the one
/// `mcpctl info outside-in-tdd-mcp` marks active.
fn adapter_script(mcpctl: &Path, root: &Path, adapter: &str) -> Result<PathBuf, String> {
    // The name comes from the repository's config: only a plain name, so the script found is
    // always one of the install's own adapters.
    if !valid_name(adapter) {
        return Err(format!(
            "{CONFIG} names the adapter {}, which is not an adapter's name",
            printable(adapter)
        ));
    }
    let output = Command::new(mcpctl)
        .args(["info", TDD_MCP])
        .current_dir(root)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("mcpctl info {TDD_MCP} could not be started: {err}"))?;
    if !output.status.success() {
        return Err(failed_run(
            &format!("mcpctl info {TDD_MCP} failed"),
            &output,
        ));
    }
    let installs = installs(&String::from_utf8_lossy(&output.stdout));
    // `mcpctl run` starts the version the project's lock pins, else the active one.
    let pinned = pinned_version(root, TDD_MCP)?;
    let (install, which) = match &pinned {
        Some(version) => {
            let install = installs
                .iter()
                .find(|install| &install.version == version)
                .ok_or_else(|| {
                    format!(
                        "{TDD_MCP} {}, which {MCPCTL_LOCK} pins, is not installed: \
                         mcpctl info {TDD_MCP} does not list it",
                        printable(version)
                    )
                })?;
            (install, format!("the version {MCPCTL_LOCK} pins"))
        }
        None => {
            let install = installs
                .iter()
                .find(|install| install.active)
                .ok_or_else(|| {
                    format!("mcpctl info {TDD_MCP} marks no installed version active")
                })?;
            (install, "the active install".to_string())
        }
    };
    let named = format!("{TDD_MCP} {}, {which},", printable(&install.version));
    let Some(path) = &install.path else {
        return Err(format!(
            "{named} has no install_path in mcpctl info {TDD_MCP}"
        ));
    };
    let script = path
        .join("source")
        .join("adapters")
        .join(adapter)
        .join("run.sh");
    if !script.is_file() {
        return Err(format!(
            "{named} has no {adapter} adapter: {} is not a file",
            printable(&script.display().to_string())
        ));
    }
    Ok(script)
}

/// What a finished setup ends with, for its summary.
struct SetupDone {
    adapter: String,
    report: Report,
}

fn print_setup(language: Language, done: &SetupDone, root: &Path) {
    let none = |list: &[String]| {
        if list.is_empty() {
            "none".to_string()
        } else {
            list.join(", ")
        }
    };
    println!("language: {}", language.name());
    println!("adapter: {}", printable(&done.adapter));
    println!("MCP versions locked: {}", none(&locked_versions(root)));
    println!("written: {}", none(&done.report.written));
    println!("kept: {}", none(&done.report.kept));
}

/// The setup steps for a repository whose language and tools are settled: its MCPs, config,
/// ledger and `.gitignore` lines. A failed mcpctl run or config write is undone.
fn set_up(root: &Path, language: Language, mcpctl: &Path) -> Result<SetupDone, String> {
    check_regular_files(root)?;
    // The config as it is, byte for byte, so it can be put back whatever mcpctl's scaffold does.
    let config_bytes =
        read_bytes(&root.join(CONFIG)).map_err(|err| format!("cannot read {CONFIG}: {err}"))?;
    let config_before = config_bytes.as_deref().map(parse_config).transpose()?;
    let mut report = Report::default();

    let ran_mcpctl = !root.join(MCPCTL_CONFIG).exists();
    // The lock as it is, so a failed mcpctl run that rewrote it leaves its pins as they were. It
    // is read only when it is a regular file: a FIFO there would block the read forever.
    let lock_before = if ran_mcpctl {
        check_regular_file(root, MCPCTL_LOCK)?;
        read_bytes(&root.join(MCPCTL_LOCK))
            .map_err(|err| format!("cannot read {MCPCTL_LOCK}: {err}"))?
    } else {
        None
    };
    // A failed setup puts the config and lock back and takes away what this run's mcpctl made,
    // so the next run sets the MCPs up again instead of keeping a half-made `.mcpctl.toml`.
    let undo = |message: String| -> String {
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
        message
    };

    if ran_mcpctl {
        if let Err(message) = run_mcpctl(mcpctl, root) {
            return Err(undo(message));
        }
        report
            .written
            .push(format!("{MCPCTL_CONFIG} (mcpctl setup --all)"));
    } else {
        report
            .kept
            .push(format!("{MCPCTL_CONFIG} (mcpctl setup not run)"));
    }

    let adapter =
        write_config(root, language, config_before.as_ref(), &mut report).map_err(undo)?;

    match write_ledger(root) {
        Ok(true) => report.written.push(LEDGER.to_string()),
        Ok(false) => report.kept.push(LEDGER.to_string()),
        Err(err) => return Err(format!("cannot write {LEDGER}: {err}")),
    }

    match append_gitignore(root) {
        Ok(true) => report.written.push(GITIGNORE.to_string()),
        Ok(false) => report
            .kept
            .push(format!("{GITIGNORE} (its lines were there)")),
        Err(err) => return Err(format!("cannot write {GITIGNORE}: {err}")),
    }
    Ok(SetupDone { adapter, report })
}

/// A project name: letters, digits, `-` and `_`, not starting with `-` (a tool would read it as
/// an option).
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// `orq project new <name> [--dir <parent>] [--language rust|python|js] [--yes] [--no-check]`:
/// makes `<parent>/<name>` with a language starter and one passing test, sets it up as `orq
/// project setup` does, commits it on `main` and runs the adapter once, where finding no test is
/// an error. No remote is made.
pub(crate) fn project_new(args: &[OsString]) -> ExitCode {
    let mut name: Option<String> = None;
    let mut dir: Option<PathBuf> = None;
    let mut chosen: Option<Language> = None;
    let mut yes = false;
    let mut check = true;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.to_str() {
            Some("--no-check") => check = false,
            Some("--dir") => match rest.next() {
                Some(path) => dir = Some(PathBuf::from(path)),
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
            Some(other) if name.is_none() && !other.starts_with("--") => {
                name = Some(other.to_string())
            }
            _ => return usage_error(),
        }
    }
    let Some(name) = name else {
        return usage_error();
    };
    if !valid_name(&name) {
        return fail(format!(
            "{name} is not a project name: use letters, digits, - and _ only, not starting with -"
        ));
    }
    // `~/code` is the web's scan root, so a project made there shows up on it.
    let parent = match dir {
        Some(dir) => dir,
        None => match std::env::var_os("HOME").filter(|home| !home.is_empty()) {
            Some(home) => PathBuf::from(home).join("code"),
            None => return fail("HOME is not set: pass --dir <parent>"),
        },
    };
    let project = parent.join(&name);
    // A symlink there counts too, even one pointing nowhere.
    if std::fs::symlink_metadata(&project).is_ok() {
        return fail(format!(
            "{} already exists: orq project new makes a new folder and changes nothing in one \
             that is there",
            project.display()
        ));
    }
    // A new folder has nothing to detect the language from, so nothing is guessed.
    let language =
        match chosen {
            Some(language) => language,
            None if yes => return fail(
                "--yes needs --language rust|python|js: a new project's language is not guessed",
            ),
            None => match ask_language(None) {
                Ok(language) => language,
                Err(message) => return fail(message),
            },
        };
    if let Some((manifest, kind)) = enclosing_workspace(&parent, language) {
        return fail(format!(
            "{} is inside a {kind} ({}): the new project would join it and change its files; \
             pass a --dir outside it",
            parent.display(),
            manifest.display()
        ));
    }
    let mcpctl = match check_tools(language) {
        Ok(mcpctl) => mcpctl,
        Err(message) => return fail(message),
    };
    if let Err(err) = std::fs::create_dir_all(&parent) {
        return fail(format!("cannot make {}: {err}", parent.display()));
    }
    match make_project(&parent, &project, &name, language, &mcpctl) {
        Ok(done) => {
            println!("created: {}", printable(&project.display().to_string()));
            print_setup(language, &done, &project);
            println!("committed: the starter, on main");
            println!("no remote: add one with git remote add origin <url>");
            if !check {
                return ExitCode::SUCCESS;
            }
            check_adapter(&mcpctl, &project, &done.adapter, NoTests::Error)
        }
        Err((step, message)) => {
            // What was made stays for the person to look at; nothing is deleted.
            let left = if std::fs::symlink_metadata(&project).is_ok() {
                format!(
                    "; {} is left as it is for you to look at",
                    project.display()
                )
            } else {
                String::new()
            };
            fail(format!("{step} failed: {message}{left}"))
        }
    }
}

/// The manifest of a workspace of the language's own tool that holds `parent`, and what kind it
/// is: cargo, uv and npm would add the new project to it and change the workspace's files.
fn enclosing_workspace(parent: &Path, language: Language) -> Option<(PathBuf, &'static str)> {
    // The tools see the real folder, so symlinks are followed as far as the parent exists.
    let absolute = std::path::absolute(parent).ok()?;
    let real = absolute
        .ancestors()
        .find(|dir| dir.exists())?
        .canonicalize()
        .ok()?;
    let (manifest, kind) = match language {
        Language::Rust => ("Cargo.toml", "Cargo workspace"),
        Language::Python => ("pyproject.toml", "uv workspace"),
        Language::Js => ("package.json", "npm workspace"),
    };
    real.ancestors().find_map(|dir| {
        let path = dir.join(manifest);
        // Only a regular file is read: a FIFO there would block the read forever.
        if !path.is_file() {
            return None;
        }
        let text = std::fs::read_to_string(&path).ok()?;
        let toml = || text.parse::<toml_edit::DocumentMut>().ok();
        let workspace = match language {
            Language::Rust => toml().is_some_and(|doc| doc.contains_key("workspace")),
            Language::Python => toml().is_some_and(|doc| {
                doc.get("tool")
                    .and_then(|tool| tool.get("uv"))
                    .and_then(|uv| uv.get("workspace"))
                    .is_some()
            }),
            Language::Js => serde_json::from_str::<serde_json::Value>(&text)
                .is_ok_and(|json| json.get("workspaces").is_some()),
        };
        workspace.then_some((path, kind))
    })
}

/// The JS/TS starter's library and its smoke test.
const JS_INDEX: &str = "export function add(a: number, b: number): number {
  return a + b;
}
";
const JS_SMOKE_TEST: &str = r#"import { expect, test } from "vitest";
import { add } from "../src/index";

test("the library adds", () => {
  expect(add(2, 2)).toBe(4);
});
"#;

/// The module `uv init --package` made: the one folder under `src/`, its name only letters,
/// digits and `_`, so it goes into the smoke test's string as it is.
fn package_module(project: &Path) -> Result<String, String> {
    let src = project.join("src");
    let entries = std::fs::read_dir(&src).map_err(|err| format!("{}: {err}", src.display()))?;
    let mut modules = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("{}: {err}", src.display()))?;
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            modules.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    match modules.as_slice() {
        [module]
            if !module.is_empty()
                && module
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_') =>
        {
            Ok(module.clone())
        }
        _ => Err(format!(
            "{} should hold the one package folder uv makes, found: {}",
            src.display(),
            if modules.is_empty() {
                "none".to_string()
            } else {
                printable(&modules.join(", "))
            }
        )),
    }
}

/// Makes the starter, the repository and the setup, then the first commit; on failure, the step
/// that failed and why.
fn make_project(
    parent: &Path,
    project: &Path,
    name: &str,
    language: Language,
    mcpctl: &Path,
) -> Result<SetupDone, (String, String)> {
    let tool = |program: &str| find_program(program).ok_or_else(|| missing_tool(program));
    let step = |program: &str, args: &[&str], dir: &Path| -> Result<(), (String, String)> {
        let label = format!("{program} {}", args.join(" "));
        let path = tool(program).map_err(|message| (label.clone(), message))?;
        run_tool(&path, args, dir).map_err(|message| (label, message))
    };
    let write = |relative: &str, text: &str| -> Result<(), (String, String)> {
        let path = project.join(relative);
        let label = format!("writing {relative}");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|err| (label.clone(), err.to_string()))?;
        }
        std::fs::write(&path, text).map_err(|err| (label, err.to_string()))
    };
    match language {
        Language::Rust => {
            step("cargo", &["new", "--lib", name], parent)?;
            let krate = name.replace('-', "_");
            write(
                "tests/smoke.rs",
                &format!(
                    "use {krate}::add;\n\n#[test]\nfn the_library_adds() {{\n    assert_eq!(add(2, 2), 4);\n}}\n"
                ),
            )?;
            step("cargo", &["generate-lockfile"], project)?;
        }
        Language::Python => {
            // Without --no-workspace, uv adds the project to any enclosing Python project as a
            // workspace member, writing a [tool.uv.workspace] table into that project's files.
            step("uv", &["init", "--package", "--no-workspace", name], parent)?;
            // uv's own rule names the module, so it is read from what uv made, not guessed.
            let module = package_module(project)
                .map_err(|message| ("finding the package uv made".to_string(), message))?;
            // import_module takes any module name, even one that is not a Python identifier.
            write(
                "tests/test_smoke.py",
                &format!(
                    "import importlib\n\n\ndef test_the_package_imports():\n    package = importlib.import_module(\"{module}\")\n    assert package.__name__ == \"{module}\"\n"
                ),
            )?;
            step(
                "uv",
                &["add", "--dev", "pytest", "pytest-json-report"],
                project,
            )?;
        }
        Language::Js => {
            std::fs::create_dir(project)
                .map_err(|err| ("making the folder".to_string(), err.to_string()))?;
            let manifest = serde_json::json!({
                // npm takes only lowercase package names.
                "name": name.to_ascii_lowercase(),
                "version": "0.1.0",
                "private": true,
                "type": "module",
                "scripts": { "test": "vitest run" },
            });
            let mut manifest =
                serde_json::to_string_pretty(&manifest).expect("a JSON value serializes");
            manifest.push('\n');
            write("package.json", &manifest)?;
            write(GITIGNORE, "node_modules/\ndist/\n")?;
            write("src/index.ts", JS_INDEX)?;
            write("tests/smoke.test.ts", JS_SMOKE_TEST)?;
            step(
                "npm",
                &["install", "--save-dev", "vitest", "typescript"],
                project,
            )?;
        }
    }
    if project.join(".git").exists() {
        step("git", &["symbolic-ref", "HEAD", "refs/heads/main"], project)?;
    } else {
        step("git", &["init", "-b", "main"], project)?;
    }
    let done = set_up(project, language, mcpctl)
        .map_err(|message| ("orq project setup".to_string(), message))?;
    step("git", &["add", "-A"], project)?;
    step(
        "git",
        &["commit", "-q", "-m", &format!("Start {name}")],
        project,
    )?;
    Ok(done)
}

/// Runs a tool in `dir` with no input; on failure, the error carries its last line of output.
fn run_tool(program: &Path, args: &[&str], dir: &Path) -> Result<(), String> {
    let output = Command::new(program)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("could not be started: {err}"))?;
    if output.status.success() {
        return Ok(());
    }
    match last_line(&output.stderr).or_else(|| last_line(&output.stdout)) {
        Some(line) => Err(line),
        None => Err(format!("{}", output.status)),
    }
}

/// The last non-empty line of a tool's output, cut to `MAX_LINE` characters.
fn last_line(bytes: &[u8]) -> Option<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(|line| line.chars().take(MAX_LINE).collect::<String>())
}

/// How much of each of a tool's output streams setup keeps.
const TAIL_BYTES: usize = 64 * 1024;

/// The end of a stream: at most `TAIL_BYTES` bytes, cut at a line start where there is one.
///
/// Older bytes are skipped by moving `start`, and dropped from memory in one go once there are
/// `TAIL_BYTES` of them, so many small reads cost no more than a few big ones.
#[derive(Default)]
struct Tail {
    buffer: Vec<u8>,
    start: usize,
    /// Bytes were dropped and the first one kept is not at a line start.
    cut_mid_line: bool,
}

impl Tail {
    fn push(&mut self, chunk: &[u8]) {
        self.buffer.extend_from_slice(chunk);
        let Some(excess) = self.len().checked_sub(TAIL_BYTES).filter(|&n| n > 0) else {
            return;
        };
        self.start += excess;
        self.cut_mid_line = self.buffer[self.start - 1] != b'\n';
        if self.start >= TAIL_BYTES {
            self.buffer.drain(..self.start);
            self.start = 0;
        }
    }

    /// How many bytes are held: never more than `TAIL_BYTES`.
    fn len(&self) -> usize {
        self.buffer.len() - self.start
    }

    /// The kept end of the stream, from a line start when the cut fell inside a line, unless that
    /// would leave nothing but blanks: a last line longer than the buffer keeps its end.
    fn bytes(&self) -> &[u8] {
        let held = &self.buffer[self.start..];
        if !self.cut_mid_line {
            return held;
        }
        match held.iter().position(|&byte| byte == b'\n') {
            Some(newline) if held[newline + 1..].iter().any(|b| !b.is_ascii_whitespace()) => {
                &held[newline + 1..]
            }
            _ => held,
        }
    }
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
    let mut child = Command::new(mcpctl)
        .args(["setup", "--all"])
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("mcpctl setup --all could not be started: {err}"))?;
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    // One thread per pipe, so a full pipe never stalls mcpctl while the other is waited on.
    let (stdout, stderr) = std::thread::scope(|scope| {
        let stdout = scope.spawn(|| read_tail(stdout));
        let stderr = read_tail(stderr);
        (stdout.join().unwrap_or_default(), stderr)
    });
    let status = child
        .wait()
        .map_err(|err| format!("mcpctl setup --all could not be waited for: {err}"))?;
    if status.success() {
        return Ok(());
    }
    match last_line(stderr.bytes()).or_else(|| last_line(stdout.bytes())) {
        Some(line) => Err(format!("mcpctl setup --all failed: {line}")),
        None => Err(format!("mcpctl setup --all failed ({status})")),
    }
}

/// Reads a pipe to its end, keeping only its tail; a read error ends the stream.
fn read_tail(mut pipe: impl std::io::Read) -> Tail {
    let mut tail = Tail::default();
    let mut chunk = [0u8; 8192];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => tail.push(&chunk[..n]),
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    tail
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
    // The adapter the tests will run through: the repository's own when it names one.
    let cargo = match before.and_then(|before| before.get("adapter")) {
        Some(adapter) => adapter.as_str() == Some(Language::Rust.adapter()),
        None => language == Language::Rust,
    };
    // To cargo a folder's name is a test-name filter that selects nothing; `--tests` runs every
    // test target, the files added later too, and `--workspace` those of every crate. They are
    // arguments for cargo: another adapter gets a folder.
    if workspace {
        let every_crate = if cargo {
            "--workspace --tests"
        } else {
            "crates/*/tests/"
        };
        wanted.push(("defaultTestDir", every_crate));
        wanted.push(("regressionScopeDefault", "changed"));
    } else if cargo {
        wanted.push(("defaultTestDir", "--tests"));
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
/// regular file at `path`, so nothing written to it is ever readable by anyone `path` does not let
/// read it. When there is none the file gets what any new file gets: 0666 less the umask.
fn create_temp_beside(path: &Path) -> std::io::Result<(std::fs::File, PathBuf)> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let existing = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Some(meta.permissions().mode() & 0o777),
        _ => None,
    };
    let mode = existing.unwrap_or(0o666);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut attempts = 0;
    loop {
        let suffix =
            orq_core::passkey_challenge::random_b64url(12).map_err(std::io::Error::other)?;
        let temp = path.with_file_name(format!("{name}.{suffix}.orq-setup"));
        // Created with `mode` itself: the umask can only take bits off it, never add any.
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temp)
        {
            Ok(file) => {
                // Put back bits the umask took off, never more than `path` itself has. A new
                // file keeps the umask's default, so it is left as created.
                if let Some(mode) = existing {
                    if let Err(err) = file.set_permissions(std::fs::Permissions::from_mode(mode)) {
                        let _ = std::fs::remove_file(&temp);
                        return Err(err);
                    }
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
    locked_mcps(root)
        .into_iter()
        .map(|(name, version)| printable(&format!("{name} {version}")))
        .collect()
}

/// The version `.mcpctl.lock` pins `mcp` to, read as `mcpctl run` reads the lock. Only a lock
/// that is not there, or a well-formed one without `mcp`, pins nothing: one that cannot be
/// read, is not TOML, is not lock version 1, or has an entry without a name and an exact
/// version is an error, as mcpctl refuses it. (mcpctl also wants each entry's `source` and
/// `manifest_digest`, which say nothing about the version and are not looked at here.)
fn pinned_version(root: &Path, mcp: &str) -> Result<Option<String>, String> {
    let text = match std::fs::read_to_string(root.join(MCPCTL_LOCK)) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("cannot read {MCPCTL_LOCK}: {err}")),
    };
    let malformed = |reason: &str| format!("{MCPCTL_LOCK} is malformed: {}", printable(reason));
    // The error's first line says where: "TOML parse error at line 2, column 6".
    let doc = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|err| malformed(err.to_string().lines().next().unwrap_or_default()))?;
    if doc.get("version").and_then(|item| item.as_integer()) != Some(1) {
        return Err(malformed("its lock version is not 1"));
    }
    // The list as `[[mcp]]` tables, or as one `mcp = [{..}]` array, which may be empty.
    let mcps = doc.get("mcp");
    let entries: Option<Vec<&dyn toml_edit::TableLike>> =
        match mcps.and_then(|item| item.as_array_of_tables()) {
            Some(tables) => Some(
                tables
                    .iter()
                    .map(|table| table as &dyn toml_edit::TableLike)
                    .collect(),
            ),
            None => mcps.and_then(|item| item.as_array()).and_then(|array| {
                array
                    .iter()
                    .map(|value| {
                        value
                            .as_inline_table()
                            .map(|table| table as &dyn toml_edit::TableLike)
                    })
                    .collect()
            }),
        };
    let entries = entries.ok_or_else(|| malformed("its mcp is not a list of entries"))?;
    let mut pinned = None;
    for entry in entries {
        let field = |key: &str| entry.get(key).and_then(|value| value.as_str());
        let name = field("name").ok_or_else(|| malformed("an mcp entry has no name"))?;
        let version = field("version")
            .ok_or_else(|| malformed(&format!("the mcp entry {name} has no version")))?;
        if !exact_version(version) {
            return Err(malformed(&format!(
                "{name} has the non-exact version {version}"
            )));
        }
        // mcpctl takes the first entry of a name.
        if pinned.is_none() && name == mcp {
            pinned = Some(version.to_string());
        }
    }
    Ok(pinned)
}

/// Whether `version` is one exact semantic version, as a lock's pins are: `1.2.3`, with an
/// optional `-pre.release` and `+build`; never a range such as `^1.2` or `1.2`.
fn exact_version(version: &str) -> bool {
    let (version, build) = match version.split_once('+') {
        Some((version, build)) => (version, Some(build)),
        None => (version, None),
    };
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let number = |part: &str| {
        !part.is_empty()
            && part.bytes().all(|byte| byte.is_ascii_digit())
            && (part == "0" || !part.starts_with('0'))
    };
    let identifiers = |text: &str| {
        text.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    };
    core.split('.').count() == 3
        && core.split('.').all(number)
        && pre.is_none_or(identifiers)
        && build.is_none_or(identifiers)
}

/// The name and version of each MCP `.mcpctl.lock` pins.
fn locked_mcps(root: &Path) -> Vec<(String, String)> {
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
            Some((name.to_string(), version.to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{create_temp_beside, last_line, Tail, MAX_LINE, TAIL_BYTES};
    use orq_test_support::TempDir;
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &std::path::Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn the_temporary_file_has_the_original_files_permissions_or_the_umask_default_before_anything_is_written(
    ) {
        let dir = TempDir::new("orq-setup-temp");
        // What any new file gets here: 0666 less the process umask.
        let probe = dir.join("probe");
        std::fs::write(&probe, "").unwrap();
        let default = mode(&probe);
        std::fs::remove_file(&probe).unwrap();
        for (original, expected) in [(Some(0o600), 0o600), (Some(0o640), 0o640), (None, default)] {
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
            assert_eq!(mode(&temp) & !0o666, 0, "{original:?}");
            assert_eq!(std::fs::metadata(&temp).unwrap().len(), 0, "{original:?}");
            std::fs::remove_file(&temp).unwrap();
        }
    }

    #[test]
    fn the_tail_buffer_never_holds_more_than_64_kib_and_keeps_the_end_cut_at_a_line_start() {
        let mut tail = Tail::default();
        let mut sent = Vec::new();
        for number in 0..20_000u32 {
            let line = format!("line {number}: some output\n");
            sent.extend_from_slice(line.as_bytes());
            // Chunks that do not line up with lines, one longer than the whole buffer.
            for chunk in line.as_bytes().chunks(7) {
                tail.push(chunk);
                assert!(tail.len() <= TAIL_BYTES, "{}", tail.len());
            }
        }
        tail.push(&vec![b'y'; 3 * TAIL_BYTES]);
        assert_eq!(tail.bytes().len(), TAIL_BYTES);

        let mut tail = Tail::default();
        for chunk in sent.chunks(4096) {
            tail.push(chunk);
            assert!(tail.len() <= TAIL_BYTES);
        }
        assert!(sent.ends_with(tail.bytes()));
        assert!(tail.bytes().starts_with(b"line "), "starts at a line start");
        assert!(tail.bytes().ends_with(b"line 19999: some output\n"));
        assert!(tail.bytes().len() > TAIL_BYTES - 64);
    }

    #[test]
    fn a_final_line_longer_than_the_buffer_keeps_its_end_however_the_reads_split_it() {
        let long = "z".repeat(3 * TAIL_BYTES);
        let truncated = Some("z".repeat(MAX_LINE));
        // What follows the long line: a bare newline, blank lines, whitespace-only lines, and
        // (the cut-at-a-line-start path) a short line that is the real last line.
        for (after, expected) in [
            ("\n", truncated.clone()),
            ("\n\n\n", truncated.clone()),
            ("\n   \n\t\n \r\n", truncated.clone()),
            ("   ", truncated.clone()),
            ("\n\nlast\n", Some("last".to_string())),
        ] {
            let sent = format!("{long}{after}").into_bytes();
            for size in [1usize, 7, 4096, TAIL_BYTES, TAIL_BYTES + 1, sent.len()] {
                let mut tail = Tail::default();
                for chunk in sent.chunks(size) {
                    tail.push(chunk);
                }

                let context = format!("{after:?} in chunks of {size}");
                assert!(tail.bytes().len() <= TAIL_BYTES, "{context}");
                assert!(sent.ends_with(tail.bytes()), "{context}");
                assert_eq!(last_line(tail.bytes()), expected, "{context}");
            }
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
