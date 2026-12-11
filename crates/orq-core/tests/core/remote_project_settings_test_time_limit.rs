//! `POST /api/projects/{id}/settings` with `test_time_limit_minutes` saves the project's test time limit, in
//! seconds, as `maxAdapterTimeoutSeconds` in its .tdd-config.json before orq.db; a limit outside 10-120 minutes
//! is refused, and when orq.db then takes nothing the config is put back to exactly the text the write replaced.

use std::cell::RefCell;

use orq_core::project_settings::ProjectSettings;
use orq_core::remote_inbox::{
    handle_with_body, ProjectSettingsSave, ProjectsProvider, RemoteConfig, Request,
};
use orq_core::storage::StorageRoots;
use serde_json::{json, Value};

/// A failure reason naming a path on this machine, which no answer may carry.
const SECRET_REASON: &str = "/home/someone/private/.tdd-config.json: denied";

struct Fake {
    /// The config's text before a limit save; `None` is no file.
    before: Option<String>,
    answer: fn() -> Result<ProjectSettingsSave, String>,
    /// The provider calls that fail, by name.
    failing: &'static [&'static str],
    saved: RefCell<Vec<u64>>,
    restored: RefCell<Vec<Option<String>>>,
    /// Every provider call that writes or puts back, in order.
    calls: RefCell<Vec<&'static str>>,
}

fn fake(answer: fn() -> Result<ProjectSettingsSave, String>) -> Fake {
    failing(answer, &[])
}

fn failing(
    answer: fn() -> Result<ProjectSettingsSave, String>,
    failing: &'static [&'static str],
) -> Fake {
    Fake {
        before: Some("{\"adapter\":\"cargo-adapter\"}".into()),
        answer,
        failing,
        saved: RefCell::new(Vec::new()),
        restored: RefCell::new(Vec::new()),
        calls: RefCell::new(Vec::new()),
    }
}

impl Fake {
    fn call(&self, name: &'static str) -> Result<(), String> {
        self.calls.borrow_mut().push(name);
        if self.failing.contains(&name) {
            Err(SECRET_REASON.to_string())
        } else {
            Ok(())
        }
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

    fn save_design_review(&self, _id: &str, _review: &str) -> Result<Option<String>, String> {
        self.call("save_design_review")
            .map(|()| Some("[design]\nreview = \"session\"\n".to_string()))
    }

    fn restore_design_review(&self, _id: &str, _previous: Option<String>) -> Result<(), String> {
        self.call("restore_design_review")
    }

    fn save_test_time_limit(&self, _id: &str, seconds: u64) -> Result<Option<String>, String> {
        self.call("save_test_time_limit")?;
        self.saved.borrow_mut().push(seconds);
        Ok(self.before.clone())
    }

    fn restore_test_time_limit(&self, _id: &str, previous: Option<String>) -> Result<(), String> {
        self.restored.borrow_mut().push(previous);
        self.call("restore_test_time_limit")
    }

    fn save_project_settings(
        &self,
        _id: &str,
        _revision: u64,
        _settings: &ProjectSettings,
    ) -> Result<ProjectSettingsSave, String> {
        self.calls.borrow_mut().push("save_project_settings");
        (self.answer)()
    }
}

fn roots(tag: &str) -> StorageRoots {
    let base = orq_test_support::process_temp_dir()
        .join(format!("orq-testlimitinbox-{}-{tag}", std::process::id()));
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

fn save(roots: &StorageRoots, fake: &Fake, minutes: Value) -> (u16, Value) {
    let body = json!({"implementer": null, "reviewer": null, "delivery": "review", "max_active_runs": null, "min_free_disk_gb": null, "test_time_limit_minutes": minutes, "revision": 0});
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

#[test]
fn a_test_time_limit_of_10_to_120_minutes_is_saved_in_seconds_and_any_other_is_refused() {
    let roots = roots("range");
    for minutes in [10, 40, 120] {
        let taken = fake(|| Ok(ProjectSettingsSave::Saved(json!({"revision": 1}))));
        let (status, body) = save(&roots, &taken, json!(minutes));
        assert_eq!(status, 200, "{body}");
        assert_eq!(*taken.saved.borrow(), vec![minutes * 60]);
        assert_eq!(
            body["settings"]["test_time_limit_minutes"], minutes,
            "{body}"
        );
        assert!(taken.restored.borrow().is_empty());
    }
    for minutes in [
        json!(9),
        json!(121),
        json!(0),
        json!(-30),
        json!(30.5),
        json!("30"),
        json!(null),
    ] {
        let refused = fake(|| Ok(ProjectSettingsSave::Saved(json!({"revision": 1}))));
        let (status, body) = save(&roots, &refused, minutes.clone());
        assert_eq!(status, 422, "{minutes}: {body}");
        assert_eq!(
            body["error"], "Test time limit must be 10 to 120 minutes",
            "{body}"
        );
        assert!(refused.saved.borrow().is_empty(), "{minutes}");
    }
}

#[test]
fn a_save_that_leaves_the_limit_out_does_not_touch_the_config() {
    let roots = roots("left-out");
    let taken = fake(|| Ok(ProjectSettingsSave::Saved(json!({"revision": 1}))));
    let body = json!({"implementer": null, "reviewer": null, "delivery": "review", "max_active_runs": null, "min_free_disk_gb": null, "revision": 0});
    let request = Request {
        method: "POST",
        path: "/api/projects/alpha/settings",
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let reply = handle_with_body(
        &roots,
        &RemoteConfig {
            token: "tok".into(),
        },
        "p",
        "p",
        &request,
        body.to_string().as_bytes(),
        &taken,
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(taken.saved.borrow().is_empty());
}

#[test]
fn a_limit_save_orq_db_refuses_puts_the_config_back_as_it_was() {
    let roots = roots("put-back");
    let conflict = fake(|| Ok(ProjectSettingsSave::Conflict));
    assert_eq!(save(&roots, &conflict, json!(30)).0, 409);
    assert_eq!(
        *conflict.restored.borrow(),
        vec![Some("{\"adapter\":\"cargo-adapter\"}".to_string())]
    );

    let failed = fake(|| Err("disk".into()));
    assert_eq!(save(&roots, &failed, json!(30)).0, 500);
    assert_eq!(failed.restored.borrow().len(), 1);
}

/// A save sending both the design review and the test time limit.
fn save_both(roots: &StorageRoots, fake: &Fake) -> (u16, Value) {
    let body = json!({"implementer": null, "reviewer": null, "delivery": "review", "max_active_runs": null, "min_free_disk_gb": null, "design_review": "rounds", "test_time_limit_minutes": 30, "revision": 0});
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
    assert!(
        !reply.body.to_string().contains("someone"),
        "no reason names a path: {}",
        reply.body
    );
    (reply.status, reply.body)
}

#[test]
fn a_limit_that_cannot_be_saved_puts_the_design_review_back_and_leaves_orq_db_alone() {
    let roots = roots("both-config-fails");
    let fails = failing(
        || Ok(ProjectSettingsSave::Saved(json!({"revision": 1}))),
        &["save_test_time_limit"],
    );
    assert_eq!(
        save_both(&roots, &fails),
        (
            500,
            json!({"error": "the test time limit could not be saved"})
        )
    );
    assert_eq!(
        *fails.calls.borrow(),
        [
            "save_design_review",
            "save_test_time_limit",
            "restore_design_review"
        ]
    );
}

#[test]
fn a_save_orq_db_refuses_or_fails_puts_back_the_limit_then_the_design_review() {
    let roots = roots("both-db-refuses");
    let conflict = fake(|| Ok(ProjectSettingsSave::Conflict));
    assert_eq!(save_both(&roots, &conflict).0, 409);
    let order = [
        "save_design_review",
        "save_test_time_limit",
        "save_project_settings",
        "restore_test_time_limit",
        "restore_design_review",
    ];
    assert_eq!(*conflict.calls.borrow(), order);

    let failed = fake(|| Err(SECRET_REASON.into()));
    assert_eq!(
        save_both(&roots, &failed),
        (
            500,
            json!({"error": "the project's settings could not be saved"})
        )
    );
    assert_eq!(*failed.calls.borrow(), order);
}

#[test]
fn every_put_back_is_tried_even_when_one_fails_and_the_failure_is_answered() {
    let roots = roots("both-put-back-fails");
    let order = [
        "save_design_review",
        "save_test_time_limit",
        "save_project_settings",
        "restore_test_time_limit",
        "restore_design_review",
    ];
    for (fail, answer) in [
        (
            &["restore_test_time_limit"][..],
            "the test time limit could not be put back",
        ),
        (
            &["restore_design_review"][..],
            "the design review could not be put back",
        ),
        (
            &["restore_test_time_limit", "restore_design_review"][..],
            "the design review could not be put back",
        ),
    ] {
        let fails = failing(|| Ok(ProjectSettingsSave::Conflict), fail);
        assert_eq!(
            save_both(&roots, &fails),
            (500, json!({"error": answer})),
            "{fail:?}"
        );
        assert_eq!(*fails.calls.borrow(), order, "{fail:?}");
    }
}
