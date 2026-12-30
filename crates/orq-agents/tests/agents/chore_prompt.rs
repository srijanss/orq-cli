//! A chore feature (ledger `kind: chore`) runs without the TDD cycle: the prompt names the chores, says how to
//! do them and how their review is handled, and a run of chores only says nothing of the TDD tools.

use orq_agents::{adapter_for, ImplementRequest, ModelSpec, ReviewAgain};

fn spec(harness: &str, model: &str) -> ModelSpec {
    ModelSpec {
        harness: harness.to_string(),
        model: model.to_string(),
        thinking: None,
    }
}

fn request<'a>(
    implementer: &str,
    features: &'a [&'a str],
    chore_features: &'a [&'a str],
) -> ImplementRequest<'a> {
    ImplementRequest {
        features,
        implementer: spec(implementer, "opus"),
        reviewer: spec("pi", "openai/gpt-6-astra"),
        backup_reviewer: None,
        context: None,
        exit_marker: Some("/logs/implement.done"),
        attended: false,
        unattended: false,
        remote_control: None,
        handoff: None,
        continuing: None,
        review_again: None,
        leave_full_suite_to_gate: false,
        allowed_commands: &[],
        declared_files: &[],
        answer: None,
        undeclared_files: &[],
        reopened_findings: &[],
        changed_crates: None,
        refactor_features: &[],
        chore_features,
        feature_specs: &[],
    }
}

fn prompt(request: &ImplementRequest<'_>) -> Result<String, orq_agents::AdapterError> {
    Ok(adapter_for(&request.implementer.harness)
        .unwrap()
        .implement_argv(request)?
        .last()
        .unwrap()
        .clone())
}

const WORDING: &str = "Each is a chore (a dependency upgrade, a migration, a build step, a config change) and runs without the TDD cycle, whatever the skill says: open no TDD feature for it and make the change with your own file tools. Do what the spec says; add or change tests only where behaviour changes. Run the project's allowed commands the change needs, and run the affected suites before finishing, through run_tests with no feature open (a check, with a regressionScope naming them). Commit the change, with a message that starts `chore(<feature>):`.";

const REVIEW_WORDING: &str = "Review runs as usual, and this is a chore: the review checks the change does what the spec says and breaks nothing, and does not ask for tests of behaviour the chore did not change. Fix a finding as the review loop says, with init_feature(reviewFindingId=..., reviewFindingScope=...) under the finding's own name, so complete_feature marks it fixed: with kind=\"refactor\" when the fix changes no behaviour, through the TDD cycle when it does. Reject a finding that only asks for tests of unchanged behaviour (record_review_finding, status rejected, with that reason). The finish rule applies.";

/// What a chore is never told: to open it, or a resumed one, as a TDD or refactor feature.
const OPENS_THE_CHORE: [&str; 2] = ["call init_feature with", "start it with init_feature(kind="];

#[test]
fn the_chore_features_of_a_run_are_named_with_how_to_do_and_review_them() {
    for harness in ["claude", "pi"] {
        let prompt = prompt(&request(harness, &["a", "b", "c"], &["a", "c"])).unwrap();
        assert!(
            prompt.contains(&format!(
                "\n\nChore features: a, c. {WORDING} {REVIEW_WORDING}"
            )),
            "{harness}: {prompt}"
        );
        assert_eq!(prompt.matches("Chore features").count(), 1, "{prompt}");
    }
}

/// orq holds a chore of a group with other features `awaiting_delivery` before the session builds it, so the session
/// is told to judge by the commits; a run where no chore is held so is told nothing of it.
#[test]
fn a_group_of_chores_and_other_features_is_told_a_held_chore_may_not_be_built() {
    let held = "that status does not say the chore is built";
    for (features, chores, told) in [
        (&["a", "b"][..], &["a"][..], true),
        (&["a", "b"], &["a", "b"], false),
        (&["a"], &["a"], false),
        (&["a", "b"], &[], false),
    ] {
        let said = prompt(&request("claude", features, chores)).unwrap();
        assert_eq!(said.contains(held), told, "{features:?} {chores:?}: {said}");
    }
}

/// A resumed run of chores carries on from the branch's commits without opening a feature, and is still told the
/// work is a chore.
#[test]
fn a_resumed_chore_run_is_still_told_it_is_a_chore() {
    let continuing = orq_agents::Continuing {
        run: "run-1",
        base: "0123456789abcdef",
        log: "abc chore(a): bump\n",
        open_feature: None,
    };
    let mut resumed = request("claude", &["a"], &["a"]);
    resumed.continuing = Some(continuing.clone());
    let said = prompt(&resumed).unwrap();
    assert!(
        said.contains("This run continues run-1, which started a and did not finish it."),
        "{said}"
    );
    assert!(said.contains("Continue a from those commits, without the TDD cycle, as the chore wording below says."), "{said}");
    for opens in OPENS_THE_CHORE {
        assert!(!said.contains(opens), "{opens} in:\n{said}");
    }
    assert!(
        said.contains("Review runs as usual, and this is a chore"),
        "{said}"
    );
}

/// A chore the run it continues had opened as a TDD feature (its kind changed since) is not told to carry that
/// feature on: it has no TDD cycle to finish. A chore with no open feature, and a tdd feature that is open, are
/// worded as before.
#[test]
fn a_resumed_chore_is_not_told_to_carry_on_a_tdd_feature_it_left_open() {
    let resumed = |features: &'static [&'static str], chores: &'static [&'static str], open| {
        let mut resumed = request("claude", features, chores);
        resumed.continuing = Some(orq_agents::Continuing {
            run: "run-1",
            base: "0123456789abcdef",
            log: "abc wip\n",
            open_feature: open,
        });
        prompt(&resumed).unwrap()
    };
    let open = |name| {
        Some(orq_agents::OpenFeature {
            name,
            phase: "implement",
            depth: 1,
        })
    };
    let carry_on = "is still open in the TDD state";

    let stale_chore = resumed(&["a"], &["a"], open("a"));
    let plain_chore = resumed(&["a"], &["a"], None);
    let tdd = resumed(&["a"], &[], open("a"));
    let other_open_in_chore_run = resumed(&["a"], &["a"], open("a-fix-1"));

    assert!(!stale_chore.contains(carry_on), "{stale_chore}");
    assert_eq!(stale_chore, plain_chore);
    assert!(
        tdd.contains("The feature a is still open in the TDD state: phase implement, depth 1. Carry on from there"),
        "{tdd}"
    );
    assert!(
        other_open_in_chore_run.contains("The feature a-fix-1 is still open in the TDD state"),
        "a feature of another name stays open and is still said: {other_open_in_chore_run}"
    );
}

/// A resumed group of chores and tdd features opens only the tdd ones again in the TDD state; a chore carries on
/// from the commits.
#[test]
fn a_resumed_group_opens_only_its_tdd_features_again() {
    let continuing = orq_agents::Continuing {
        run: "run-1",
        base: "0123456789abcdef",
        log: "abc feat(a): first\n",
        open_feature: None,
    };
    let mut mixed = request("claude", &["a", "b", "c"], &["b"]);
    mixed.continuing = Some(continuing);
    let said = prompt(&mixed).unwrap();
    assert!(
        said.contains("This run continues run-1, which started a, b, c and did not finish it."),
        "{said}"
    );
    assert!(said.contains("Continue a, c under the same featureName: call init_feature with \"a\", \"c\" and never create a new feature for this work. Continue b from those commits, without the TDD cycle, as the chore wording below says."), "{said}");
    assert!(
        !said.contains("\"b\""),
        "the chore is never opened in the TDD state: {said}"
    );
}

/// A review asked for again is still told the work is a chore.
#[test]
fn a_chore_run_reviewed_again_is_still_told_it_is_a_chore() {
    let mut again = request("pi", &["a"], &["a"]);
    again.review_again = Some(ReviewAgain {
        from: "0123456789abcdef",
        findings: "F1 medium: missing test",
        failed: false,
    });
    let said = prompt(&again).unwrap();
    assert!(
        said.contains("Review runs as usual, and this is a chore"),
        "{said}"
    );
}

/// How a run of chores only runs its crate sweep: a failure is fixed the chore's way, and an outside-in-tdd too old
/// for a check never has a feature opened to run it.
const CHORE_SWEEP_FAILS: &str = "If the sweep fails, fix each failure the chore's way, without the TDD cycle and adding a test only where the fix changes behaviour, then rerun only the failing tests' binaries in check mode";
const CHORE_SWEEP_FALLBACK: &str = "Before you start, read run_tests' own description: it says whether it runs a check with no active feature. If it does not (an outside-in-tdd older than 0.8.0), do not open a feature to run the sweep or the affected suites: say in your notes that they did not run, as the gate runs them anyway.";

#[test]
fn a_run_of_chores_only_runs_its_crate_sweep_without_the_tdd_cycle() {
    let crates = [orq_agents::ChangedCrate {
        folder: "orq-x".to_string(),
        package: "orq-x".to_string(),
    }];
    for harness in ["claude", "pi"] {
        for changed in [
            orq_agents::ChangedCrates::Known {
                crates: &crates,
                time_limit_seconds: 1800,
            },
            orq_agents::ChangedCrates::Unknown {
                base: "0123456789abcdef",
                time_limit_seconds: 1800,
            },
        ] {
            let mut chores = request(harness, &["a"], &["a"]);
            chores.changed_crates = Some(changed.clone());
            let said = prompt(&chores).unwrap();
            assert!(
                said.contains(
                    "Crate suites: run the full test suites of every crate this branch changed"
                ),
                "{harness}: {said}"
            );
            assert!(
                said.contains(
                    "Run the full crate sweep once, after the review loop has ended done"
                ),
                "{harness}: {said}"
            );
            assert!(said.contains(CHORE_SWEEP_FAILS), "{harness}: {said}");
            assert!(said.contains(CHORE_SWEEP_FALLBACK), "{harness}: {said}");
            // The files rule names the REFACTOR phase for a write_code refusal; the sweep does not.
            for tdd in [
                "through the TDD cycle as usual",
                "closing base-level REFACTOR",
            ] {
                assert!(
                    !said.contains(tdd),
                    "{tdd} in the {harness} prompt of a chore run:\n{said}"
                );
            }

            let mut mixed = request(harness, &["a", "b"], &["a"]);
            mixed.changed_crates = Some(changed);
            let said = prompt(&mixed).unwrap();
            assert!(
                said.contains("fix each failure through the TDD cycle as usual")
                    && said.contains("closing base-level REFACTOR"),
                "a run with a tdd feature keeps the TDD sweep: {said}"
            );
            assert!(
                !said.contains(CHORE_SWEEP_FAILS) && !said.contains(CHORE_SWEEP_FALLBACK),
                "{said}"
            );
        }
    }
}

/// A run of chores only opens no TDD feature for a chore, but fixes its review findings, reopened ones too, under
/// their own names, so complete_feature closes them; the refusal rules for those fixes are the usual ones.
#[test]
fn a_run_of_chores_only_fixes_its_review_findings_reopened_or_new_under_their_own_names() {
    let declared = ["Cargo.toml".to_string()];
    for harness in ["claude", "pi"] {
        let mut chores = request(harness, &["a", "b"], &["a", "b"]);
        chores.declared_files = &declared;
        chores.reopened_findings = &["stale-lock"];
        let said = prompt(&chores).unwrap();
        for opens in OPENS_THE_CHORE {
            assert!(
                !said.contains(opens),
                "{opens} in the {harness} prompt:\n{said}"
            );
        }
        for wording in [
            "Review finding stale-lock was reopened: a review round found it open again after it was fixed and completed, so orq set the feature stale-lock back to pending. Fix it under its own name with init_feature(reviewFindingId=...), as any other finding.",
            REVIEW_WORDING,
            "Files: when write_code refuses a file because it is outside the feature's files, go by what the change is. New code, or new behaviour in an existing file: drill_down into it",
            "Starting a fix for a review finding with init_feature(reviewFindingId=...), under the finding's own feature name, is the normal review loop and allowed.",
            "The features declare the files listed below.",
            "Before start_review, check each committed file outside them is needed and tested, and name it and why in implement.done.",
        ] {
            assert!(said.contains(wording), "{wording:?} missing from the {harness} prompt:\n{said}");
        }
        assert!(
            !said.contains("without the TDD cycle too"),
            "a finding fix is never told to skip the review loop: {said}"
        );
    }
}
