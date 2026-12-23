use std::path::{Path, PathBuf};
use std::process::Output;

use crate::orq_serve::fresh_repo;
use crate::review_report_cli::commit;
use crate::support::{orq_in, stderr, text};
use orq_test_support::git;

fn repo(tag: &str) -> (PathBuf, PathBuf) {
    let (root, repo) = fresh_repo("orq-reap-cli", tag);
    let url = "https://github.example/o/r.git";
    git(&repo, &["remote", "add", "origin", url]);
    (root, repo)
}

fn reap(root: &Path, args: &[&str]) -> Output {
    orq_in(root)
        .env("HOME", root.join("home"))
        .args(["runs", "reap"])
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn reaping_with_nothing_to_reap_succeeds_quietly() {
    let (root, repo) = repo("empty");
    for extra in [&[][..], &["--dry-run"][..], &["--yes"][..]] {
        let mut args = vec!["--repo", repo.to_str().unwrap()];
        args.extend_from_slice(extra);
        let out = reap(&root, &args);
        assert!(out.status.success(), "{extra:?}: {}", stderr(&out));
        assert!(out.stdout.is_empty(), "{extra:?}");
    }
}

#[test]
fn reap_refuses_missing_repo_unknown_flags_and_contradictory_modes() {
    let (root, repo) = repo("usage");
    let repo = repo.to_str().unwrap();
    for args in [
        &[][..],
        &["--yes"][..],
        &["--repo", repo, "--force"][..],
        &["--repo", repo, "--yes", "--dry-run"][..],
        &["--repo"][..],
    ] {
        let out = reap(&root, args);
        assert!(!out.status.success(), "{args:?} must be refused");
    }
}

#[test]
fn reap_removes_an_orphaned_private_ref_only_with_yes() {
    let (root, repo) = repo("orphan-ref");
    std::fs::write(repo.join("base"), "").unwrap();
    commit(&repo, "base");
    git(&repo, &["update-ref", "refs/orq/rebase/aa/end", "HEAD"]);
    let repo_arg = repo.to_str().unwrap();

    let dry = reap(&root, &["--repo", repo_arg]);
    assert!(dry.status.success());
    assert_eq!(
        text(&dry.stdout),
        "would remove ref\trefs/orq/rebase/aa/end\n"
    );
    assert!(
        !git(&repo, &["for-each-ref", "refs/orq"]).is_empty(),
        "nothing is removed without --yes"
    );

    let done = reap(&root, &["--repo", repo_arg, "--yes"]);
    assert!(done.status.success(), "{}", stderr(&done));
    assert_eq!(text(&done.stdout), "removed ref\trefs/orq/rebase/aa/end\n");
    assert!(git(&repo, &["for-each-ref", "refs/orq"]).is_empty());
}
