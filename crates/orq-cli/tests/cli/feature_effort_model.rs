//! A feature's own `effort` and `model` for the implementer: set with `orq feature add/edit`, checked
//! against the implementer harness, and used by the run unless the run names its own.

use std::path::{Path, PathBuf};
use std::process::Output;

use orq_test_support::GitFixture;

/// A config home whose implementer profile is claude's opus at thinking medium.
fn config_home(tag: &str) -> PathBuf {
    let home = orq_test_support::process_temp_dir()
        .join(format!("orq-effort-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("orq")).unwrap();
    std::fs::write(
        home.join("orq/config.toml"),
        "[models.opus]\nharness = \"claude\"\nmodel = \"opus\"\nthinking = \"medium\"\n\n\
         [models.quick]\nharness = \"claude\"\nmodel = \"haiku\"\nthinking = \"low\"\n\n\
         [roles]\nimplementer = \"opus\"\n",
    )
    .unwrap();
    home
}

fn feature(repo: &Path, home: &Path, verb: &str, args: &[&str]) -> Output {
    orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["feature", verb, "--repo"])
        .arg(repo)
        .args(args)
        .env("XDG_CONFIG_HOME", home)
        .env_remove("HERDR_ACTIVE_PANE_CWD")
        .env_remove("TDD_FEATURES_PATH")
        .output()
        .unwrap()
}

fn ledger(repo: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(repo.join(".tdd-features.json")).unwrap())
        .unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn git(dir: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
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
        String::from_utf8_lossy(&output.stderr)
    );
}

const PR_URL: &str = "https://github.example/o/r/pull/7";

/// A repository with a pushed `main`, a ledger of `entries` (JSON objects) and a gate that passes.
struct RunWorld {
    repo: GitFixture,
    home: PathBuf,
    base: PathBuf,
}

fn run_world(tag: &str, entries: serde_json::Value) -> RunWorld {
    let repo = GitFixture::new();
    let remote = repo.add_bare_remote();
    git(repo.root(), &["branch", "-M", "main"]);
    git(repo.root(), &["push", "--quiet", "origin", "main"]);
    git(
        repo.root(),
        &[
            "remote",
            "set-url",
            "origin",
            &format!("forge.example:{}", remote.display()),
        ],
    );
    let home = config_home(&format!("run-{tag}"));
    let base = home.join("run");
    std::fs::create_dir_all(base.join("state")).unwrap();
    std::fs::create_dir_all(base.join("bin")).unwrap();
    let ssh = base.join("ssh");
    std::fs::write(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::write(
        repo.root().join(".tdd-features.json"),
        format!("{}\n", serde_json::to_string_pretty(&entries).unwrap()),
    )
    .unwrap();
    std::fs::create_dir_all(repo.root().join(".orq")).unwrap();
    std::fs::write(repo.root().join(".orq/run.toml"), "gate = [\"true\"]\n").unwrap();
    RunWorld { repo, home, base }
}

/// Runs `orq run` with `select` (`--feature x` or `--group a,b`) and `extra`, with a `claude` that logs each
/// session's arguments, one line per session, before doing the work.
fn orq_run(w: &RunWorld, select: &[&str], extra: &[&str]) -> (Output, Vec<String>) {
    let mut args = vec!["run", "--repo", w.repo.root().to_str().unwrap()];
    args.extend(select);
    args.extend(["--remote", "origin", "--target", "main", "--no-ci-check"]);
    args.extend(extra);
    orq_args(w, &args)
}

/// Runs `orq` with `args`, with a `claude` that logs each session's arguments, one line per session, before
/// doing the work.
fn orq_args(w: &RunWorld, args: &[&str]) -> (Output, Vec<String>) {
    let agent = orq_test_support::FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let provider = orq_test_support::FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .reply(&["pr", "create"], &format!("{PR_URL}\n"))
        .reply(
            &["pr", "view"],
            &format!("{{\"number\":7,\"url\":\"{PR_URL}\"}}\n"),
        )
        .build();
    let log = w.base.join("sessions.log");
    let _ = std::fs::remove_file(&log);
    let claude = w.base.join("bin/claude");
    std::fs::write(
        &claude,
        format!(
            "#!/bin/sh\necho \"$*\" | tr '\\n' ' ' >> '{}'\necho >> '{}'\nexec '{}' \"$@\"\n",
            log.display(),
            log.display(),
            agent.path().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&claude, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut dirs = vec![w.base.join("bin"), provider.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let out = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(args)
        .env("XDG_CONFIG_HOME", &w.home)
        .env("XDG_STATE_HOME", w.base.join("state"))
        .env("ORQ_FORGE", "gh")
        .env("GIT_SSH_COMMAND", w.base.join("ssh"))
        .env("PATH", std::env::join_paths(dirs).unwrap())
        .env_remove("HERDR_ACTIVE_PANE_CWD")
        .env_remove("ORQ_MODEL")
        .env_remove("TDD_FEATURES_PATH")
        .output()
        .unwrap();
    let sessions = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    (out, sessions)
}

/// The value given after `flag` in a session's arguments.
fn arg_after<'a>(session: &'a str, flag: &str) -> Option<&'a str> {
    let mut words = session.split_whitespace();
    words.find(|word| *word == flag)?;
    words.next()
}

#[test]
fn the_implementer_session_takes_the_feature_effort_and_without_one_the_profile_level() {
    let w = run_world(
        "effort",
        serde_json::json!([
            {"featureName": "hard", "dependsOn": [], "status": "pending", "effort": "high"},
            {"featureName": "plain", "dependsOn": [], "status": "pending"}
        ]),
    );

    let (out, sessions) = orq_run(&w, &["--feature", "hard"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        arg_after(&sessions[0], "--effort"),
        Some("high"),
        "{sessions:?}"
    );

    let (out, sessions) = orq_run(&w, &["--feature", "plain"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        arg_after(&sessions[0], "--effort"),
        Some("medium"),
        "{sessions:?}"
    );
}

#[test]
fn the_feature_model_is_used_and_a_run_flag_beats_the_feature_fields() {
    let hard = |name: &str| serde_json::json!({"featureName": name, "dependsOn": [], "status": "pending", "effort": "high", "model": "sonnet"});
    let w = run_world(
        "flag",
        serde_json::json!([
            hard("by-model-flag"),
            hard("by-profile-flag"),
            hard("by-feature")
        ]),
    );

    let (out, sessions) = orq_run(
        &w,
        &["--feature", "by-model-flag"],
        &["--model", "claude-flagged"],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        arg_after(&sessions[0], "--model"),
        Some("claude-flagged"),
        "{sessions:?}"
    );
    assert_eq!(
        arg_after(&sessions[0], "--effort"),
        Some("high"),
        "{sessions:?}"
    );

    let (out, sessions) = orq_run(
        &w,
        &["--feature", "by-profile-flag"],
        &["--implementer", "quick"],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        arg_after(&sessions[0], "--model"),
        Some("haiku"),
        "{sessions:?}"
    );
    assert_eq!(
        arg_after(&sessions[0], "--effort"),
        Some("low"),
        "{sessions:?}"
    );

    let (out, sessions) = orq_run(&w, &["--feature", "by-feature"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        arg_after(&sessions[0], "--model"),
        Some("sonnet"),
        "{sessions:?}"
    );
    assert_eq!(
        arg_after(&sessions[0], "--effort"),
        Some("high"),
        "{sessions:?}"
    );
}

#[test]
fn a_group_takes_its_highest_effort_and_refuses_members_naming_different_models() {
    let w = run_world(
        "group",
        serde_json::json!([
            {"featureName": "high", "dependsOn": [], "status": "pending", "effort": "high"},
            {"featureName": "medium", "dependsOn": [], "status": "pending", "effort": "medium"},
            {"featureName": "on-sonnet", "dependsOn": [], "status": "pending", "model": "sonnet"},
            {"featureName": "on-haiku", "dependsOn": [], "status": "pending", "model": "haiku"}
        ]),
    );

    // Each member has a session of its own; the fake agent's second one has nothing left to commit, so
    // only the first session is looked at, not how the run ends.
    let (out, sessions) = orq_run(&w, &["--group", "medium,high"], &[]);
    assert!(!sessions.is_empty(), "{}", stderr(&out));
    assert_eq!(
        arg_after(&sessions[0], "--effort"),
        Some("high"),
        "{sessions:?}"
    );

    let (out, sessions) = orq_run(&w, &["--group", "on-sonnet,on-haiku"], &[]);
    assert_ne!(out.status.code(), Some(0));
    let message = stderr(&out);
    assert!(
        message.contains("sonnet") && message.contains("haiku"),
        "{message}"
    );
    assert!(sessions.is_empty(), "no session started: {sessions:?}");
}

#[test]
fn members_naming_different_models_run_when_the_run_names_its_own() {
    let w = run_world(
        "overridden",
        serde_json::json!([
            {"featureName": "on-sonnet", "dependsOn": [], "status": "pending", "model": "sonnet"},
            {"featureName": "on-haiku", "dependsOn": [], "status": "pending", "model": "haiku"}
        ]),
    );

    // Only the first session is looked at, as for any group here.
    let (out, sessions) = orq_run(
        &w,
        &["--group", "on-sonnet,on-haiku"],
        &["--model", "claude-flagged"],
    );
    assert!(!sessions.is_empty(), "{}", stderr(&out));
    assert_eq!(
        arg_after(&sessions[0], "--model"),
        Some("claude-flagged"),
        "{sessions:?}"
    );
}

#[test]
fn members_naming_different_models_run_when_the_run_names_its_implementer_profile() {
    let w = run_world(
        "overridden-profile",
        serde_json::json!([
            {"featureName": "on-sonnet", "dependsOn": [], "status": "pending", "model": "sonnet"},
            {"featureName": "on-haiku", "dependsOn": [], "status": "pending", "model": "haiku"}
        ]),
    );

    // Only the first session is looked at, as for any group here.
    let (out, sessions) = orq_run(
        &w,
        &["--group", "on-sonnet,on-haiku"],
        &["--implementer", "opus"],
    );
    assert!(!sessions.is_empty(), "{}", stderr(&out));
    assert_eq!(
        arg_after(&sessions[0], "--model"),
        Some("opus"),
        "{sessions:?}"
    );
}

#[test]
fn members_naming_different_models_run_when_the_run_settings_name_a_model() {
    let w = run_world(
        "overridden-settings",
        serde_json::json!([
            {"featureName": "on-sonnet", "dependsOn": [], "status": "pending", "model": "sonnet"},
            {"featureName": "on-haiku", "dependsOn": [], "status": "pending", "model": "haiku"}
        ]),
    );
    std::fs::write(
        w.repo.root().join(".orq/run.toml"),
        "gate = [\"true\"]\nmodel = \"claude-configured\"\n",
    )
    .unwrap();

    // Only the first session is looked at, as for any group here.
    let (out, sessions) = orq_run(&w, &["--group", "on-sonnet,on-haiku"], &[]);
    assert!(!sessions.is_empty(), "{}", stderr(&out));
    assert_eq!(
        arg_after(&sessions[0], "--model"),
        Some("claude-configured"),
        "{sessions:?}"
    );
}

#[test]
fn a_resume_restores_the_stored_implementer_whatever_the_ledger_now_asks() {
    let w = run_world(
        "resumed",
        serde_json::json!([
            {"featureName": "on-sonnet", "dependsOn": [], "status": "pending", "model": "sonnet"},
            {"featureName": "on-haiku", "dependsOn": [], "status": "pending", "model": "haiku"}
        ]),
    );
    std::fs::write(w.repo.root().join(".orq/run.toml"), "gate = [\"false\"]\n").unwrap();
    let (out, _) = orq_run(
        &w,
        &["--group", "on-sonnet,on-haiku"],
        &["--model", "claude-flagged"],
    );
    // The fake agent does not complete the feature its member session is for, so the run fails, and can be resumed.
    assert_ne!(out.status.code(), Some(0), "{}", stderr(&out));
    let run_id = std::fs::read_dir(w.base.join("state/orq/runs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .to_string_lossy()
        .into_owned();

    // The ledger now has members naming different models, and an effort the harness does not take.
    let path = w.repo.root().join(".tdd-features.json");
    let mut entries: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    entries[0]["effort"] = "minimal".into();
    entries[1]["model"] = "gpt-6".into();
    std::fs::write(&path, serde_json::to_string_pretty(&entries).unwrap()).unwrap();
    std::fs::write(w.repo.root().join(".orq/run.toml"), "gate = [\"true\"]\n").unwrap();

    let (out, sessions) = orq_args(
        &w,
        &[
            "run",
            "resume",
            &run_id,
            "--yes",
            "--no-ci-check",
            "--repo",
            w.repo.root().to_str().unwrap(),
        ],
    );
    // The resumed run starts, and fails in its session as the first did, rather than being refused for what
    // the ledger now names.
    let message = stderr(&out);
    for refusal in ["different implementer models", "minimal is not", "gpt-6"] {
        assert!(!message.contains(refusal), "{message}");
    }
    assert!(message.contains("implement session"), "{message}");

    // The implementer session the resume launched takes the stored model and effort, not the ledger's.
    assert!(!sessions.is_empty(), "{message}");
    assert_eq!(
        arg_after(&sessions[0], "--model"),
        Some("claude-flagged"),
        "{sessions:?}"
    );
    assert_eq!(
        arg_after(&sessions[0], "--effort"),
        Some("medium"),
        "{sessions:?}"
    );

    let profiles = implementer_profiles(&w);
    assert_eq!(
        profiles.len(),
        2,
        "the resumed run was recorded: {profiles:?}"
    );
    for profile in &profiles {
        assert_eq!(profile["model"], "claude-flagged", "{profiles:?}");
        assert_eq!(profile["model_source"], "flag", "{profiles:?}");
        assert_eq!(profile["thinking"], "medium", "{profiles:?}");
        assert_eq!(profile["thinking_source"], "profile", "{profiles:?}");
    }
}

#[test]
fn a_feature_effort_or_model_the_run_s_harness_does_not_take_is_refused_at_start() {
    // Written into the ledger by hand, or saved for another harness before the settings changed.
    let w = run_world(
        "unchecked",
        serde_json::json!([
            {"featureName": "too-little", "dependsOn": [], "status": "pending", "effort": "minimal"},
            {"featureName": "medium", "dependsOn": [], "status": "pending", "effort": "medium"},
            {"featureName": "elsewhere", "dependsOn": [], "status": "pending", "model": "gpt-6"},
            {"featureName": "blank", "dependsOn": [], "status": "pending", "effort": "", "model": ""}
        ]),
    );

    for (select, refused) in [
        ("too-little", "minimal is not a thinking level claude takes"),
        ("elsewhere", "claude does not offer gpt-6"),
    ] {
        let (out, sessions) = orq_run(&w, &["--feature", select], &[]);
        assert_ne!(out.status.code(), Some(0));
        let message = stderr(&out);
        assert!(
            message.contains(select) && message.contains(refused),
            "{message}"
        );
        assert!(sessions.is_empty(), "no session started: {sessions:?}");
    }

    // A group's valid effort does not hide another member's invalid one.
    let (out, sessions) = orq_run(&w, &["--group", "medium,too-little"], &[]);
    assert_ne!(out.status.code(), Some(0));
    assert!(stderr(&out).contains("minimal"), "{}", stderr(&out));
    assert!(sessions.is_empty(), "no session started: {sessions:?}");

    // A model the run names replaces the feature's, which is not checked then; empty fields are no choice.
    let (out, sessions) = orq_run(
        &w,
        &["--feature", "elsewhere"],
        &["--model", "claude-flagged"],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        arg_after(&sessions[0], "--model"),
        Some("claude-flagged"),
        "{sessions:?}"
    );
    let (out, sessions) = orq_run(&w, &["--feature", "blank"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        arg_after(&sessions[0], "--effort"),
        Some("medium"),
        "{sessions:?}"
    );
    assert_eq!(
        arg_after(&sessions[0], "--model"),
        Some("opus"),
        "{sessions:?}"
    );
}

/// The implementer profile of every `run.json` under the world's state, in no order.
fn implementer_profiles(w: &RunWorld) -> Vec<serde_json::Value> {
    fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.file_name().is_some_and(|name| name == "run.json") {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    walk(&w.base.join("state"), &mut found);
    found
        .iter()
        .map(|path| {
            let record: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
            record["profiles"]["implementer"].clone()
        })
        .collect()
}

#[test]
fn run_json_records_where_the_effort_and_model_came_from() {
    let w = run_world(
        "source",
        serde_json::json!([
            {"featureName": "hard", "dependsOn": [], "status": "pending", "effort": "high", "model": "sonnet"}
        ]),
    );

    let (out, _) = orq_run(&w, &["--feature", "hard"], &["--model", "claude-flagged"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    let profiles = implementer_profiles(&w);
    assert_eq!(profiles.len(), 1, "{profiles:?}");
    let profile = &profiles[0];
    assert_eq!(profile["thinking"], "high");
    assert_eq!(profile["thinking_source"], "feature");
    assert_eq!(profile["model"], "claude-flagged");
    assert_eq!(profile["model_source"], "flag");
}

#[test]
fn add_writes_the_effort_and_model_given() {
    let repo = GitFixture::new();
    let home = config_home("add");

    let out = feature(
        repo.root(),
        &home,
        "add",
        &["--name", "hard", "--effort", "high", "--model", "sonnet"],
    );

    assert!(out.status.success(), "{}", stderr(&out));
    let entry = &ledger(repo.root())[0];
    assert_eq!(entry["effort"], "high");
    assert_eq!(entry["model"], "sonnet");
    let printed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(printed["effort"], "high");
    assert_eq!(printed["model"], "sonnet");
}

/// What a fake `pi --list-models` prints: a header row, then one row per model.
const PI_LISTING: &str = "provider model context\\nopenai gpt-5 400K\\nkimi k2 128K\\n";

/// Makes the world's implementer a pi profile and puts a `pi` in the runs' path: its listing does `listing`
/// (a `sh` snippet that ends the script), and any session it is asked for is the world's fake agent. It
/// records each listing it is asked for in `pi-listed`.
fn pi_implementer(w: &RunWorld, listing: &str) {
    std::fs::write(
        w.home.join("orq/config.toml"),
        "[models.pi-impl]\nharness = \"pi\"\nmodel = \"openai/gpt-5\"\nthinking = \"medium\"\n\n\
         [roles]\nimplementer = \"pi-impl\"\n",
    )
    .unwrap();
    let pi = w.base.join("bin/pi");
    std::fs::write(
        &pi,
        format!(
            "#!/bin/sh\nif [ \"$1\" = --list-models ]; then\necho asked >> '{}'\n{listing}\nfi\n\
             exec '{}' \"$@\"\n",
            w.base.join("pi-listed").display(),
            w.base.join("bin/claude").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&pi, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

fn pi_listing_asked(w: &RunWorld) -> bool {
    w.base.join("pi-listed").exists()
}

#[test]
fn with_a_pi_implementer_a_listed_feature_model_runs_and_an_unlisted_one_is_refused_before_any_session(
) {
    let w = run_world(
        "pi-listed",
        serde_json::json!([
            {"featureName": "listed", "dependsOn": [], "status": "pending", "model": "kimi/k2", "effort": "minimal"},
            {"featureName": "unlisted", "dependsOn": [], "status": "pending", "model": "kimi/k3"}
        ]),
    );
    pi_implementer(&w, &format!("printf '{PI_LISTING}'\nexit 0"));

    let (out, sessions) = orq_run(&w, &["--feature", "unlisted"], &[]);
    assert_ne!(out.status.code(), Some(0));
    let message = stderr(&out);
    assert!(
        message.contains("unlisted") && message.contains("pi doesn't list kimi/k3"),
        "{message}"
    );
    assert!(sessions.is_empty(), "no session started: {sessions:?}");
    assert!(pi_listing_asked(&w), "pi was asked for its models");

    let (out, sessions) = orq_run(&w, &["--feature", "listed"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(!sessions.is_empty(), "{}", stderr(&out));
    assert_eq!(
        arg_after(&sessions[0], "--model"),
        Some("kimi/k2"),
        "{sessions:?}"
    );
    assert_eq!(
        arg_after(&sessions[0], "--thinking"),
        Some("minimal"),
        "{sessions:?}"
    );
}

#[test]
fn with_a_pi_implementer_a_run_is_refused_before_any_session_when_pi_cannot_list_its_models() {
    let name = "feature_effort_model::with_a_pi_implementer_a_run_is_refused_before_any_session_when_pi_cannot_list_its_models";
    // The `pi` that hangs is waited for this long instead of the real limit.
    let soon = [("ORQ_TEST_PI_LISTING_MS", "1500".as_ref())];
    if orq_test_support::in_own_process_with_env(name, &soon) {
        return;
    }
    // pi failing, pi taking longer than the listing may, and pi listing nothing at all.
    for (tag, listing, expected) in [
        (
            "fails",
            "echo broken >&2\nexit 1",
            "pi's models could not be listed",
        ),
        ("hangs", "exec sleep 30", "pi's models could not be listed"),
        ("empty", "exit 0", "pi doesn't list openai/gpt-5"),
    ] {
        let w = run_world(
            &format!("pi-{tag}"),
            serde_json::json!([
                {"featureName": "named", "dependsOn": [], "status": "pending", "model": "openai/gpt-5"}
            ]),
        );
        pi_implementer(&w, listing);

        let begun = std::time::Instant::now();
        let (out, sessions) = orq_run(&w, &["--feature", "named"], &[]);

        assert_ne!(out.status.code(), Some(0), "{tag}");
        let message = stderr(&out);
        assert!(
            message.contains("named") && message.contains(expected),
            "{tag}: {message}"
        );
        assert!(
            sessions.is_empty(),
            "{tag}: no session started: {sessions:?}"
        );
        assert!(pi_listing_asked(&w), "{tag}: pi was asked for its models");
        assert!(
            begun.elapsed() < std::time::Duration::from_secs(25),
            "{tag}: refused after {:?}",
            begun.elapsed()
        );
    }
}

#[test]
fn with_a_pi_implementer_a_model_the_run_names_replaces_the_feature_model_without_listing() {
    let w = run_world(
        "pi-run-model",
        serde_json::json!([
            {"featureName": "first", "dependsOn": [], "status": "pending", "model": "kimi/k3"},
            {"featureName": "second", "dependsOn": [], "status": "pending", "model": "kimi/k3"}
        ]),
    );
    // Listing would fail, and refuse the features' model if it did not.
    pi_implementer(&w, "echo broken >&2\nexit 1");

    let (out, sessions) = orq_run(&w, &["--feature", "first"], &["--model", "run/named"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(!sessions.is_empty(), "{}", stderr(&out));
    assert_eq!(
        arg_after(&sessions[0], "--model"),
        Some("run/named"),
        "{sessions:?}"
    );
    assert!(!pi_listing_asked(&w), "pi was asked for its models");

    // The run settings name a model too.
    std::fs::write(
        w.repo.root().join(".orq/run.toml"),
        "gate = [\"true\"]\nmodel = \"settings/named\"\n",
    )
    .unwrap();
    let (out, sessions) = orq_run(&w, &["--feature", "second"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(!sessions.is_empty(), "{}", stderr(&out));
    assert_eq!(
        arg_after(&sessions[0], "--model"),
        Some("settings/named"),
        "{sessions:?}"
    );
    assert!(!pi_listing_asked(&w), "pi was asked for its models");
}

#[test]
fn with_a_pi_implementer_a_feature_effort_alone_does_not_ask_pi_for_its_models_at_run_start() {
    let w = run_world(
        "pi-effort",
        serde_json::json!([
            {"featureName": "hard", "dependsOn": [], "status": "pending", "effort": "high"}
        ]),
    );
    pi_implementer(&w, "exit 1");

    let (out, sessions) = orq_run(&w, &["--feature", "hard"], &[]);

    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(!sessions.is_empty(), "{}", stderr(&out));
    assert_eq!(
        arg_after(&sessions[0], "--thinking"),
        Some("high"),
        "{sessions:?}"
    );
    assert!(!pi_listing_asked(&w), "pi was asked for its models");
}
