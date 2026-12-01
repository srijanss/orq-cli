//! `POST /api/projects/{id}/settings` with `design_review` writes the review to the project's private run
//! settings before orq.db; when orq.db then takes nothing, the private settings are put back to exactly the
//! text the write replaced.

use std::cell::RefCell;

use orq_core::project_settings::ProjectSettings;
use orq_core::remote_inbox::{
    handle_with_body, ProjectSettingsSave, ProjectsProvider, RemoteConfig, Request,
};
use orq_core::storage::StorageRoots;
use serde_json::{json, Value};

struct Fake {
    /// The private file's text before a review save; `None` is no file.
    before: Option<String>,
    answer: fn() -> Result<ProjectSettingsSave, String>,
    restored: RefCell<Vec<Option<String>>>,
    restore_fails: bool,
}

fn fake(before: Option<String>, answer: fn() -> Result<ProjectSettingsSave, String>) -> Fake {
    Fake {
        before,
        answer,
        restored: RefCell::new(Vec::new()),
        restore_fails: false,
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
        Ok(self.before.clone())
    }

    fn restore_design_review(&self, _id: &str, previous: Option<String>) -> Result<(), String> {
        self.restored.borrow_mut().push(previous);
        if self.restore_fails {
            Err("/home/someone/.git/orq/run.toml: denied".into())
        } else {
            Ok(())
        }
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
        "orq-designreviewinbox-{}-{tag}",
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

fn save(roots: &StorageRoots, fake: &Fake) -> (u16, Value) {
    let body = json!({"implementer": null, "reviewer": null, "delivery": "review", "max_active_runs": null, "min_free_disk_gb": null, "design_review": "session", "revision": 0});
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
fn a_review_save_orq_db_refuses_puts_back_exactly_what_the_private_settings_were_and_a_taken_one_puts_back_nothing(
) {
    let roots = roots("put-back");
    for before in [
        None,
        Some("# mine\n[design]\nready_timeout_secs = 30\n".to_string()),
    ] {
        let conflict = fake(before.clone(), || Ok(ProjectSettingsSave::Conflict));
        assert_eq!(save(&roots, &conflict).0, 409);
        assert_eq!(*conflict.restored.borrow(), vec![before.clone()]);

        let failed = fake(before.clone(), || Err("disk".into()));
        assert_eq!(save(&roots, &failed).0, 500);
        assert_eq!(*failed.restored.borrow(), vec![before.clone()]);
    }

    let taken = fake(None, || {
        Ok(ProjectSettingsSave::Saved(json!({"revision": 1})))
    });
    let (status, body) = save(&roots, &taken);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["settings"]["design_review"], "session");
    assert!(taken.restored.borrow().is_empty());
}

/// Counts the saves between their review write and their orq.db write, keeping the most seen at once.
struct Overlap {
    inside: std::sync::atomic::AtomicUsize,
    most: std::sync::atomic::AtomicUsize,
}

impl ProjectsProvider for Overlap {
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
        use std::sync::atomic::Ordering::SeqCst;
        let now = self.inside.fetch_add(1, SeqCst) + 1;
        self.most.fetch_max(now, SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(40));
        Ok(None)
    }

    fn restore_design_review(&self, _id: &str, _previous: Option<String>) -> Result<(), String> {
        self.inside
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    fn save_project_settings(
        &self,
        _id: &str,
        _revision: u64,
        _settings: &ProjectSettings,
    ) -> Result<ProjectSettingsSave, String> {
        Ok(ProjectSettingsSave::Conflict)
    }
}

#[test]
fn review_saves_sent_at_once_are_made_one_after_another_so_a_put_back_never_overwrites_another() {
    let roots = roots("one-at-a-time");
    let overlap = Overlap {
        inside: 0.into(),
        most: 0.into(),
    };
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let body = json!({"implementer": null, "reviewer": null, "delivery": "review", "max_active_runs": null, "min_free_disk_gb": null, "design_review": "session", "revision": 0});
                let request = Request { method: "POST", path: "/api/projects/alpha/settings", peer: "127.0.0.1".parse().unwrap(), authorization: Some("Bearer tok") };
                let reply = handle_with_body(&roots, &RemoteConfig { token: "tok".into() }, "p", "p", &request, body.to_string().as_bytes(), &overlap);
                assert_eq!(reply.status, 409, "{}", reply.body);
            });
        }
    });
    assert_eq!(
        overlap.most.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "a save began before another was put back"
    );
}

#[test]
fn a_review_that_cannot_be_put_back_after_orq_db_refuses_is_answered_500_naming_no_path_and_audited(
) {
    let roots = roots("put-back-fails");
    for answer in [(|| Ok(ProjectSettingsSave::Conflict)) as fn() -> _, || {
        Err("disk".into())
    }] {
        let stuck = Fake {
            restore_fails: true,
            ..fake(None, answer)
        };
        let (status, body) = save(&roots, &stuck);
        assert_eq!(status, 500, "{body}");
        assert_eq!(
            body["error"], "the design review could not be put back",
            "{body}"
        );
        assert!(!body.to_string().contains("/home/someone"), "{body}");
        assert_eq!(stuck.restored.borrow().len(), 1);
    }
    let audit = orq_core::remote_audit::read(&roots, 10).unwrap();
    assert_eq!(audit.len(), 2, "{audit:?}");
    assert!(
        audit.iter().all(|line| line["outcome"] == "refused"
            && line["reason"]
                .as_str()
                .unwrap_or("")
                .contains("the design review could not be put back")),
        "{audit:?}"
    );
    assert!(!format!("{audit:?}").contains("/home/someone"), "{audit:?}");
}
