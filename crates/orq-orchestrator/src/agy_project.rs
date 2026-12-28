//! A private copy of the committed files of a project, for `agy` to review. `agy` follows the
//! instruction files it finds in a project, so the copy is without them, and nothing that happens in
//! the project during a review can add one.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::outcome::{git_bytes, sanitize};

/// Files and folders that `agy` loads as instructions, or runs, when it finds them in a project. In
/// lower case.
const INSTRUCTIONS: [&str; 12] = [
    "agents.md",
    "gemini.md",
    "claude.md",
    ".mcp.json",
    "mcp_config.json",
    ".agents",
    ".agent",
    "_agents",
    "_agent",
    ".gemini",
    ".antigravity",
    ".antigravitycli",
];

/// Git must not run anything of the project.
const GIT_OPTIONS: [&str; 4] = [
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
];

/// The modes of what is no ordinary file, as `git ls-tree` shows them.
const LINK: &str = "120000";
const SUBMODULE: &str = "160000";

/// As in Linux: a path with more links than this is taken for a loop.
pub(crate) const MAX_LINKS: usize = 40;

/// Whatever it is: a link can stand for a file or a folder.
pub(crate) fn is_instruction(name: &OsStr) -> bool {
    let name = name.to_string_lossy().to_lowercase();
    INSTRUCTIONS.contains(&name.as_str())
}

/// A folder of files for `agy` to see, removed when this goes.
pub(crate) struct ProjectCopy {
    /// Where `agy` sees the files: the top folder of the working tree they are a copy of.
    pub project: PathBuf,
    /// Private to the user, and holds only this copy.
    pub folder: PathBuf,
    /// Locked for as long as the copy is in use, and by nothing once the process that made it is gone.
    _in_use: File,
}

impl Drop for ProjectCopy {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

impl ProjectCopy {
    pub fn files(&self) -> PathBuf {
        self.folder.join("files")
    }

    /// The files of `commit` in the project that `root` is in, as Git stores them, in a new folder in
    /// `copies`.
    pub fn of_commit(copies: &Path, root: &Path, commit: &str) -> Result<Self, String> {
        let mut top = git(root, &["rev-parse", "--show-toplevel"])?;
        top.pop_if(|last| *last == b'\n');
        let real = |path: &Path| path.canonicalize().map_err(|e| e.to_string());
        let project = real(Path::new(&OsString::from_vec(top)))?;
        let inside = real(root)?;
        let inside = inside.strip_prefix(&project).map_err(|e| e.to_string())?;
        let copy = Self::new(copies, Some(project.clone())).map_err(|e| e.to_string())?;
        copy.write_files(commit)?;
        // agy starts in this folder, also when nothing in it was committed.
        private_dir(&copy.files().join(inside)).map_err(|e| e.to_string())?;
        Ok(copy)
    }

    /// No files at all, for what `agy` is asked besides a review.
    pub fn empty(copies: &Path) -> Result<Self, String> {
        Self::new(copies, None).map_err(|e| e.to_string())
    }

    fn new(copies: &Path, project: Option<PathBuf>) -> io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        private_dir(copies)?;
        // One at a time, so that a new copy is locked before another review can take it for one that was
        // left behind.
        let _alone = lock_file(&copies.join("lock"))?;
        remove_left_behind(copies)?;
        let count = COUNTER.fetch_add(1, Ordering::Relaxed);
        let name = format!("{}-{count}", std::process::id());
        let folder = copies.join(name);
        DirBuilder::new().mode(0o700).create(&folder)?;
        let in_use = lock_file(&folder.join("lock"))?;
        let copy = ProjectCopy {
            project: project.unwrap_or_else(|| folder.join("files")),
            folder,
            _in_use: in_use,
        };
        private_dir(&copy.files())?;
        Ok(copy)
    }

    /// Writes the files of `commit` as Git stores them. A checkout would run the filters that the
    /// project's .gitattributes choose, outside the lock.
    fn write_files(&self, commit: &str) -> Result<(), String> {
        let files = self.files();
        let listed = git(
            &self.project,
            &["ls-tree", "-r", "-z", "--full-tree", commit],
        )?;
        let mut stored = Vec::new();
        for entry in listed.split(|byte| *byte == 0).filter(|e| !e.is_empty()) {
            let tab = entry.iter().position(|byte| *byte == b'\t');
            let (about, name) = entry.split_at(tab.ok_or("git listed a file without its name")?);
            let name = &name[1..];
            let about = String::from_utf8_lossy(about);
            let mut about = about.split_whitespace();
            let (Some(mode), Some(_), Some(id)) = (about.next(), about.next(), about.next()) else {
                return Err("git listed a file without its id".to_string());
            };
            let parts: Vec<&OsStr> = name.split(|b| *b == b'/').map(OsStr::from_bytes).collect();
            // Git refuses these in a checkout, but such a commit can be made.
            let unsafe_name = |part: &&OsStr| {
                matches!(part.as_bytes(), b"" | b"." | b"..") || part.eq_ignore_ascii_case(".git")
            };
            if parts.iter().any(unsafe_name) {
                return Err(format!(
                    "the commit has a file with an unsafe name: {}",
                    String::from_utf8_lossy(name)
                ));
            }
            if parts.iter().any(|part| is_instruction(part)) {
                continue;
            }
            let path = parts
                .iter()
                .fold(files.clone(), |path, part| path.join(part));
            let folder = match mode {
                SUBMODULE => path.as_path(),
                _ => path.parent().unwrap_or(&files),
            };
            private_dir(folder).map_err(|e| e.to_string())?;
            if mode != SUBMODULE {
                stored.push((path, mode.to_string(), id.to_string()));
            }
        }
        // Links last, so that no file is written through one.
        stored.sort_by_key(|(_, mode, _)| mode == LINK);
        self.write_stored(&stored)?;
        let links = stored.iter().filter(|(_, mode, _)| mode == LINK);
        // All are looked at before any goes, as one can lead through another.
        let leaving: Vec<&PathBuf> = links
            .map(|(path, _, _)| path)
            .filter(|link| !stays_inside(link, &files))
            .collect();
        for link in leaving {
            fs::remove_file(link).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Writes each path with the object that Git has under its id.
    fn write_stored(&self, stored: &[(PathBuf, String, String)]) -> Result<(), String> {
        let failed = |e: io::Error| e.to_string();
        // The ids are in a file, as git waits with reading them while its output is not read.
        let ids = self.folder.join("ids");
        let lines: String = stored.iter().map(|(_, _, id)| format!("{id}\n")).collect();
        fs::write(&ids, lines).map_err(failed)?;
        let mut command = Command::new("git");
        sanitize(&mut command);
        let mut git = command
            .arg("-C")
            .arg(&self.project)
            .args(GIT_OPTIONS)
            .args(["cat-file", "--batch"])
            .stdin(File::open(&ids).map_err(failed)?)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(failed)?;
        let mut batch = BufReader::new(git.stdout.take().ok_or("git has no output")?);
        let written = stored.iter().try_for_each(|(path, mode, id)| {
            write_object(path, mode, id, &mut batch)
                .map_err(|e| format!("{}: {e}", path.file_name().unwrap_or_default().display()))
        });
        // Closed first: git may still be writing what is no longer read.
        drop(batch);
        git.wait().map_err(failed)?;
        fs::remove_file(&ids).map_err(failed)?;
        written
    }
}

/// What git printed for `args` in `dir`.
fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let args: Vec<&OsStr> = GIT_OPTIONS.iter().chain(args).map(OsStr::new).collect();
    let out = git_bytes(dir, &args).map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(out.stdout)
}

/// Makes `dir` with every folder it is in, for the user alone.
fn private_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

fn open_lock(path: &Path) -> io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

/// The file at `path`, locked until it is closed or this process ends.
fn lock_file(path: &Path) -> io::Result<File> {
    let file = open_lock(path)?;
    file.lock()?;
    Ok(file)
}

/// Removes the copies of processes that were killed during a review.
fn remove_left_behind(copies: &Path) -> io::Result<()> {
    for entry in fs::read_dir(copies)? {
        let folder = entry?.path();
        // Not locked: in use, or its own review has just removed it.
        let unused =
            folder.is_dir() && open_lock(&folder.join("lock")).is_ok_and(|f| f.try_lock().is_ok());
        if unused {
            let _ = fs::remove_dir_all(&folder);
        }
    }
    Ok(())
}

/// Whether no step on the way from `link` to what it stands for is outside `folder`. Where it ends is
/// not enough: in the lock the folder has another name, and other neighbours.
fn stays_inside(link: &Path, folder: &Path) -> bool {
    let names = |path: &Path| -> Vec<OsString> {
        let parts = path.as_os_str().as_bytes().split(|byte| *byte == b'/');
        parts
            .filter(|part| !matches!(*part, b"" | b"."))
            .map(|part| OsStr::from_bytes(part).to_os_string())
            .collect()
    };
    let Ok(inside) = link.strip_prefix(folder) else {
        return false;
    };
    // What has no links left in it, and the names still to look up from there.
    let (mut real, mut left) = (folder.to_path_buf(), VecDeque::from(names(inside)));
    let mut followed = 0;
    while let Some(name) = left.pop_front() {
        let path = real.join(&name);
        if name == ".." {
            if real == folder {
                return false;
            }
            real.pop();
        } else if let Ok(target) = fs::read_link(&path) {
            followed += 1;
            if followed > MAX_LINKS || target.is_absolute() {
                return false;
            }
            for name in names(&target).into_iter().rev() {
                left.push_front(name);
            }
        } else {
            real = path;
        }
    }
    true
}

/// Writes the next object in the output of `git cat-file --batch`.
fn write_object(path: &Path, mode: &str, id: &str, batch: &mut impl BufRead) -> io::Result<()> {
    let mut header = String::new();
    batch.read_line(&mut header)?;
    let size = match header.split_whitespace().collect::<Vec<_>>()[..] {
        [found, "blob", size] if found == id => size.parse::<u64>().ok(),
        _ => None,
    };
    let size = size.ok_or_else(|| io::Error::other(format!("git can't read {id}")))?;
    let mut object = batch.take(size);
    let mut read = 0;
    if mode == LINK {
        let mut target = Vec::new();
        read += object.read_to_end(&mut target)? as u64;
        symlink(OsString::from_vec(target), path)?;
    } else {
        let mut file = File::create_new(path)?;
        read += io::copy(&mut object, &mut file)?;
        file.flush()?;
        if u32::from_str_radix(mode, 8).is_ok_and(|mode| mode & 0o100 != 0) {
            file.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
    }
    if read < size {
        return Err(io::Error::other("git stopped while reading it"));
    }
    // The end of the line.
    batch.read_exact(&mut [0])
}
