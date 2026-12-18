//! A ledger entry's `quickFix`: a drafter's judgement that the feature is a small fix for the quick-fix lane.
//! Written only when true, independent of `kind`, changed (like `kind`) only while the entry is a draft or pending.

use orq_features::{
    parse_ledger, EditFieldsError, FeatureDraft, FieldEdits, LedgerKind, LoadedLedger,
};

fn scratch(name: &str, text: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = orq_test_support::process_temp_dir().join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(".tdd-features.json");
    std::fs::write(&path, text).unwrap();
    (dir, path)
}

fn quick_fix(value: bool) -> FieldEdits {
    FieldEdits {
        quick_fix: Some(value),
        ..Default::default()
    }
}

#[test]
fn test_acceptance_ledger_entry_can_be_a_quick_fix() {
    // A ledger with `quickFix: true` loads with the flag; an entry without it reads as false, whatever its kind.
    let text = r#"[
  {"featureName": "plain", "status": "draft"},
  {"featureName": "small", "status": "draft", "quickFix": true},
  {"featureName": "chore-fix", "status": "draft", "kind": "chore", "quickFix": true},
  {"featureName": "off", "status": "draft", "quickFix": false}
]
"#;
    let entries = parse_ledger(text).unwrap();
    let flags: Vec<bool> = entries.iter().map(|entry| entry.quick_fix).collect();
    assert_eq!(flags, [false, true, true, false]);
    assert_eq!(entries[2].kind, LedgerKind::Chore);

    // Saving an untouched ledger that has no field leaves it byte-identical.
    let original = "[\n  {\"featureName\": \"plain\", \"status\": \"draft\"}\n]\n";
    let (dir, path) = scratch("quick-fix-untouched", original);
    let loaded = LoadedLedger::load(&path).unwrap();
    let saved = loaded.edit_fields("plain", &FieldEdits::default()).unwrap();
    assert!(!saved.quick_fix);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    // Clearing a flag an entry never had writes nothing either.
    LoadedLedger::load(&path)
        .unwrap()
        .edit_fields("plain", &quick_fix(false))
        .unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    let _ = std::fs::remove_dir_all(&dir);

    // A draft writes `quickFix` only when it is a quick fix.
    let mut draft = FeatureDraft::new("tidy");
    assert!(!draft.to_json().contains("quickFix"), "{}", draft.to_json());
    draft.quick_fix = false;
    assert_eq!(
        draft.to_json(),
        r#"{"featureName":"tidy","status":"draft"}"#
    );
    draft.quick_fix = true;
    assert_eq!(
        draft.to_json(),
        r#"{"featureName":"tidy","status":"draft","quickFix":true}"#
    );
    assert!(parse_ledger(&format!("[{}]", draft.to_json())).unwrap()[0].quick_fix);

    // FieldEdits sets and clears it on a draft, in place.
    let (dir, path) = scratch(
        "quick-fix-edit",
        "[{\"featureName\": \"d\", \"status\": \"draft\"}, {\"featureName\": \"p\", \"status\": \"pending\", \"quickFix\": true}]\n",
    );
    let set = LoadedLedger::load(&path)
        .unwrap()
        .edit_fields("d", &quick_fix(true))
        .unwrap();
    assert!(set.quick_fix);
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .contains("\"status\": \"draft\",\"quickFix\":true}"));
    let cleared = LoadedLedger::load(&path)
        .unwrap()
        .edit_fields("d", &quick_fix(false))
        .unwrap();
    assert!(!cleared.quick_fix);
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(!after.contains("\"quickFix\":true}, {"), "{after}");
    assert_eq!(
        after,
        "[{\"featureName\": \"d\", \"status\": \"draft\"}, {\"featureName\": \"p\", \"status\": \"pending\", \"quickFix\": true}]\n"
    );
    // A pending entry may change too.
    let pending = LoadedLedger::load(&path)
        .unwrap()
        .edit_fields("p", &quick_fix(false))
        .unwrap();
    assert!(!pending.quick_fix);
    let _ = std::fs::remove_dir_all(&dir);

    // It is refused on an entry that is not draft or pending, writing nothing; sent unchanged it is no change.
    let locked = r#"[{"featureName": "busy", "status": "in_progress"}, {"featureName": "held", "status": "awaiting_delivery", "quickFix": true}, {"featureName": "done", "status": "completed"}]"#;
    let (dir, path) = scratch("quick-fix-locked", locked);
    for (name, status, flag) in [
        ("busy", "in_progress", true),
        ("held", "awaiting_delivery", false),
        ("done", "completed", true),
    ] {
        let err = LoadedLedger::load(&path)
            .unwrap()
            .edit_fields(name, &quick_fix(flag))
            .unwrap_err();
        assert!(
            matches!(err, EditFieldsError::QuickFixLocked { .. }),
            "{err:?}"
        );
        assert_eq!(
            err.to_string(),
            format!("the quick-fix flag of {name} can be changed only while it is a draft or pending, not {status}")
        );
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), locked);
    assert!(
        LoadedLedger::load(&path)
            .unwrap()
            .edit_fields("held", &quick_fix(true))
            .unwrap()
            .quick_fix
    );
    assert!(
        !LoadedLedger::load(&path)
            .unwrap()
            .edit_fields("busy", &quick_fix(false))
            .unwrap()
            .quick_fix
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), locked);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The flag reaches every place a person sets or sees it: the CLI usage line, the web's feature save and the
/// draft editor. Each has its own behaviour test; this pins that none was left out.
#[test]
fn the_flag_is_wired_into_the_cli_usage_the_web_save_and_the_editor() {
    let read = |relative: &str| {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(relative))
            .unwrap_or_else(|err| panic!("{relative}: {err}"))
    };
    assert!(read("../orq-cli/src/main.rs").contains("[--quick-fix yes|no]"));
    assert!(read("../orq-remote/src/projects.rs").contains("fields.quick_fix"));
    assert!(read("../orq-remote/web-src/src/components/feature-editor.jsx").contains("quick_fix"));
}
