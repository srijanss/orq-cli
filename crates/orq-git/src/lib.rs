use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Command;

mod diff;
pub use diff::{diff_evidence, DiffError, DiffEvidence, FileChange};

mod fetch;
pub use fetch::{
    fetch_target_base, local_commits_not_on_remote, local_target_base, pull_target, redact_urls,
    FetchError, PullOutcome,
};

mod worktree;
pub use worktree::{create_run_worktree, WorktreeError};

mod provider;
pub use provider::{
    detect_provider, parse_forge, remote_host, Provider, ProviderError, ProviderHosts,
};

/// A Git repository resolved from some path inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    pub root: PathBuf,
    pub git_common_dir: PathBuf,
    /// True when `root` is a linked worktree rather than the main checkout.
    pub is_linked_worktree: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// `path` is not inside a Git repository (or does not exist).
    NotARepository { path: PathBuf },
    /// `git` could not be run, or failed for a reason other than the path not
    /// being a repository.
    GitUnavailable { path: PathBuf, message: String },
}

/// Resolve the repository containing `path`. Read-only: only `git rev-parse`
/// is invoked, with a fixed argv.
pub fn resolve_project(path: &Path) -> Result<Project, ResolveError> {
    // Only a path that is genuinely absent (or not a directory) is "not a
    // repository"; permission and I/O failures are operational errors.
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(ResolveError::NotARepository {
                path: path.to_path_buf(),
            })
        }
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Err(ResolveError::NotARepository {
                path: path.to_path_buf(),
            })
        }
        Err(err) => {
            return Err(ResolveError::GitUnavailable {
                path: path.to_path_buf(),
                message: err.to_string(),
            })
        }
    }
    let [root, git_common_dir, git_dir] =
        rev_parse_paths(path, ["--show-toplevel", "--git-common-dir", "--git-dir"])?;

    Ok(Project {
        name: project_name(&git_common_dir),
        root,
        is_linked_worktree: git_dir != git_common_dir,
        git_common_dir,
    })
}

/// The id a project's runs and reviews are stored under: its cleaned name and a hash of the
/// common git directory, so every worktree of one repository shares it and two repositories with
/// one name do not. FNV-1a keeps it stable across releases, unlike the std hashers.
pub fn project_id(project: &Project) -> String {
    let hash = project
        .git_common_dir
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
        });
    let name: String = project
        .name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{name}-{:08x}", hash >> 32)
}

/// The owning project's name, taken from the common directory so that every
/// worktree of one repository reports the same name: `<repo>/.git` -> `repo`,
/// a bare `repo.git` -> `repo`. Any other bare directory keeps its full name.
fn project_name(git_common_dir: &Path) -> String {
    let is_dot_git = git_common_dir
        .file_name()
        .is_some_and(|name| name == ".git");
    let basename = if is_dot_git {
        git_common_dir.parent().and_then(Path::file_name)
    } else {
        git_common_dir.file_name()
    };
    let name = basename
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    if is_dot_git {
        return name;
    }
    match name.strip_suffix(".git") {
        Some(stem) if !stem.is_empty() => stem.to_string(),
        _ => name,
    }
}

/// Environment variables that make Git use a repository other than the one
/// found from the working directory.
const REPOSITORY_SELECTION_VARS: [&str; 7] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
];

/// All three paths from one Git process. Output is line-separated, so it is
/// only trusted when it is exactly three non-empty lines (no path holds a
/// newline); otherwise each path is asked for separately, which is
/// newline-safe.
fn rev_parse_paths(path: &Path, flags: [&str; 3]) -> Result<[PathBuf; 3], ResolveError> {
    let mut args = vec!["--path-format=absolute"];
    args.extend(flags);
    let bytes = git_rev_parse(path, &args)?;
    let lines: Vec<&[u8]> = bytes.split(|b| *b == b'\n').collect();
    if lines.len() == 3 && lines.iter().all(|line| !line.is_empty()) {
        let to_path = |line: &[u8]| PathBuf::from(OsString::from_vec(line.to_vec()));
        return Ok([to_path(lines[0]), to_path(lines[1]), to_path(lines[2])]);
    }
    Ok([
        rev_parse(path, flags[0])?,
        rev_parse(path, flags[1])?,
        rev_parse(path, flags[2])?,
    ])
}

/// Run `git rev-parse --path-format=absolute <flag>` and return its single
/// output path byte-for-byte (paths may hold newlines or non-UTF-8 bytes, so
/// only the one trailing newline git adds is removed).
fn rev_parse(path: &Path, flag: &str) -> Result<PathBuf, ResolveError> {
    let bytes = git_rev_parse(path, &["--path-format=absolute", flag])?;
    if bytes.is_empty() {
        return Err(ResolveError::GitUnavailable {
            path: path.to_path_buf(),
            message: format!("git rev-parse {flag} produced no output"),
        });
    }
    Ok(PathBuf::from(OsString::from_vec(bytes)))
}

/// Run `git rev-parse <args>` from `path`; returns stdout minus the one
/// trailing newline git adds.
fn git_rev_parse(path: &Path, args: &[&str]) -> Result<Vec<u8>, ResolveError> {
    let unavailable = |message: String| ResolveError::GitUnavailable {
        path: path.to_path_buf(),
        message,
    };
    let mut command = Command::new("git");
    // Discovery must follow `path`, not repository-selection variables
    // inherited from the caller (e.g. when launched from a Git hook).
    for var in REPOSITORY_SELECTION_VARS {
        command.env_remove(var);
    }
    let output = command
        .arg("-C")
        .arg(path)
        .arg("rev-parse")
        .args(args)
        // Stable English diagnostics, so "not a git repository" is recognisable.
        .env("LC_ALL", "C")
        .output()
        .map_err(|err| unavailable(err.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.to_lowercase().contains("not a git repository") {
            return Err(ResolveError::NotARepository {
                path: path.to_path_buf(),
            });
        }
        return Err(unavailable(stderr.trim().to_string()));
    }

    let mut bytes = output.stdout;
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    Ok(bytes)
}

/// The main checkout of `project`'s repository, from Git's own worktree list
/// (its first record is the main worktree). `None` when there is none to name:
/// a bare repository, a Git directory kept outside any checkout (Git then
/// reports the directory itself, which holds no `.git`), or Git being unable
/// to say.
pub fn main_checkout_root(project: &Project) -> Option<PathBuf> {
    let mut command = Command::new("git");
    for var in REPOSITORY_SELECTION_VARS {
        command.env_remove(var);
    }
    let output = command
        .arg("-C")
        .arg(&project.root)
        .args(["worktree", "list", "--porcelain", "-z"])
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let mut fields = output.stdout.split(|b| *b == 0);
    let path = fields.next()?.strip_prefix(b"worktree ")?;
    let is_bare = fields
        .take_while(|field| !field.is_empty())
        .any(|field| field == b"bare");
    if is_bare || path.is_empty() {
        return None;
    }
    let root = PathBuf::from(OsString::from_vec(path.to_vec()));
    root.join(".git").exists().then_some(root)
}
