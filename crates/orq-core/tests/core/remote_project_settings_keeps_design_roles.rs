//! `POST /api/projects/{id}/settings` no longer sets a project's design preparer, design reviewer and design
//! verifier, but a save keeps the ones already stored, and when they cannot be read nothing is saved.

use std::cell::RefCell;

use orq_core::project_settings::{ProjectAgent, ProjectSettings};
use orq_core::remote_inbox::{
    handle_with_body, ProjectSettingsSave, ProjectsProvider, RemoteConfig, Request,
};
use orq_core::storage::StorageRoots;
use serde_json::{json, Value};

struct Fake {
    stored: Result<[Option<ProjectAgent>; 3], String>,
    saved: RefCell<Vec<ProjectSettings>>,
}

impl ProjectsProvider for Fake {
    fn projects(&self) -> Result<Value, String> {
        Ok(json!([]))
    }

    fn design_agents(&self, _id: &str) -> Result<Option<[Option<ProjectAgent>; 3]>, String> {
        self.stored.clone().map(Some)
    }

    fn save_project_settings(
        &self,
        _id: &str,
        _revision: u64,
        settings: &ProjectSettings,
    ) -> Result<ProjectSettingsSave, String> {
        self.saved.borrow_mut().push(settings.clone());
        Ok(ProjectSettingsSave::Saved(json!({"revision": 1})))
    }
}

fn roots(tag: &str) -> StorageRoots {
    let base = orq_test_support::process_temp_dir()
        .join(format!("orq-keepsdesignroles-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let roots = StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    std::fs::write(roots.config_file(), "remote_actions = true\n").unwrap();
    roots
}

fn save(roots: &StorageRoots, fake: &Fake) -> (u16, Value) {
    let body = json!({"implementer": null, "reviewer": null, "delivery": "review", "max_active_runs": null, "min_free_disk_gb": null, "revision": 0});
    let request = Request {
        method: "POST",
        path: "/api/projects/alpha/settings",
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let reply = handle_with_body(
        roots,
        &RemoteConfig {
            token: "tok".into(),
        },
        "p",
        "p",
        &request,
        body.to_string().as_bytes(),
        fake,
    );
    (reply.status, reply.body)
}

fn agent(harness: &str, model: &str, effort: Option<&str>) -> ProjectAgent {
    ProjectAgent {
        harness: harness.into(),
        model: model.into(),
        effort: effort.map(str::to_string),
    }
}

#[test]
fn a_save_keeps_the_stored_design_roles() {
    let roots = roots("kept");
    let stored = [
        Some(agent("pi", "openai/gpt-6.1-sol", Some("medium"))),
        Some(agent("claude", "opus", None)),
        Some(agent("pi", "openai/gpt-6.1-sol", Some("high"))),
    ];
    let fake = Fake {
        stored: Ok(stored.clone()),
        saved: RefCell::default(),
    };
    assert_eq!(
        save(&roots, &fake),
        (200, json!({"settings": {"revision": 1}}))
    );
    let saved = fake.saved.into_inner();
    assert_eq!(saved.len(), 1);
    assert_eq!(
        [
            saved[0].design_preparer.clone(),
            saved[0].design_reviewer.clone(),
            saved[0].design_verifier.clone()
        ],
        stored
    );
}

#[test]
fn when_the_stored_design_roles_cannot_be_read_nothing_is_saved() {
    let roots = roots("unread");
    let fake = Fake {
        stored: Err("/home/me/.local/share/orq/orq.db is locked".into()),
        saved: RefCell::default(),
    };
    assert_eq!(
        save(&roots, &fake),
        (
            500,
            json!({"error": "the stored settings could not be read"})
        )
    );
    assert!(fake.saved.into_inner().is_empty(), "nothing was saved");
}
