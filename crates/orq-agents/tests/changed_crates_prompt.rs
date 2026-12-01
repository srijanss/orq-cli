//! After its last code change, an implement session runs the full test suites of every crate its branch
//! changed, so a crate test that reads the changed source fails in the session and not first in the gate.

use orq_agents::{adapter_for, ChangedCrate, ChangedCrates, ImplementRequest, ModelSpec};

fn spec(harness: &str, model: &str) -> ModelSpec {
    ModelSpec { harness: harness.to_string(), model: model.to_string(), thinking: None }
}

fn request<'a>(implementer: &str, attended: bool, changed_crates: Option<ChangedCrates<'a>>) -> ImplementRequest<'a> {
    ImplementRequest {
        features: &["COM-01"],
        implementer: spec(implementer, "opus"),
        reviewer: spec("pi", "openai/gpt-6-astra"),
        context: None,
        exit_marker: Some("/logs/implement.done"),
        attended,
        unattended: !attended,
        remote_control: None,
        handoff: None,
        continuing: None,
        review_again: None,
        leave_full_suite_to_gate: true,
        allowed_commands: &[],
        declared_files: &[],
        answer: None,
        undeclared_files: &[],
        reopened_findings: &[],
        frontend: false,
        design_in_session: false,
        feature_specs: &[],
        changed_crates,
        refactor_features: &[],
    }
}

fn prompt(request: &ImplementRequest<'_>) -> String {
    adapter_for(&request.implementer.harness).unwrap().implement_argv(request).unwrap().last().unwrap().clone()
}

/// The test time limit the project's .tdd-config.json gives when the tests do not care which.
const LIMIT: u64 = 1800;

fn known(crates: &[ChangedCrate]) -> ChangedCrates<'_> {
    ChangedCrates::Known { crates, time_limit_seconds: LIMIT }
}

fn unknown(base: &str) -> ChangedCrates<'_> {
    ChangedCrates::Unknown { base, time_limit_seconds: LIMIT }
}

/// A crate whose folder under crates/ and package name are the same.
fn named(name: &str) -> ChangedCrate {
    ChangedCrate { folder: name.to_string(), package: name.to_string() }
}

#[test]
fn a_run_that_changed_two_crates_is_told_to_run_both_crates_test_folders_before_finishing() {
    let crates = [named("orq-remote"), named("orq-core")];
    for harness in ["claude", "pi"] {
        for attended in [true, false] {
            let prompt = prompt(&request(harness, attended, Some(known(&crates))));
            assert!(prompt.contains("crates/orq-remote/tests/"), "{harness} attended={attended}: {prompt}");
            assert!(prompt.contains("crates/orq-core/tests/"), "{harness} attended={attended}: {prompt}");
        }
    }
}

/// The cargo adapter maps one path to one test binary and refuses several folders in one scope, so the
/// scope names the crates as packages: that runs each crate's tests folder and its unit tests in one call.
#[test]
fn the_regression_scope_names_the_changed_crates_as_packages_the_cargo_adapter_runs_in_one_call() {
    let crates = [named("orq-remote"), named("orq-core")];
    for harness in ["claude", "pi"] {
        let prompt = prompt(&request(harness, false, Some(known(&crates))));
        assert!(prompt.contains("regressionScope \"-p orq-remote -p orq-core\""), "{harness}: {prompt}");
        assert!(!prompt.contains("crates/orq-remote/tests/ crates/orq-core/tests/"), "{harness}: {prompt}");
    }
}

/// Cargo selects a package by its manifest's name, which need not be its folder's.
#[test]
fn a_crate_whose_package_name_differs_from_its_folder_is_selected_by_its_package_name() {
    let crates = [ChangedCrate { folder: "core".to_string(), package: "project-core".to_string() }];
    for harness in ["claude", "pi"] {
        let prompt = prompt(&request(harness, false, Some(known(&crates))));
        assert!(prompt.contains("crates/core/tests/"), "{harness}: {prompt}");
        assert!(prompt.contains("regressionScope \"-p project-core\""), "{harness}: {prompt}");
        assert!(!prompt.contains("-p core"), "{harness}: {prompt}");
    }
    let base = "0123456789abcdef0123456789abcdef01234567";
    let unknown = prompt(&request("claude", false, Some(unknown(base))));
    assert!(unknown.contains("package name from its Cargo.toml"), "{unknown}");
}

#[test]
fn a_run_whose_changes_touch_no_crate_gets_no_crate_suites_step() {
    for harness in ["claude", "pi"] {
        for attended in [true, false] {
            for changed in [Some(known(&[])), None] {
                let prompt = prompt(&request(harness, attended, changed.clone()));
                assert!(!prompt.contains("Crate suites"), "{harness} attended={attended} {changed:?}: {prompt}");
                assert!(!prompt.contains("regressionScope"), "{harness} attended={attended} {changed:?}: {prompt}");
            }
        }
    }
}

#[test]
fn a_prompt_built_before_any_change_tells_the_session_to_compute_the_changed_crates_from_the_base() {
    let base = "0123456789abcdef0123456789abcdef01234567";
    for harness in ["claude", "pi"] {
        let prompt = prompt(&request(harness, false, Some(unknown(base))));
        assert!(prompt.contains(&format!("git diff --name-only {base}..HEAD")), "{harness}: {prompt}");
        assert!(prompt.contains("crates/<name>/tests/"), "{harness}: {prompt}");
        assert!(prompt.contains("regressionScope"), "{harness}: {prompt}");
    }
}

/// run_tests needs an open TDD feature: after the last one is completed the sweep is refused, so it runs as the
/// regressionScope of the last closing REFACTOR, and a "No active feature" answer is noted, not a problem.
#[test]
fn both_wordings_run_the_sweep_in_the_last_closing_refactor_and_note_a_missing_feature() {
    let crates = [named("orq-remote"), named("orq-core")];
    let base = "0123456789abcdef0123456789abcdef01234567";
    for harness in ["claude", "pi"] {
        for attended in [true, false] {
            for changed in [known(&crates), unknown(base)] {
                let prompt = prompt(&request(harness, attended, Some(changed.clone())));
                let at = |s: &str| assert!(prompt.contains(s), "{harness} attended={attended} {changed:?} lacks {s:?}: {prompt}");
                at("as the regressionScope of the closing base-level REFACTOR of the last feature or review fix you complete");
                at("so the sweep comes after the last code change");
                at("When a review round brings more fixes, the last of those fixes closes with the sweep again.");
                at("If run_tests answers \"No active feature\" when you come to the sweep, do not start a feature to run it and do not report a problem");
                at("write in your notes that the final crate sweep did not run after the last change, and finish normally");
                at("Fix what fails in that run through the TDD cycle as usual before finishing.");
                at("The gate still runs the whole workspace once after review.");
                assert!(!prompt.contains("before you write the finish marker"), "{harness} attended={attended} {changed:?}: {prompt}");
            }
        }
    }
}

/// A crate sweep can outlast run_tests' default adapter timeout, so the session passes the project's test time
/// limit (maxAdapterTimeoutSeconds) on the sweep call, and on a timeout retries once rather than splitting it.
#[test]
fn both_wordings_pass_the_project_s_test_time_limit_as_timeout_seconds_and_retry_a_timeout_once() {
    let crates = [named("orq-remote")];
    let base = "0123456789abcdef0123456789abcdef01234567";
    for limit in [1800, 2400] {
        for harness in ["claude", "pi"] {
            for changed in [ChangedCrates::Known { crates: &crates, time_limit_seconds: limit }, ChangedCrates::Unknown { base, time_limit_seconds: limit }] {
                let prompt = prompt(&request(harness, false, Some(changed.clone())));
                let at = |s: &str| assert!(prompt.contains(s), "{harness} {changed:?} lacks {s:?}: {prompt}");
                at(&format!("pass timeoutSeconds {limit} on that run_tests call"));
                at("the project's test time limit");
                at("If the sweep times out, retry it once with the retryTimeoutSeconds the error gives; do not split the sweep by hand.");
            }
        }
    }
}

#[test]
fn a_crate_name_or_base_that_could_break_the_prompt_is_refused() {
    let adapter = adapter_for("claude").unwrap();
    for bad in ["--evil", "a b", "../x", "x\"y", ""] {
        let crates = [named(bad)];
        assert!(adapter.implement_argv(&request("claude", false, Some(known(&crates)))).is_err(), "crate {bad:?}");
        for crates in [[ChangedCrate { folder: "ok".to_string(), package: bad.to_string() }], [ChangedCrate { folder: bad.to_string(), package: "ok".to_string() }]] {
            assert!(adapter.implement_argv(&request("claude", false, Some(known(&crates)))).is_err(), "crate {crates:?}");
        }
    }
    for bad in ["HEAD~1", "--all", "abc"] {
        assert!(adapter.implement_argv(&request("claude", false, Some(unknown(bad)))).is_err(), "base {bad:?}");
    }
}
