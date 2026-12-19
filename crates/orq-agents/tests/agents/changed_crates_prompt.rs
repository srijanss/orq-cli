//! When orq's gate does not run the full suite after it (full_suite_in_session, or no gate), an implement session
//! runs the full test suites of every crate its branch changed once its review loop has ended, so a crate test that
//! reads the changed source fails in the session. When the gate runs the full suite, the session runs no crate sweep
//! and only closes its cycles narrowly: the gate catches what a sweep would, and a gate-fix session repairs it.

use orq_agents::{adapter_for, ChangedCrate, ChangedCrates, ImplementRequest, ModelSpec};

fn spec(harness: &str, model: &str) -> ModelSpec {
    ModelSpec {
        harness: harness.to_string(),
        model: model.to_string(),
        thinking: None,
    }
}

fn request<'a>(
    implementer: &str,
    attended: bool,
    changed_crates: Option<ChangedCrates<'a>>,
) -> ImplementRequest<'a> {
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
        // The sweep is asked for only when the gate does not run the full suite (full_suite_in_session).
        leave_full_suite_to_gate: false,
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
        chore_features: &[],
        quick_fix: false,
    }
}

fn prompt(request: &ImplementRequest<'_>) -> String {
    adapter_for(&request.implementer.harness)
        .unwrap()
        .implement_argv(request)
        .unwrap()
        .last()
        .unwrap()
        .clone()
}

/// The test time limit the project's .tdd-config.json gives when the tests do not care which.
const LIMIT: u64 = 1800;

fn known(crates: &[ChangedCrate]) -> ChangedCrates<'_> {
    ChangedCrates::Known {
        crates,
        time_limit_seconds: LIMIT,
    }
}

fn unknown(base: &str) -> ChangedCrates<'_> {
    ChangedCrates::Unknown {
        base,
        time_limit_seconds: LIMIT,
    }
}

/// A crate whose folder under crates/ and package name are the same.
fn named(name: &str) -> ChangedCrate {
    ChangedCrate {
        folder: name.to_string(),
        package: name.to_string(),
    }
}

#[test]
fn a_run_that_changed_two_crates_is_told_to_run_both_crates_test_folders_before_finishing() {
    let crates = [named("orq-remote"), named("orq-core")];
    for harness in ["claude", "pi"] {
        for attended in [true, false] {
            let prompt = prompt(&request(harness, attended, Some(known(&crates))));
            assert!(
                prompt.contains("crates/orq-remote/tests/"),
                "{harness} attended={attended}: {prompt}"
            );
            assert!(
                prompt.contains("crates/orq-core/tests/"),
                "{harness} attended={attended}: {prompt}"
            );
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
        assert!(
            prompt.contains("regressionScope \"-p orq-remote -p orq-core\""),
            "{harness}: {prompt}"
        );
        assert!(
            !prompt.contains("crates/orq-remote/tests/ crates/orq-core/tests/"),
            "{harness}: {prompt}"
        );
    }
}

/// Cargo selects a package by its manifest's name, which need not be its folder's.
#[test]
fn a_crate_whose_package_name_differs_from_its_folder_is_selected_by_its_package_name() {
    let crates = [ChangedCrate {
        folder: "core".to_string(),
        package: "project-core".to_string(),
    }];
    for harness in ["claude", "pi"] {
        let prompt = prompt(&request(harness, false, Some(known(&crates))));
        assert!(prompt.contains("crates/core/tests/"), "{harness}: {prompt}");
        assert!(
            prompt.contains("regressionScope \"-p project-core\""),
            "{harness}: {prompt}"
        );
        assert!(!prompt.contains("-p core"), "{harness}: {prompt}");
    }
    let base = "0123456789abcdef0123456789abcdef01234567";
    let unknown = prompt(&request("claude", false, Some(unknown(base))));
    assert!(
        unknown.contains("package name from its Cargo.toml"),
        "{unknown}"
    );
}

#[test]
fn a_run_whose_changes_touch_no_crate_gets_no_crate_suites_step() {
    for harness in ["claude", "pi"] {
        for attended in [true, false] {
            for changed in [Some(known(&[])), None] {
                let prompt = prompt(&request(harness, attended, changed.clone()));
                assert!(
                    !prompt.contains("Crate suites"),
                    "{harness} attended={attended} {changed:?}: {prompt}"
                );
                assert!(
                    !prompt.contains("regressionScope"),
                    "{harness} attended={attended} {changed:?}: {prompt}"
                );
            }
        }
    }
}

#[test]
fn a_prompt_built_before_any_change_tells_the_session_to_compute_the_changed_crates_from_the_base()
{
    let base = "0123456789abcdef0123456789abcdef01234567";
    for harness in ["claude", "pi"] {
        let prompt = prompt(&request(harness, false, Some(unknown(base))));
        assert!(
            prompt.contains(&format!("git diff --name-only {base}..HEAD")),
            "{harness}: {prompt}"
        );
        assert!(
            prompt.contains("crates/<name>/tests/"),
            "{harness}: {prompt}"
        );
        assert!(prompt.contains("regressionScope"), "{harness}: {prompt}");
    }
}

/// An outside-in-tdd older than 0.8.0 runs no check with no feature open, and once the last feature is complete
/// no closing REFACTOR is left to sweep on: so the session tells which it has before its first feature and, with
/// an old one, sweeps on the last closing REFACTOR from the start. A refusal it did not expect is noted, not a problem.
#[test]
fn both_wordings_decide_the_fallback_before_the_first_feature_and_only_note_a_refusal_found_too_late(
) {
    let crates = [named("orq-remote"), named("orq-core")];
    let base = "0123456789abcdef0123456789abcdef01234567";
    for harness in ["claude", "pi"] {
        for attended in [true, false] {
            for changed in [known(&crates), unknown(base)] {
                let prompt = prompt(&request(harness, attended, Some(changed.clone())));
                let at = |s: &str| {
                    assert!(
                        prompt.contains(s),
                        "{harness} attended={attended} {changed:?} lacks {s:?}: {prompt}"
                    )
                };
                let decide = "Before you start the first feature, read run_tests' own description: it says whether it runs a check with no active feature.";
                at(decide);
                at("If it does not (an outside-in-tdd older than 0.8.0), take the fallback from the start: run the sweep as the regressionScope of the closing base-level REFACTOR of the last feature or review fix you complete, so it comes after the last code change, and run no check after the review loop.");
                at("If run_tests refuses the check anyway (\"No active feature\") once every feature is complete, do not start a feature to run it and do not report a problem");
                at("write in your notes that the final crate sweep did not run after the last change, and finish normally");
                at("The gate still runs the whole workspace once after review.");
                let once = prompt
                    .find("Run the full crate sweep once")
                    .expect("the once-after-review sweep");
                assert!(prompt.find(decide).unwrap() < once, "{harness} attended={attended} {changed:?} decides the fallback after the sweep: {prompt}");
                assert!(
                    !prompt.contains("If it does not, or run_tests refuses the check"),
                    "{harness} attended={attended} {changed:?}: {prompt}"
                );
                assert!(
                    !prompt.contains("before you write the finish marker"),
                    "{harness} attended={attended} {changed:?}: {prompt}"
                );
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
            for changed in [
                ChangedCrates::Known {
                    crates: &crates,
                    time_limit_seconds: limit,
                },
                ChangedCrates::Unknown {
                    base,
                    time_limit_seconds: limit,
                },
            ] {
                let prompt = prompt(&request(harness, false, Some(changed.clone())));
                let at = |s: &str| {
                    assert!(
                        prompt.contains(s),
                        "{harness} {changed:?} lacks {s:?}: {prompt}"
                    )
                };
                at(&format!(
                    "pass timeoutSeconds {limit} on that run_tests call"
                ));
                at("the project's test time limit");
                at("If the sweep times out, retry it once with the retryTimeoutSeconds the error gives; do not split the sweep by hand.");
            }
        }
    }
}

/// Every changed crate's suites, run on each review round's last fix, repeat what the next round's sweep runs
/// again: cycles close on the tests of what they changed, and the whole sweep runs once, as a check after review.
#[test]
fn both_wordings_close_cycles_narrowly_and_run_the_sweep_once_as_a_check_after_the_review_loop() {
    let crates = [named("orq-remote")];
    let base = "0123456789abcdef0123456789abcdef01234567";
    for harness in ["claude", "pi"] {
        for attended in [true, false] {
            for changed in [known(&crates), unknown(base)] {
                let prompt = prompt(&request(harness, attended, Some(changed.clone())));
                let at = |s: &str| {
                    assert!(
                        prompt.contains(s),
                        "{harness} attended={attended} {changed:?} lacks {s:?}: {prompt}"
                    )
                };
                at("While features and review fixes are open, close each cycle's base-level REFACTOR with a narrow regressionScope");
                at("the `--test <name>` selectors of the crate's tests the change touched or named, not whole crates");
                at("regressionScope \"-p orq-agents --test agents changed_crates_prompt::\"");
                at("crates/orq-agents/tests/agents/changed_crates_prompt.rs");
                at("name a module with a filter after it, `--test <name> <module>::`");
                at("Run the full crate sweep once, after the review loop has ended done: call run_tests with no feature open");
                at("which runs it as a check (mode \"check\", outside-in-tdd 0.8.0 or later)");
                at(&format!(
                    "pass timeoutSeconds {LIMIT} on that run_tests call"
                ));
            }
        }
    }
}

/// A failing sweep comes after the review loop, so its fixes are fixed, rerun narrowly and reviewed on their own.
#[test]
fn both_wordings_say_how_a_failing_sweep_is_fixed_rerun_and_its_non_test_fixes_reviewed() {
    let crates = [named("orq-remote")];
    let base = "0123456789abcdef0123456789abcdef01234567";
    for harness in ["claude", "pi"] {
        for attended in [true, false] {
            for changed in [known(&crates), unknown(base)] {
                let prompt = prompt(&request(harness, attended, Some(changed.clone())));
                let at = |s: &str| {
                    assert!(
                        prompt.contains(s),
                        "{harness} attended={attended} {changed:?} lacks {s:?}: {prompt}"
                    )
                };
                at("If the sweep fails, fix each failure through the TDD cycle as usual");
                at("then rerun only the failing tests' binaries in check mode");
                at("If a fix changed non-test code, start one review round of just those fix commits");
                at("it does not count toward the two-round limit");
                at("medium and low ones become review-followup-* drafts");
                at("a high, critical or security one stops the run, as at the round limit");
            }
        }
    }
}

/// `--test` selects only a crate's integration-test binaries: a unit test or doctest the change covers, or one the
/// sweep failed in, is selected by `--lib`, `--bin <name>` or `--doc`, and cargo's failure names the selector to rerun.
#[test]
fn both_wordings_select_unit_tests_and_doctests_too_not_only_integration_tests() {
    let crates = [named("orq-remote")];
    let base = "0123456789abcdef0123456789abcdef01234567";
    for harness in ["claude", "pi"] {
        for attended in [true, false] {
            for changed in [known(&crates), unknown(base)] {
                let prompt = prompt(&request(harness, attended, Some(changed.clone())));
                let at = |s: &str| {
                    assert!(
                        prompt.contains(s),
                        "{harness} attended={attended} {changed:?} lacks {s:?}: {prompt}"
                    )
                };
                at("`--test <name>` for an integration-test file, `--lib` for the crate's unit tests, `--bin <name>` for a binary's, `--doc` for its doctests");
                at("rerun only the failing tests' binaries in check mode, each by the selector cargo's failure names (\"to rerun pass `-p <package> --lib`\")");
            }
        }
    }
}

/// The sweep runs once, so no wording asks for one on each review round's last fix, and the notes say how it went.
#[test]
fn both_wordings_report_the_final_sweep_in_the_notes_and_no_longer_sweep_each_review_round() {
    let crates = [named("orq-remote")];
    let base = "0123456789abcdef0123456789abcdef01234567";
    for harness in ["claude", "pi"] {
        for attended in [true, false] {
            for changed in [known(&crates), unknown(base)] {
                let prompt = prompt(&request(harness, attended, Some(changed.clone())));
                let at = |s: &str| {
                    assert!(
                        prompt.contains(s),
                        "{harness} attended={attended} {changed:?} lacks {s:?}: {prompt}"
                    )
                };
                at("In your notes, say whether the final crate sweep ran and its counts (tests passed and failed)");
                for stale in [
                    "When a review round brings more fixes",
                    "closes with the sweep again",
                    "each review round",
                ] {
                    assert!(
                        !prompt.contains(stale),
                        "{harness} attended={attended} {changed:?} still has {stale:?}: {prompt}"
                    );
                }
            }
        }
    }
}

/// The gate runs the whole workspace after the session, so a crate sweep in the session runs the same tests twice
/// and contradicts the leave-the-full-suite-to-the-gate wording: the session only closes its cycles narrowly.
#[test]
fn with_the_gate_running_the_full_suite_the_session_closes_cycles_narrowly_and_runs_no_crate_sweep()
{
    let crates = [named("orq-remote")];
    let base = "0123456789abcdef0123456789abcdef01234567";
    for harness in ["claude", "pi"] {
        for attended in [true, false] {
            for changed in [known(&crates), unknown(base)] {
                let mut request = request(harness, attended, Some(changed.clone()));
                request.leave_full_suite_to_gate = true;
                let prompt = prompt(&request);
                let at = |s: &str| {
                    assert!(
                        prompt.contains(s),
                        "{harness} attended={attended} {changed:?} lacks {s:?}: {prompt}"
                    )
                };
                at("orq's gate runs the full suite after review");
                at("close each cycle's base-level REFACTOR with a narrow regressionScope: only the tests that cover what the cycle changed");
                at("`--test <name>` for an integration-test file, `--lib` for the crate's unit tests, `--bin <name>` for a binary's, `--doc` for its doctests");
                at("regressionScope \"-p orq-agents --test agents changed_crates_prompt::\"");
                for sweep in [
                    "Crate suites: run the full test suites",
                    "crate sweep",
                    "the sweep",
                    "timeoutSeconds",
                    "retryTimeoutSeconds",
                    "If the sweep fails",
                    "start one review round of just those fix commits",
                    "say whether the final crate sweep ran",
                    "git diff --name-only",
                    "regressionScope \"-p orq-remote\"",
                ] {
                    assert!(
                        !prompt.contains(sweep),
                        "{harness} attended={attended} {changed:?} still has {sweep:?}: {prompt}"
                    );
                }
            }
        }
    }
}

/// A run of chores only has no TDD cycle to close: with the gate running the full suite it still runs narrow
/// checks of what the change touched, and no crate sweep.
#[test]
fn with_the_gate_running_the_full_suite_a_run_of_chores_only_runs_narrow_checks_and_no_crate_sweep()
{
    let crates = [named("orq-remote")];
    let base = "0123456789abcdef0123456789abcdef01234567";
    for harness in ["claude", "pi"] {
        for changed in [known(&crates), unknown(base)] {
            let mut request = request(harness, false, Some(changed.clone()));
            request.leave_full_suite_to_gate = true;
            request.chore_features = &["COM-01"];
            let prompt = prompt(&request);
            assert!(
                prompt.contains("run only the tests that cover what the change touched, as the `--test <name>` selectors"),
                "{harness} {changed:?}: {prompt}"
            );
            for sweep in [
                "Crate suites: run the full test suites",
                "crate sweep",
                "If the sweep fails",
                "close each cycle's base-level REFACTOR",
            ] {
                assert!(
                    !prompt.contains(sweep),
                    "{harness} {changed:?} still has {sweep:?}: {prompt}"
                );
            }
        }
    }
}

#[test]
fn a_crate_name_or_base_that_could_break_the_prompt_is_refused() {
    let adapter = adapter_for("claude").unwrap();
    for bad in ["--evil", "a b", "../x", "x\"y", ""] {
        let crates = [named(bad)];
        assert!(
            adapter
                .implement_argv(&request("claude", false, Some(known(&crates))))
                .is_err(),
            "crate {bad:?}"
        );
        for crates in [
            [ChangedCrate {
                folder: "ok".to_string(),
                package: bad.to_string(),
            }],
            [ChangedCrate {
                folder: bad.to_string(),
                package: "ok".to_string(),
            }],
        ] {
            assert!(
                adapter
                    .implement_argv(&request("claude", false, Some(known(&crates))))
                    .is_err(),
                "crate {crates:?}"
            );
        }
    }
    for bad in ["HEAD~1", "--all", "abc"] {
        assert!(
            adapter
                .implement_argv(&request("claude", false, Some(unknown(bad))))
                .is_err(),
            "base {bad:?}"
        );
    }
}
