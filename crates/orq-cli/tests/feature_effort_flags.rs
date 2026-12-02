//! `orq feature add/edit --effort <level> --model <model>`: set on the entry, printed, and checked against
//! the project's implementer harness.

use std::path::{Path, PathBuf};
use std::process::Output;

use orq_test_support::GitFixture;

/// A config home whose implementer profile is `profile` (a `[models.impl]` table body).
fn config_home(tag: &str, profile: &str) -> PathBuf {
    let home = orq_test_support::process_temp_dir()
        .join(format!("orq-effort-flags-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("orq")).unwrap();
    std::fs::write(
        home.join("orq/config.toml"),
        format!("[models.impl]\n{profile}\n[roles]\nimplementer = \"impl\"\n"),
    )
    .unwrap();
    home
}

fn claude_home(tag: &str) -> PathBuf {
    config_home(
        tag,
        "harness = \"claude\"\nmodel = \"opus\"\nthinking = \"medium\"\n",
    )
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

#[test]
fn edit_changes_the_effort_and_an_empty_model_clears_it() {
    let repo = GitFixture::new();
    let home = claude_home("edit");
    let added = feature(
        repo.root(),
        &home,
        "add",
        &["--name", "hard", "--effort", "high", "--model", "sonnet"],
    );
    assert!(added.status.success(), "{}", stderr(&added));

    let out = feature(
        repo.root(),
        &home,
        "edit",
        &["--name", "hard", "--effort", "max", "--model", ""],
    );

    assert!(out.status.success(), "{}", stderr(&out));
    let entry = &ledger(repo.root())[0];
    assert_eq!(entry["effort"], "max");
    assert!(entry.get("model").is_none(), "{entry}");
    let printed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(printed["effort"], "max");
    assert!(printed.get("model").is_none(), "{printed}");
}

#[test]
fn with_a_pi_implementer_the_model_must_be_one_pi_lists() {
    let repo = GitFixture::new();
    let home = config_home(
        "pi",
        "harness = \"pi\"\nmodel = \"openai/gpt-5\"\nthinking = \"medium\"\n",
    );
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let pi = bin.join("pi");
    std::fs::write(
        &pi,
        "#!/bin/sh\nprintf 'provider model context\\nopenai gpt-5 400K\\nkimi k2 128K\\n'\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&pi, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let add = |name: &str, args: &[&str]| {
        orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
            .args(["feature", "add", "--repo"])
            .arg(repo.root())
            .args(["--name", name])
            .args(args)
            .env("XDG_CONFIG_HOME", &home)
            .env("PATH", &path)
            .env_remove("HERDR_ACTIVE_PANE_CWD")
            .env_remove("TDD_FEATURES_PATH")
            .output()
            .unwrap()
    };

    let listed = add("a", &["--model", "kimi/k2", "--effort", "minimal"]);
    assert!(listed.status.success(), "{}", stderr(&listed));
    let unlisted = add("b", &["--model", "kimi/k3"]);
    assert!(!unlisted.status.success());
    assert!(
        stderr(&unlisted).contains("pi doesn't list kimi/k3"),
        "{}",
        stderr(&unlisted)
    );
}

#[test]
fn an_effort_or_model_claude_does_not_take_is_refused_at_add_and_edit() {
    let repo = GitFixture::new();
    let home = claude_home("refused");

    let off = feature(
        repo.root(),
        &home,
        "add",
        &["--name", "a", "--effort", "off"],
    );
    assert!(!off.status.success());
    assert!(
        stderr(&off).contains("off is not a thinking level claude takes"),
        "{}",
        stderr(&off)
    );
    let gpt = feature(
        repo.root(),
        &home,
        "add",
        &["--name", "a", "--model", "gpt-5"],
    );
    assert!(!gpt.status.success());
    assert!(
        stderr(&gpt).contains("claude does not offer gpt-5"),
        "{}",
        stderr(&gpt)
    );
    assert!(!repo.root().join(".tdd-features.json").exists());

    let added = feature(
        repo.root(),
        &home,
        "add",
        &["--name", "a", "--model", "claude-opus-5-5"],
    );
    assert!(added.status.success(), "{}", stderr(&added));
    let before = std::fs::read_to_string(repo.root().join(".tdd-features.json")).unwrap();
    let edit = feature(
        repo.root(),
        &home,
        "edit",
        &["--name", "a", "--effort", "minimal"],
    );
    assert!(!edit.status.success());
    assert!(
        stderr(&edit).contains("minimal is not a thinking level claude takes"),
        "{}",
        stderr(&edit)
    );
    assert_eq!(
        std::fs::read_to_string(repo.root().join(".tdd-features.json")).unwrap(),
        before
    );
}
