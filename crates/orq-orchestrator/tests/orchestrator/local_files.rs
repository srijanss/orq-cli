use std::fs;
use std::path::Path;
use std::process::Command;

use orq_orchestrator::carry_local_files;
use orq_test_support::GitFixture;

fn git_out(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// A main checkout and a linked worktree of it.
fn checkout(tag: &str) -> (GitFixture, std::path::PathBuf) {
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree(tag);
    (repo, worktree)
}

fn pairs(env: &[(String, String)]) -> Vec<(&str, &str)> {
    env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
}

#[test]
fn the_main_checkouts_dotenv_file_is_linked_into_the_worktree_and_kept_out_of_git_status() {
    let (repo, worktree) = checkout("dotenv-link");
    fs::write(repo.root().join(".env"), "DB_NAME=shop\n").unwrap();

    let found = carry_local_files(repo.root(), &worktree, None);

    assert_eq!(
        fs::read_to_string(worktree.join(".env")).unwrap(),
        "DB_NAME=shop\n"
    );
    assert!(fs::symlink_metadata(worktree.join(".env"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(
        !git_out(&worktree, &["status", "--porcelain"]).contains(".env"),
        "must not show as untracked"
    );
    assert!(
        found.notes.iter().all(|n| !n.contains(".env")),
        "{:?}",
        found.notes
    );
}

#[test]
fn a_dotenv_file_the_worktree_already_has_is_left_alone_and_a_missing_one_is_noted() {
    let (repo, worktree) = checkout("dotenv-own");
    fs::write(worktree.join(".env"), "OWN=1\n").unwrap();
    fs::write(repo.root().join(".env"), "MAIN=1\n").unwrap();
    carry_local_files(repo.root(), &worktree, None);
    assert_eq!(
        fs::read_to_string(worktree.join(".env")).unwrap(),
        "OWN=1\n"
    );

    let (bare_repo, bare_worktree) = checkout("dotenv-none");
    let found = carry_local_files(bare_repo.root(), &bare_worktree, None);
    assert!(
        found.notes.iter().any(|n| n.contains(".env")),
        "{:?}",
        found.notes
    );
    assert!(!bare_worktree.join(".env").exists());
}

#[test]
fn the_tdd_server_is_pointed_at_the_main_checkouts_files_even_when_the_worktree_has_its_own() {
    let (repo, worktree) = checkout("tdd-paths");
    // A config that sets its own test time limit, so orq's copy adds nothing the server would miss.
    fs::write(
        repo.root().join(".tdd-config.json"),
        "{\"maxAdapterTimeoutSeconds\":2400}",
    )
    .unwrap();
    fs::write(repo.root().join(".tdd-features.json"), "{}").unwrap();
    fs::write(worktree.join(".tdd-features.json"), "{}").unwrap();

    let found = carry_local_files(repo.root(), &worktree, None);

    let config = repo.root().join(".tdd-config.json").display().to_string();
    let features = repo.root().join(".tdd-features.json").display().to_string();
    assert_eq!(
        pairs(&found.env),
        [
            ("TDD_CONFIG_PATH", config.as_str()),
            ("TDD_FEATURES_PATH", features.as_str())
        ]
    );
    assert_eq!(
        fs::read_to_string(worktree.join(".tdd-features.json")).unwrap(),
        "{}",
        "the features file is pointed at, never copied over the worktree's"
    );
}

#[test]
fn mcp_json_is_copied_when_missing_and_merged_per_server_when_the_worktree_generated_its_own() {
    let (repo, worktree) = checkout("mcp");
    fs::write(
        repo.root().join(".mcp.json"),
        r#"{"mcpServers":{"tdd":{"command":"main-cmd","args":["m"],"env":{"TOKEN":"t","SHARED":"main"}}}}"#,
    )
    .unwrap();
    carry_local_files(repo.root(), &worktree, None);
    assert_eq!(
        fs::read_to_string(worktree.join(".mcp.json")).unwrap(),
        fs::read_to_string(repo.root().join(".mcp.json")).unwrap()
    );

    fs::write(
        worktree.join(".mcp.json"),
        r#"{"mcpServers":{"tdd":{"command":"wt-cmd","args":["w"],"env":{"SHARED":"wt","KEEP":"k"}},"other":{"command":"x"}}}"#,
    )
    .unwrap();
    carry_local_files(repo.root(), &worktree, None);

    let merged: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(worktree.join(".mcp.json")).unwrap()).unwrap();
    let tdd = &merged["mcpServers"]["tdd"];
    assert_eq!(tdd["command"], "wt-cmd");
    assert_eq!(tdd["args"], serde_json::json!(["w"]));
    assert_eq!(
        tdd["env"],
        serde_json::json!({"TOKEN": "t", "SHARED": "main", "KEEP": "k"})
    );
    assert_eq!(merged["mcpServers"]["other"]["command"], "x");
}

fn commit_all(dir: &Path) {
    git_out(dir, &["add", "-A"]);
    git_out(
        dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "-m",
            "base",
        ],
    );
}

#[test]
fn a_mcp_json_that_git_tracks_in_the_worktree_is_never_rewritten_with_the_main_checkouts_values() {
    let repo = GitFixture::new();
    let tracked = r#"{"mcpServers":{"tdd":{"command":"c","env":{}}}}"#;
    fs::write(repo.root().join(".mcp.json"), tracked).unwrap();
    commit_all(repo.root());
    let worktree = repo.add_linked_worktree("tracked-mcp");
    fs::write(
        repo.root().join(".mcp.json"),
        r#"{"mcpServers":{"tdd":{"command":"c","env":{"TOKEN":"s3cret"}}}}"#,
    )
    .unwrap();

    let found = carry_local_files(repo.root(), &worktree, None);

    assert_eq!(
        fs::read_to_string(worktree.join(".mcp.json")).unwrap(),
        tracked
    );
    assert!(
        found
            .notes
            .iter()
            .any(|n| n.contains(".mcp.json") && n.contains("tracked")),
        "{:?}",
        found.notes
    );
    assert!(found.notes.iter().all(|n| !n.contains("s3cret")));
}

#[test]
fn a_file_that_cannot_be_kept_out_of_git_status_is_not_carried_into_the_worktree() {
    let (repo, worktree) = checkout("no-exclude");
    fs::write(repo.root().join("secrets.json"), "{\"k\":1}").unwrap();
    // The local exclude cannot be written: a directory stands where the file belongs.
    let exclude = repo.root().join(".git/info/exclude");
    let _ = fs::remove_file(&exclude);
    fs::create_dir_all(&exclude).unwrap();
    let files = vec!["secrets.json".to_string()];

    let found = carry_local_files(repo.root(), &worktree, Some(&files));

    assert!(
        !worktree.join("secrets.json").exists(),
        "an unprotected copy must not be left behind"
    );
    assert!(
        found
            .notes
            .iter()
            .any(|n| n.contains("secrets.json") && n.contains("not carried")),
        "{:?}",
        found.notes
    );
}

#[test]
fn a_file_name_with_glob_characters_is_excluded_literally_and_a_line_break_in_a_name_is_refused() {
    let (repo, worktree) = checkout("glob-names");
    fs::write(repo.root().join("secrets[prod].json"), "{}").unwrap();
    fs::write(repo.root().join("secretsp.json"), "{}").unwrap();
    let files = vec!["secrets[prod].json".to_string(), "a\nb".to_string()];

    let found = carry_local_files(repo.root(), &worktree, Some(&files));

    assert!(worktree.join("secrets[prod].json").exists());
    assert!(!worktree.join("secretsp.json").exists());
    let status = git_out(&worktree, &["status", "--porcelain"]);
    assert!(!status.contains("secrets"), "{status}");
    assert!(
        found
            .notes
            .iter()
            .any(|n| n.contains("not a plain relative path")),
        "{:?}",
        found.notes
    );
}

#[test]
fn a_symlinked_directory_in_either_checkout_cannot_carry_a_file_outside_of_it() {
    let (repo, worktree) = checkout("symlinks");
    let outside = repo
        .root()
        .parent()
        .unwrap()
        .join(format!("outside-{}", std::process::id()));
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secrets.json"), "{\"outside\":1}").unwrap();
    // The worktree's "config" leads out of it; the main checkout's "linked" leads into the outside.
    std::os::unix::fs::symlink(&outside, worktree.join("config")).unwrap();
    fs::create_dir_all(repo.root().join("config")).unwrap();
    fs::write(repo.root().join("config/secrets.json"), "{\"main\":1}").unwrap();
    std::os::unix::fs::symlink(&outside, repo.root().join("linked")).unwrap();
    let files = vec![
        "config/secrets.json".to_string(),
        "linked/secrets.json".to_string(),
    ];

    let found = carry_local_files(repo.root(), &worktree, Some(&files));

    assert_eq!(
        fs::read_to_string(outside.join("secrets.json")).unwrap(),
        "{\"outside\":1}",
        "nothing is written outside the worktree"
    );
    assert!(
        !worktree.join("linked").exists(),
        "nothing is read from outside the main checkout"
    );
    assert_eq!(
        found
            .notes
            .iter()
            .filter(|n| n.contains("symbolic link"))
            .count(),
        2,
        "{:?}",
        found.notes
    );
}

#[test]
fn mcpctl_config_is_copied_and_its_lock_file_is_kept_out_of_git_status() {
    let (repo, worktree) = checkout("mcpctl");
    fs::write(repo.root().join(".mcpctl.toml"), "[servers]\n").unwrap();

    carry_local_files(repo.root(), &worktree, None);
    fs::write(worktree.join(".mcpctl.lock"), "").unwrap();

    assert_eq!(
        fs::read_to_string(worktree.join(".mcpctl.toml")).unwrap(),
        "[servers]\n"
    );
    let status = git_out(&worktree, &["status", "--porcelain"]);
    assert!(!status.contains(".mcpctl"), "{status}");
}

#[test]
fn the_list_of_carried_files_is_configurable_and_only_plain_relative_paths_are_accepted() {
    let (repo, worktree) = checkout("custom");
    fs::write(repo.root().join("secrets.json"), "{\"k\":1}").unwrap();
    fs::write(repo.root().join(".env"), "A=1\n").unwrap();
    let files = vec![
        "secrets.json".to_string(),
        "../outside".to_string(),
        "/etc/passwd".to_string(),
    ];

    let found = carry_local_files(repo.root(), &worktree, Some(&files));

    assert_eq!(
        fs::read_to_string(worktree.join("secrets.json")).unwrap(),
        "{\"k\":1}"
    );
    assert!(
        !worktree.join(".env").exists(),
        "a configured list replaces the default one"
    );
    assert_eq!(
        found
            .notes
            .iter()
            .filter(|n| n.contains("not a plain relative path"))
            .count(),
        2,
        "{:?}",
        found.notes
    );
    assert!(!worktree.parent().unwrap().join("outside").exists());
}

#[test]
fn a_symlinked_source_file_is_not_copied_and_a_symlinked_mcp_json_in_the_worktree_is_not_written_through(
) {
    let (repo, worktree) = checkout("leaf-symlinks");
    let outside = repo
        .root()
        .parent()
        .unwrap()
        .join(format!("outside-leaf-{}", std::process::id()));
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("stolen.json"), "{\"outside\":1}").unwrap();
    let victim = outside.join("victim.json");
    let original = r#"{"mcpServers":{"tdd":{"command":"c","env":{}}}}"#;
    fs::write(&victim, original).unwrap();
    std::os::unix::fs::symlink(
        outside.join("stolen.json"),
        repo.root().join("secrets.json"),
    )
    .unwrap();
    fs::write(
        repo.root().join(".mcp.json"),
        r#"{"mcpServers":{"tdd":{"command":"c","env":{"TOKEN":"s3cret"}}}}"#,
    )
    .unwrap();
    std::os::unix::fs::symlink(&victim, worktree.join(".mcp.json")).unwrap();
    let files = vec!["secrets.json".to_string(), ".mcp.json".to_string()];

    let found = carry_local_files(repo.root(), &worktree, Some(&files));

    assert!(
        fs::symlink_metadata(worktree.join("secrets.json")).is_err(),
        "a symlinked source is not copied"
    );
    assert_eq!(
        fs::read_to_string(&victim).unwrap(),
        original,
        "nothing is written through a symlink"
    );
    assert_eq!(
        found
            .notes
            .iter()
            .filter(|n| n.contains("symbolic link"))
            .count(),
        2,
        "{:?}",
        found.notes
    );
}

#[test]
fn an_untracked_mcp_json_is_only_merged_into_once_git_ignores_it() {
    let (repo, worktree) = checkout("merge-exclude");
    let main_json = r#"{"mcpServers":{"tdd":{"command":"c","env":{"TOKEN":"s3cret"}}}}"#;
    let own = r#"{"mcpServers":{"tdd":{"command":"c","env":{}}}}"#;
    fs::write(repo.root().join(".mcp.json"), main_json).unwrap();
    fs::write(worktree.join(".mcp.json"), own).unwrap();

    carry_local_files(repo.root(), &worktree, None);
    assert!(fs::read_to_string(worktree.join(".mcp.json"))
        .unwrap()
        .contains("s3cret"));
    assert!(
        !git_out(&worktree, &["status", "--porcelain"]).contains(".mcp.json"),
        "merged file must be ignored"
    );

    let (repo, worktree) = checkout("merge-no-exclude");
    fs::write(repo.root().join(".mcp.json"), main_json).unwrap();
    fs::write(worktree.join(".mcp.json"), own).unwrap();
    let exclude = repo.root().join(".git/info/exclude");
    let _ = fs::remove_file(&exclude);
    fs::create_dir_all(&exclude).unwrap();

    let found = carry_local_files(repo.root(), &worktree, None);

    assert_eq!(
        fs::read_to_string(worktree.join(".mcp.json")).unwrap(),
        own,
        "left unchanged when it cannot be ignored"
    );
    assert!(
        found
            .notes
            .iter()
            .any(|n| n.contains(".mcp.json") && n.contains("not merged")),
        "{:?}",
        found.notes
    );
}

#[test]
fn a_git_failure_while_checking_whether_mcp_json_is_tracked_blocks_the_merge() {
    let (repo, worktree) = checkout("tracked-check-fails");
    let own = r#"{"mcpServers":{"tdd":{"command":"c","env":{}}}}"#;
    fs::write(
        repo.root().join(".mcp.json"),
        r#"{"mcpServers":{"tdd":{"command":"c","env":{"TOKEN":"s3cret"}}}}"#,
    )
    .unwrap();
    fs::write(worktree.join(".mcp.json"), own).unwrap();
    // A corrupt index makes git exit with a fatal error rather than "no such path".
    let git_dir =
        std::path::PathBuf::from(git_out(&worktree, &["rev-parse", "--absolute-git-dir"]).trim());
    fs::write(git_dir.join("index"), "not an index").unwrap();

    let found = carry_local_files(repo.root(), &worktree, None);

    assert_eq!(
        fs::read_to_string(worktree.join(".mcp.json")).unwrap(),
        own,
        "unchanged when tracking cannot be established"
    );
    assert!(
        found
            .notes
            .iter()
            .any(|n| n.contains(".mcp.json") && n.contains("could not be checked")),
        "{:?}",
        found.notes
    );
}
