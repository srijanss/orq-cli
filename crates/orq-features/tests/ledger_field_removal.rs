//! A field edit with an empty effort or model removes that member from the entry, keeping every other byte.

use orq_features::{FieldEdits, LoadedLedger};

/// The ledger text after clearing `model` of entry `a` in a ledger holding `text`.
fn cleared(tag: &str, text: &str) -> String {
    let dir = orq_test_support::process_temp_dir()
        .join(format!("ledger-field-removal-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(".tdd-features.json");
    std::fs::write(&path, text).unwrap();
    let edits = FieldEdits {
        model: Some(String::new()),
        ..Default::default()
    };
    LoadedLedger::load(&path)
        .unwrap()
        .edit_fields("a", &edits)
        .unwrap();
    std::fs::read_to_string(&path).unwrap()
}

#[test]
fn an_empty_model_removes_the_member_wherever_it_sits() {
    assert_eq!(
        cleared(
            "middle",
            r#"[{"featureName":"a","status":"draft","model":"x","effort":"high"}]"#
        ),
        r#"[{"featureName":"a","status":"draft","effort":"high"}]"#
    );
    assert_eq!(
        cleared(
            "last",
            "[\n  {\n    \"featureName\": \"a\",\n    \"status\": \"draft\",\n    \"model\": \"x\"\n  }\n]\n"
        ),
        "[\n  {\n    \"featureName\": \"a\",\n    \"status\": \"draft\"\n  }\n]\n"
    );
    assert_eq!(
        cleared(
            "first",
            r#"[{"model":"x", "featureName":"a","status":"draft"}]"#
        ),
        r#"[{"featureName":"a","status":"draft"}]"#
    );
    assert_eq!(
        cleared("absent", r#"[{"featureName":"a","status":"draft"}]"#),
        r#"[{"featureName":"a","status":"draft"}]"#
    );
}
