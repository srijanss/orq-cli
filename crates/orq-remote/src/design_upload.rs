//! Installs an uploaded design package zip as `designs/<name>/` in a project's main checkout.
//!
//! The archive is checked whole before anything is written: every entry's name, type, extension and
//! size from its header, then every file inflated (bounded, so a header that lies about its size cannot
//! get past the caps) without being kept. Only then is it unpacked into a temporary folder inside
//! `designs/`, which is renamed into place, so a half-written package is never visible.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// The most entries a package zip may hold.
pub const MAX_ENTRIES: usize = 500;
/// The most one file may inflate to.
pub const MAX_ENTRY_BYTES: u64 = 50 * 1024 * 1024;
/// The most all files together may inflate to.
pub const MAX_TOTAL_BYTES: u64 = 200 * 1024 * 1024;
/// The file types a design package may hold.
pub const ALLOWED_EXTENSIONS: [&str; 10] = [
    "md", "json", "css", "txt", "png", "jpg", "jpeg", "webp", "svg", "gif",
];

/// What an install put in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub package: String,
    pub files: u64,
    pub bytes: u64,
}

/// Why an upload was not installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadError {
    /// The name or the archive failed a check; nothing was written.
    Refused(String),
    /// `designs/<name>/` exists and replacing it was not asked for; nothing changed.
    Exists(String),
    /// Writing the package failed; what was written is removed again.
    Failed(String),
}

/// A plain package name: 1–64 ASCII letters, digits, `-` and `_`, as `Design package:` takes.
pub fn plain_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// One file of the archive that will be written: its index and its path inside the package.
struct Planned {
    index: usize,
    path: String,
}

/// Checks `zip` whole and installs it as `designs/<name>/` under `project_root`; with `replace`, an
/// existing package is swapped for it.
pub fn install(
    zip: &[u8],
    project_root: &Path,
    name: &str,
    replace: bool,
) -> Result<Installed, UploadError> {
    if !plain_name(name) {
        return Err(UploadError::Refused(format!(
            "the package name {name:?} is not a plain name (1-64 letters, digits, - or _)"
        )));
    }
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip))
        .map_err(|_| refused("the upload is not a zip archive"))?;
    let planned = plan(&mut archive)?;

    // Where it goes is checked before any inflating, so a refusal there costs no work;
    // put_in_place checks again for a package that appears meanwhile.
    let designs = project_root.join("designs");
    // A designs/ that is a symlink (or a file) would take the package outside the checkout.
    if designs
        .symlink_metadata()
        .is_ok_and(|meta| !meta.file_type().is_dir())
    {
        return Err(refused("designs/ is not a folder in the project"));
    }
    let target = designs.join(name);
    // Only a real folder is ever replaced: a file or symlink there is left alone.
    if target
        .symlink_metadata()
        .is_ok_and(|meta| !meta.file_type().is_dir())
    {
        return Err(refused(&format!("designs/{name} is not a folder")));
    }
    if target.symlink_metadata().is_ok() && !replace {
        return Err(UploadError::Exists(format!(
            "designs/{name}/ already exists"
        )));
    }

    // Inflated without keeping anything, so a lying header is caught before a byte is written.
    let mut total = 0;
    for file in &planned {
        total += inflate(&mut archive, file, &mut std::io::sink(), total)?;
    }
    std::fs::create_dir_all(&designs)
        .map_err(|error| failed("designs/ could not be made", &error))?;
    let temporary = unique_sibling(&designs, &format!(".upload-{name}"));
    let written = unpack(&mut archive, &planned, &temporary);
    let bytes = match written {
        Ok(bytes) => bytes,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&temporary);
            return Err(error);
        }
    };
    if let Err(error) = put_in_place(&temporary, &target, name, replace) {
        let _ = std::fs::remove_dir_all(&temporary);
        return Err(error);
    }
    Ok(Installed {
        package: name.to_string(),
        files: planned.len() as u64,
        bytes,
    })
}

fn refused(why: &str) -> UploadError {
    UploadError::Refused(why.to_string())
}

fn failed(what: &str, error: &std::io::Error) -> UploadError {
    UploadError::Failed(format!("{what}: {error}"))
}

/// The files to write, from the headers alone: refuses the first entry that fails a check.
fn plan(
    archive: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>,
) -> Result<Vec<Planned>, UploadError> {
    if archive.len() > MAX_ENTRIES {
        return Err(UploadError::Refused(format!(
            "the zip has more than {MAX_ENTRIES} entries"
        )));
    }
    // (index, components, is a folder) for every entry that is kept.
    let mut kept: Vec<(usize, Vec<String>, bool)> = Vec::new();
    let mut total: u64 = 0;
    for index in 0..archive.len() {
        let entry = archive
            .by_index_raw(index)
            .map_err(|_| refused("the zip could not be read"))?;
        let raw = entry.name().to_string();
        let parts = safe_components(&raw)?;
        let folder = raw.ends_with('/');
        let mode = entry.unix_mode().unwrap_or(0) & 0o170000;
        if entry.is_symlink() || mode == 0o120000 {
            return Err(UploadError::Refused(format!("{raw} is a symlink")));
        }
        let regular = if folder {
            mode == 0 || mode == 0o040000
        } else {
            mode == 0 || mode == 0o100000
        };
        if !regular || (folder != entry.is_dir()) {
            return Err(UploadError::Refused(format!("{raw} is not a regular file")));
        }
        if junk(&parts) {
            continue;
        }
        if !folder {
            let extension = parts
                .last()
                .and_then(|file| file.rsplit_once('.'))
                .map(|(_, extension)| extension.to_ascii_lowercase());
            if !extension
                .as_deref()
                .is_some_and(|extension| ALLOWED_EXTENSIONS.contains(&extension))
            {
                return Err(UploadError::Refused(format!(
                    "{raw} is not a file type a design package holds ({})",
                    ALLOWED_EXTENSIONS.join(", ")
                )));
            }
            if entry.size() > MAX_ENTRY_BYTES {
                return Err(UploadError::Refused(format!("{raw} is over 50 MiB")));
            }
            total = total.saturating_add(entry.size());
            if total > MAX_TOTAL_BYTES {
                return Err(refused("the zip is over 200 MiB uncompressed"));
            }
        }
        kept.push((index, parts, folder));
    }

    // A single top-level folder wrapping everything is stripped.
    let top = kept.first().map(|(_, parts, _)| parts[0].clone());
    let wrapped = top.as_ref().is_some_and(|top| {
        kept.iter()
            .all(|(_, parts, folder)| &parts[0] == top && (parts.len() > 1 || *folder))
    });
    let mut files: Vec<Planned> = Vec::new();
    let mut folders: HashSet<String> = HashSet::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (index, parts, folder) in kept {
        let parts = if wrapped { &parts[1..] } else { &parts[..] };
        if parts.is_empty() {
            continue;
        }
        let path = parts.join("/");
        let lower = path.to_ascii_lowercase();
        if folder {
            folders.insert(lower);
            continue;
        }
        if !seen.insert(lower.clone()) {
            let exact = files.iter().any(|file| file.path == path);
            return Err(UploadError::Refused(if exact {
                format!("{path} is in the zip twice")
            } else {
                format!("{path} differs from another name only by case")
            }));
        }
        files.push(Planned { index, path });
    }
    // A file cannot also be a folder another entry is in.
    for file in &files {
        let lower = file.path.to_ascii_lowercase();
        let prefix = format!("{lower}/");
        if folders.contains(&lower) || seen.iter().any(|other| other.starts_with(&prefix)) {
            return Err(UploadError::Refused(format!(
                "{} is both a file and a folder",
                file.path
            )));
        }
    }
    if !files.iter().any(|file| file.path == "DESIGN.md") {
        return Err(refused("the zip has no DESIGN.md at the package root"));
    }
    Ok(files)
}

/// The components of an entry's name, refusing one that is absolute, holds `..`, a drive prefix or a
/// backslash, or could land anywhere but inside the package folder.
fn safe_components(raw: &str) -> Result<Vec<String>, UploadError> {
    let outside = || UploadError::Refused(format!("{raw} would land outside the package folder"));
    if raw.is_empty()
        || raw.starts_with('/')
        || raw.contains('\\')
        || raw.contains(':')
        || raw.chars().any(char::is_control)
    {
        return Err(outside());
    }
    let trimmed = raw.strip_suffix('/').unwrap_or(raw);
    let parts: Vec<String> = trimmed.split('/').map(str::to_string).collect();
    if parts
        .iter()
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(outside());
    }
    Ok(parts)
}

/// What a Mac adds to a zip: `__MACOSX/` and `.DS_Store`.
fn junk(parts: &[String]) -> bool {
    parts.first().is_some_and(|first| first == "__MACOSX")
        || parts.last().is_some_and(|last| last == ".DS_Store")
}

/// Inflates `file` into `out`, refusing it once it passes 50 MiB or the whole package passes 200 MiB
/// (with `before` bytes inflated already); the bytes it inflated to.
fn inflate(
    archive: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>,
    file: &Planned,
    out: &mut dyn Write,
    before: u64,
) -> Result<u64, UploadError> {
    let unreadable =
        || UploadError::Refused(format!("{} could not be read from the zip", file.path));
    let entry = archive.by_index(file.index).map_err(|_| unreadable())?;
    let room = MAX_ENTRY_BYTES.min(MAX_TOTAL_BYTES.saturating_sub(before));
    let mut limited = entry.take(room + 1);
    let mut buffer = vec![0u8; 64 * 1024];
    let mut count: u64 = 0;
    loop {
        let read = limited.read(&mut buffer).map_err(|_| unreadable())?;
        if read == 0 {
            break;
        }
        count += read as u64;
        if count > MAX_ENTRY_BYTES {
            return Err(UploadError::Refused(format!(
                "{} inflates to over 50 MiB",
                file.path
            )));
        }
        if before + count > MAX_TOTAL_BYTES {
            return Err(refused("the zip is over 200 MiB uncompressed"));
        }
        out.write_all(&buffer[..read])
            .map_err(|error| failed(&format!("{} could not be written", file.path), &error))?;
    }
    Ok(count)
}

/// Writes every planned file under `folder`, which must not exist yet; the bytes written.
fn unpack(
    archive: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>,
    planned: &[Planned],
    folder: &Path,
) -> Result<u64, UploadError> {
    std::fs::create_dir(folder)
        .map_err(|error| failed("the temporary folder could not be made", &error))?;
    let mut total = 0;
    for file in planned {
        let path = folder.join(&file.path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| failed(&format!("{} could not be written", file.path), &error))?;
        }
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| failed(&format!("{} could not be written", file.path), &error))?;
        total += inflate(archive, file, &mut out, total)?;
    }
    Ok(total)
}

/// Renames the unpacked `temporary` folder to `target`; with `replace`, an existing one is renamed aside
/// first and removed only once the new one is in place.
fn put_in_place(
    temporary: &Path,
    target: &Path,
    name: &str,
    replace: bool,
) -> Result<(), UploadError> {
    let exists = || UploadError::Exists(format!("designs/{name}/ already exists"));
    let designs = target.parent().unwrap_or(Path::new("."));
    let aside = if target.symlink_metadata().is_ok() {
        if !replace {
            return Err(exists());
        }
        let aside = unique_sibling(designs, &format!(".replaced-{name}"));
        std::fs::rename(target, &aside).map_err(|error| {
            failed(&format!("designs/{name}/ could not be moved aside"), &error)
        })?;
        Some(aside)
    } else {
        None
    };
    if let Err(error) = std::fs::rename(temporary, target) {
        if let Some(aside) = &aside {
            let _ = std::fs::rename(aside, target);
        }
        return Err(if target.exists() && aside.is_none() {
            exists()
        } else {
            failed(
                &format!("designs/{name}/ could not be put in place"),
                &error,
            )
        });
    }
    if let Some(aside) = aside {
        remove_aside(&aside);
    }
    Ok(())
}

/// Removes the replaced package moved aside. It is ours alone, so a read-only folder in it is
/// made writable and the removal tried again; one that still stays is named in the log.
fn remove_aside(aside: &Path) {
    if std::fs::remove_dir_all(aside).is_ok() {
        return;
    }
    make_writable(aside);
    if let Err(error) = std::fs::remove_dir_all(aside) {
        eprintln!(
            "design package upload: the replaced package {} could not be removed: {error}",
            aside.display()
        );
    }
}

/// Gives the owner write and search rights on `dir` and every real folder under it.
fn make_writable(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = dir.symlink_metadata() else {
        return;
    };
    if !meta.file_type().is_dir() {
        return;
    }
    let mode = meta.permissions().mode() | 0o700;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode));
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            make_writable(&entry.path());
        }
    }
}

/// A path in `dir` starting with `stem` that nothing has yet.
fn unique_sibling(dir: &Path, stem: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let mut attempt = 0u32;
    loop {
        let candidate = dir.join(format!("{stem}-{}-{nanos}-{attempt}", std::process::id()));
        if candidate.symlink_metadata().is_err() {
            return candidate;
        }
        attempt += 1;
    }
}
