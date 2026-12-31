//! The home folder a plug-in's agent gets for one session when the person's own settings of that agent must not
//! count in a run: everything in theirs, by links, but those settings.

use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{symlink, DirBuilderExt};
use std::path::{Path, PathBuf};

use orq_agents::OwnSettings;

/// The folder, removed when this goes.
pub(crate) struct AgentHome {
    folder: PathBuf,
}

impl Drop for AgentHome {
    fn drop(&mut self) {
        // This removes the links and not what they lead to.
        let _ = fs::remove_dir_all(&self.folder);
    }
}

impl AgentHome {
    /// Makes `folder` the home folder `home` without `own`, in the place of one a stopped orq left there.
    pub(crate) fn make(folder: PathBuf, home: &Path, own: &OwnSettings) -> io::Result<AgentHome> {
        if !home.is_absolute() {
            return Err(io::Error::other("the home folder (HOME) is not known"));
        }
        match fs::remove_dir_all(&folder) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let made = AgentHome { folder };
        made.fill(home, Path::new(""), own)?;
        for (path, text) in own.replaced {
            let path = made.folder.join(path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, text)?;
        }
        Ok(made)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.folder
    }

    /// Makes the folder `at`, a path in the home folder, with what `home` has there.
    fn fill(&self, home: &Path, at: &Path, own: &OwnSettings) -> io::Result<()> {
        DirBuilder::new().mode(0o700).create(self.folder.join(at))?;
        let has_settings = own.folders.iter().any(|folder| Path::new(folder) == at);
        for entry in fs::read_dir(home.join(at))? {
            let name = entry?.file_name();
            let inner = at.join(&name);
            let left_out = has_settings && own.left_out.iter().any(|one| name == *one);
            let replaced = own
                .replaced
                .iter()
                .any(|(path, _)| Path::new(path) == inner);
            if left_out || replaced {
                continue;
            }
            let theirs = home.join(&inner);
            // A replaced file's folder is made here too: through a link, the person's own would be written.
            let leads_to_settings = own
                .folders
                .iter()
                .chain(own.replaced.iter().map(|(path, _)| path))
                .any(|path| Path::new(path).starts_with(&inner));
            if leads_to_settings && theirs.is_dir() {
                self.fill(home, &inner, own)?;
            } else {
                symlink(theirs, self.folder.join(&inner))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replaced_file_never_reaches_the_persons_own() {
        let dir = orq_test_support::process_temp_dir().join("agent-home-replaced");
        let home = dir.join("person");
        let theirs = home.join("a/b/settings.json");
        fs::create_dir_all(home.join("a/b")).unwrap();
        fs::write(&theirs, "theirs").unwrap();
        let own = OwnSettings {
            folders: &[],
            left_out: &[],
            replaced: &[("a/b/settings.json", "ours")],
        };

        let made = AgentHome::make(dir.join("session"), &home, &own).unwrap();

        let replaced = made.path().join("a/b/settings.json");
        assert_eq!(fs::read_to_string(replaced).unwrap(), "ours");
        assert_eq!(fs::read_to_string(&theirs).unwrap(), "theirs");
    }
}
