//! The project's own TDD config wins: it is carried into the worktree before MCP setup scaffolds a
//! template there, and every session is pointed at the main checkout's TDD files, or at orq's copy of
//! the config when only the copy holds the test time limit.

use std::fs;
use std::path::Path;
use std::process::Command;

use orq_orchestrator::{
    carry_local_files, run_mcp_setup, test_time_limit_seconds, McpSetupRequest, McpTimeouts,
};
use orq_test_support::GitFixture;

const CARGO_CONFIG: &str = "{\n  \"adapter\": \"cargo-adapter\",\n  \"defaultTestDir\": \"crates\",\n  \"testCommand\": \"cargo test\"\n}\n";
const PYTEST_CONFIG: &str = "{\n  \"adapter\": \"pytest-adapter\",\n  \"defaultTestDir\": \"tests\",\n  \"testCommand\": \"cargo test\"\n}\n";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn env_value<'a>(env: &'a [(String, String)], name: &str) -> Option<&'a str> {
    env.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

#[test]
fn the_main_checkouts_config_is_carried_in_before_setup_so_the_scaffold_keeps_it() {
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree("carried");
    fs::write(repo.root().join(".tdd-config.json"), CARGO_CONFIG).unwrap();
    let dir = repo
        .root()
        .parent()
        .unwrap()
        .join(format!("tdd-config-shim-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let tool = dir.join("mcpctl");
    // Like mcpctl init: the template config is written only where the project has none.
    fs::write(&tool, "#!/bin/sh\n[ -e .tdd-config.json ] || echo '{\"adapter\":\"pytest-adapter\"}' > .tdd-config.json\nexit 0\n").unwrap();
    fs::set_permissions(&tool, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

    let found = carry_local_files(repo.root(), &worktree, None);
    let servers = vec!["tdd".to_string()];
    run_mcp_setup(&McpSetupRequest {
        main_checkout: repo.root(),
        worktree: &worktree,
        servers: &servers,
        env: &found.env,
        mcpctl: Some(&tool),
        log: &dir.join("mcp-setup.log"),
        timeouts: McpTimeouts::default(),
    });

    // The project's config, with only the test time limit it set none of added.
    let mut expected: serde_json::Value = serde_json::from_str(CARGO_CONFIG).unwrap();
    expected["maxAdapterTimeoutSeconds"] = 1800.into();
    assert_eq!(config_at(&worktree.join(".tdd-config.json")), expected);
    assert_eq!(
        git(
            &worktree,
            &["status", "--porcelain", "--untracked-files=all"]
        ),
        "",
        "the copy is kept out of git status"
    );
    // The main checkout's sets no test time limit, so the server reads the copy that adds one.
    let config = worktree.join(".tdd-config.json").display().to_string();
    assert_eq!(
        env_value(&found.env, "TDD_CONFIG_PATH"),
        Some(config.as_str())
    );
    assert!(
        found.notes.iter().all(|n| !n.contains(".tdd-config.json")),
        "{:?}",
        found.notes
    );
}

#[test]
fn an_ignored_worktree_copy_that_differs_is_named_by_its_keys_only_and_every_later_session_still_reads_the_main_one(
) {
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree("differs");
    fs::write(repo.root().join(".tdd-config.json"), CARGO_CONFIG).unwrap();
    fs::write(repo.root().join(".tdd-features.json"), "{}").unwrap();
    fs::write(worktree.join(".tdd-config.json"), PYTEST_CONFIG).unwrap();
    fs::write(worktree.join(".tdd-features.json"), "{}").unwrap();

    let first = carry_local_files(repo.root(), &worktree, None);
    let later = carry_local_files(repo.root(), &worktree, None);

    let config = repo.root().join(".tdd-config.json").display().to_string();
    let features = repo.root().join(".tdd-features.json").display().to_string();
    for found in [&first, &later] {
        assert_eq!(
            env_value(&found.env, "TDD_CONFIG_PATH"),
            Some(config.as_str())
        );
        assert_eq!(
            env_value(&found.env, "TDD_FEATURES_PATH"),
            Some(features.as_str())
        );
    }
    let note = first
        .notes
        .iter()
        .find(|n| n.contains(".tdd-config.json"))
        .expect("a note on the differing copy");
    assert!(
        note.contains("adapter") && note.contains("defaultTestDir"),
        "{note}"
    );
    assert!(
        !note.contains("testCommand"),
        "an equal key is not named: {note}"
    );
    for value in ["cargo-adapter", "pytest-adapter", "crates", "tests"] {
        assert!(
            !note.contains(&format!("\"{value}\"")) && !note.contains(&format!(" {value}")),
            "no values: {note}"
        );
    }
    assert_eq!(
        fs::read_to_string(worktree.join(".tdd-config.json")).unwrap(),
        PYTEST_CONFIG,
        "the worktree's copy is not rewritten"
    );
}

fn config_at(path: &Path) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

/// A crate sweep can outlast run_tests' default timeout, so a project that sets no test time limit gets 1800
/// seconds in the worktree copy, and the session is told the limit the copy gives.
#[test]
fn the_worktree_copy_gets_the_default_test_time_limit_when_the_project_sets_none_and_keeps_the_project_s_own(
) {
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree("no-limit");
    fs::write(repo.root().join(".tdd-config.json"), CARGO_CONFIG).unwrap();

    let first = carry_local_files(repo.root(), &worktree, None);
    let copy = config_at(&worktree.join(".tdd-config.json"));
    assert_eq!(copy["maxAdapterTimeoutSeconds"], 1800);
    assert_eq!(
        copy["adapter"], "cargo-adapter",
        "the project's keys are kept"
    );
    assert_eq!(test_time_limit_seconds(&first.env, &worktree), 1800);
    assert_eq!(
        fs::read_to_string(repo.root().join(".tdd-config.json")).unwrap(),
        CARGO_CONFIG,
        "the main checkout's is not changed"
    );
    // A later session carrying into the same worktree finds the copy orq made, not one that differs.
    let later = carry_local_files(repo.root(), &worktree, None);
    for found in [&first, &later] {
        assert!(
            found.notes.iter().all(|n| !n.contains(".tdd-config.json")),
            "{:?}",
            found.notes
        );
    }
    assert_eq!(
        git(
            &worktree,
            &["status", "--porcelain", "--untracked-files=all"]
        ),
        ""
    );

    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree("own-limit");
    fs::write(
        repo.root().join(".tdd-config.json"),
        "{\"adapter\":\"cargo-adapter\",\"maxAdapterTimeoutSeconds\":2400}",
    )
    .unwrap();
    let own = carry_local_files(repo.root(), &worktree, None);
    assert_eq!(
        config_at(&worktree.join(".tdd-config.json"))["maxAdapterTimeoutSeconds"],
        2400
    );
    assert_eq!(test_time_limit_seconds(&own.env, &worktree), 2400);
}

/// The limit the prompt names is the one the TDD server enforces: a project that sets none has the server
/// pointed at orq's copy, which holds the default, and once the main checkout sets one (the Settings page)
/// a later session reads the main checkout's again, limit included.
#[test]
fn the_tdd_server_reads_the_config_whose_test_time_limit_the_session_is_told() {
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree("server-limit");
    let main = repo.root().join(".tdd-config.json");
    fs::write(&main, CARGO_CONFIG).unwrap();

    let first = carry_local_files(repo.root(), &worktree, None);
    let copy = worktree.join(".tdd-config.json").display().to_string();
    assert_eq!(
        env_value(&first.env, "TDD_CONFIG_PATH"),
        Some(copy.as_str()),
        "the server is given the copy with the default"
    );
    assert_eq!(test_time_limit_seconds(&first.env, &worktree), 1800);

    fs::write(&main, "{\"adapter\":\"cargo-adapter\",\"defaultTestDir\":\"crates\",\"testCommand\":\"cargo test\",\"maxAdapterTimeoutSeconds\":2400}").unwrap();
    let later = carry_local_files(repo.root(), &worktree, None);
    let main = main.display().to_string();
    assert_eq!(
        env_value(&later.env, "TDD_CONFIG_PATH"),
        Some(main.as_str())
    );
    assert_eq!(
        test_time_limit_seconds(&later.env, &worktree),
        2400,
        "the main checkout's own limit, not the stale copy's"
    );
}

/// The copy orq carried in goes stale when the main checkout's config changes; as long as nobody edited it,
/// it is orq's, so the next session gets it carried in again and the server keeps the default limit.
#[test]
fn a_stale_copy_orq_carried_in_is_carried_in_again_so_the_server_keeps_the_default_limit() {
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree("stale-copy");
    let main = repo.root().join(".tdd-config.json");
    fs::write(&main, CARGO_CONFIG).unwrap();
    carry_local_files(repo.root(), &worktree, None);

    let edited = CARGO_CONFIG.replace("cargo test", "cargo nextest run");
    fs::write(&main, &edited).unwrap();
    let later = carry_local_files(repo.root(), &worktree, None);

    let copy = worktree.join(".tdd-config.json");
    assert_eq!(
        env_value(&later.env, "TDD_CONFIG_PATH"),
        Some(copy.display().to_string().as_str())
    );
    let mut expected: serde_json::Value = serde_json::from_str(&edited).unwrap();
    expected["maxAdapterTimeoutSeconds"] = 1800.into();
    assert_eq!(
        config_at(&copy),
        expected,
        "the main checkout's change, with the default"
    );
    assert_eq!(test_time_limit_seconds(&later.env, &worktree), 1800);
    assert!(
        later.notes.iter().all(|n| !n.contains(".tdd-config.json")),
        "{:?}",
        later.notes
    );
}

/// A copy orq carried in and recorded is orq's only while nobody edited it: once the user edited it, a later
/// session never overwrites it, even when the main checkout's config changed, and the server is pointed at
/// the main checkout's config, whose limit (none, so the server's own) is the one the session is told.
#[test]
fn an_edited_carried_copy_is_never_carried_in_again_and_the_server_reads_the_main_config() {
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree("edited-copy");
    let main = repo.root().join(".tdd-config.json");
    fs::write(&main, CARGO_CONFIG).unwrap();
    let first = carry_local_files(repo.root(), &worktree, None);
    let copy = worktree.join(".tdd-config.json");
    assert_eq!(
        env_value(&first.env, "TDD_CONFIG_PATH"),
        Some(copy.display().to_string().as_str()),
        "carried in and recorded as orq's"
    );

    let user_edit = CARGO_CONFIG.replace("cargo test", "cargo test --release");
    fs::write(&copy, &user_edit).unwrap();
    fs::write(
        &main,
        CARGO_CONFIG.replace("cargo test", "cargo nextest run"),
    )
    .unwrap();
    let later = carry_local_files(repo.root(), &worktree, None);

    assert_eq!(
        fs::read(&copy).unwrap(),
        user_edit.as_bytes(),
        "the user's edit is kept byte for byte"
    );
    let main_path = main.display().to_string();
    assert_eq!(
        env_value(&later.env, "TDD_CONFIG_PATH"),
        Some(main_path.as_str()),
        "the server reads the main checkout's config"
    );
    assert_eq!(
        test_time_limit_seconds(&later.env, &worktree),
        600,
        "the main checkout's config sets none, so the server's own limit is reported"
    );
    let note = later
        .notes
        .iter()
        .find(|n| n.contains("the worktree's own .tdd-config.json differs"))
        .expect("a note on the edited copy");
    assert!(note.contains("testCommand"), "{note}");
}

/// Carrying a stale copy in again replaces the file whole: a session already reading the copy keeps the whole
/// config it opened, never a truncated or half-written one, and nothing is left beside it.
#[test]
fn a_session_reading_the_copy_while_it_is_carried_in_again_reads_a_whole_config() {
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree("refresh-reader");
    let main = repo.root().join(".tdd-config.json");
    fs::write(&main, CARGO_CONFIG).unwrap();
    carry_local_files(repo.root(), &worktree, None);
    let copy = worktree.join(".tdd-config.json");
    let before = fs::read_to_string(&copy).unwrap();

    let mut reading = fs::File::open(&copy).unwrap();
    fs::write(
        &main,
        CARGO_CONFIG.replace("cargo test", "cargo nextest run"),
    )
    .unwrap();
    let later = carry_local_files(repo.root(), &worktree, None);

    let mut seen = String::new();
    std::io::Read::read_to_string(&mut reading, &mut seen).unwrap();
    assert_eq!(seen, before, "the open copy is the whole config it was");
    assert_eq!(config_at(&copy)["testCommand"], "cargo nextest run");
    assert!(
        later.notes.iter().all(|n| !n.contains(".tdd-config.json")),
        "{:?}",
        later.notes
    );
    assert_eq!(
        git(
            &worktree,
            &["status", "--porcelain", "--untracked-files=all"]
        ),
        "",
        "no temporary file is left in the worktree"
    );
}

/// A copy that cannot be carried in again keeps the whole config it had, so it is still orq's unchanged copy
/// and a later session that can write carries the main checkout's in after all.
#[test]
fn a_copy_that_cannot_be_carried_in_again_keeps_its_config_and_a_later_session_repairs_it() {
    use std::os::unix::fs::PermissionsExt;
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree("refresh-fails");
    let main = repo.root().join(".tdd-config.json");
    fs::write(&main, CARGO_CONFIG).unwrap();
    carry_local_files(repo.root(), &worktree, None);
    let copy = worktree.join(".tdd-config.json");
    let before = fs::read_to_string(&copy).unwrap();
    let edited = CARGO_CONFIG.replace("cargo test", "cargo nextest run");
    fs::write(&main, &edited).unwrap();

    // Nothing new can be made in the worktree, though the copy itself stays writable.
    fs::set_permissions(&worktree, fs::Permissions::from_mode(0o555)).unwrap();
    if fs::write(worktree.join("probe"), "").is_ok() {
        // Permissions are not enforced here (root): this failure cannot be staged.
        let _ = fs::remove_file(worktree.join("probe"));
        fs::set_permissions(&worktree, fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let failed = carry_local_files(repo.root(), &worktree, None);
    fs::set_permissions(&worktree, fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(
        fs::read_to_string(&copy).unwrap(),
        before,
        "the copy keeps the config it had"
    );
    assert!(
        failed
            .notes
            .iter()
            .any(|n| n.contains(".tdd-config.json could not be carried into the worktree again")),
        "{:?}",
        failed.notes
    );
    let later = carry_local_files(repo.root(), &worktree, None);
    let mut expected: serde_json::Value = serde_json::from_str(&edited).unwrap();
    expected["maxAdapterTimeoutSeconds"] = 1800.into();
    assert_eq!(config_at(&copy), expected, "a later session repairs it");
    assert_eq!(
        env_value(&later.env, "TDD_CONFIG_PATH"),
        Some(copy.display().to_string().as_str())
    );
}

/// A private config stays private: the copy orq carries in keeps the main checkout's permissions, and carrying
/// it in again keeps the copy's own.
#[test]
fn a_private_config_stays_private_when_carried_in_and_carried_in_again() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree("private-config");
    let main = repo.root().join(".tdd-config.json");
    fs::write(&main, CARGO_CONFIG).unwrap();
    fs::set_permissions(&main, fs::Permissions::from_mode(0o600)).unwrap();
    carry_local_files(repo.root(), &worktree, None);
    let copy = worktree.join(".tdd-config.json");
    assert_eq!(mode(&copy), 0o600, "the copy keeps the main checkout's");

    fs::write(
        &main,
        CARGO_CONFIG.replace("cargo test", "cargo nextest run"),
    )
    .unwrap();
    fs::set_permissions(&main, fs::Permissions::from_mode(0o644)).unwrap();
    carry_local_files(repo.root(), &worktree, None);
    assert_eq!(config_at(&copy)["testCommand"], "cargo nextest run");
    assert_eq!(
        mode(&copy),
        0o600,
        "carried in again, the copy keeps its own"
    );
}

/// A private config that is not a JSON object is copied as it is, and stays private.
#[test]
fn a_private_config_copied_as_it_is_stays_private() {
    use std::os::unix::fs::PermissionsExt;
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree("private-as-is");
    let main = repo.root().join(".tdd-config.json");
    fs::write(&main, "[\"not an object\"]\n").unwrap();
    fs::set_permissions(&main, fs::Permissions::from_mode(0o600)).unwrap();
    carry_local_files(repo.root(), &worktree, None);
    let copy = worktree.join(".tdd-config.json");
    assert_eq!(fs::read_to_string(&copy).unwrap(), "[\"not an object\"]\n");
    assert_eq!(
        fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

/// A config the worktree had of its own is never rewritten, so a server pointed at a main checkout's config
/// without a limit keeps its own default (600 seconds): the session is told that, not 1800, and a note says
/// how to give sweeps longer.
#[test]
fn a_worktree_s_own_config_leaves_the_server_its_default_limit_and_the_session_is_told_that() {
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree("own-copy");
    fs::write(repo.root().join(".tdd-config.json"), CARGO_CONFIG).unwrap();
    fs::write(worktree.join(".tdd-config.json"), PYTEST_CONFIG).unwrap();

    let found = carry_local_files(repo.root(), &worktree, None);

    assert_eq!(
        fs::read_to_string(worktree.join(".tdd-config.json")).unwrap(),
        PYTEST_CONFIG
    );
    assert_eq!(
        test_time_limit_seconds(&found.env, &worktree),
        600,
        "the server's own default"
    );
    assert!(
        found
            .notes
            .iter()
            .any(|n| n.contains("maxAdapterTimeoutSeconds") && n.contains("600")),
        "{:?}",
        found.notes
    );
}

/// Without a config orq could carry a limit into, the server keeps its own.
#[test]
fn a_worktree_without_a_readable_limit_is_told_the_server_s_own() {
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree("no-config");
    assert_eq!(test_time_limit_seconds(&[], &worktree), 600);
    fs::write(
        worktree.join(".tdd-config.json"),
        "{\"maxAdapterTimeoutSeconds\":\"long\"}",
    )
    .unwrap();
    assert_eq!(test_time_limit_seconds(&[], &worktree), 600);
}

#[test]
fn a_config_the_branch_tracks_is_its_own_and_gets_no_override_and_no_note() {
    let repo = GitFixture::new();
    fs::write(repo.root().join(".tdd-config.json"), PYTEST_CONFIG).unwrap();
    git(repo.root(), &["add", ".tdd-config.json"]);
    git(
        repo.root(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "-m",
            "config",
        ],
    );
    let worktree = repo.add_linked_worktree("tracked");
    fs::write(repo.root().join(".tdd-config.json"), CARGO_CONFIG).unwrap();

    let found = carry_local_files(repo.root(), &worktree, None);

    assert_eq!(env_value(&found.env, "TDD_CONFIG_PATH"), None);
    assert!(
        found.notes.iter().all(|n| !n.contains(".tdd-config.json")),
        "{:?}",
        found.notes
    );
    assert_eq!(
        fs::read_to_string(worktree.join(".tdd-config.json")).unwrap(),
        PYTEST_CONFIG
    );
}
