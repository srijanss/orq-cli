//! `orq run` uses the agents a project saved in this machine's orq.db: a flag still wins over them,
//! and `reviewers.allowedModels` refuses a project reviewer it does not list before anything starts.
//! `--check` makes every check a launch makes, so it shows the resolution a launch would use.
//! Looking the record up never writes orq.db, never reads an older save than the latest, and finds
//! none for a checkout whose path is not UTF-8; a broken machine default stops only a run that uses it.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use orq_core::project_settings::{ProjectAgent, ProjectSettings, SaveOutcome};
use orq_core::storage::StorageRoots;
use orq_core::store::Store;
use orq_test_support::{write_ledger, GitFixture, LedgerEntry};

const MACHINE: &str = r#"
[models.opus]
harness = "claude"
model = "opus"

[roles]
implementer = "opus"
"#;

const EXIT_MODEL_SELECTION: i32 = 21;

fn home(tag: &str) -> PathBuf {
    let home = orq_test_support::process_temp_dir().join(format!(
        "orq-run-project-agents-{}-{tag}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("config/orq")).unwrap();
    std::fs::write(home.join("config/orq/config.toml"), MACHINE).unwrap();
    home
}

fn roots(home: &Path) -> StorageRoots {
    let base = home.to_path_buf();
    StorageRoots::resolve(&|name| match name {
        "XDG_DATA_HOME" => Some(base.join("data").display().to_string()),
        "XDG_CONFIG_HOME" => Some(base.join("config").display().to_string()),
        "XDG_STATE_HOME" => Some(base.join("state").display().to_string()),
        "XDG_CACHE_HOME" => Some(base.join("cache").display().to_string()),
        _ => None,
    })
    .unwrap()
}

fn save(home: &Path, repo: &Path, settings: &ProjectSettings) {
    let roots = roots(home);
    roots.create_all().unwrap();
    let mut store = Store::open(&roots.database()).unwrap();
    let root = std::fs::canonicalize(repo).unwrap();
    let revision = store.project_settings(&root).unwrap().revision;
    assert!(matches!(
        store
            .save_project_settings(&root, revision, settings)
            .unwrap(),
        SaveOutcome::Saved { .. }
    ));
}

fn check(repo: &Path, home: &Path, extra: &[&str]) -> Output {
    orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["run", "--repo"])
        .arg(repo)
        .args([
            "--remote",
            "origin",
            "--target",
            "main",
            "--feature",
            "COM-01",
            "--check",
        ])
        .args(extra)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A repository with one pending feature and an `origin` a run could open its review on.
fn repo() -> GitFixture {
    let repo = GitFixture::new();
    let added = Command::new("git")
        .arg("-C")
        .arg(repo.root())
        .args(["remote", "add", "origin", "git@github.com:o/r.git"])
        .status()
        .unwrap();
    assert!(added.success());
    write_ledger(repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    repo
}

fn agent(harness: &str, model: &str) -> ProjectAgent {
    ProjectAgent {
        harness: harness.to_string(),
        model: model.to_string(),
        effort: None,
    }
}

#[test]
fn a_run_uses_the_project_s_implementer_unless_a_flag_names_one() {
    let repo = repo();
    let home = home("implementer");
    save(
        &home,
        repo.root(),
        &ProjectSettings {
            implementer: Some(agent("bogus", "m1")),
            ..ProjectSettings::default()
        },
    );

    let saved = check(repo.root(), &home, &[]);
    assert_eq!(
        saved.status.code(),
        Some(EXIT_MODEL_SELECTION),
        "the project's implementer was used, not [roles]: {}",
        text(&saved.stderr)
    );
    assert!(
        text(&saved.stderr).contains("bogus"),
        "{}",
        text(&saved.stderr)
    );

    let flagged = check(repo.root(), &home, &["--implementer", "opus"]);
    assert_eq!(flagged.status.code(), Some(0), "{}", text(&flagged.stderr));
    assert_eq!(text(&flagged.stdout), "state: ready\n");
}

#[test]
fn a_project_reviewer_that_allowed_models_does_not_list_stops_the_run_before_it_starts() {
    let repo = repo();
    std::fs::write(
        repo.root().join(".tdd-config.json"),
        r#"{"reviewers":{"allowedModels":["vendor/listed"]}}"#,
    )
    .unwrap();
    let home = home("reviewer");
    save(
        &home,
        repo.root(),
        &ProjectSettings {
            reviewer: Some(agent("pi", "vendor/project")),
            ..ProjectSettings::default()
        },
    );

    let refused = check(repo.root(), &home, &[]);
    assert_eq!(
        refused.status.code(),
        Some(EXIT_MODEL_SELECTION),
        "{}",
        text(&refused.stderr)
    );
    assert!(
        text(&refused.stderr).contains("vendor/project"),
        "{}",
        text(&refused.stderr)
    );
    assert_eq!(text(&refused.stdout), "", "nothing was reported ready");
}

/// The project's implementer, saved as `bogus`, is the one a check refuses: its run used the saved record.
fn assert_refused_naming_the_saved_implementer(output: &Output) {
    assert_eq!(
        output.status.code(),
        Some(EXIT_MODEL_SELECTION),
        "{}",
        text(&output.stderr)
    );
    assert!(
        text(&output.stderr).contains("bogus"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn a_run_from_a_linked_worktree_uses_its_project_s_agents() {
    let repo = repo();
    let home = home("worktree");
    save(
        &home,
        repo.root(),
        &ProjectSettings {
            implementer: Some(agent("bogus", "m1")),
            ..ProjectSettings::default()
        },
    );
    let worktree = repo.add_linked_worktree("side");
    write_ledger(&worktree, &[LedgerEntry::new("COM-01", "pending")]);

    assert_refused_naming_the_saved_implementer(&check(&worktree, &home, &[]));
}

/// A run with no saved record (no table, or no record for its checkout) falls back to `[roles]`.
fn assert_ready_with_the_fallbacks(output: &Output) {
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "state: ready\n");
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
}

fn schema_version(database: &Path) -> u32 {
    let conn =
        rusqlite::Connection::open_with_flags(database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

#[test]
fn looking_up_a_project_s_agents_never_writes_the_database() {
    let repo = repo();
    let home = home("read-only");
    save(
        &home,
        repo.root(),
        &ProjectSettings {
            implementer: Some(agent("bogus", "m1")),
            ..ProjectSettings::default()
        },
    );
    let roots = roots(&home);
    let database = roots.database();
    let current = schema_version(&database);
    // Schema version 6 added project_settings; later versions keep it.
    let before_settings = 5;
    assert!(current > before_settings);

    set_mode(&database, 0o400);
    set_mode(&roots.data, 0o500);
    let read = check(repo.root(), &home, &[]);
    set_mode(&roots.data, 0o700);
    // SQLite gives an empty -wal the database's mode when it opens it, so restore every file.
    for file in ["orq.db", "orq.db-wal", "orq.db-shm"]
        .map(|name| roots.data.join(name))
        .iter()
        .filter(|file| file.exists())
    {
        set_mode(file, 0o600);
    }
    // Read from a database nobody may write.
    assert_refused_naming_the_saved_implementer(&read);

    // A database from before project settings existed has none, and is left at its version.
    let conn = rusqlite::Connection::open(&database).unwrap();
    conn.execute_batch("ALTER TABLE project_settings RENAME TO project_settings_old;")
        .unwrap();
    conn.pragma_update(None, "user_version", before_settings)
        .unwrap();
    drop(conn);
    assert_ready_with_the_fallbacks(&check(repo.root(), &home, &[]));
    assert_eq!(
        schema_version(&database),
        before_settings,
        "not migrated by a lookup"
    );
}

#[test]
fn settings_still_in_the_write_ahead_log_are_never_read_as_older_ones() {
    let repo = repo();
    let home = home("wal");
    save(
        &home,
        repo.root(),
        &ProjectSettings {
            implementer: Some(agent("claude", "sonnet")),
            ..ProjectSettings::default()
        },
    );
    let roots = roots(&home);
    let database = roots.database();

    // Another connection stays open, so the newer save stays in the -wal file.
    let holder = rusqlite::Connection::open(&database).unwrap();
    holder.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    let _: u32 = holder
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    save(
        &home,
        repo.root(),
        &ProjectSettings {
            implementer: Some(agent("bogus", "m1")),
            ..ProjectSettings::default()
        },
    );
    let wal = roots.data.join("orq.db-wal");
    assert!(
        std::fs::metadata(&wal)
            .map(|m| m.len() > 0)
            .unwrap_or(false),
        "the newer save is in the -wal file"
    );

    // A reader that cannot use the shared-memory file cannot see the -wal file either.
    let shm = roots.data.join("orq.db-shm");
    set_mode(&shm, 0o000);
    let output = check(repo.root(), &home, &[]);
    set_mode(&shm, 0o600);
    drop(holder);
    assert_eq!(
        text(&output.stdout),
        "",
        "the older save was read as current"
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "a lookup that cannot see the latest save fails: {}",
        text(&output.stderr)
    );
    assert!(
        text(&output.stderr).contains("project's settings"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn a_checkout_whose_path_is_not_utf8_has_no_project_agents_and_still_runs() {
    use std::os::unix::ffi::OsStrExt;
    let home = home("non-utf8");
    save(
        &home,
        GitFixture::new().root(),
        &ProjectSettings {
            implementer: Some(agent("bogus", "m1")),
            ..ProjectSettings::default()
        },
    );
    let repo = home.join(std::ffi::OsStr::from_bytes(b"repo-\xff"));
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("README.md"), "fixture\n").unwrap();
    git_ok(&repo, &["init", "--quiet"]);
    git_ok(&repo, &["add", "README.md"]);
    git_ok(
        &repo,
        &[
            "-c",
            "user.name=Orq Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "initial",
        ],
    );
    git_ok(
        &repo,
        &["remote", "add", "origin", "git@github.com:o/r.git"],
    );
    write_ledger(&repo, &[LedgerEntry::new("COM-01", "pending")]);

    // No record can name it, so the fallbacks apply.
    assert_ready_with_the_fallbacks(&check(&repo, &home, &[]));
}

/// A home whose machine `config.toml` is `config` instead of [`MACHINE`].
fn home_with(tag: &str, config: &str) -> PathBuf {
    let home = home(tag);
    std::fs::write(home.join("config/orq/config.toml"), config).unwrap();
    home
}

#[test]
fn a_broken_machine_default_stops_only_the_runs_that_would_use_it() {
    let repo = repo();
    let broken =
        "[models.opus]\nharness = \"claude\"\nmodel = \"opus\"\n\n[implementer]\nharness = 1\n";

    let used = check(repo.root(), &home_with("broken-used", broken), &[]);
    assert_eq!(
        used.status.code(),
        Some(EXIT_MODEL_SELECTION),
        "{}",
        text(&used.stderr)
    );
    assert!(
        text(&used.stderr).contains("implementer harness"),
        "a run would fall back to it, so it is reported: {}",
        text(&used.stderr)
    );

    let covered = format!("{broken}\n[roles]\nimplementer = \"opus\"\n");
    assert_ready_with_the_fallbacks(&check(
        repo.root(),
        &home_with("broken-unused", &covered),
        &[],
    ));
}

#[test]
fn a_machine_config_that_is_not_toml_fails_the_run_with_the_reason() {
    let repo = repo();
    let output = check(repo.root(), &home_with("not-toml", "[models.x\n"), &[]);

    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "");
    assert!(!output.stderr.is_empty());
}

fn git_ok(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        text(&output.stderr)
    );
}

fn stub(dir: &Path, name: &str, target: &Path) {
    let path = dir.join(name);
    std::fs::write(
        &path,
        format!("#!/bin/sh\nexec '{}' \"$@\"\n", target.display()),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

#[test]
fn a_run_that_names_no_agents_starts_the_project_s_agents_with_their_effort() {
    use orq_orchestrator::{RoleProfile, RunStore};
    use orq_test_support::{FakeAgent, FakeProvider};
    const PR_URL: &str = "https://github.example/o/r/pull/7";

    let claude = FakeAgent::builder()
        .write_file("claude.txt", "c\n")
        .commit("feat: claude")
        .build();
    let repo = GitFixture::new();
    let remote = repo.add_bare_remote();
    git_ok(repo.root(), &["branch", "-M", "main"]);
    git_ok(repo.root(), &["push", "--quiet", "origin", "main"]);
    git_ok(
        repo.root(),
        &[
            "remote",
            "set-url",
            "origin",
            &format!("forge.example:{}", remote.display()),
        ],
    );
    write_ledger(repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    let home = home("launch");
    let ssh = home.join("ssh");
    std::fs::write(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let provider = FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .reply(&["pr", "create"], &format!("{PR_URL}\n"))
        .reply(
            &["pr", "view"],
            &format!("{{\"number\":7,\"url\":\"{PR_URL}\"}}\n"),
        )
        .build();
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    stub(&bin, "claude", claude.path());
    let mut dirs = vec![bin, provider.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));

    let implementer = ProjectAgent {
        effort: Some("low".into()),
        ..agent("claude", "sonnet")
    };
    let reviewer = ProjectAgent {
        effort: Some("high".into()),
        ..agent("pi", "vendor/project")
    };
    save(
        &home,
        repo.root(),
        &ProjectSettings {
            implementer: Some(implementer),
            reviewer: Some(reviewer),
            ..ProjectSettings::default()
        },
    );

    let out = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["run", "--repo"])
        .arg(repo.root())
        .args([
            "--feature",
            "COM-01",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
        ])
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("ORQ_FORGE", "gh")
        .env("GIT_SSH_COMMAND", &ssh)
        .env("PATH", std::env::join_paths(dirs).unwrap())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );

    let args = claude
        .first_run()
        .expect("the implementer was started")
        .args;
    let after = |flag: &str| {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|at| args.get(at + 1))
            .cloned()
    };
    assert_eq!(
        (after("--model"), after("--effort")),
        (Some("sonnet".into()), Some("low".into())),
        "{args:?}"
    );

    let store = RunStore::new(&home.join("state/orq"));
    let run_id = store.run_ids().unwrap().remove(0);
    let profiles = store.load(&run_id).unwrap().profiles;
    let expected = |harness: &str, model: &str, thinking: &str| RoleProfile {
        harness: harness.into(),
        model: model.into(),
        thinking: Some(thinking.into()),
        thinking_source: None,
        model_source: None,
    };
    // The project's own implementer is the profile the run falls back to.
    let from_profile = Some("profile".to_string());
    assert_eq!(
        profiles["implementer"],
        RoleProfile {
            thinking_source: from_profile.clone(),
            model_source: from_profile,
            ..expected("claude", "sonnet", "low")
        }
    );
    assert_eq!(
        profiles["reviewer"],
        expected("pi", "vendor/project", "high")
    );
}
