//! The run page's endpoint names the reviewer that did the work: the run's own, its backup's review
//! rounds or why the run has no backup, and who gave the delivery review and its second look.

use crate::support::{self, plain_provider, project_id, read_ok, setup_with_project as setup};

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
