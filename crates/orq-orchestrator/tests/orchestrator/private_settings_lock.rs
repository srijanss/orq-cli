//! Every writer of a repository's private run settings (`.git/orq/run.toml`) takes one lock, which a
//! save that may have to be put back holds from its write to its put back, so the put back never
//! erases what another writer saved meanwhile.

use std::fs;
use std::sync::mpsc;
use std::time::Duration;

use orq_orchestrator::{
    lock_private_settings, private_settings_waiters, restore_private_settings,
    save_design_review_setting, save_mcp_servers_setting, save_session_allow_setting,
    DesignReviewBy,
};
use orq_test_support::GitFixture;

#[test]
fn an_mcp_save_made_while_a_review_save_is_open_waits_for_its_put_back_and_survives_it() {
    let repo = GitFixture::new();
    let root = repo.root().to_path_buf();
    let path = root.join(".git/orq/run.toml");

    let lock = lock_private_settings(&root).unwrap();
    let previous = save_design_review_setting(&root, DesignReviewBy::Session).unwrap();
    let (saved, mcp_saved) = mpsc::channel();
    let mcp = std::thread::spawn({
        let root = root.clone();
        move || {
            save_mcp_servers_setting(&root, &["playwright".to_string()]).unwrap();
            saved.send(()).unwrap();
        }
    });
    // The MCP save has reached the lock, and waits there, before the review is put back.
    wait_until_one_waits(&root);
    assert!(
        mcp_saved.try_recv().is_err(),
        "the MCP save did not wait for the open review save"
    );
    // orq.db refused the review save, so it is put back while the MCP save still waits.
    restore_private_settings(&root, previous.as_deref()).unwrap();
    drop(lock);
    mcp.join().unwrap();

    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("playwright"), "{text}");
    assert!(!text.contains("review"), "{text}");
}

#[test]
fn a_thread_waiting_for_the_lock_is_counted_as_waiting_until_it_holds_it() {
    let repo = GitFixture::new();
    let root = repo.root().to_path_buf();
    assert_eq!(private_settings_waiters(&root).unwrap(), 0);

    let lock = lock_private_settings(&root).unwrap();
    // The thread holding it never waits on itself.
    drop(lock_private_settings(&root).unwrap());
    assert_eq!(private_settings_waiters(&root).unwrap(), 0);
    let (held, other_held) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let other = std::thread::spawn({
        let root = root.clone();
        move || {
            let _lock = lock_private_settings(&root).unwrap();
            held.send(()).unwrap();
            released.recv().unwrap();
        }
    });
    wait_until_one_waits(&root);
    assert_eq!(private_settings_waiters(&root).unwrap(), 1);
    drop(lock);
    other_held.recv().unwrap();
    assert_eq!(private_settings_waiters(&root).unwrap(), 0);
    release.send(()).unwrap();
    other.join().unwrap();
}

/// Waits until a thread of this process waits for the private settings lock of `root`.
fn wait_until_one_waits(root: &std::path::Path) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while private_settings_waiters(root).unwrap() == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "no writer ever waited for the lock"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A project whose settings handler writes the real private settings of `root`; while orq.db is asked,
/// another writer saves the MCP servers, and orq.db then refuses the save.
struct RefusingProject {
    root: std::path::PathBuf,
    mcp: std::cell::RefCell<Option<std::thread::JoinHandle<Result<(), String>>>>,
}

impl orq_core::remote_inbox::ProjectsProvider for RefusingProject {
    fn projects(&self) -> Result<serde_json::Value, String> {
        Ok(serde_json::json!([]))
    }

    fn design_agents(
        &self,
        _id: &str,
    ) -> Result<Option<[Option<orq_core::project_settings::ProjectAgent>; 3]>, String> {
        Ok(Some([None, None, None]))
    }

    fn lock_private_settings(&self, _id: &str) -> Result<Option<Box<dyn std::any::Any>>, String> {
        Ok(Some(Box::new(lock_private_settings(&self.root)?)))
    }

    fn save_session_allow(&self, _id: &str, forms: &[String]) -> Result<Option<String>, String> {
        save_session_allow_setting(&self.root, forms)
    }

    fn restore_session_allow(&self, _id: &str, previous: Option<String>) -> Result<(), String> {
        restore_private_settings(&self.root, previous.as_deref())
    }

    fn save_project_settings(
        &self,
        _id: &str,
        _revision: u64,
        _settings: &orq_core::project_settings::ProjectSettings,
    ) -> Result<orq_core::remote_inbox::ProjectSettingsSave, String> {
        let root = self.root.clone();
        *self.mcp.borrow_mut() = Some(std::thread::spawn(move || {
            save_mcp_servers_setting(&root, &["playwright".to_string()])
        }));
        // The other writer has reached the lock, and waits there, before orq.db refuses.
        wait_until_one_waits(&self.root);
        Ok(orq_core::remote_inbox::ProjectSettingsSave::Conflict)
    }
}

#[test]
fn a_settings_save_whose_session_commands_are_put_back_after_orq_db_refuses_keeps_an_mcp_save_made_meanwhile(
) {
    use orq_core::remote_inbox::{handle_with_body, RemoteConfig, Request};
    let repo = GitFixture::new();
    let base = orq_test_support::process_temp_dir()
        .join(format!("orq-privatesettingslock-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let roots = orq_core::storage::StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    fs::write(roots.config_file(), "remote_actions = true\n").unwrap();
    let project = RefusingProject {
        root: repo.root().to_path_buf(),
        mcp: Default::default(),
    };

    let body = serde_json::json!({"implementer": null, "reviewer": null, "delivery": "review", "max_active_runs": null, "min_free_disk_gb": null, "session_allow": ["uv lock"], "revision": 0});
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
        &project,
    );
    assert_eq!(reply.status, 409, "{}", reply.body);
    let mcp = project.mcp.borrow_mut().take().expect("orq.db was asked");
    mcp.join().unwrap().unwrap();

    let text = fs::read_to_string(repo.root().join(".git/orq/run.toml")).unwrap();
    assert!(text.contains("playwright"), "{text}");
    assert!(!text.contains("uv lock"), "{text}");
}

#[test]
fn the_lock_is_a_file_lock_so_writers_in_other_processes_wait_too_until_its_last_hold_ends() {
    let repo = GitFixture::new();
    let root = repo.root().to_path_buf();
    let other = || {
        fs::File::open(root.join(".git/orq/run.toml.lock"))
            .unwrap()
            .try_lock()
    };

    let outer = lock_private_settings(&root).unwrap();
    // The thread holding it takes it again, as each writer does, without waiting on itself.
    let inner = lock_private_settings(&root).unwrap();
    assert!(matches!(other(), Err(fs::TryLockError::WouldBlock)));
    drop(inner);
    assert!(
        matches!(other(), Err(fs::TryLockError::WouldBlock)),
        "freed while the outer hold is live"
    );
    drop(outer);
    // A command another thread starts meanwhile holds a copy of the file until it runs, so the
    // release can lag a moment behind the drop.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while other().is_err() {
        assert!(
            std::time::Instant::now() < deadline,
            "still locked after the last hold ended"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
