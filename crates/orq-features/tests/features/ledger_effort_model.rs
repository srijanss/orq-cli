//! A ledger entry's optional `effort` and `model` for the implementer: read when present, written by a
//! draft only when given, and set in place by a field edit.

use orq_features::{parse_ledger, FeatureDraft, FieldEdits, LoadedLedger};

#[test]
fn a_draft_writes_effort_and_model_only_when_given_and_the_entry_reads_them() {
    let mut draft = FeatureDraft::new("hard");
    assert_eq!(
        draft.to_json(),
        r#"{"featureName":"hard","status":"draft"}"#
    );
    draft.effort = Some("high".to_string());
    draft.model = Some("sonnet".to_string());
    let json = draft.to_json();
    assert_eq!(
        json,
        r#"{"featureName":"hard","status":"draft","effort":"high","model":"sonnet"}"#
    );

    let entry = parse_ledger(&format!("[{json}]")).unwrap().pop().unwrap();
    assert_eq!(entry.effort.as_deref(), Some("high"));
    assert_eq!(entry.model.as_deref(), Some("sonnet"));
    let plain = parse_ledger(r#"[{"featureName":"plain","status":"draft"}]"#)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!((plain.effort, plain.model), (None, None));
}

#[test]
fn a_field_edit_sets_the_effort_and_an_empty_model_removes_it() {
    let dir = orq_test_support::process_temp_dir()
        .join(format!("ledger-effort-edit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(".tdd-features.json");
    std::fs::write(
        &path,
        "[\n  {\n    \"featureName\": \"hard\",\n    \"status\": \"draft\",\n    \"model\": \"sonnet\",\n    \"notes\": \"kept\"\n  }\n]\n",
    )
    .unwrap();
    let loaded = LoadedLedger::load(&path).unwrap();

    let saved = loaded
        .edit_fields(
            "hard",
            &FieldEdits {
                effort: Some("max".into()),
                model: Some(String::new()),
                ..Default::default()
            },
        )
        .unwrap();

    assert_eq!(saved.effort.as_deref(), Some("max"));
    assert_eq!(saved.model, None);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "[\n  {\n    \"featureName\": \"hard\",\n    \"status\": \"draft\",\n    \"notes\": \"kept\",\"effort\":\"max\"\n  }\n]\n"
    );
}
