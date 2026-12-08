mod fake_agent;

pub use fake_agent::{FakeAgent, FakeAgentBuilder, Run};

mod fake_provider;
mod script;
mod sweep;

pub use script::write_executable;

pub use fake_provider::{FakeProvider, FakeProviderBuilder, ProviderCall};

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Create a new, empty directory under the temp dir that only this user can
/// enter. `create_dir` fails on an existing path (including a planted symlink),
/// so a pre-created directory is never adopted: the next name is tried instead.
pub(crate) fn private_dir(prefix: &str) -> PathBuf {
    use std::os::unix::fs::DirBuilderExt;

    loop {
        let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{unique}", std::process::id()));
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return dir,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => panic!("create private temp dir {dir:?}: {err}"),
        }
    }
}

/// A private, empty directory under the temp dir, created exclusively (see `private_dir`) and
/// removed with everything in it when dropped, including when the test panics.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(prefix: &str) -> Self {
        TempDir {
            path: private_dir(prefix),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl std::ops::Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Set for everything a test starts: orq's storage then refuses to resolve outside the temp dir.
pub const SANDBOX_FLAG: &str = "ORQ_TEST_SANDBOX";

/// A HOME for one test, under the temp dir, with orq's data, state, config and cache folders
/// inside it. Removed with everything in it when dropped.
pub struct TempHome {
    dir: TempDir,
}

impl TempHome {
    pub fn new() -> Self {
        TempHome {
            dir: TempDir::new("orq-home"),
        }
    }

    /// The temporary HOME.
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// `XDG_DATA_HOME`: orq keeps `orq.db` and `runs/` in its `orq` folder.
    pub fn data_home(&self) -> PathBuf {
        self.path().join(".local").join("share")
    }

    pub fn state_home(&self) -> PathBuf {
        self.path().join(".local").join("state")
    }

    pub fn config_home(&self) -> PathBuf {
        self.path().join(".config")
    }

    pub fn cache_home(&self) -> PathBuf {
        self.path().join(".cache")
    }

    /// Points `command`'s HOME and every XDG folder orq resolves at this home, and sets
    /// `ORQ_TEST_SANDBOX=1` so an orq it starts refuses folders outside the temp dir.
    pub fn apply<'a>(&self, command: &'a mut Command) -> &'a mut Command {
        command
            .env(SANDBOX_FLAG, "1")
            .env("HOME", self.path())
            .env("XDG_DATA_HOME", self.data_home())
            .env("XDG_STATE_HOME", self.state_home())
            .env("XDG_CONFIG_HOME", self.config_home())
            .env("XDG_CACHE_HOME", self.cache_home())
    }
}

impl Default for TempHome {
    fn default() -> Self {
        Self::new()
    }
}

/// A `Command` for the orq binary whose folders all live in `home`.
pub fn orq_command(home: &TempHome) -> Command {
    let mut command = Command::new(orq_binary());
    home.apply(&mut command);
    command
}

/// Set in the child `in_own_process_with_env` starts, to the name of the test it runs.
const OWN_PROCESS: &str = "ORQ_TEST_OWN_PROCESS";

/// For a test that needs variables in its own process environment, what the programs it starts
/// inherit, without setting them for the tests running beside it: runs the test `name` of this test
/// binary again, alone, in a child process with `env` added, and asserts it passed. Returns `false`
/// in that child, so the test goes on to do its work there, and `true` in the caller once the child
/// passed.
pub fn in_own_process_with_env(name: &str, env: &[(&str, &std::ffi::OsStr)]) -> bool {
    if std::env::var_os(OWN_PROCESS).is_some_and(|running| running == name) {
        return false;
    }
    let binary = std::env::current_exe().expect("the test binary's path");
    let output = Command::new(binary)
        .args([name, "--exact", "--test-threads=1", "--nocapture"])
        .env(OWN_PROCESS, name)
        .envs(env.iter().copied())
        .output()
        .expect("run the test in its own process");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "{name} failed in its own process:\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains("1 passed"),
        "{name} did not run in its own process:\n{stdout}\n{stderr}"
    );
    true
}

/// A `Command` for `program` (usually the orq binary) whose orq data, state, config and cache
/// folders are this test process's own, under `process_temp_dir()`, with `ORQ_TEST_SANDBOX=1`.
/// HOME is left alone so git keeps the person's identity; a test that sets an `XDG_*` folder
/// itself afterwards overrides that one. Under nextest every test is its own process, so its own
/// folders. No `HERDR_*` variable of this process is passed on, so a test run from a Herdr pane
/// cannot reach the person's real Herdr; a test that wants one sets its own fake afterwards.
pub fn sandboxed_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let root = process_temp_dir().join("orq-home");
    let mut command = Command::new(program);
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"HERDR_") {
            command.env_remove(name);
        }
    }
    command
        .env(SANDBOX_FLAG, "1")
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CACHE_HOME", root.join("cache"));
    command
}

/// The orq binary: `CARGO_BIN_EXE_orq` when the runner sets it (orq-cli's own tests under
/// nextest), else built once per process with cargo, which also brings a stale one up to date.
pub fn orq_binary() -> PathBuf {
    static BINARY: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BINARY
        .get_or_init(|| {
            if let Some(path) = std::env::var_os("CARGO_BIN_EXE_orq")
                .map(PathBuf::from)
                .filter(|path| path.is_file())
            {
                return path;
            }
            let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
            let output = Command::new(cargo)
                .args([
                    "build",
                    "--quiet",
                    "-p",
                    "orq-cli",
                    "--bin",
                    "orq",
                    "--message-format=json",
                ])
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .output()
                .expect("run cargo build for the orq binary");
            assert!(
                output.status.success(),
                "cargo build -p orq-cli --bin orq failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .filter(|message| message["target"]["name"] == "orq")
                .find_map(|message| message["executable"].as_str().map(PathBuf::from))
                .expect("cargo build named no orq executable")
        })
        .clone()
}

/// The process temp dir, and the open directory whose lock says its process is still running.
static PROCESS_TEMP_DIR: std::sync::OnceLock<(PathBuf, fs::File)> = std::sync::OnceLock::new();

extern "C" {
    fn atexit(callback: extern "C" fn()) -> i32;
    fn kill(pid: i32, signal: i32) -> i32;
    fn getuid() -> u32;
    fn flock(fd: i32, operation: i32) -> i32;
}

extern "C" fn remove_process_temp_dir() {
    if let Some((dir, _)) = PROCESS_TEMP_DIR.get() {
        let _ = fs::remove_dir_all(dir);
    }
}

/// Takes the exclusive lock on `dir` without waiting; `None` while another process holds it. The
/// lock lasts while the returned file is open, and the system drops it when its process dies,
/// however it dies, in whatever PID namespace.
fn try_lock(dir: &Path) -> Option<fs::File> {
    use std::os::fd::AsRawFd;
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    let file = fs::File::open(dir).ok()?;
    // SAFETY: locks a descriptor this function owns.
    (unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) } == 0).then_some(file)
}

/// A new process temp dir, locked before it gets the `orq-tests-<pid>-<n>` name a sweep looks for,
/// so no sweep ever finds a live one unlocked.
fn locked_process_root() -> (PathBuf, fs::File) {
    let staged = private_dir("orq-tests-new");
    let lock = try_lock(&staged).unwrap_or_else(|| panic!("lock new private temp dir {staged:?}"));
    for _ in 0..1000 {
        let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("orq-tests-{}-{unique}", std::process::id()));
        match sweep::publish(&staged, &dir) {
            sweep::Published::Done => return (dir, lock),
            sweep::Published::Taken => continue,
            sweep::Published::Failed(error) => {
                panic!("publish private temp dir {staged:?} as {dir:?}: {error}")
            }
        }
    }
    panic!("cannot find an unused name for {staged:?}");
}

/// Whether no process `pid` exists. Signal 0 only checks: a process of another user answers
/// "not permitted", which still means it exists.
fn process_gone(pid: i32) -> bool {
    // SAFETY: signal 0 sends nothing.
    let result = unsafe { kill(pid, 0) };
    sweep::gone_after_probe(result, std::io::Error::last_os_error().raw_os_error())
}

/// Removes this user's `orq-tests-<pid>-<n>` roots whose process no longer exists: a test process
/// that was killed (SIGKILL, the OOM killer) never ran its exit cleanup. A PID not seen here may
/// belong to a process in another PID namespace sharing this temp dir, so a root is removed only
/// when its lock is free too, and the lock is held while it is removed.
fn sweep_roots_of_gone_processes(temp: &Path) {
    use std::os::unix::fs::MetadataExt;
    let Ok(entries) = fs::read_dir(temp) else {
        return;
    };
    // SAFETY: getuid cannot fail.
    let me = unsafe { getuid() };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        // A symlink or another user's entry is never followed or removed.
        let metadata = || {
            fs::symlink_metadata(entry.path())
                .ok()
                .map(|metadata| (metadata.is_dir(), metadata.uid()))
        };
        if sweep::sweepable(&name, metadata, me, process_gone) {
            if let Some(_lock) = try_lock(&entry.path()) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
}

/// A private directory under the temp dir for everything this test process makes there, removed
/// when the process exits (tests that pass, fail or panic alike). Tests use it where they would
/// use `std::env::temp_dir()`, and no longer leave their scratch directories behind. The first use
/// also removes the roots of earlier test processes that were killed before they could clean up.
pub fn process_temp_dir() -> PathBuf {
    PROCESS_TEMP_DIR
        .get_or_init(|| {
            sweep_roots_of_gone_processes(&std::env::temp_dir());
            let root = locked_process_root();
            // SAFETY: registers a plain function that only removes a directory.
            unsafe { atexit(remove_process_temp_dir) };
            root
        })
        .0
        .clone()
}

/// The web's source as one text: every `.js` and `.jsx` file under crates/orq-remote/web-src/src and
/// its folders, in path order, each after a `// file: <path from src>` line. The service worker
/// (`sw.js`) is left out: it is built on its own. A test that searches the page's code reads this, so
/// the check holds whichever file the code lives in.
pub fn web_source() -> String {
    web_source_text(&web_source_files())
}

/// `web_source` with the `export` taken off each declaration (see `without_exports`). A test that finds
/// a function or a constant by the start of its line (`\nfunction Name(`), or cuts a function out up to
/// the next `\nfunction `, reads this: it finds the code whether or not its file exports it, as it did
/// when all of it was in main.jsx.
pub fn web_source_without_exports() -> String {
    without_exports(&web_source())
}

/// `source` with `export ` (and `export default `) taken off each line that starts with it and declares
/// a function, an async function, a class, a `const` or a `let`. Nothing else changes: a list of names
/// (`export { a };`), a re-export, a default value and a line that is not at the top level stay as
/// they are.
pub fn without_exports(source: &str) -> String {
    const DECLARED: [&str; 5] = ["function ", "async function ", "class ", "const ", "let "];
    let declares = |rest: &str, kinds: &[&str]| kinds.iter().any(|kind| rest.starts_with(kind));
    source
        .split_inclusive('\n')
        .map(|line| {
            let Some(rest) = line.strip_prefix("export ") else {
                return line;
            };
            // Only a function or a class can be the default: `export default const` is not JavaScript.
            match rest.strip_prefix("default ") {
                Some(default) if declares(default, &DECLARED[..3]) => default,
                Some(_) => line,
                None if declares(rest, &DECLARED) => rest,
                None => line,
            }
        })
        .collect()
}

/// `files` (each a path and its text) as one text: each file's text after its `// file: <path>` line.
/// A text that does not end its last line gets the newline, so the next file's line starts a line.
pub fn web_source_text(files: &[(String, String)]) -> String {
    let mut source = String::new();
    for (name, text) in files {
        source.push_str(&format!("// file: {name}\n{text}"));
        if !text.is_empty() && !text.ends_with('\n') {
            source.push('\n');
        }
    }
    source
}

/// The files `web_source` joins, each as its path from the source folder and its text.
pub fn web_source_files() -> Vec<(String, String)> {
    // This crate sits at crates/orq-test-support, two folders under the workspace root.
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    web_source_files_in(&workspace.join("crates/orq-remote/web-src/src"))
}

/// The `.js` and `.jsx` files under `src` and its folders, but for `src`'s own `sw.js`: each as its
/// path from `src` (with `/` between the parts) and its text, in path order.
pub fn web_source_files_in(src: &Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    let mut folders = vec![src.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let entries = fs::read_dir(&folder)
            .unwrap_or_else(|err| panic!("read the web source folder {folder:?}: {err}"));
        for entry in entries {
            let entry = entry.unwrap_or_else(|err| panic!("read an entry of {folder:?}: {err}"));
            let path = entry.path();
            // A symlink is neither: nothing outside the folder is read, and no loop is followed.
            let kind = entry
                .file_type()
                .unwrap_or_else(|err| panic!("read the kind of {path:?}: {err}"));
            if kind.is_dir() {
                folders.push(path);
                continue;
            }
            let name = path
                .strip_prefix(src)
                .expect("an entry is under the folder it was listed in")
                .to_string_lossy()
                .replace('\\', "/");
            let is_module = name.ends_with(".js") || name.ends_with(".jsx");
            if kind.is_file() && is_module && name != "sw.js" {
                let text = fs::read_to_string(&path)
                    .unwrap_or_else(|err| panic!("read the web source file {path:?}: {err}"));
                files.push((name, text));
            }
        }
    }
    files.sort();
    files
}

/// A throwaway Git repository in a unique temp directory, removed on drop.
pub struct GitFixture {
    base: PathBuf,
    root: PathBuf,
    nested: PathBuf,
}

impl GitFixture {
    pub fn new() -> Self {
        let base = private_dir("orq-fixture");
        let root = base.join("repo");
        let nested = root.join("src").join("nested");
        fs::create_dir_all(&nested).expect("create fixture dirs");
        fs::write(root.join("README.md"), "fixture\n").expect("write README");

        run_git(&root, &["init", "--quiet"]);
        run_git(&root, &["add", "README.md"]);
        run_git(
            &root,
            &[
                "-c",
                "user.name=Orq Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--quiet",
                "-m",
                "initial",
            ],
        );

        Self { base, root, nested }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn nested_dir(&self) -> &Path {
        &self.nested
    }

    /// Adds a linked worktree on a new branch `name`, as a sibling of the repo.
    pub fn add_linked_worktree(&self, name: &str) -> PathBuf {
        let path = self.base.join(format!("worktree-{name}"));
        let path_arg = path.to_str().expect("utf-8 fixture path");
        run_git(
            &self.root,
            &["worktree", "add", "--quiet", "-b", name, path_arg],
        );
        path
    }

    /// Creates a bare repository and registers it as the `origin` remote.
    pub fn add_bare_remote(&self) -> PathBuf {
        let path = self.base.join("remote.git");
        let path_arg = path.to_str().expect("utf-8 fixture path");
        run_git(&self.base, &["init", "--quiet", "--bare", path_arg]);
        run_git(&self.root, &["remote", "add", "origin", path_arg]);
        path
    }
}

impl Default for GitFixture {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for GitFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn run_git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        // Isolate from the developer's git config (signing, hooks, templates).
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .expect("run git");
    assert!(status.success(), "git {args:?} failed");
}

/// One entry to write into a fixture `.tdd-features.json`.
pub struct LedgerEntry {
    feature_name: String,
    status: String,
    description: Option<String>,
    depends_on: Vec<String>,
}

impl LedgerEntry {
    pub fn new(feature_name: &str, status: &str) -> Self {
        Self {
            feature_name: feature_name.to_string(),
            status: status.to_string(),
            description: None,
            depends_on: Vec::new(),
        }
    }

    pub fn description(mut self, description: &str) -> Self {
        self.description = Some(description.to_string());
        self
    }

    pub fn depends_on(mut self, names: &[&str]) -> Self {
        self.depends_on = names.iter().map(|name| name.to_string()).collect();
        self
    }

    fn to_json(&self) -> serde_json::Value {
        let mut entry = serde_json::json!({
            "featureName": self.feature_name,
            "dependsOn": self.depends_on,
            "status": self.status,
        });
        if let Some(description) = &self.description {
            entry["description"] = description.clone().into();
        }
        entry
    }
}

/// Writes `entries` as `<dir>/.tdd-features.json` (2-space JSON array, trailing
/// newline) and returns the path. `dir` is a fixture repository or worktree.
pub fn write_ledger(dir: &Path, entries: &[LedgerEntry]) -> PathBuf {
    let array: Vec<serde_json::Value> = entries.iter().map(LedgerEntry::to_json).collect();
    let mut text = serde_json::to_string_pretty(&array).expect("serialize ledger");
    text.push('\n');
    write_ledger_bytes(dir, text.as_bytes())
}

/// Writes `bytes` verbatim as `<dir>/.tdd-features.json` (for malformed or
/// non-UTF-8 cases) and returns the path.
pub fn write_ledger_bytes(dir: &Path, bytes: &[u8]) -> PathBuf {
    let path = dir.join(".tdd-features.json");
    fs::write(&path, bytes).expect("write fixture ledger");
    path
}
