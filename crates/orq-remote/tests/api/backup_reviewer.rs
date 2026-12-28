//! The run page's endpoint names the reviewer that did the work: the run's own, its backup's review
//! rounds or why the run has no backup, and who gave the delivery review and its second look.

use crate::support::{self, plain_provider, project_id, read_ok, setup_with_project as setup};

use orq_core::project_settings::{ProjectAgent, ProjectSettings};
use orq_core::store::Store;
use orq_orchestrator::{RunStore, DELIVERY_REVIEW_FILE};
use serde_json::{json, Value};

#[test]
fn the_run_endpoint_names_who_reviewed_and_what_the_backup_did_redacted() {
    let s = setup("backup-reviewer-run");
    let token = "ghp_0123456789abcdefghij0123";
    let events = [
        (
            "backup_reviewer.dropped",
            json!({"harness": "agy", "model": "m", "message": format!("no sign-in {token}"), "extra": "kept out"}),
        ),
        (
            "backup_reviewer.used",
            json!({"harness": "agy", "model": "m", "rounds": 2}),
        ),
    ];
    let project = project_id(&s.scan.join("alpha"));
    support::add_run(&s, "r-1", &project, Some("implement"), &events);
    let backup = json!({"harness": "agy", "model": "m", "backup": true, "why": "pi (main) reported a usage limit"});
    let main = json!({"harness": "pi", "model": "main", "backup": false});
    let stored = json!({
        "status": "reviewed",
        "reviewed_by": backup,
        "second_look": {"status": "answered", "answers": [], "reviewed_by": main},
        "review": {"verdict": "ready", "areas": [], "findings": [], "where_to_look": []},
    });
    RunStore::new(&s.roots.state)
        .write_run_file("r-1", DELIVERY_REVIEW_FILE, stored.to_string().as_bytes())
        .unwrap();

    let page = read_ok(
        &s.roots,
        &plain_provider(&s),
        "/api/projects/alpha/runs/r-1",
    );

    let shown = |kind: &str| -> Value {
        let events = page["events"].as_array().unwrap();
        let event = events.iter().find(|event| event["kind"] == kind);
        event.unwrap_or_else(|| panic!("{page}"))["backup_reviewer"].clone()
    };
    assert_eq!(
        shown("backup_reviewer.dropped"),
        json!({"harness": "agy", "model": "m", "message": "no sign-in [REDACTED]", "rounds": null})
    );
    assert_eq!(
        shown("backup_reviewer.used"),
        json!({"harness": "agy", "model": "m", "message": null, "rounds": 2})
    );
    let review = &page["run"]["delivery_review"];
    assert_eq!(review["reviewed_by"], backup, "{review}");
    assert_eq!(review["second_look"]["reviewed_by"], main, "{review}");
}

/// An older page does not know the setting. What a page is given of it is redacted, so it is not what
/// is kept.
#[test]
fn a_save_that_leaves_out_the_backup_keeps_exactly_the_one_that_is_stored() {
    let s = support::setup_with_actions("backup-reviewer-left-out");
    let alpha = support::git_repo_on_main(&s.scan, "alpha");
    let settings = ProjectSettings {
        backup_reviewer: Some(ProjectAgent {
            harness: "agy".to_string(),
            model: "ghp_0123456789abcdefghij0123".to_string(),
            effort: Some("high".to_string()),
        }),
        ..ProjectSettings::default()
    };
    support::save_settings(&s.roots, &alpha, &settings);
    let body = json!({"implementer": null, "reviewer": null, "delivery": "review",
        "max_active_runs": null, "min_free_disk_gb": null, "revision": 1});

    let (status, answer) = support::send(
        &s.roots,
        &plain_provider(&s),
        "POST",
        "/api/projects/alpha/settings",
        body.to_string().as_bytes(),
    );

    assert_eq!(status, 200, "{answer}");
    let store = Store::open(&s.roots.database()).unwrap();
    let kept = store.project_settings(&alpha).unwrap();
    assert_eq!(kept.revision, 2);
    assert_eq!(kept.settings.backup_reviewer, settings.backup_reviewer);
}
