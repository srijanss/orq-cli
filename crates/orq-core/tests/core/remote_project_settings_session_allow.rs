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

/// A provider whose design review and session commands share one private file, as the real one's do,
/// and whose test time limit has its own config; it logs each call, and the steps in `fails` fail.
struct Shared {
    private: RefCell<Option<String>>,
    config: RefCell<Option<String>>,
    fails: &'static [&'static str],
    answer: fn() -> Result<ProjectSettingsSave, String>,
    calls: RefCell<Vec<&'static str>>,
}

impl Shared {
    fn new(
        private: Option<&str>,
        fails: &'static [&'static str],
        answer: fn() -> Result<ProjectSettingsSave, String>,
    ) -> Self {
        Shared {
            private: RefCell::new(private.map(str::to_string)),
            config: RefCell::new(Some("{\"x\": 1}".into())),
            fails,
            answer,
            calls: RefCell::default(),
        }
    }

    /// Logs `step`; when it fails, says so without touching anything.
    fn step(&self, step: &'static str) -> Result<(), String> {
        self.calls.borrow_mut().push(step);
        if self.fails.contains(&step) {
            Err(format!("{step} failed"))
        } else {
            Ok(())
        }
    }

    fn append(
        &self,
        file: &RefCell<Option<String>>,
        step: &'static str,
        line: String,
    ) -> Result<Option<String>, String> {
        self.step(step)?;
        let previous = file.borrow().clone();
        *file.borrow_mut() = Some(previous.clone().unwrap_or_default() + &line);
        Ok(previous)
    }

    fn put(
        &self,
        file: &RefCell<Option<String>>,
        step: &'static str,
        previous: Option<String>,
    ) -> Result<(), String> {
        self.step(step)?;
        *file.borrow_mut() = previous;
        Ok(())
    }
}

impl ProjectsProvider for Shared {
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
        Ok(Some(json!({"session_allow": [], "after_merge": "ask"})))
    }

    fn save_design_review(&self, _id: &str, review: &str) -> Result<Option<String>, String> {
        self.append(&self.private, "save review", format!("review = {review}\n"))
    }

    fn restore_design_review(&self, _id: &str, previous: Option<String>) -> Result<(), String> {
        self.put(&self.private, "restore review", previous)
    }

    fn save_session_allow(&self, _id: &str, forms: &[String]) -> Result<Option<String>, String> {
        self.append(
            &self.private,
            "save session",
            format!("allow = {forms:?}\n"),
        )
    }

    fn restore_session_allow(&self, _id: &str, previous: Option<String>) -> Result<(), String> {
        self.put(&self.private, "restore session", previous)
    }

    fn save_test_time_limit(&self, _id: &str, seconds: u64) -> Result<Option<String>, String> {
        self.append(&self.config, "save limit", format!("{seconds}"))
    }

    fn restore_test_time_limit(&self, _id: &str, previous: Option<String>) -> Result<(), String> {
        self.put(&self.config, "restore limit", previous)
    }

    fn save_project_settings(
        &self,
        _id: &str,
        _revision: u64,
        _settings: &ProjectSettings,
    ) -> Result<ProjectSettingsSave, String> {
        self.calls.borrow_mut().push("save orq.db");
        (self.answer)()
    }
}

fn save_all(roots: &StorageRoots, provider: &Shared) -> (u16, Value) {
    let request = Request {
        method: "POST",
        path: "/api/projects/alpha/settings",
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let body = json!({"implementer": null, "reviewer": null, "delivery": "review", "max_active_runs": null, "min_free_disk_gb": null, "design_review": "rounds", "session_allow": ["uv lock"], "test_time_limit_minutes": 30, "revision": 0}).to_string();
    let reply = handle_with_body(
        roots,
        &RemoteConfig {
            token: "tok".into(),
        },
        "p",
        "p",
        &request,
        body.as_bytes(),
        provider,
    );
    (reply.status, reply.body)
}

/// Saved together, the review, the session's commands and the test limit are each put back, in the
/// reverse of their saving, when orq.db takes nothing: the private file is again byte for byte what
/// it was, a file that was not there is not there again, and the config is as it was.
#[test]
fn a_combined_save_orq_db_refuses_puts_every_file_back_byte_for_byte_in_reverse_order() {
    let roots = roots("combined-conflict");
    for before in [Some("# mine\n[session]\nallow = [\"make\"]\n"), None] {
        let provider = Shared::new(before, &[], || Ok(ProjectSettingsSave::Conflict));

        assert_eq!(save_all(&roots, &provider).0, 409);

        assert_eq!(provider.private.borrow().as_deref(), before);
        assert_eq!(provider.config.borrow().as_deref(), Some("{\"x\": 1}"));
        assert_eq!(
            *provider.calls.borrow(),
            [
                "save review",
                "save session",
                "save limit",
                "save orq.db",
                "restore limit",
                "restore session",
                "restore review"
            ]
        );
    }
}

/// A save that fails part way puts back what was already saved, and orq.db is never asked.
#[test]
fn a_combined_save_failing_at_the_session_or_the_test_limit_puts_back_what_was_saved() {
    let roots = roots("combined-failed");
    let cases: [(&'static [&'static str], &[&str]); 2] = [
        (&["save session"], &["restore review"]),
        (&["save limit"], &["restore session", "restore review"]),
    ];
    for (fails, puts_back) in cases {
        let provider = Shared::new(Some("# mine\n"), fails, || {
            Ok(ProjectSettingsSave::Saved(json!({"revision": 1})))
        });

        let (status, body) = save_all(&roots, &provider);

        assert_eq!(status, 500, "{body}");
        assert_eq!(
            provider.private.borrow().as_deref(),
            Some("# mine\n"),
            "{fails:?}"
        );
        let calls = provider.calls.borrow();
        assert!(!calls.contains(&"save orq.db"), "{calls:?}");
        assert!(calls.ends_with(puts_back), "{fails:?}: {calls:?}");
    }
}

/// The session's put back failing does not leave the review's undone: the review's put back still runs,
/// and it restores the whole private file, before the failure is answered.
#[test]
fn when_the_sessions_put_back_fails_the_reviews_put_back_still_restores_the_private_file() {
    let roots = roots("put-back-fails");
    for answer in [
        (|| Ok(ProjectSettingsSave::Conflict)) as fn() -> Result<ProjectSettingsSave, String>,
        || Err("orq.db is locked".into()),
    ] {
        let provider = Shared::new(Some("# mine\n"), &["restore session"], answer);

        let (status, body) = save_all(&roots, &provider);

        assert_eq!(status, 500, "{body}");
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .contains("could not be put back"),
            "{body}"
        );
        assert!(
            provider.calls.borrow().contains(&"restore review"),
            "{:?}",
            provider.calls.borrow()
        );
        assert_eq!(provider.private.borrow().as_deref(), Some("# mine\n"));
    }
    let provider = Shared::new(Some("# mine\n"), &["save limit", "restore session"], || {
        Ok(ProjectSettingsSave::Conflict)
    });
    assert_eq!(save_all(&roots, &provider).0, 500);
    assert_eq!(
        provider.private.borrow().as_deref(),
        Some("# mine\n"),
        "{:?}",
        provider.calls.borrow()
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
