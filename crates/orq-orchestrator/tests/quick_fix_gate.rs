//! A quick fix's gate runs only the tests for the files it changed, never the full suite: the project's
//! `member_gate` when it sets one, else the tests of the crates (or Django apps) the change is in. What
//! cannot be scoped is left to CI, and the gate says so.

use std::fs;
use std::path::{Path, PathBuf};

use orq_orchestrator::{choose_quick_fix_gate, Gate};

fn worktree(tag: &str) -> PathBuf {
    let dir = orq_test_support::process_temp_dir()
        .join(format!("orq-quick-gate-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn touch(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

fn changed(paths: &[&str]) -> Vec<String> {
    strings(paths)
}

/// A Cargo workspace with the crates `alpha` (in crates/alpha) and `beta-lib` (in crates/beta).
fn workspace(tag: &str) -> PathBuf {
    let dir = worktree(tag);
    touch(
        &dir,
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\"]\n",
    );
    touch(
        &dir,
        "crates/alpha/Cargo.toml",
        "[package]\nname = \"alpha\"\nversion = \"0.1.0\"\n",
    );
    touch(&dir, "crates/alpha/src/lib.rs", "");
    touch(
        &dir,
        "crates/beta/Cargo.toml",
        "[package]\nname = \"beta-lib\"\nversion = \"0.1.0\"\n",
    );
    touch(&dir, "crates/beta/src/lib.rs", "");
    dir
}

#[test]
fn a_quick_fix_in_a_cargo_workspace_runs_only_the_changed_crates_tests() {
    let dir = workspace("crates");
    let gate = choose_quick_fix_gate(
        &dir,
        None,
        false,
        &changed(&["crates/beta/src/lib.rs", "crates/beta/tests/b.rs"]),
        Some(true),
    )
    .unwrap();
    let Gate::Steps { steps, .. } = gate else {
        panic!("a changed crate has tests to run: {gate:?}")
    };
    assert_eq!(
        steps,
        vec![strings(&[
            "cargo",
            "nextest",
            "run",
            "-p",
            "beta-lib",
            "--no-fail-fast",
            "--no-tests=pass"
        ])]
    );

    let gate = choose_quick_fix_gate(
        &dir,
        None,
        false,
        &changed(&["crates/alpha/src/lib.rs", "crates/beta/src/lib.rs"]),
        Some(false),
    )
    .unwrap();
    let Gate::Steps { steps, .. } = gate else {
        panic!("{gate:?}")
    };
    assert_eq!(
        steps,
        vec![strings(&["cargo", "test", "-p", "alpha", "-p", "beta-lib"])]
    );

    // A change in no crate (a README) has no tests to run, and the full suite is left to CI.
    let gate =
        choose_quick_fix_gate(&dir, None, false, &changed(&["README.md"]), Some(true)).unwrap();
    let Gate::Skipped { reason } = gate else {
        panic!("nothing to run: {gate:?}")
    };
    assert!(reason.contains("full suite left to CI"), "{reason}");
}

#[test]
fn a_quick_fix_never_runs_the_projects_full_gate() {
    let dir = workspace("configured");
    let member = strings(&["make", "test-changed"]);

    // The project's member gate is its scoped one: it runs.
    let gate = choose_quick_fix_gate(
        &dir,
        Some(&member),
        true,
        &changed(&["crates/alpha/src/lib.rs"]),
        Some(true),
    )
    .unwrap();
    let Gate::Steps { steps, .. } = gate else {
        panic!("{gate:?}")
    };
    assert_eq!(steps, vec![member.clone()]);

    // A configured gate (say `cargo test --workspace`) is the project's full one: it never runs, but without a
    // member gate the changed crate's own tests still do.
    let gate = choose_quick_fix_gate(
        &dir,
        None,
        true,
        &changed(&["crates/alpha/src/lib.rs"]),
        Some(false),
    )
    .unwrap();
    let Gate::Steps { steps, notes } = gate else {
        panic!("the changed crate's tests run: {gate:?}")
    };
    assert_eq!(steps, vec![strings(&["cargo", "test", "-p", "alpha"])]);
    let notes = notes.join("; ");
    assert!(notes.contains("member_gate"), "{notes}");
    assert!(notes.contains("full suite left to CI"), "{notes}");

    // Only when nothing can be scoped is there no local gate, and it says so.
    let gate =
        choose_quick_fix_gate(&dir, None, true, &changed(&["README.md"]), Some(false)).unwrap();
    let Gate::Skipped { reason } = gate else {
        panic!("the project's full gate must not run: {gate:?}")
    };
    assert!(
        reason.contains("no tests to run for the changed files"),
        "{reason}"
    );
    assert!(reason.contains("member_gate"), "{reason}");
    assert!(reason.contains("full suite left to CI"), "{reason}");
}

/// Each changed package is tested from its own workspace: members of the root workspace in one command from the
/// root, a crate excluded from it or standalone (no root workspace at all) by its own manifest.
#[test]
fn a_crate_outside_the_root_workspace_is_tested_by_its_own_manifest() {
    // Two root members and an excluded crate: one command for the members, one for the excluded crate.
    let dir = workspace("excluded");
    touch(
        &dir,
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\"]\nexclude = [\"vendor/gamma\"]\n",
    );
    touch(
        &dir,
        "vendor/gamma/Cargo.toml",
        "[package]\nname = \"gamma\"\nversion = \"0.1.0\"\n",
    );
    let gate = choose_quick_fix_gate(
        &dir,
        None,
        false,
        &changed(&[
            "vendor/gamma/src/lib.rs",
            "crates/beta/src/lib.rs",
            "crates/alpha/src/lib.rs",
        ]),
        Some(false),
    )
    .unwrap();
    let Gate::Steps { steps, .. } = gate else {
        panic!("{gate:?}")
    };
    assert_eq!(
        steps,
        vec![
            strings(&["cargo", "test", "-p", "alpha", "-p", "beta-lib"]),
            strings(&[
                "cargo",
                "test",
                "--manifest-path",
                "vendor/gamma/Cargo.toml",
                "-p",
                "gamma"
            ]),
        ]
    );

    // A standalone crate nested in a project with no root workspace, under nextest.
    let dir = worktree("standalone");
    touch(
        &dir,
        "tools/helper/Cargo.toml",
        "[package]\nname = \"helper\"\nversion = \"0.1.0\"\n",
    );
    touch(&dir, "tools/helper/src/main.rs", "fn main() {}\n");
    let gate = choose_quick_fix_gate(
        &dir,
        None,
        false,
        &changed(&["tools/helper/src/main.rs"]),
        Some(true),
    )
    .unwrap();
    let Gate::Steps { steps, .. } = gate else {
        panic!("{gate:?}")
    };
    assert_eq!(
        steps,
        vec![strings(&[
            "cargo",
            "nextest",
            "run",
            "--manifest-path",
            "tools/helper/Cargo.toml",
            "-p",
            "helper",
            "--no-fail-fast",
            "--no-tests=pass"
        ])]
    );
}

/// A Django project with pytest set up at its root: the app `shop` keeps a tests package, `orders` a tests.py,
/// and `config` (the settings) none; the project also has root tests.
fn django(tag: &str) -> PathBuf {
    let dir = worktree(tag);
    touch(&dir, "uv.lock", "");
    touch(
        &dir,
        "pyproject.toml",
        "[project]\nname = \"site\"\n\n[tool.pytest.ini_options]\nDJANGO_SETTINGS_MODULE = \"config.settings\"\n",
    );
    touch(&dir, "src/manage.py", "");
    touch(&dir, "src/config/settings.py", "");
    touch(&dir, "src/shop/models.py", "");
    touch(&dir, "src/shop/tests/test_models.py", "");
    touch(&dir, "src/orders/views.py", "");
    touch(&dir, "src/orders/tests.py", "");
    touch(&dir, "tests/test_site.py", "");
    dir
}

/// The pytest commands among `gate`'s steps.
fn pytest_steps(gate: &Gate) -> Vec<Vec<String>> {
    match gate {
        Gate::Steps { steps, .. } => steps
            .iter()
            .filter(|step| step.iter().any(|word| word == "pytest"))
            .cloned()
            .collect(),
        Gate::Skipped { .. } => Vec::new(),
    }
}

/// A change in Django apps with tests runs exactly those apps' pytest targets, with or without a configured full
/// gate; a change that cannot be scoped to apps (settings, root tests), one only to docs, and any change in a
/// Python project that is not Django run no pytest command at all, never the whole suite.
#[test]
fn a_django_quick_fix_runs_only_the_changed_apps_tests() {
    let dir = django("django");
    for gate_configured in [false, true] {
        let gate = choose_quick_fix_gate(
            &dir,
            None,
            gate_configured,
            &changed(&["src/shop/models.py", "src/orders/views.py"]),
            Some(false),
        )
        .unwrap();
        assert_eq!(
            pytest_steps(&gate),
            vec![strings(&[
                "uv",
                "run",
                "pytest",
                "src/orders/tests.py",
                "src/shop"
            ])],
            "configured: {gate_configured}: {gate:?}"
        );
    }

    for paths in [
        &["src/config/settings.py"][..],
        &["tests/test_site.py"][..],
        &["docs/guide.md", "README.md"][..],
    ] {
        let gate = choose_quick_fix_gate(&dir, None, false, &changed(paths), Some(false)).unwrap();
        assert_eq!(
            pytest_steps(&gate),
            Vec::<Vec<String>>::new(),
            "{paths:?}: {gate:?}"
        );
    }

    let plain = worktree("python");
    touch(&plain, "uv.lock", "");
    touch(
        &plain,
        "pyproject.toml",
        "[project]\nname = \"tool\"\n\n[tool.pytest.ini_options]\n",
    );
    touch(&plain, "src/tool/cli.py", "");
    touch(&plain, "tests/test_cli.py", "");
    let gate = choose_quick_fix_gate(
        &plain,
        None,
        false,
        &changed(&["src/tool/cli.py"]),
        Some(false),
    )
    .unwrap();
    assert_eq!(pytest_steps(&gate), Vec::<Vec<String>>::new(), "{gate:?}");
}

#[test]
fn a_node_projects_suite_is_not_run_for_a_quick_fix() {
    let dir = worktree("node");
    touch(
        &dir,
        "package.json",
        r#"{"scripts": {"test": "vitest run"}}"#,
    );
    fs::create_dir_all(dir.join("node_modules")).unwrap();
    let gate =
        choose_quick_fix_gate(&dir, None, false, &changed(&["src/app.ts"]), Some(true)).unwrap();
    let Gate::Skipped { reason } = gate else {
        panic!("the whole Node suite must not run: {gate:?}")
    };
    assert!(reason.contains("full suite left to CI"), "{reason}");
}
