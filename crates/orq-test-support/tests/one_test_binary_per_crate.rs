//! A crate whose integration tests were merged into one test binary stays that way: every `.rs`
//! file directly under its `tests/` is its own test binary, and sccache cannot cache a compile that
//! links one (docs/test-speed.md, section 5). This fails when such a file is not on the crate's
//! list of files that stay separate, each with its reason, so a run cannot add a new binary again.
//!
//! Every crate whose tests were merged is listed here; the member of the test-binary group that
//! merges the next crate adds it.

use std::path::{Path, PathBuf};

/// A crate whose tests are merged, and the files directly under its `tests/` that stay their own
/// binaries, each with the reason.
struct MergedCrate {
    name: &'static str,
    /// The folder under `tests/` whose `main.rs` holds the merged modules.
    binary: &'static str,
    separate: &'static [(&'static str, &'static str)],
}

const MERGED: &[MergedCrate] = &[
    MergedCrate {
        name: "orq-core",
        binary: "core",
        separate: &[(
            "redact_memory.rs",
            "installs a counting #[global_allocator] that would count every test of the merged binary",
        )],
    },
    MergedCrate {
        name: "orq-remote",
        binary: "api",
        separate: &[
            ("project_run_queue.rs", "sets and removes ORQ_TEST_FREE_DISK_BYTES in its own process"),
            ("projects_machine_run_limit.rs", "sets and removes ORQ_TEST_FREE_DISK_BYTES in its own process"),
            ("projects_run_limit.rs", "sets and removes ORQ_TEST_FREE_DISK_BYTES in its own process"),
            ("queue_machine_run_limit.rs", "sets and removes ORQ_TEST_FREE_DISK_BYTES in its own process"),
            // Added after the api merge and not yet modules of tests/api/main.rs: nothing about them
            // needs a binary of their own. Merge them and delete these lines.
            ("ask_orq_action_forms.rs", "not merged yet: added after the api merge"),
            ("ask_orq_explain_run.rs", "not merged yet: added after the api merge"),
            ("ask_orq_permissions.rs", "not merged yet: added after the api merge"),
            ("ask_orq_propose_ledger.rs", "not merged yet: added after the api merge"),
            ("ask_orq_propose_mcp_sync.rs", "not merged yet: added after the api merge"),
            ("ask_orq_propose_worktrees.rs", "not merged yet: added after the api merge"),
            ("ask_orq_proposed_actions.rs", "not merged yet: added after the api merge"),
            ("ask_orq_setup_server_tools.rs", "not merged yet: added after the api merge"),
            ("ask_orq_storage_findings_tools.rs", "not merged yet: added after the api merge"),
            ("ask_orq_todo_tools.rs", "not merged yet: added after the api merge"),
            ("ask_orq_tools.rs", "not merged yet: added after the api merge"),
            ("ask_orq_tools_menu.rs", "not merged yet: added after the api merge"),
            ("review_stale_change.rs", "not merged yet: added after the api merge"),
        ],
    },
    MergedCrate {
        name: "orq-cli",
        binary: "cli",
        separate: &[],
    },
    MergedCrate {
        name: "orq-features",
        binary: "features",
        separate: &[
            ("ledger_location.rs", "sets TDD_FEATURES_PATH in its own process"),
            ("settings_bare_relative_path.rs", "changes the working directory of its own process"),
        ],
    },
    MergedCrate {
        name: "orq-orchestrator",
        binary: "orchestrator",
        separate: &[
            ("discard_branch_inspected_before_removal.rs", "sets PATH in its own process to put a fake git first"),
            ("discard_merge_check_git_fails.rs", "sets PATH in its own process to put a fake git first"),
            ("discard_merge_check_rev_parse_fails.rs", "sets PATH in its own process to put a fake git first"),
            ("discard_status_scans.rs", "sets PATH in its own process to put a fake git first"),
            ("review_escalation_git_calls.rs", "sets PATH in its own process to put a fake git first"),
            ("worktree_cleanup_ls_tree_fails.rs", "sets PATH in its own process to put a fake git first"),
            ("notify.rs", "sets DBUS_SESSION_BUS_ADDRESS and secrets in its own process"),
            ("push_stage.rs", "sets GIT_SSH_COMMAND to a fake ssh in its own process"),
            ("review_request.rs", "sets GH_TOKEN, GITHUB_TOKEN, GH_HOST and a secret in its own process"),
            ("start_limits.rs", "sets and removes ORQ_TEST_FREE_DISK_BYTES in its own process"),
            ("worktree_step_env.rs", "sets CARGO_HOME in its own process"),
        ],
    },
];

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The `.rs` files directly under `tests_dir`, by file name.
fn test_files(tests_dir: &Path) -> Vec<String> {
    let mut files: Vec<String> = std::fs::read_dir(tests_dir)
        .unwrap_or_else(|e| panic!("{}: {e}", tests_dir.display()))
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.path().is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".rs"))
        .collect();
    files.sort();
    files
}

/// What is wrong with `tests_dir` of the crate `krate`: files that would be a binary of their own
/// and are not on the list, and listed files that are gone.
fn problems(krate: &MergedCrate, tests_dir: &Path) -> Vec<String> {
    let files = test_files(tests_dir);
    let mut problems = Vec::new();
    for file in &files {
        if !krate.separate.iter().any(|(name, _)| name == file) {
            problems.push(format!(
                "{}/tests/{file} is a separate test binary. Add the new test as a module of \
                 tests/{}/main.rs (`mod {};`) and move the file into that folder; keep it here only \
                 if it must be alone in its process (it sets an environment variable or installs a \
                 global allocator), and then list it with its reason in \
                 crates/orq-test-support/tests/one_test_binary_per_crate.rs",
                krate.name,
                krate.binary,
                file.trim_end_matches(".rs"),
            ));
        }
    }
    for (name, _) in krate.separate {
        if !files.iter().any(|file| file == name) {
            problems.push(format!(
                "{}/tests/{name} is listed as staying separate but is not there: remove it from the \
                 list in crates/orq-test-support/tests/one_test_binary_per_crate.rs",
                krate.name
            ));
        }
    }
    problems
}

#[test]
fn a_merged_crate_has_no_test_file_of_its_own_beyond_the_listed_ones() {
    let mut problems_found = Vec::new();
    for krate in MERGED {
        let crate_dir = workspace().join("crates").join(krate.name);
        assert!(
            crate_dir
                .join("tests")
                .join(krate.binary)
                .join("main.rs")
                .is_file(),
            "{} has tests/{}/main.rs",
            krate.name,
            krate.binary
        );
        problems_found.extend(problems(krate, &crate_dir.join("tests")));
    }
    assert!(problems_found.is_empty(), "{}", problems_found.join("\n"));
}

#[test]
fn every_file_that_stays_separate_has_a_reason() {
    for krate in MERGED {
        for (name, reason) in krate.separate {
            assert!(
                !reason.trim().is_empty(),
                "{}: {name} has a reason",
                krate.name
            );
        }
    }
}

#[test]
fn a_new_test_file_beside_the_merged_binary_is_reported_with_where_it_belongs() {
    let tests = orq_test_support::process_temp_dir().join("one-binary-guard");
    let _ = std::fs::remove_dir_all(&tests);
    std::fs::create_dir_all(tests.join("core")).unwrap();
    std::fs::write(tests.join("core/main.rs"), "").unwrap();
    std::fs::write(tests.join("redact_memory.rs"), "").unwrap();
    std::fs::write(tests.join("brand_new.rs"), "").unwrap();
    let krate = MergedCrate {
        name: "orq-fixture",
        binary: "core",
        separate: &[("redact_memory.rs", "a reason"), ("gone.rs", "a reason")],
    };

    let found = problems(&krate, &tests);

    assert_eq!(found.len(), 2, "{found:?}");
    assert!(
        found[0].contains("orq-fixture/tests/brand_new.rs"),
        "{}",
        found[0]
    );
    assert!(
        found[0].contains("module of tests/core/main.rs"),
        "{}",
        found[0]
    );
    assert!(found[1].contains("gone.rs is listed"), "{}", found[1]);
}
