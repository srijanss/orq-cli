//! A ledger entry still marked `quickFix: true` (from before the quick-fix lane was removed) runs as a normal run:
//! the project's full gate, and in a merge-local project it is merged.

use std::path::Path;

use orq_core::project_settings::{Delivery, ProjectSettings, SaveOutcome};
use orq_core::storage::StorageRoots;
use orq_core::store::Store;
use orq_test_support::GitFixture;

/// The orq binary with this test's own orq folders, kept beside its repository.
fn orq(repo: &GitFixture) -> std::process::Command {
    let home = repo.root().with_extension("orq-home");
    let mut command = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"));
    command
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env_remove("TDD_FEATURES_PATH")
        .env_remove("TDD_CONFIG_PATH");
    command
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn executable(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

/// The project's delivery, saved in this machine's orq.db as the web saves it.
fn save_delivery(home: &Path, repo: &Path, delivery: Delivery) {
    let base = home.to_path_buf();
    let roots = StorageRoots::resolve(&|name| match name {
        "XDG_DATA_HOME" => Some(base.join("data").display().to_string()),
        "XDG_CONFIG_HOME" => Some(base.join("config").display().to_string()),
        "XDG_STATE_HOME" => Some(base.join("state").display().to_string()),
        "XDG_CACHE_HOME" => Some(base.join("cache").display().to_string()),
        _ => None,
    })
    .unwrap();
    roots.create_all().unwrap();
    let mut store = Store::open(&roots.database()).unwrap();
    let root = std::fs::canonicalize(repo).unwrap();
    let revision = store.project_settings(&root).unwrap().revision;
    let settings = ProjectSettings {
        delivery,
        ..ProjectSettings::default()
    };
    assert!(matches!(
        store
            .save_project_settings(&root, revision, &settings)
            .unwrap(),
        SaveOutcome::Saved { .. }
    ));
}

#[test]
fn a_feature_marked_quick_fix_runs_the_full_gate_and_is_merged() {
    let repo = GitFixture::new();
    let home = repo.root().with_extension("orq-home");
    std::fs::create_dir_all(home.join("config/orq")).unwrap();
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
    let ssh = home.join("ssh");
    executable(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    );
    let entry = serde_json::json!({"featureName": "fix", "status": "pending", "dependsOn": [], "testFile": "tests/fix_test.rs", "targetFiles": ["src/fix.rs"], "quickFix": true, "description": "Pad the button."});
    std::fs::write(
        repo.root().join(".tdd-features.json"),
        serde_json::json!([entry]).to_string(),
    )
    .unwrap();
    // The full gate and the member gate each say which ran.
    std::fs::create_dir_all(repo.root().join(".orq")).unwrap();
    let gated = home.join("gated");
    std::fs::write(
        repo.root().join(".orq/run.toml"),
        format!(
            "explain_failures = false\ngate = [\"sh\", \"-c\", \"echo full >> '{gated}'\"]\nmember_gate = [\"sh\", \"-c\", \"echo scoped >> '{gated}'\"]\n",
            gated = gated.display()
        ),
    )
    .unwrap();
    save_delivery(&home, repo.root(), Delivery::MergeLocal);
    let main_before = git(repo.root(), &["rev-parse", "main"]);

    let forge = orq_test_support::FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .build();
    let agent = orq_test_support::FakeAgent::builder()
        .write_file("src/fix.rs", "changed\n")
        .commit("fix: pad the button")
        .build();
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for harness in ["claude", "pi"] {
        executable(
            &bin.join(harness),
            &format!("#!/bin/sh\nexec '{}' \"$@\"\n", agent.path().display()),
        );
    }
    let mut dirs = vec![bin, forge.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));

    let out = orq(&repo)
        .args(["run", "--repo"])
        .arg(repo.root())
        .args(["--feature", "fix", "--remote", "origin", "--target", "main"])
        .arg("--no-ci-check")
        .env("ORQ_FORGE", "gh")
        .env("GIT_SSH_COMMAND", &ssh)
        .env("PATH", std::env::join_paths(dirs).unwrap())
        .output()
        .unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let gates = std::fs::read_to_string(&gated).unwrap_or_default();
    assert!(gates.lines().any(|line| line == "full"), "{gates}\n{said}");
    assert!(
        !gates.lines().any(|line| line == "scoped"),
        "{gates}\n{said}"
    );
    assert!(said.contains("state: merged"), "{said}");
    assert_ne!(git(repo.root(), &["rev-parse", "main"]), main_before);
}
