//! A start from the web may choose the implementer and reviewer, as the popup's launch picker does. Only
//! profiles the picker lists are accepted, the CLI's eligibility rule still comes first, and the launcher
//! is handed the chosen profiles instead of the defaults.

use crate::support::{git_repo, plain_provider, send, setup_with_config, write_ledger, Setup};

use std::path::Path;
use std::sync::{Arc, Mutex};

use orq_core::remote_inbox::LaunchProfiles;
use orq_remote::projects::{LaunchError, RunLauncher};
use serde_json::{json, Value};

/// Notes each feature it was asked to start, with the profiles chosen for it.
#[derive(Default)]
pub struct Launcher {
    pub started: Mutex<Vec<(String, Option<LaunchProfiles>)>>,
}

impl RunLauncher for Launcher {
    fn start(&self, _repo: &Path, feature: &str) -> Result<String, LaunchError> {
        self.started
            .lock()
            .unwrap()
            .push((feature.to_string(), None));
        Ok("run-default".into())
    }

    fn start_with(
        &self,
        _repo: &Path,
        feature: &str,
        profiles: &LaunchProfiles,
    ) -> Result<String, LaunchError> {
        self.started
            .lock()
            .unwrap()
            .push((feature.to_string(), Some(profiles.clone())));
        Ok("run-chosen".into())
    }
}

/// A launcher that can only start with the defaults.
struct DefaultsOnly;

impl RunLauncher for DefaultsOnly {
    fn start(&self, _repo: &Path, _feature: &str) -> Result<String, LaunchError> {
        Ok("run-default".into())
    }
}

const CONFIG: &str = "remote_actions = true\n\n[models.opus]\nharness = \"claude\"\nmodel = \"opus\"\n\n[models.sonnet]\nharness = \"claude\"\nmodel = \"sonnet\"\n";

fn setup(label: &str) -> Setup {
    let s = setup_with_config(label, CONFIG);
    write_ledger(
        &git_repo(&s.scan, "alpha"),
        &[("ready", "pending", &[]), ("idea", "draft", &[])],
    );
    s
}

fn start(
    s: &Setup,
    launcher: Arc<dyn RunLauncher + Send + Sync>,
    feature: &str,
    body: &str,
) -> (u16, Value) {
    let provider = plain_provider(s).with_launcher(launcher);
    let path = format!("/api/projects/alpha/features/{feature}/runs");
    send(&s.roots, &provider, "POST", &path, body.as_bytes())
}

const CHOSEN: &str = r#"{"implementer": "opus", "reviewer": "sonnet"}"#;

#[test]
fn the_chosen_profiles_reach_the_launcher_only_when_the_picker_lists_them() {
    let s = setup("run-start-options");
    let launcher = Arc::new(Launcher::default());
    assert_eq!(
        start(&s, launcher.clone(), "ready", CHOSEN),
        (202, json!({"run": "run-chosen"}))
    );
    assert_eq!(
        start(&s, launcher.clone(), "ready", "{}"),
        (202, json!({"run": "run-default"}))
    );
    assert_eq!(
        start(
            &s,
            launcher.clone(),
            "ready",
            r#"{"implementer": "gpt", "reviewer": "sonnet"}"#
        ),
        (
            409,
            json!({"error": "the profile gpt is not defined in the model profiles"})
        )
    );
    assert_eq!(
        start(
            &s,
            launcher.clone(),
            "ready",
            r#"{"implementer": "opus", "reviewer": "haiku"}"#
        ),
        (
            409,
            json!({"error": "the profile haiku is not defined in the model profiles"})
        )
    );
    assert_eq!(
        start(&s, launcher.clone(), "idea", CHOSEN),
        (
            409,
            json!({"error": "feature is draft, only a pending feature can start a run"})
        )
    );
    assert_eq!(
        start(&s, launcher.clone(), "nothing-like-it", CHOSEN).0,
        404
    );
    let chosen = LaunchProfiles {
        implementer: "opus".into(),
        reviewer: "sonnet".into(),
    };
    assert_eq!(
        *launcher.started.lock().unwrap(),
        [
            ("ready".to_string(), Some(chosen)),
            ("ready".to_string(), None)
        ]
    );

    // A launcher that can only use the defaults says so instead of ignoring the choice.
    assert_eq!(
        start(&s, Arc::new(DefaultsOnly), "ready", CHOSEN),
        (
            409,
            json!({"error": "this server cannot choose the profiles"})
        )
    );
}
