//! `POST /api/projects/{id}/settings` with `delivery_review` turns a project's delivery review on or off; a
//! save that leaves it out (an older page) keeps what is stored, and a project with nothing stored reviews.
//! `resume_stopped_runs` and `send_back_finished_runs` are saved the same way, and a project with nothing
//! stored has them off.

use std::cell::RefCell;

use orq_core::project_settings::ProjectSettings;
use orq_core::remote_inbox::{
    handle_with_body, ProjectSettingsSave, ProjectsProvider, RemoteConfig, Request,
};
use orq_core::storage::StorageRoots;
use serde_json::{json, Value};

struct Fake {
    /// What `project_settings` gives for the project; `None` is no record.
    stored: Option<Value>,
    saved: RefCell<Vec<ProjectSettings>>,
}

impl ProjectsProvider for Fake {
    fn projects(&self) -> Result<Value, String> {
        Ok(json!([]))
    }

    fn project_settings(&self, _id: &str) -> Result<Option<Value>, String> {
        Ok(self.stored.clone())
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

fn fake(stored: Option<Value>) -> Fake {
    Fake {
        stored,
        saved: RefCell::new(Vec::new()),
    }
}

fn roots(tag: &str) -> StorageRoots {
    let base = orq_test_support::process_temp_dir().join(format!(
        "orq-deliveryreviewinbox-{}-{tag}",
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

fn save(roots: &StorageRoots, fake: &Fake, extra: Value) -> (u16, Value) {
    let mut body = json!({"implementer": null, "reviewer": null, "delivery": "review", "max_active_runs": null, "min_free_disk_gb": null, "revision": 0});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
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

fn saved(fake: &Fake) -> Vec<bool> {
    fake.saved
        .borrow()
        .iter()
        .map(|settings| settings.delivery_review)
        .collect()
}

#[test]
fn a_save_turns_the_delivery_review_off_and_on_again() {
    let roots = roots("toggle");
    let on = fake(Some(json!({"delivery_review": true})));
    assert_eq!(save(&roots, &on, json!({"delivery_review": false})).0, 200);
    let off = fake(Some(json!({"delivery_review": false})));
    assert_eq!(save(&roots, &off, json!({"delivery_review": true})).0, 200);
    assert_eq!((saved(&on), saved(&off)), (vec![false], vec![true]));
}

#[test]
fn a_save_that_leaves_the_delivery_review_out_keeps_what_is_stored() {
    let roots = roots("kept");
    let off = fake(Some(json!({"delivery_review": false})));
    assert_eq!(save(&roots, &off, json!({})).0, 200);
    let none = fake(None);
    assert_eq!(save(&roots, &none, json!({})).0, 200);
    assert_eq!((saved(&off), saved(&none)), (vec![false], vec![true]));
}

#[test]
fn a_save_sets_what_orq_does_by_itself_keeps_it_when_left_out_and_refuses_anything_else() {
    let roots = roots("by-itself");
    type Read = fn(&ProjectSettings) -> bool;
    let settings: [(&str, Read); 2] = [
        ("resume_stopped_runs", |s| s.resume_stopped_runs),
        ("send_back_finished_runs", |s| s.send_back_finished_runs),
    ];
    for (key, read) in settings {
        let stored = |on: bool| Some(json!({ key: on }));
        let cases = [
            (None, json!({ key: true }), Some(true)),
            (stored(true), json!({ key: false }), Some(false)),
            (stored(true), json!({}), Some(true)),
            (None, json!({}), Some(false)),
            (stored(true), json!({ key: "no" }), None),
        ];
        for (stored, sent, expected) in cases {
            let case = format!("{key}: stored {stored:?}, sent {sent}");
            let project = fake(stored);
            let (status, body) = save(&roots, &project, sent);
            let wanted = if expected.is_some() { 200 } else { 400 };
            assert_eq!(status, wanted, "{case}: {body}");
            let saved: Vec<bool> = project.saved.borrow().iter().map(read).collect();
            assert_eq!(saved, expected.into_iter().collect::<Vec<_>>(), "{case}");
        }
    }
}

#[test]
fn a_delivery_review_that_is_not_on_or_off_is_refused() {
    let roots = roots("refused");
    let any = fake(None);
    let (status, body) = save(&roots, &any, json!({"delivery_review": "yes"}));
    assert_eq!(status, 400, "{body}");
    assert!(saved(&any).is_empty());
}
