//! `POST /api/projects/{id}/settings` saves a project's own agents and delivery in this machine's
//! orq.db, keyed by its main checkout, for the web's project Settings page. The body names the whole
//! record (`implementer`, `reviewer`, `delivery`) and the `revision` it was read at; a null role is
//! reset, so a run falls back again. The answer is the settings as read back.

use crate::support::{
    self, git, git_repo_on_main as git_repo, plain_provider, setup_with_actions as setup, Setup,
};

use std::sync::Arc;

use orq_core::remote_audit;
use orq_core::store::Store;
use serde_json::{json, Value};

fn send(s: &Setup, method: &str, path: &str, body: &[u8]) -> (u16, Value) {
    use orq_remote::projects::AgentOption;
    let options: Arc<orq_remote::projects::AgentOptionsSource> = Arc::new(|| {
        vec![
            AgentOption::new("claude", vec!["opus".to_string(), "sonnet".to_string()]),
            AgentOption::new("pi", vec!["kimi".to_string()]),
        ]
    });
    let provider = plain_provider(s).with_agent_options(options);
    support::send(&s.roots, &provider, method, path, body)
}

/// Saves `body`, with no run limit and no disk floor unless it names them.
fn save(s: &Setup, id: &str, mut body: Value) -> (u16, Value) {
    for key in ["max_active_runs", "min_free_disk_gb"] {
        body.as_object_mut()
            .unwrap()
            .entry(key)
            .or_insert(Value::Null);
    }
    send(
        s,
        "POST",
        &format!("/api/projects/{id}/settings"),
        body.to_string().as_bytes(),
    )
}

#[test]
fn a_save_sets_the_agents_and_delivery_answers_the_settings_read_back_and_is_audited() {
    let s = setup("project-settings-save");
    let alpha = git_repo(&s.scan, "alpha");

    let (status, body) = save(
        &s,
        "alpha",
        json!({
            "implementer": {"harness": "claude", "model": "sonnet", "effort": "high"},
            "reviewer": null,
            "delivery": "merge_local",
            "revision": 0
        }),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["settings"]["implementer"]["project"],
        json!({"harness": "claude", "model": "sonnet", "effort": "high"})
    );
    assert_eq!(body["settings"]["reviewer"]["project"], Value::Null);
    assert_eq!(
        (&body["settings"]["delivery"], &body["settings"]["revision"]),
        (&json!("merge_local"), &json!(1))
    );
    assert_eq!(
        send(&s, "GET", "/api/projects/alpha/settings", b"").1,
        body,
        "the answer is what a read gives"
    );

    let stored = Store::open(&s.roots.database())
        .unwrap()
        .project_settings(&alpha)
        .unwrap();
    assert_eq!(stored.revision, 1);
    let lines = remote_audit::read(&s.roots, 20).unwrap();
    assert_eq!(
        lines
            .iter()
            .map(|line| (
                line["action"].clone(),
                line["project"].clone(),
                line["outcome"].clone()
            ))
            .collect::<Vec<_>>(),
        vec![(json!("project.settings"), json!("alpha"), json!("allowed"))]
    );
}

#[test]
fn a_reset_role_falls_back_again_a_stale_save_changes_nothing_and_a_linked_worktree_saves_its_main_checkout_s_record(
) {
    let s = setup("project-settings-save-reset");
    let alpha = git_repo(&s.scan, "alpha");
    let linked = s.scan.join("alpha-wt");
    let linked_path = linked.to_str().unwrap();
    git(
        &alpha,
        &["worktree", "add", "-q", "-b", "side", linked_path],
    );
    let chosen = json!({"harness": "pi", "model": "kimi", "effort": "low"});

    let (status, body) = save(
        &s,
        "alpha-wt",
        json!({"implementer": null, "reviewer": chosen, "delivery": "merge_local", "revision": 0}),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        send(&s, "GET", "/api/projects/alpha/settings", b"").1,
        body,
        "the worktree saved its main checkout's record"
    );

    let (status, body) = save(
        &s,
        "alpha",
        json!({"implementer": null, "reviewer": null, "delivery": "merge_local", "revision": 1}),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["settings"]["reviewer"]["project"], Value::Null);
    assert_eq!(
        body["settings"]["reviewer"]["fallback"]["source"],
        json!("built_in"),
        "{body}"
    );

    let stale =
        json!({"implementer": null, "reviewer": chosen, "delivery": "review", "revision": 1});
    assert_eq!(
        save(&s, "alpha", stale),
        (
            409,
            json!({"error": "The project's settings changed since they were read"})
        )
    );
    assert_eq!(
        send(&s, "GET", "/api/projects/alpha/settings", b"").1,
        body,
        "nothing was written"
    );
    assert_eq!(
        save(
            &s,
            "nope",
            json!({"implementer": null, "reviewer": null, "delivery": "merge_local", "revision": 0})
        )
        .0,
        404
    );
}
