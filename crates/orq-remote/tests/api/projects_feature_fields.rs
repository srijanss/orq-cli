//! The web's feature editor reads a feature's fields as the popup's editor does, with a version of the ledger
//! as it was read: the SHA-256 of the file's bytes, so a later save can tell whether anyone changed it.

use crate::support::{git_repo, plain_provider, send, setup_with_actions as setup, sha256, Setup};

use serde_json::{json, Value};

fn fields(s: &Setup, project: &str, feature: &str) -> (u16, Value) {
    let path = format!("/api/projects/{project}/features/{feature}/fields");
    send(&s.roots, &plain_provider(s), "GET", &path, b"")
}

/// The editor shows the ledger kind it may change on a draft; an entry without one is tdd.
#[test]
fn the_fields_carry_the_ledger_kind_and_tdd_when_the_entry_has_none() {
    let s = setup("fields-ledger-kind");
    let alpha = git_repo(&s.scan, "alpha");
    let ledger = r#"[{"featureName":"f-tidy","status":"draft","kind":"refactor"},{"featureName":"f-plain","status":"draft"}]"#;
    std::fs::write(alpha.join(".tdd-features.json"), ledger).unwrap();

    assert_eq!(
        fields(&s, "alpha", "f-tidy").1["fields"]["kind"],
        "refactor"
    );
    assert_eq!(fields(&s, "alpha", "f-plain").1["fields"]["kind"], "tdd");
}

#[test]
fn the_fields_are_read_with_the_version_of_the_ledger_as_it_was_read() {
    let s = setup("fields");
    let alpha = git_repo(&s.scan, "alpha");
    let beta = git_repo(&s.scan, "beta");
    let ledger = r#"[{"featureName":"f-base","status":"completed"},{"featureName":"f-one","status":"pending","description":"One thing","dependsOn":["f-base"],"parallelizable":false,"testFile":"tests/one.rs","targetFiles":["src/one.rs","src/two.rs"]},{"featureName":"f-bare","status":"draft"}]"#;
    std::fs::write(alpha.join(".tdd-features.json"), ledger).unwrap();

    let (status, body) = fields(&s, "alpha", "f-one");
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["fields"],
        json!({"name": "f-one", "description": "One thing", "depends_on": ["f-base"], "parallelizable": false, "test_file": "tests/one.rs", "target_files": ["src/one.rs", "src/two.rs"], "kind": "tdd","effort": null, "model": null})
    );
    assert_eq!(body["version"], sha256(ledger.as_bytes()));
    assert_eq!(
        fields(&s, "alpha", "f-bare").1["fields"],
        json!({"name": "f-bare", "description": null, "depends_on": [], "parallelizable": null, "test_file": null, "target_files": [], "kind": "tdd","effort": null, "model": null})
    );

    // Any change to the file changes the version.
    let changed = ledger.replace("One thing", "One thing, reworded");
    std::fs::write(alpha.join(".tdd-features.json"), &changed).unwrap();
    assert_eq!(
        fields(&s, "alpha", "f-one").1["version"],
        sha256(changed.as_bytes())
    );

    // A feature, project or ledger that is not there is not found; an unreadable ledger is only said to have failed.
    assert_eq!(fields(&s, "alpha", "f-none").0, 404);
    assert_eq!(fields(&s, "beta", "f-one").0, 404, "beta has no ledger");
    assert_eq!(fields(&s, "gamma", "f-one").0, 404);
    std::fs::write(beta.join(".tdd-features.json"), "not json").unwrap();
    assert_eq!(
        fields(&s, "beta", "f-one"),
        (500, json!({"error": "the feature could not be read"}))
    );
}
