//! `POST /api/projects/{id}/settings` with `session_allow` saves the commands a project's run sessions may
//! run beside orq's own to its private run settings: a bad form is refused with its reason and nothing
//! saved, orq.db refusing puts the settings back, and changing the list needs a step-up.

use std::cell::RefCell;

use orq_core::project_settings::ProjectSettings;
use orq_core::remote_inbox::{
    handle_with_body, step_up_action, ProjectSettingsSave, ProjectsProvider, RemoteConfig, Request,
};
use orq_core::storage::StorageRoots;
use serde_json::{json, Value};

struct Fake {
    /// The project's current list, as its settings answer gives it.
    current: Vec<String>,
    /// The private file's text before a save; `None` is no file.
    before: Option<String>,
    answer: fn() -> Result<ProjectSettingsSave, String>,
    saved: RefCell<Vec<Vec<String>>>,
    restored: RefCell<Vec<Option<String>>>,
}

fn fake(answer: fn() -> Result<ProjectSettingsSave, String>) -> Fake {
    Fake {
        current: Vec::new(),
        before: Some("# mine\n".into()),
        answer,
        saved: RefCell::default(),
        restored: RefCell::default(),
    }
}

impl ProjectsProvider for Fake {
    fn projects(&self) -> Result<Value, String> {
        Ok(json!([]))
    }

    fn design_agents(
        &self,
        _id: &str,
    ) -> Result<Option<[Option<orq_core::project_settings::ProjectAgent>; 3]>, String> {
        Ok(Some([None, None, None]))
    }

    fn project_settings(&self, _id: &str) -> Result<Option<Value>, String> {
        Ok(Some(
            json!({"session_allow": self.current, "after_merge": "ask"}),
        ))
    }

    fn session_allow_refusal(&self, forms: &[String]) -> Option<String> {
        forms
            .iter()
            .find(|form| form.starts_with("sudo"))
            .map(|form| format!("session.allow {form:?} starts with sudo, which a run never uses"))
    }

    fn save_session_allow(&self, _id: &str, forms: &[String]) -> Result<Option<String>, String> {
        self.saved.borrow_mut().push(forms.to_vec());
        Ok(self.before.clone())
    }

    fn restore_session_allow(&self, _id: &str, previous: Option<String>) -> Result<(), String> {
        self.restored.borrow_mut().push(previous);
        Ok(())
    }

    fn save_project_settings(
        &self,
        _id: &str,
        _revision: u64,
        _settings: &ProjectSettings,
    ) -> Result<ProjectSettingsSave, String> {
        (self.answer)()
    }
}

fn roots(tag: &str) -> StorageRoots {
    let base = orq_test_support::process_temp_dir().join(format!(
        "orq-sessionallowinbox-{}-{tag}",
        std::process::id()
    ));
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

fn body(session_allow: Value) -> String {
    json!({"implementer": null, "reviewer": null, "delivery": "review", "max_active_runs": null, "min_free_disk_gb": null, "session_allow": session_allow, "revision": 0}).to_string()
}

fn save(roots: &StorageRoots, fake: &Fake, session_allow: Value) -> (u16, Value) {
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
        body(session_allow).as_bytes(),
        fake,
    );
    (reply.status, reply.body)
}

#[test]
fn a_saved_list_reaches_the_private_settings_and_is_answered_back() {
    let roots = roots("saved");
    let taken = fake(|| Ok(ProjectSettingsSave::Saved(json!({"revision": 1}))));

    let (status, body) = save(&roots, &taken, json!(["npm run webpack", "uv lock *"]));

    assert_eq!(status, 200, "{body}");
    assert_eq!(
        *taken.saved.borrow(),
        vec![vec!["npm run webpack".to_string(), "uv lock *".to_string()]]
    );
    assert_eq!(
        body["settings"]["session_allow"],
        json!(["npm run webpack", "uv lock *"])
    );
    assert!(taken.restored.borrow().is_empty());
}

#[test]
fn a_bad_form_is_refused_with_its_reason_and_nothing_is_saved() {
    let roots = roots("refused");
    let refused = fake(|| Ok(ProjectSettingsSave::Saved(json!({"revision": 1}))));

    let (status, body) = save(&roots, &refused, json!(["npm run webpack", "sudo npm ci"]));

    assert_eq!(status, 422, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("starts with sudo"),
        "{body}"
    );
    assert!(refused.saved.borrow().is_empty());

    for not_a_list in [json!("npm ci"), json!([7]), json!(null)] {
        let (status, body) = save(&roots, &refused, not_a_list);
        assert_eq!(status, 400, "{body}");
    }
    assert!(refused.saved.borrow().is_empty());
}

#[test]
fn when_orq_db_takes_nothing_the_private_settings_are_put_back() {
    let roots = roots("put-back");
    let conflict = fake(|| Ok(ProjectSettingsSave::Conflict));

    assert_eq!(save(&roots, &conflict, json!(["uv lock"])).0, 409);

    assert_eq!(
        *conflict.restored.borrow(),
        vec![Some("# mine\n".to_string())]
    );
}

#[test]
fn changing_the_list_needs_a_step_up_and_sending_it_unchanged_does_not() {
    let path = "/api/projects/alpha/settings";
    let provider = Fake {
        current: vec!["uv lock".into()],
        ..fake(|| Ok(ProjectSettingsSave::Conflict))
    };

    let changed = body(json!(["uv lock", "npm run webpack"]));
    assert_eq!(
        step_up_action("POST", path, changed.as_bytes(), Some(&provider)),
        Some("project.session_allow")
    );
    let emptied = body(json!([]));
    assert_eq!(
        step_up_action("POST", path, emptied.as_bytes(), Some(&provider)),
        Some("project.session_allow")
    );

    let same = body(json!(["uv lock"]));
    assert_eq!(
        step_up_action("POST", path, same.as_bytes(), Some(&provider)),
        None
    );
    let left_out = json!({"delivery": "review", "revision": 0}).to_string();
    assert_eq!(
        step_up_action("POST", path, left_out.as_bytes(), Some(&provider)),
        None
    );
}
