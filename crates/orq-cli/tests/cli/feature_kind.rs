//! The ledger kind (`kind` in `.tdd-features.json`): how a feature's work is done, `tdd` (the default),
//! `refactor`, `chore` or `investigate`.

use std::path::Path;
use std::process::Output;

use orq_test_support::{write_ledger, GitFixture, LedgerEntry};

use crate::chore_kind_run::{entry, feature, run, run_check};
use crate::support::{ledger, stderr};

/// The JSON a command that succeeded printed.
fn printed(out: &Output) -> serde_json::Value {
    assert!(out.status.success(), "stderr: {}", stderr(out));
    serde_json::from_slice(&out.stdout).unwrap()
}

/// The web's feature view (a draft's too) says the ledger kind, and its editor offers each kind on a draft,
/// in the source (whichever of its files holds the view) and in the bundle built from it.
#[test]
fn the_web_draft_view_shows_the_ledger_kind_and_its_editor_offers_each_one() {
    let web = concat!(env!("CARGO_MANIFEST_DIR"), "/../orq-remote");
    let source = orq_test_support::web_source();
    let bundle = std::fs::read_to_string(format!("{web}/web/app.react.js")).unwrap();
    for text in [&source, &bundle] {
        assert!(
            text.contains("data-ledger-kind"),
            "the feature view shows the kind"
        );
        assert!(
            text.contains("data-field-kind"),
            "the draft editor offers the kind"
        );
        assert!(
            text.contains("ledger_kind"),
            "the view reads the kind the features list gives"
        );
    }
    for kind in ["tdd", "refactor", "chore", "investigate"] {
        assert!(
            source.contains(&format!("<option value=\"{kind}\">")),
            "the editor offers {kind}"
        );
    }
}

#[test]
fn a_refactor_features_implement_prompt_has_the_refactor_wording_and_a_tdd_features_does_not() {
    let mut tidy = entry("tidy", Some("refactor"));
    tidy["description"] = "Tidy the thing.".into();
    let ran = run("refactor-wording", &[tidy], |_| String::new());
    let prompt = ran.prompt();
    assert!(
        prompt.contains(r#"{"feature":"tidy","spec":"Tidy the thing."}"#),
        "the spec is read with the kind: {prompt}"
    );
    for wording in [
        "Refactor features: tidy.",
        "start it with init_feature(kind=\"refactor\")",
        "The tests must pass before and after the change.",
        "Do not write a test only to have a RED.",
        "Move or rename tests freely, but do not weaken, skip or delete one without a reason",
        "If init_feature refuses kind",
        "do not fall back to TDD",
        "outside-in-tdd-mcp 0.8.0 or later",
    ] {
        assert!(
            prompt.contains(wording),
            "{wording:?} missing from:\n{prompt}"
        );
    }

    for (tag, kind) in [("no-kind", None), ("tdd-kind", Some("tdd"))] {
        let ran = run(tag, &[entry("plain", kind)], |_| String::new());
        let prompt = ran.prompt();
        assert!(
            !prompt.contains("Refactor features") && !prompt.contains("kind=\"refactor\""),
            "{kind:?}: {prompt}"
        );
    }
}

/// A ledger orq cannot read when it builds the session's prompt (here, broken by a setup step after the run's
/// checks read it) leaves the feature's kind unknown: no session starts, rather than one that may treat a
/// refactor as TDD.
#[test]
fn a_ledger_unreadable_when_the_prompt_is_built_starts_no_session() {
    let breaks_the_ledger = |root: &Path| {
        format!(
            "setup = [[\"sh\", \"-c\", \"printf broken > '{}'\"]]\n",
            root.join(".tdd-features.json").display()
        )
    };
    let ran = run(
        "broken-ledger",
        &[entry("tidy", Some("refactor"))],
        breaks_the_ledger,
    );
    let said = ran.said();
    assert!(
        ran.prompt.is_none(),
        "a session started with: {:?}\n{said}",
        ran.prompt
    );
    assert!(!ran.out.status.success(), "{said}");
    assert!(
        said.contains("cannot read the ledger for the kinds of the session's features"),
        "{said}"
    );
}

#[test]
fn an_investigate_feature_starts_a_run_on_its_own_and_is_refused_in_a_group() {
    let repo = GitFixture::new();
    write_ledger(
        repo.root(),
        &[
            LedgerEntry::new("plain", "pending"),
            LedgerEntry::new("probe", "pending"),
        ],
    );
    assert!(
        printed(&feature(
            &repo,
            "edit",
            &["--name", "probe", "--kind", "investigate"]
        ))["kind"]
            == "investigate"
    );

    let out = run_check(&repo, &["--feature", "probe"]);
    assert!(
        out.status.success(),
        "an investigate feature starts on its own: {}",
        stderr(&out)
    );
    let out = run_check(&repo, &["--group", "plain,probe"]);
    let refused = stderr(&out);
    assert_eq!(out.status.code(), Some(20), "{refused}");
    assert!(
        refused
            .contains("feature probe may not start a run: an investigate feature runs on its own"),
        "{refused}"
    );
    let out = run_check(&repo, &["--feature", "plain"]);
    assert!(
        out.status.success(),
        "a tdd feature still starts: {}",
        stderr(&out)
    );
}

#[test]
fn an_unknown_ledger_kind_is_refused_by_add_and_edit_and_nothing_is_written() {
    let repo = GitFixture::new();
    write_ledger(repo.root(), &[LedgerEntry::new("old", "pending")]);
    let before = std::fs::read(repo.root().join(".tdd-features.json")).unwrap();

    for out in [
        feature(&repo, "add", &["--name", "new", "--kind", "spike"]),
        feature(&repo, "edit", &["--name", "old", "--kind", "frontend"]),
    ] {
        assert!(!out.status.success());
        let stderr = stderr(&out);
        assert!(
            stderr.contains("--kind must be tdd, refactor, chore or investigate"),
            "{stderr}"
        );
    }
    assert_eq!(
        std::fs::read(repo.root().join(".tdd-features.json")).unwrap(),
        before
    );
}

/// The kind says how a run works the feature, so once a run has started it (or delivered it) the kind stays:
/// a refactor turned tdd mid-run would lose its instructions on resume, a chore could not be resumed at all.
#[test]
fn edit_changes_the_ledger_kind_only_before_a_run_starts_the_feature() {
    let repo = GitFixture::new();
    write_ledger(
        repo.root(),
        &[
            LedgerEntry::new("busy", "in_progress"),
            LedgerEntry::new("done", "completed"),
        ],
    );
    let before = std::fs::read(repo.root().join(".tdd-features.json")).unwrap();

    for (name, status) in [("busy", "in_progress"), ("done", "completed")] {
        let out = feature(&repo, "edit", &["--name", name, "--kind", "refactor"]);
        assert!(!out.status.success(), "{name}");
        let stderr = stderr(&out);
        assert!(stderr.contains(&format!("the kind of {name} can be changed only while it is a draft or pending, not {status}")), "{stderr}");
    }
    assert_eq!(
        std::fs::read(repo.root().join(".tdd-features.json")).unwrap(),
        before,
        "a refused kind writes nothing"
    );

    let out = feature(&repo, "edit", &["--name", "busy", "--kind", "tdd"]);
    assert_eq!(
        printed(&out)["kind"],
        "tdd",
        "the kind it already has is no change"
    );
}

#[test]
fn add_and_edit_store_each_ledger_kind_and_a_missing_kind_reads_as_tdd() {
    let repo = GitFixture::new();
    write_ledger(repo.root(), &[LedgerEntry::new("old", "pending")]);

    for (index, kind) in ["tdd", "refactor", "chore", "investigate"]
        .into_iter()
        .enumerate()
    {
        let name = format!("added-{kind}");
        let out = feature(&repo, "add", &["--name", &name, "--kind", kind]);
        assert_eq!(printed(&out)["kind"], kind);
        assert_eq!(
            ledger(repo.root())[index + 1]["kind"],
            kind,
            "add --kind {kind} is kept in the ledger"
        );
    }

    let out = feature(&repo, "edit", &["--name", "old"]);
    assert_eq!(
        printed(&out)["kind"],
        "tdd",
        "an entry without kind reads as tdd"
    );
    assert!(
        ledger(repo.root())[0].get("kind").is_none(),
        "reading it never writes the default"
    );

    for kind in ["refactor", "chore", "investigate", "tdd"] {
        let out = feature(&repo, "edit", &["--name", "old", "--kind", kind]);
        assert_eq!(printed(&out)["kind"], kind);
        assert_eq!(
            ledger(repo.root())[0]["kind"],
            kind,
            "edit --kind {kind} is kept in the ledger"
        );
    }
}
