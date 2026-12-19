//! A ledger entry's `kind`: how its work is done. `tdd` when the entry has none, else `refactor`, `chore`
//! or `investigate`; any other value is refused, naming the feature.

use orq_features::{
    parse_ledger, EditFieldsError, FeatureDraft, FieldEdits, LedgerKind, LoadedLedger,
};

#[test]
fn an_entry_reads_its_kind_and_one_without_reads_as_tdd() {
    let text = r#"[
        {"featureName": "plain", "status": "draft"},
        {"featureName": "a", "status": "draft", "kind": "tdd"},
        {"featureName": "b", "status": "draft", "kind": "refactor"},
        {"featureName": "c", "status": "draft", "kind": "chore"},
        {"featureName": "d", "status": "draft", "kind": "investigate"}
    ]"#;
    let kinds: Vec<LedgerKind> = parse_ledger(text)
        .unwrap()
        .into_iter()
        .map(|entry| entry.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            LedgerKind::Tdd,
            LedgerKind::Tdd,
            LedgerKind::Refactor,
            LedgerKind::Chore,
            LedgerKind::Investigate
        ]
    );
    let words: Vec<&str> = kinds.iter().map(|kind| kind.as_str()).collect();
    assert_eq!(words, ["tdd", "tdd", "refactor", "chore", "investigate"]);

    let err = parse_ledger(r#"[{"featureName": "odd", "status": "draft", "kind": "spike"}]"#)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("feature \"odd\": kind must be tdd, refactor, chore or investigate"),
        "{err}"
    );
}

/// Every kind has a session that can run it now.
#[test]
fn every_kind_may_start_a_run() {
    assert_eq!(LedgerKind::Tdd.not_runnable_yet(), None);
    assert_eq!(LedgerKind::Refactor.not_runnable_yet(), None);
    assert_eq!(LedgerKind::Chore.not_runnable_yet(), None);
    assert_eq!(LedgerKind::Investigate.not_runnable_yet(), None);
}

/// A draft writes `kind` only when one is given; an edit sets it, and only it, in place.
/// Which kinds open a TDD feature is answered by `opens_tdd_feature` alone. The match names every kind, so a
/// kind added later does not compile until it is classified here.
#[test]
fn only_a_tdd_or_refactor_feature_opens_a_tdd_feature() {
    for kind in [
        LedgerKind::Tdd,
        LedgerKind::Refactor,
        LedgerKind::Chore,
        LedgerKind::Investigate,
    ] {
        let opens = match kind {
            LedgerKind::Tdd | LedgerKind::Refactor => true,
            LedgerKind::Chore | LedgerKind::Investigate => false,
        };
        assert_eq!(kind.opens_tdd_feature(), opens, "{}", kind.as_str());
    }
}

#[test]
fn a_draft_and_a_field_edit_write_the_kind_only_when_given() {
    let mut draft = FeatureDraft::new("tidy");
    assert!(
        !draft.to_json().contains("kind"),
        "no kind given, none written: {}",
        draft.to_json()
    );
    draft.kind = Some(LedgerKind::Refactor);
    assert_eq!(
        draft.to_json(),
        r#"{"featureName":"tidy","status":"draft","kind":"refactor"}"#
    );

    let dir =
        orq_test_support::process_temp_dir().join(format!("ledger-kind-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(".tdd-features.json");
    std::fs::write(
        &path,
        "[{\"featureName\": \"tidy\", \"status\": \"draft\"}]\n",
    )
    .unwrap();
    let loaded = LoadedLedger::load(&path).unwrap();
    let saved = loaded
        .edit_fields(
            "tidy",
            &FieldEdits {
                kind: Some(LedgerKind::Chore),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(saved.kind, LedgerKind::Chore);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "[{\"featureName\": \"tidy\", \"status\": \"draft\",\"kind\":\"chore\"}]\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A kind changes only while the feature is a draft or pending, before a run starts it; sent unchanged it is
/// no change, whatever the status.
#[test]
fn an_edit_changes_the_kind_only_of_a_draft_or_pending_feature() {
    let dir = orq_test_support::process_temp_dir()
        .join(format!("ledger-kind-locked-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(".tdd-features.json");
    let text = r#"[{"featureName": "d", "status": "draft"}, {"featureName": "p", "status": "pending"}, {"featureName": "busy", "status": "in_progress"}, {"featureName": "held", "status": "awaiting_delivery"}, {"featureName": "done", "status": "completed", "kind": "refactor"}]"#;
    std::fs::write(&path, text).unwrap();
    let kind = |kind| FieldEdits {
        kind: Some(kind),
        ..Default::default()
    };

    for (name, status) in [
        ("busy", "in_progress"),
        ("held", "awaiting_delivery"),
        ("done", "completed"),
    ] {
        let err = LoadedLedger::load(&path)
            .unwrap()
            .edit_fields(name, &kind(LedgerKind::Chore))
            .unwrap_err();
        assert!(matches!(err, EditFieldsError::KindLocked { .. }), "{err:?}");
        assert_eq!(err.to_string(), format!("the kind of {name} can be changed only while it is a draft or pending, not {status}"));
    }
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        text,
        "a refused kind writes nothing"
    );

    assert_eq!(
        LoadedLedger::load(&path)
            .unwrap()
            .edit_fields("done", &kind(LedgerKind::Refactor))
            .unwrap()
            .kind,
        LedgerKind::Refactor
    );
    assert_eq!(
        LoadedLedger::load(&path)
            .unwrap()
            .edit_fields("busy", &kind(LedgerKind::Tdd))
            .unwrap()
            .kind,
        LedgerKind::Tdd
    );
    assert_eq!(
        LoadedLedger::load(&path)
            .unwrap()
            .edit_fields("d", &kind(LedgerKind::Refactor))
            .unwrap()
            .kind,
        LedgerKind::Refactor
    );
    assert_eq!(
        LoadedLedger::load(&path)
            .unwrap()
            .edit_fields("p", &kind(LedgerKind::Investigate))
            .unwrap()
            .kind,
        LedgerKind::Investigate
    );
    let _ = std::fs::remove_dir_all(&dir);
}
