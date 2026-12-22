#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use orq_orchestrator::{collect_run_facts, RunRecord};

use crate::support::{bare_record, facts_world, FactsWorld};

struct Restore<'a>(&'a Path);
impl Drop for Restore<'_> {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(self.0, std::fs::Permissions::from_mode(0o755));
    }
}

#[test]
fn a_worktree_that_cannot_be_inspected_is_treated_as_in_use() {
    let FactsWorld { base, store, runs } = facts_world("orq-wt-err", "locked");
    let locked = base.join("locked");
    std::fs::create_dir_all(locked.join("worktree")).unwrap();
    runs.create(&RunRecord {
        worktree: locked.join("worktree"),
        ..bare_record("run-1")
    })
    .unwrap();
    // No search permission on the parent: the worktree can be neither seen nor ruled out.
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let _restore = Restore(&locked);
    if std::fs::symlink_metadata(locked.join("worktree")).is_ok() {
        return; // running with privileges that ignore directory permissions
    }
    let all = collect_run_facts(&runs, &store).unwrap();
    assert!(
        all["run-1"].worktree_in_use,
        "only NotFound proves the worktree is gone"
    );
}
