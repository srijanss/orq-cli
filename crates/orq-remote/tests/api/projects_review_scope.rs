//! The real provider maps a discovered project's id to the key its reviews are stored under, so the
//! scoped review routes show that project's reports and no one else's.

use crate::support::{git_repo, plain_provider, project_id, send, setup};

use orq_core::remote_inbox::ProjectsProvider;
use orq_core::store::Store;

#[test]
fn a_discovered_project_serves_its_own_reviews_and_an_unknown_id_is_not_found() {
    let s = setup("review-scope");
    let roots = &s.roots;
    let alpha = git_repo(&s.scan, "alpha");
    let beta = git_repo(&s.scan, "beta");
    let report = serde_json::to_vec(&serde_json::json!({"status": "current", "summary": {"files_changed": 1, "added": 1, "deleted": 0}, "files": [], "tests": {"status": "passed", "commands": []}, "risks": [], "rounds": [], "gaps": []})).unwrap();
    let store = Store::open(&roots.database()).unwrap();
    store
        .save_review(
            &roots.data,
            "run-alpha",
            &project_id(&alpha),
            "fa",
            &"a".repeat(40),
            &report,
        )
        .unwrap();
    store
        .save_review(
            &roots.data,
            "run-beta",
            &project_id(&beta),
            "fb",
            &"b".repeat(40),
            &report,
        )
        .unwrap();

    let provider = plain_provider(&s);
    let ask = |path: &str| send(roots, &provider, "GET", path, b"");

    let (status, body) = ask("/api/projects/beta/reviews");
    assert_eq!(status, 200, "{body}");
    let rows = body["reviews"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(
        (rows[0]["run_id"].as_str(), rows[0]["project"].as_str()),
        (Some("run-beta"), Some("beta"))
    );
    assert_eq!(ask("/api/projects/beta/reviews/run-beta").0, 200);
    assert_eq!(ask("/api/projects/beta/reviews/run-alpha").0, 404);
    assert_eq!(ask("/api/projects/alpha/reviews/run-alpha").0, 200);
    assert_eq!(ask("/api/projects/gamma/reviews").0, 404);
    assert!(provider.review_scope("../etc").unwrap().is_none());
}
