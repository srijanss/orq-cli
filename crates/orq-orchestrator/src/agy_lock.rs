//! The lock that everything orq runs with `agy` runs in. `agy` has no read-only mode, so systemd starts
//! it in a view of the machine where a read-only copy is in the place of the project and the rest of
//! the home folder is not there. The same lock as outside-in-tdd's, which runs the review rounds.

use std::collections::{BTreeSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use orq_core::storage::{write_atomic, StorageRoots};
use orq_core::test_timing::shortened;
use serde_json::{json, Map, Value};

use crate::agy_project::{is_instruction, ProjectCopy, MAX_LINKS};

const LOCK_PROGRAM: &str = "systemd-run";
const TRY_OUT_WAIT: Duration = Duration::from_secs(30);
/// The most that what runs in the lock may print.
const MAX_PRINTED: u64 = 4 * 1024 * 1024;
/// How much of what the lock says of its own failure is kept.
const REASON_LIMIT: usize = 500;

/// Where the prompt is inside the lock, which has a /tmp of its own.
pub(crate) const PROMPT_PATH: &str = "/tmp/review-prompt.md";
/// On stderr once the lock is in place. Without it, `agy` never ran.
const AGY_STARTS: &str = "agy-lock: starting agy";

const RUN: &str = "/run";
const RESOLV_CONF: &str = "/etc/resolv.conf";

/// The words after `orq` that run [`probe_agy_lock`].
pub const AGY_LOCK_PROBE: [&str; 2] = ["hook", "agy-lock-probe"];

/// The first program in the lock. Checks that the lock is there, saves the prompt from stdin, and runs
/// the rest of its arguments. Stdin stays open for as long as the review is wanted: when it closes,
/// because the review was stopped or orq is gone, the script ends, and systemd then ends everything
/// else in the lock.
const GUARD: &str = r#"
home=$1 project=$2 root=$3 size=$4
shift 4
if [ -w "$project" ] || [ "$(stat -f -c %T "$home")" != tmpfs ]; then
    echo "the lock is not in place" >&2
    exit 97
fi
# systemd leaves the filters out without an error where it can't make them.
filter=
while read -r name value; do
    if [ "$name" = Seccomp: ]; then filter=$value; fi
done </proc/self/status
if [ "$filter" != 2 ]; then
    echo "the lock can't limit system calls here, so agy could reach other programs" >&2
    exit 97
fi
# Not as the unit's working directory: systemd refuses one in /dev, and a project can be in /dev/shm.
cd "$root" || exit 97
head -c "$size" >/tmp/review-prompt.md || exit 97
exec 3<&0
echo "agy-lock: starting agy" >&2
"$@" 3<&- </dev/null &
program=$!
{ cat <&3 >/dev/null; kill -TERM $$; } >/dev/null 2>&1 &
wait "$program"
"#;

/// What the lock is tried out with, in the place of `agy`. The rest of its arguments are the probe.
const TRY_OUT: &str = r#"
if [ -n "$1" ] && [ ! -r "$1" ]; then
    echo "the DNS settings in $1 can't be read in it" >&2
    exit 1
fi
shift
exec "$@"
"#;

/// Instructions in `agy`'s own folder: a review doesn't use the user's either.
const OWN_FOLDERS: [&str; 4] = [".", "antigravity-cli", "antigravity", "config"];
const OWN_INSTRUCTIONS: [&str; 6] = [
    "GEMINI.md",
    "AGENTS.md",
    "mcp_config.json",
    "hooks.json",
    "skills",
    "plugins",
];

/// How long the lock may take to end everything in it once it is told to stop.
fn stop_wait() -> Duration {
    shortened("ORQ_TEST_AGY_STOP_MS", Duration::from_secs(15))
}

/// What a program in the lock printed and how it ended.
pub(crate) struct Ran {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

/// Why there is nothing from a program in the lock.
pub(crate) enum NotRun {
    TimedOut,
    /// It printed more than the limit.
    TooLong,
    /// The lock itself failed, and how.
    Lock(String),
}

pub(crate) struct AgyLock {
    /// The options of systemd-run, but not yet what to hide above the project.
    options: Vec<String>,
    home: PathBuf,
    /// The folder `agy` starts in: the project, or one in it.
    root: PathBuf,
    /// What `agy` sees in the place of the project.
    copy: ProjectCopy,
    /// The real path of the `agy` program.
    pub agy: String,
}

/// A command made by [`AgyLock::wrap`], with the prompt it is to be given.
pub(crate) struct Locked {
    words: Vec<String>,
    prompt: String,
    /// The options that hide the instruction files above the project.
    hidden: Vec<String>,
}

impl AgyLock {
    /// The lock for reviews of `commit` of the project that `root` is in, tried out once. `agy` can also
    /// read those of `files` that exist. Says why when `agy` or the lock is missing: `agy` never runs
    /// without it.
    pub fn of_commit(
        agy: &Path,
        root: &Path,
        commit: &str,
        files: &[PathBuf],
    ) -> Result<Self, String> {
        let place = Place::find(agy)?;
        let copy = ProjectCopy::of_commit(&place.copies(), root, commit)
            .map_err(|why| format!("can't make the copy of the project that agy reviews: {why}"))?;
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        Self::tried_out(place, copy, &root, files)
    }

    /// The lock over an empty folder, tried out once.
    pub fn empty(agy: &Path) -> Result<Self, String> {
        let place = Place::find(agy)?;
        let copy = ProjectCopy::empty(&place.copies())
            .map_err(|why| format!("can't make a folder for the agy reviewer's lock: {why}"))?;
        let root = copy.project.clone();
        Self::tried_out(place, copy, &root, &[])
    }

    fn tried_out(
        place: Place,
        copy: ProjectCopy,
        root: &Path,
        files: &[PathBuf],
    ) -> Result<Self, String> {
        let options = lock_options(&place, &copy, files)?;
        let lock = AgyLock {
            options,
            home: place.home,
            root: root.to_path_buf(),
            copy,
            agy: place.agy,
        };
        lock.try_out()
            .map_err(|why| format!("the lock for the agy reviewer does not work here: {why}"))?;
        Ok(lock)
    }

    /// `argv` as a command that runs inside the lock, with `prompt` at [`PROMPT_PATH`]. Made anew for each
    /// run, as it hides the instruction files that are above the project now.
    pub fn wrap(&self, argv: &[String], prompt: &str) -> Result<Locked, String> {
        self.wrap_with(&[], argv, prompt)
    }

    fn wrap_with(&self, more: &[String], argv: &[String], prompt: &str) -> Result<Locked, String> {
        let hidden = hide(&instructions_above(&self.copy.project, &self.home))?;
        let (home, project) = (utf8(&self.home)?, utf8(&self.copy.project)?);
        let (root, size) = (utf8(&self.root)?, prompt.len().to_string());
        let shell = ["/bin/sh", "-c", GUARD, "agy-lock"];
        let guard = shell.into_iter().chain([home, project, root, &size]);
        // systemd fills in variables in a command; $$ is a plain $.
        let inner = guard
            .chain(argv.iter().map(String::as_str))
            .map(|word| word.replace('$', "$$"));
        let mut words = [&self.options, more, &hidden].concat();
        words.push("--".to_string());
        words.extend(inner);
        Ok(Locked {
            words,
            prompt: prompt.to_string(),
            hidden,
        })
    }

    /// Whether `locked` hid every instruction file that is above the project now. False when one was added
    /// during the run.
    pub fn hid_all_instructions(&self, locked: &Locked) -> bool {
        hide(&instructions_above(&self.copy.project, &self.home))
            .is_ok_and(|now| now.iter().all(|word| locked.hidden.contains(word)))
    }

    fn try_out(&self) -> Result<(), String> {
        // Empty when they can't be read outside the lock either.
        let needed = File::open(RESOLV_CONF).map_or("", |_| RESOLV_CONF);
        let orq = this_program()?;
        let probe = [&["/bin/sh", "-c", TRY_OUT, "try-out", needed, &orq][..]].concat();
        let probe: Vec<String> = probe
            .into_iter()
            .chain(AGY_LOCK_PROBE)
            .map(str::to_string)
            .collect();
        // orq can be in the home folder, so it is put in the lock, but only for this.
        let orq = property(format!("BindReadOnlyPaths={}", quoted(&orq)?));
        let ran = match self.run(&self.wrap_with(&orq, &probe, "")?, TRY_OUT_WAIT) {
            Ok(ran) => ran,
            Err(NotRun::TimedOut) => {
                return Err(format!("it did not start within {TRY_OUT_WAIT:?}"));
            }
            Err(NotRun::TooLong) => return Err("trying it out printed too much".to_string()),
            Err(NotRun::Lock(why)) => return Err(why),
        };
        if ran.stdout.trim() == "ok" {
            return Ok(());
        }
        Err(lock_said(&ran).unwrap_or_else(|| {
            let status = ran.status;
            format!("trying it out gave no answer ({status})")
        }))
    }

    /// Runs a command made by [`Self::wrap`]. Everything in the lock has ended when this returns, unless
    /// it says otherwise, and ends too if this process dies.
    pub fn run(&self, locked: &Locked, timeout: Duration) -> Result<Ran, NotRun> {
        let broken = |e: io::Error| NotRun::Lock(e.to_string());
        let unit = unit_name();
        let mut child = user_systemd(LOCK_PROGRAM)
            .arg("--user")
            .arg(format!("--unit={unit}"))
            // For when this process is gone and the lock doesn't end by itself.
            .arg(format!(
                "--property=RuntimeMaxSec={}",
                timeout.as_secs() + 60
            ))
            .args(&locked.words)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(broken)?;
        let wanted = child.stdin.take().map(|pipe| feed(pipe, &locked.prompt));
        let passed_limit = Arc::new(AtomicBool::new(false));
        let too_much = || passed_limit.load(Ordering::SeqCst);
        let stdout = child.stdout.take().map(|pipe| keep(pipe, &passed_limit));
        let stderr = child.stderr.take().map(|pipe| keep(pipe, &passed_limit));
        let deadline = Instant::now() + timeout;
        let ended = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if too_much() => break Err(NotRun::TooLong),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Ok(None) => break Err(NotRun::TimedOut),
                Err(e) => break Err(broken(e)),
            }
        };
        // Tells the lock to end.
        drop(wanted);
        let status = match ended {
            Ok(status) => status,
            Err(why) => {
                if !ended_within(&mut child, stop_wait()) {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                make_sure_it_ended(&unit).map_err(NotRun::Lock)?;
                return Err(why);
            }
        };
        // What runs in the lock has the same pipes, and can keep them open after systemd-run has ended.
        let read_until = Instant::now() + stop_wait();
        let whole = |printed: Option<Receiver<io::Result<Vec<u8>>>>| {
            let printed = printed?;
            let bytes = loop {
                match printed.recv_timeout(Duration::from_millis(50)) {
                    Ok(bytes) => break bytes.ok()?,
                    Err(RecvTimeoutError::Timeout)
                        if !too_much() && Instant::now() < read_until => {}
                    Err(_) => return None,
                }
            };
            Some(String::from_utf8_lossy(&bytes).into_owned())
        };
        let ran = match (whole(stdout), whole(stderr)) {
            _ if too_much() => Err(NotRun::TooLong),
            (Some(stdout), Some(stderr)) => Ok(Ran {
                status,
                stdout,
                stderr,
            }),
            _ => Err(NotRun::Lock(
                "what the agy reviewer printed could not be read to its end".to_string(),
            )),
        };
        // systemd-run also ends when it loses its connection to systemd. When agy never ran, its output
        // says why, and that is what to report.
        if ran.as_ref().map_or(true, Ran::agy_started) {
            make_sure_it_ended(&unit).map_err(NotRun::Lock)?;
        }
        ran
    }
}

impl Ran {
    /// Whether the lock was in place, so that what was printed is from the program in it.
    pub fn agy_started(&self) -> bool {
        self.stderr.contains(AGY_STARTS)
    }
}

/// What the lock said besides that it is in place, if anything.
pub(crate) fn lock_said(ran: &Ran) -> Option<String> {
    let said = ran.stderr.replace(AGY_STARTS, "");
    let said = said.trim();
    let mut from = said.len().saturating_sub(REASON_LIMIT);
    while !said.is_char_boundary(from) {
        from += 1;
    }
    (!said.is_empty()).then(|| said[from..].to_string())
}

/// Where the lock is made: the user's home folder and orq's own folders, and the program that runs in it.
struct Place {
    home: PathBuf,
    roots: StorageRoots,
    agy: String,
}

impl Place {
    fn find(agy: &Path) -> Result<Self, String> {
        if !cfg!(target_os = "linux") {
            return Err(format!(
                "the agy reviewer runs only on Linux: it needs a lock made by systemd, and this is {}",
                std::env::consts::OS
            ));
        }
        let on_path = std::env::var_os("PATH").is_some_and(|path| {
            std::env::split_paths(&path).any(|dir| dir.join(LOCK_PROGRAM).is_file())
        });
        if !on_path {
            return Err(format!(
                "the agy reviewer needs {LOCK_PROGRAM} for its lock, and it is not installed here"
            ));
        }
        let agy = agy
            .canonicalize()
            .map_err(|_| "agy (Google Antigravity) is not installed".to_string())?;
        let roots =
            StorageRoots::resolve(&|name| std::env::var(name).ok()).map_err(|e| e.to_string())?;
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        let home = home
            .canonicalize()
            .map_err(|e| format!("the home folder can't be found: {e}"))?;
        let place = Place {
            home,
            roots,
            agy: utf8(&agy)?.to_string(),
        };
        let signed_in = place.settings();
        let signed_in = signed_in.parent().unwrap_or(&place.home);
        if !signed_in.is_dir() {
            return Err(format!(
                "agy is not signed in: {} is missing. Run agy once and sign in",
                signed_in.display()
            ));
        }
        // The lock shows agy all of its own folder, so what orq keeps in there would not be hidden.
        let own = place.own_folder();
        let real_own = real_path(&own);
        for root in place.orq_folders() {
            if real_path(root).starts_with(&real_own) {
                return Err(format!(
                    "the lock can't hide orq's folder {} from the agy reviewer: it is inside agy's own folder {}",
                    root.display(),
                    own.display()
                ));
            }
        }
        Ok(place)
    }

    fn orq_folders(&self) -> [&Path; 4] {
        let roots = &self.roots;
        [&roots.data, &roots.config, &roots.state, &roots.cache].map(PathBuf::as_path)
    }

    fn copies(&self) -> PathBuf {
        self.roots.cache.join("agy-projects")
    }

    /// orq's own folders that are not in the home folder, which hides the others.
    fn orq_elsewhere(&self) -> BTreeSet<PathBuf> {
        self.orq_folders()
            .into_iter()
            .filter_map(|root| root.canonicalize().ok())
            .filter(|root| !root.starts_with(&self.home))
            .collect()
    }

    /// `agy`'s own folder.
    fn own_folder(&self) -> PathBuf {
        self.home.join(".gemini")
    }

    fn settings(&self) -> PathBuf {
        self.own_folder().join("antigravity-cli/settings.json")
    }

    /// The user's `agy` settings with the rules of a review, in a file that the lock puts in the place of
    /// theirs: read files, and nothing else.
    fn review_settings(&self) -> Result<PathBuf, String> {
        const REVIEW_SETTINGS: &str = "agy-settings.json";
        let settings = self.settings();
        let written = || -> io::Result<()> {
            if !settings.exists() {
                // The lock needs a file there to put the other one over.
                fs::write(&settings, "{}\n")?;
            }
            let own = fs::read_to_string(&settings)?;
            let mut kept: Map<String, Value> = match own.trim() {
                "" => Map::new(),
                own => serde_json::from_str(own)?,
            };
            kept.remove("hooks");
            kept.remove("mcpServers");
            let rules = json!({
                "allow": ["read_file(*)"],
                "deny": ["write_file(*)", "command(*)", "mcp(*)", "execute_url(*)", "read_url(*)"],
            });
            kept.insert("permissions".to_string(), rules);
            // Private to the user, and replaced in one step: another review may be starting with it.
            let text = Value::Object(kept).to_string();
            write_atomic(
                &self.roots.cache,
                Path::new(REVIEW_SETTINGS),
                text.as_bytes(),
            )
        };
        written().map_err(|e| format!("can't set agy's rules from {}: {e}", settings.display()))?;
        Ok(self.roots.cache.join(REVIEW_SETTINGS))
    }
}

/// Where the absolute `path` leads, with its links followed as far as it exists: the rest of it may not
/// be made yet.
fn real_path(path: &Path) -> PathBuf {
    let mut real = PathBuf::new();
    for part in path.components() {
        if part == Component::ParentDir {
            real.pop();
        } else {
            real.push(part);
        }
        real = real.canonicalize().unwrap_or(real);
    }
    real
}

fn lock_options(
    place: &Place,
    copy: &ProjectCopy,
    files: &[PathBuf],
) -> Result<Vec<String>, String> {
    let path = |path: &Path| quoted(utf8(path)?);
    let home = utf8(&place.home)?;
    let mut properties = vec![
        "ProtectSystem=strict".to_string(),
        "ProtectHome=tmpfs".to_string(),
        format!("TemporaryFileSystem={}", quoted_as("", home, ":ro")?),
        "PrivateTmp=yes".to_string(),
        "TemporaryFileSystem=/dev/shm".to_string(),
        // The sockets of the machine's services are in /run, and a service could change things for agy.
        // Only the DNS settings are kept.
        "TemporaryFileSystem=/run:ro".to_string(),
    ];
    for folder in place.orq_elsewhere() {
        let folder = quoted_as("", utf8(&folder)?, ":ro")?;
        properties.push(format!("TemporaryFileSystem={folder}"));
    }
    properties.extend(dns_settings()?);
    properties.extend(
        [
            // Sockets of services can also be elsewhere, or have no file at all. This leaves the internet,
            // and the list of network interfaces.
            "RestrictAddressFamilies=AF_INET AF_INET6 AF_NETLINK",
            // That limits only the ordinary system call for making a socket, and only the machine's own
            // kind of system calls.
            "SystemCallFilter=~io_uring_setup io_uring_enter io_uring_register",
            "SystemCallErrorNumber=EPERM",
            "SystemCallArchitectures=native",
            // Without it, the files of the user's other programs can be reached through /proc.
            "PrivateUsers=yes",
            "NoNewPrivileges=yes",
            "ProtectControlGroups=yes",
            "TimeoutStopSec=5",
        ]
        .map(str::to_string),
    );
    let settings = path(&place.settings())?;
    properties.extend([
        format!(
            "BindReadOnlyPaths={}:{}",
            path(&copy.files())?,
            path(&copy.project)?
        ),
        format!("BindReadOnlyPaths={}", quoted(&place.agy)?),
        format!("BindPaths={}", path(&place.own_folder())?),
        format!(
            "BindReadOnlyPaths={}:{settings}",
            path(&place.review_settings()?)?
        ),
    ]);
    for file in files.iter().filter(|file| file.exists()) {
        properties.push(format!("BindReadOnlyPaths={}", path(file)?));
    }
    let mut options: Vec<String> = [
        "--pipe",
        "--wait",
        "--collect",
        "--quiet",
        "--service-type=exec",
    ]
    .map(str::to_string)
    .to_vec();
    // The guard goes to the project's folder.
    options.push("--working-directory=/".to_string());
    options.push(format!("--setenv=HOME={home}"));
    // agy finds its sign-in without a keyring only in an SSH session.
    options.push("--setenv=SSH_CONNECTION=127.0.0.1 1 127.0.0.1 22".to_string());
    options.extend(properties.into_iter().flat_map(property));
    let own = OWN_FOLDERS.iter().flat_map(|folder| {
        let folder = match *folder {
            "." => place.own_folder(),
            folder => place.own_folder().join(folder),
        };
        OWN_INSTRUCTIONS.map(|name| folder.join(name))
    });
    options.extend(hide(&own.collect::<Vec<_>>())?);
    Ok(options)
}

fn property(value: String) -> [String; 2] {
    ["-p".to_string(), value]
}

fn hide(paths: &[PathBuf]) -> Result<Vec<String>, String> {
    let mut options = Vec::new();
    for path in paths {
        // The - lets a path be missing, such as a link that leads nowhere.
        let path = quoted_as("-", utf8(path)?, "")?;
        options.extend(property(format!("InaccessiblePaths={path}")));
    }
    Ok(options)
}

fn cannot_take(path: &str) -> String {
    format!("the lock for the agy reviewer can't take this path: {path:?}")
}

fn utf8(path: &Path) -> Result<&str, String> {
    path.to_str()
        .ok_or_else(|| cannot_take(&path.to_string_lossy()))
}

/// A path as systemd reads it in a property.
fn quoted(path: &str) -> Result<String, String> {
    quoted_as("", path, "")
}

/// [`quoted`] with its options before and after it.
fn quoted_as(before: &str, path: &str, after: &str) -> Result<String, String> {
    if path.contains(['"', '\\', ':', '\n']) {
        return Err(cannot_take(path));
    }
    Ok(format!("\"{before}{path}{after}\""))
}

/// Puts the DNS settings back at every path in /run that the links from [`RESOLV_CONF`] to them go
/// through. Follows the links one at a time, as the system does: they can be to files and to folders.
fn dns_settings() -> Result<Vec<String>, String> {
    let names = |path: &Path| -> Vec<PathBuf> {
        path.components()
            .filter(|part| matches!(part, Component::Normal(_) | Component::ParentDir))
            .map(|part| PathBuf::from(part.as_os_str()))
            .collect()
    };
    // What has no links left in it, and the names still to look up from there.
    let mut real = PathBuf::from("/");
    let mut left = VecDeque::from(names(Path::new(RESOLV_CONF)));
    let (mut paths, mut links) = (Vec::new(), 0);
    let up = Path::new("..");
    while !left.is_empty() {
        if !left.iter().any(|name| name == up) {
            let path = left.iter().fold(real.clone(), |path, name| path.join(name));
            if path.starts_with(RUN) && !paths.contains(&path) {
                paths.push(path);
            }
        }
        let Some(name) = left.pop_front() else { break };
        let path = real.join(&name);
        if name == up {
            real.pop();
        } else if let Ok(target) = fs::read_link(&path) {
            links += 1;
            if links > MAX_LINKS {
                return Ok(Vec::new());
            }
            for name in names(&target).into_iter().rev() {
                left.push_front(name);
            }
            if target.is_absolute() {
                real = PathBuf::from("/");
            }
        } else {
            real = path;
        }
    }
    let real = quoted_as("-", utf8(&real)?, "")?;
    paths
        .iter()
        .map(|path| Ok(format!("BindReadOnlyPaths={real}:{}", quoted(utf8(path)?)?)))
        .collect()
}

/// What `agy` would load or run from the folders above the project. Those in the home folder are not in
/// the lock.
fn instructions_above(project: &Path, home: &Path) -> Vec<PathBuf> {
    let above = project.ancestors().skip(1);
    above
        .filter(|parent| !parent.starts_with(home))
        .filter_map(|parent| fs::read_dir(parent).ok())
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| is_instruction(&entry.file_name()))
        .map(|entry| entry.path())
        .collect()
}

/// This program's own file, also when a newer one took its place: Linux then says "<path> (deleted)".
fn this_program() -> Result<String, String> {
    let path = std::env::current_exe().map_err(|e| e.to_string())?;
    let path = utf8(&path)?;
    Ok(path.strip_suffix(" (deleted)").unwrap_or(path).to_string())
}

/// Tries to get around the lock's limits on system calls: that a filter is there doesn't say which one.
/// Says which of them the lock does not refuse. Run by the hidden command [`AGY_LOCK_PROBE`].
pub fn probe_agy_lock() -> Result<(), String> {
    let refused = |what: &str, result: i64, refusals: [i32; 2]| {
        let error = (result < 0).then(io::Error::last_os_error);
        match error {
            Some(e) if e.raw_os_error().is_some_and(|e| refusals.contains(&e)) => Ok(()),
            Some(e) => Err(format!("it doesn't keep agy from {what} ({e})")),
            None => Err(format!("it doesn't keep agy from {what} (it works)")),
        }
    };
    // SAFETY: makes a socket, which ends with this program.
    let socket = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
    let refusals = [libc::EAFNOSUPPORT, libc::EPERM];
    refused("making a Unix socket", i64::from(socket), refusals)?;
    // On x86-64 and arm64; a few others, as MIPS, differ.
    const IO_URING_SETUP: libc::c_long = 425;
    let mut parameters = [0u8; 120];
    // SAFETY: the kernel writes at most the 120 bytes of its io_uring_params there.
    let ring = unsafe { libc::syscall(IO_URING_SETUP, 1 as libc::c_long, parameters.as_mut_ptr()) };
    let refusals = [libc::EPERM, libc::ENOSYS];
    refused("using io_uring", ring as i64, refusals)
}

/// `program`, which finds the user's systemd by a variable that a service may not have.
fn user_systemd(program: &str) -> Command {
    let mut command = Command::new(program);
    if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
        // SAFETY: getuid has no preconditions and cannot fail.
        let user = unsafe { libc::getuid() };
        command.env("XDG_RUNTIME_DIR", format!("/run/user/{user}"));
    }
    command
}

fn unit_name() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |now| now.as_nanos());
    format!("orq-agy-{}-{now}-{count}.service", std::process::id())
}

/// Writes the prompt, and leaves the pipe open until what is returned goes.
fn feed(mut pipe: ChildStdin, prompt: &str) -> Sender<()> {
    let (wanted, gone) = channel();
    let prompt = prompt.to_string();
    std::thread::spawn(move || {
        // When the command ended early, its output says why.
        let _ = pipe.write_all(prompt.as_bytes());
        let _ = gone.recv();
    });
    wanted
}

/// Reads `pipe` to its end, and then sends what it gave. Past the limit it sets `passed_limit` and throws
/// the rest away: still read, so that a full pipe doesn't keep the program from ending.
fn keep(
    mut pipe: impl Read + Send + 'static,
    passed_limit: &Arc<AtomicBool>,
) -> Receiver<io::Result<Vec<u8>>> {
    let (done, printed) = channel();
    let passed_limit = Arc::clone(passed_limit);
    let mut read = move || {
        let (mut kept, mut more) = (Vec::new(), Vec::new());
        pipe.by_ref().take(MAX_PRINTED).read_to_end(&mut kept)?;
        if pipe.by_ref().take(1).read_to_end(&mut more)? > 0 {
            passed_limit.store(true, Ordering::SeqCst);
        }
        io::copy(&mut pipe, &mut io::sink())?;
        Ok(kept)
    };
    std::thread::spawn(move || done.send(read()));
    printed
}

fn ended_within(child: &mut Child, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        match child.try_wait() {
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            ended => return matches!(ended, Ok(Some(_))),
        }
    }
}

/// For a lock that was told to end, or seems to have ended; kills everything in it if it didn't. Only
/// systemd knows, as it runs the lock: systemd-run can also end because it lost its connection. An error
/// when systemd doesn't confirm it.
fn make_sure_it_ended(unit: &str) -> Result<(), String> {
    let ended = has_ended(unit, &["deactivating"]).and_then(|ended| {
        if ended {
            return Ok(true);
        }
        // The kill also fails when the lock has just ended by itself.
        let states: &[&str] = match systemctl(&["kill", "--signal=KILL", unit]) {
            Ok(_) => &["active", "deactivating"],
            Err(_) => &[],
        };
        has_ended(unit, states)
    });
    match ended {
        Ok(true) => Ok(()),
        _ => Err(format!(
            "systemd doesn't confirm that the agy review has ended, so it may still be running for a \
             minute or so. To end it now: systemctl --user stop {unit}"
        )),
    }
}

/// Asks again for a while when the unit's state is one of `wait_while`. An error when systemd gives no
/// answer.
fn has_ended(unit: &str, wait_while: &[&str]) -> io::Result<bool> {
    let deadline = Instant::now() + stop_wait();
    loop {
        let shown = systemctl(&["show", "-p", "LoadState", "-p", "ActiveState", unit])?;
        let is = |line: &str| shown.lines().any(|shown| shown.trim() == line);
        if is("ActiveState=inactive") || is("ActiveState=failed") || is("LoadState=not-found") {
            return Ok(true);
        }
        let waiting = |state: &&str| is(&format!("ActiveState={state}"));
        if !wait_while.iter().any(waiting) || Instant::now() > deadline {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// What the user's systemd printed for `args`; an error when it failed or gave no answer in time.
fn systemctl(args: &[&str]) -> io::Result<String> {
    let mut child = user_systemd("systemctl")
        .arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    if !ended_within(&mut child, stop_wait()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(io::ErrorKind::TimedOut.into());
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(io::Error::other("systemctl failed"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}
