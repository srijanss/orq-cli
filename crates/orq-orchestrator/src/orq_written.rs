//! The ignored files orq itself puts into a run's worktree, and whether they are still what orq wrote.
//! A fingerprint of each is recorded in the worktree's own git directory; cleanup and reap treat such a
//! file as orq's only while it still matches, so an edit made afterwards counts as the agent's work.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::outcome::git_raw;

/// Ignored paths orq itself writes (or links) into a run's worktree.
const DOTENV: &str = concat!(".", "env");
const CANDIDATES: [&str; 6] = [
    ".mcp.json",
    ".mcpctl.toml",
    ".mcpctl.lock",
    ".mcpctl.scaffold.json",
    ".claude/settings.local.json",
    DOTENV,
];
/// The project's TDD config, carried in from the main checkout.
const TDD_CONFIG: &str = ".tdd-config.json";
const MANIFEST: &str = "orq-written.json";
/// In the worktree's git directory: the TDD config with a quick fix's round limit, as orq wrote it.
const LIMITED_TDD_CONFIG: &str = "orq-tdd-config.json";
/// In the worktree's git directory: an untracked TDD config as it was before orq limited it in place.
const ORIGINAL_TDD_CONFIG: &str = "orq-tdd-config.before-limit.json";
/// In the worktree's git directory: the review round limit orq set for the run (a quick fix's one round).
const ROUND_LIMIT: &str = "orq-review-round-limit";

/// The review round limit [`limit_review_rounds`] recorded for `worktree`'s run, if it did.
pub(crate) fn recorded_round_limit(worktree: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(git_dir(worktree)?.join(ROUND_LIMIT)).ok()?;
    text.trim().parse().ok().filter(|&limit| limit > 0)
}

/// What `path` is now: a link's target, or a regular file's content hash. `None` for anything else.
fn fingerprint(worktree: &Path, name: &str) -> Option<String> {
    let path = worktree.join(name);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if meta.file_type().is_symlink() {
        return Some(format!(
            "link:{}",
            std::fs::read_link(&path).ok()?.display()
        ));
    }
    // orq only ever links the dotenv file; a regular file of that name is not orq's.
    if !meta.is_file() || name == DOTENV {
        return None;
    }
    let out = git_raw(worktree, &["hash-object", "--no-filters", "--", name]).ok()?;
    out.success.then(|| format!("blob:{}", out.stdout.trim()))
}

fn manifest_path(worktree: &Path) -> Option<PathBuf> {
    git_dir(worktree).map(|dir| dir.join(MANIFEST))
}

/// The worktree's own git directory, outside its files.
fn git_dir(worktree: &Path) -> Option<PathBuf> {
    let out = git_raw(worktree, &["rev-parse", "--absolute-git-dir"]).ok()?;
    out.success.then(|| PathBuf::from(out.stdout.trim()))
}

/// Records what orq wrote into `worktree`, so cleanup and reap can tell it from the agent's own work.
/// Returns a note on a problem.
pub fn record_orq_written(worktree: &Path) -> Vec<String> {
    let Some(path) = manifest_path(worktree) else {
        return vec!["what orq wrote into the worktree was not recorded: its git directory could not be found".to_string()];
    };
    // Every file `mcpctl init` lists as scaffolded is orq's too, except the TDD config: that is orq's
    // only as the copy orq carried in, which carrying recorded when it copied it. A config the
    // worktree already had stays the worktree's own, whatever it holds or lists it.
    let scaffolded = crate::mcp_setup::scaffolded_files(worktree)
        .into_iter()
        .filter(|name| name != TDD_CONFIG);
    let names = CANDIDATES
        .iter()
        .map(|name| name.to_string())
        .chain(scaffolded);
    let mut recorded: BTreeMap<String, String> = names
        .filter_map(|name| fingerprint(worktree, &name).map(|print| (name, print)))
        .collect();
    if let Some(print) = Recorded::load(worktree).carried_tdd_config(worktree) {
        recorded.insert(TDD_CONFIG.to_string(), print);
    }
    match write_manifest(&path, &recorded) {
        Ok(()) => Vec::new(),
        Err(why) => vec![format!(
            "what orq wrote into the worktree was not recorded: {why}"
        )],
    }
}

fn write_manifest(path: &Path, recorded: &BTreeMap<String, String>) -> Result<(), String> {
    let text = serde_json::to_string(recorded).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("{:?}", e.kind()))
}

/// Records `name` again after orq rewrote it, keeping every other file's entry as recorded. A file
/// that is gone loses its entry. Returns a note on a problem.
pub(crate) fn record_orq_written_file(worktree: &Path, name: &str) -> Vec<String> {
    let Some(path) = manifest_path(worktree) else {
        return vec![format!("orq's rewrite of {name} was not recorded: the worktree's git directory could not be found")];
    };
    let mut recorded: BTreeMap<String, String> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    match fingerprint(worktree, name) {
        Some(print) => recorded.insert(name.to_string(), print),
        None => recorded.remove(name),
    };
    match write_manifest(&path, &recorded) {
        Ok(()) => Vec::new(),
        Err(why) => vec![format!("orq's rewrite of {name} was not recorded: {why}")],
    }
}

/// Gives a quick-fix worktree's TDD server a config with `reviewers.maxRounds` set to `rounds`; the main
/// checkout's config is left as it is. An untracked config is changed in place (orq's carried copy stays
/// recorded as orq's), with the original kept in the worktree's git directory to restore; with none, orq writes one holding only the limit, kept out of the branch and recorded
/// as orq's; a config the branch tracks is never changed, and the limit goes into a copy of it in the
/// worktree's git directory. Returns the path the TDD server is to read, or why there is none.
pub fn limit_review_rounds(worktree: &Path, rounds: u64) -> Result<PathBuf, String> {
    let tracked = git_raw(worktree, &["ls-files", "--error-unmatch", "--", TDD_CONFIG])
        .map_err(|e| format!("whether {TDD_CONFIG} is tracked could not be checked: {e:?}"))?;
    let git_dir = git_dir(worktree).ok_or_else(|| {
        "the worktree's git directory could not be found to record the round limit in".to_string()
    })?;
    // orq's own reading of the review loop holds to the limit whatever any config says. It is recorded only
    // once the server has its limited config; a failure on the way leaves nothing of the limit behind.
    let served = limit_config(worktree, &git_dir, tracked.success, rounds).and_then(|served| {
        std::fs::write(git_dir.join(ROUND_LIMIT), format!("{rounds}\n"))
            .map(|()| served)
            .map_err(|e| format!("the round limit could not be recorded: {e}"))
    });
    if served.is_err() {
        release_review_round_limit(worktree);
    }
    served
}

/// The config [`limit_review_rounds`] serves, written with `reviewers.maxRounds` set to `rounds`.
fn limit_config(
    worktree: &Path,
    git_dir: &Path,
    tracked: bool,
    rounds: u64,
) -> Result<PathBuf, String> {
    let path = worktree.join(TDD_CONFIG);
    if tracked {
        // The branch's own file is never changed, so nothing of the limit can reach a commit and nothing
        // needs restoring before delivery: the server reads a limited copy in the worktree's git directory.
        let copy = git_dir.join(LIMITED_TDD_CONFIG);
        write_config(&copy, &with_round_limit(&path, rounds)?)?;
        return Ok(copy);
    }
    if std::fs::symlink_metadata(&path).is_err() {
        // No config at all: orq writes one holding only the limit, kept out of the branch and recorded as orq's.
        crate::local_files::exclude_locally(worktree, TDD_CONFIG)
            .map_err(|why| format!("{TDD_CONFIG} could not be kept out of the branch: {why}"))?;
        write_config(
            &path,
            &serde_json::json!({"reviewers": {"maxRounds": rounds}}),
        )?;
        if let Some(note) = record_orq_written_file(worktree, TDD_CONFIG).pop() {
            return Err(note);
        }
        return Ok(path);
    }
    let orqs = is_unchanged_orq_file(worktree, TDD_CONFIG);
    let limited = with_round_limit(&path, rounds)?;
    // The config as it was is kept beside the limited one, so leaving the lane can put it back. A config that
    // is still the limited one from an earlier run keeps the original that run saved.
    let original = git_dir.join(ORIGINAL_TDD_CONFIG);
    let copy = git_dir.join(LIMITED_TDD_CONFIG);
    if !(original.is_file() && same_bytes(&path, &copy)) {
        std::fs::copy(&path, &original)
            .map_err(|e| format!("{TDD_CONFIG} could not be kept to restore: {e}"))?;
    }
    write_config(&copy, &limited)?;
    replace_file(&path, config_text(&limited)?.as_bytes())
        .map_err(|e| format!("{TDD_CONFIG}: {e}"))?;
    if orqs {
        if let Some(note) = record_orq_written_file(worktree, TDD_CONFIG).pop() {
            return Err(note);
        }
    }
    Ok(path)
}

/// Undoes [`limit_review_rounds`] for a worktree whose run is not a quick fix (one that outgrew the lane and
/// goes on in the normal one): orq's recorded limit and its limited copy go, a config limited in place gets
/// its original back, and a config orq wrote only to hold the limit goes, each only while nobody has changed
/// it since. Returns a note on a problem.
pub fn release_review_round_limit(worktree: &Path) -> Vec<String> {
    let Some(git_dir) = git_dir(worktree) else {
        return Vec::new();
    };
    let mut notes = Vec::new();
    let path = worktree.join(TDD_CONFIG);
    let original = git_dir.join(ORIGINAL_TDD_CONFIG);
    let copy = git_dir.join(LIMITED_TDD_CONFIG);
    // A config limited in place is put back as it was, while it is still what orq made it: a regular file, never
    // one swapped for a link, whose target is not the worktree's to write. orq's carried copy stays orq's.
    if original.is_file() && is_regular_file(&path) && same_bytes(&path, &copy) {
        let orqs = is_unchanged_orq_file(worktree, TDD_CONFIG);
        let restored = std::fs::read(&original).and_then(|bytes| replace_file(&path, &bytes));
        match restored {
            Ok(_) if orqs => notes.extend(record_orq_written_file(worktree, TDD_CONFIG)),
            Ok(_) => {}
            // Still limited: the limit stays recorded, and the original and the limited copy stay for a later
            // try to restore from.
            Err(e) => {
                notes.push(format!(
                    "a quick fix's review round limit could not be lifted from {TDD_CONFIG}: {e}"
                ));
                return notes;
            }
        }
    }
    let mut remove = |path: &Path| match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => notes.push(format!(
            "a quick fix's review round limit could not be lifted: {}: {:?}",
            path.display(),
            e.kind()
        )),
        _ => {}
    };
    remove(&git_dir.join(ROUND_LIMIT));
    remove(&copy);
    remove(&original);
    if is_unchanged_orq_file(worktree, TDD_CONFIG) && holds_only_a_round_limit(&path) {
        remove(&path);
        notes.extend(record_orq_written_file(worktree, TDD_CONFIG));
    }
    notes
}

/// Whether `path` is a regular file, not a link to one.
fn is_regular_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
}

/// Puts `bytes` at `path` whole, through a new file beside it renamed over it: a link put at `path` is replaced
/// rather than followed, and a failure leaves `path` as it was rather than half written. The new file is private
/// until it takes the permissions of the regular file it replaces.
fn replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let permissions = std::fs::symlink_metadata(path)
        .ok()
        .filter(|meta| meta.is_file())
        .map(|meta| meta.permissions());
    let (temp, mut file) = private_file_beside(path)?;
    let written = file
        .write_all(bytes)
        .and_then(|()| match permissions {
            Some(permissions) => file.set_permissions(permissions),
            None => Ok(()),
        })
        .and_then(|()| std::fs::rename(&temp, path));
    // Only the file this call made is removed; nothing that was already there is touched.
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

/// A private file newly made beside `path`, under a name no file had, opened for writing.
fn private_file_beside(path: &Path) -> std::io::Result<(PathBuf, std::fs::File)> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    static MADE: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.subsec_nanos());
    let mut tries = 0;
    loop {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(
            ".orq-replace-{}-{nanos}-{}",
            std::process::id(),
            MADE.fetch_add(1, Ordering::Relaxed)
        ));
        let temp = path.with_file_name(name);
        let opened = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp);
        tries += 1;
        match opened {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 16 => {}
            opened => return opened.map(|file| (temp, file)),
        }
    }
}

/// Whether the files at `a` and `b` both read and hold the same bytes.
fn same_bytes(a: &Path, b: &Path) -> bool {
    matches!((std::fs::read(a), std::fs::read(b)), (Ok(a), Ok(b)) if a == b)
}

/// Whether the config at `path` is the one [`limit_review_rounds`] writes where there was none.
fn holds_only_a_round_limit(path: &Path) -> bool {
    let config = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    let reviewers = config
        .as_ref()
        .and_then(|config| config.as_object())
        .filter(|config| config.len() == 1)
        .and_then(|config| config.get("reviewers")?.as_object());
    reviewers.is_some_and(|reviewers| {
        reviewers.len() == 1 && reviewers.get("maxRounds").is_some_and(|n| n.is_u64())
    })
}

/// The TDD config at `path`, a regular file holding a JSON object, with `reviewers.maxRounds` set to `rounds`.
fn with_round_limit(path: &Path, rounds: u64) -> Result<serde_json::Value, String> {
    if !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
        return Err(format!("the worktree's {TDD_CONFIG} is not a regular file"));
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("{TDD_CONFIG}: {e}"))?;
    let mut config: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("{TDD_CONFIG}: {e}"))?;
    let Some(config_object) = config.as_object_mut() else {
        return Err(format!("{TDD_CONFIG} is not a JSON object"));
    };
    let reviewers = config_object
        .entry("reviewers")
        .or_insert_with(|| serde_json::json!({}));
    if !reviewers.is_object() {
        *reviewers = serde_json::json!({});
    }
    reviewers["maxRounds"] = rounds.into();
    Ok(config)
}

/// Writes `config` to `path` as pretty JSON ending in a newline.
fn write_config(path: &Path, config: &serde_json::Value) -> Result<(), String> {
    std::fs::write(path, config_text(config)?).map_err(|e| format!("{TDD_CONFIG}: {e}"))
}

/// `config` as pretty JSON ending in a newline.
fn config_text(config: &serde_json::Value) -> Result<String, String> {
    let mut text = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
    text.push('\n');
    Ok(text)
}

/// Whether `name` is one of the files orq writes into a worktree as content, so a copy that no
/// longer matches the record differs from what orq last wrote. The dotenv file is only ever a link,
/// and a regular file of that name was never orq's.
pub(crate) fn is_orq_file_name(name: &str) -> bool {
    name != DOTENV && CANDIDATES.contains(&name)
}

/// Whether `name` is something orq recorded writing and is still exactly that.
pub(crate) fn is_unchanged_orq_file(worktree: &Path, name: &str) -> bool {
    Recorded::load(worktree).unchanged(worktree, name) == Some(true)
}

/// What orq recorded writing into a worktree, read once.
#[derive(Default)]
pub(crate) struct Recorded(BTreeMap<String, String>);

impl Recorded {
    /// The record; empty when it is missing or malformed, so nothing is taken for orq's.
    pub(crate) fn load(worktree: &Path) -> Self {
        let text = manifest_path(worktree).and_then(|path| std::fs::read_to_string(path).ok());
        Self(
            text.and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default(),
        )
    }

    /// The TDD config's fingerprint while it is still the copy orq carried in and recorded.
    fn carried_tdd_config(&self, worktree: &Path) -> Option<String> {
        let print = fingerprint(worktree, TDD_CONFIG)?;
        (self.0.get(TDD_CONFIG) == Some(&print)).then_some(print)
    }

    /// For a file orq recorded writing, whether it is still exactly that; `None` for any other file.
    pub(crate) fn unchanged(&self, worktree: &Path, name: &str) -> Option<bool> {
        let print = self.0.get(name)?;
        Some(fingerprint(worktree, name).as_ref() == Some(print))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(path: &Path) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    /// A quick fix's worktree gets one review round in orq's copy of the TDD config, which stays orq's; the
    /// main checkout's config is untouched, a branch that tracks its own config is left as it is (the limit
    /// goes into a copy outside its files), and one written where there was none is orq's.
    #[test]
    fn a_quick_fix_worktree_s_tdd_config_allows_one_review_round() {
        let repo = orq_test_support::GitFixture::new();
        let main = "{\"adapter\": \"cargo-adapter\", \"maxAdapterTimeoutSeconds\": 900, \"reviewers\": {\"maxRounds\": 3, \"reviewer\": \"pi\"}}\n";
        std::fs::write(repo.root().join(TDD_CONFIG), main).unwrap();
        let worktree = repo.add_linked_worktree("quick");
        crate::carry_local_files(repo.root(), &worktree, None);

        let served = limit_review_rounds(&worktree, 1).unwrap();
        assert_eq!(served, worktree.join(TDD_CONFIG));
        let written = config(&served);
        assert_eq!(written["reviewers"]["maxRounds"], 1, "{written}");
        assert_eq!(written["reviewers"]["reviewer"], "pi", "{written}");
        assert_eq!(written["adapter"], "cargo-adapter", "{written}");
        assert!(is_unchanged_orq_file(&worktree, TDD_CONFIG), "still orq's");
        assert_eq!(
            std::fs::read_to_string(repo.root().join(TDD_CONFIG)).unwrap(),
            main
        );

        // A config the branch tracks is its own.
        let tracked = repo.add_linked_worktree("tracked");
        std::fs::write(tracked.join(TDD_CONFIG), main).unwrap();
        let git = |args: &[&str]| {
            let out = git_raw(&tracked, args).unwrap();
            assert!(out.success, "{args:?}: {}", out.stderr);
        };
        // Forced, as carrying it into the other worktree excluded it locally.
        git(&["add", "--force", TDD_CONFIG]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "config",
        ]);
        let copy = limit_review_rounds(&tracked, 1).unwrap();
        assert_eq!(copy, git_dir(&tracked).unwrap().join(LIMITED_TDD_CONFIG));
        assert_eq!(config(&copy)["reviewers"]["maxRounds"], 1);
        assert_eq!(
            std::fs::read_to_string(tracked.join(TDD_CONFIG)).unwrap(),
            main
        );
        assert!(
            !is_unchanged_orq_file(&tracked, TDD_CONFIG),
            "the branch's own"
        );

        // None at all: the one orq writes is orq's.
        let bare = repo.add_linked_worktree("bare");
        let written = limit_review_rounds(&bare, 1).unwrap();
        assert_eq!(written, bare.join(TDD_CONFIG));
        assert!(is_unchanged_orq_file(&bare, TDD_CONFIG), "orq's");
    }
}
