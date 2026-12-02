//! A run's page says which implementer it used, the effort and model it ran with, and where each came from
//! (the run's flag or setting, the feature, or the profile): the API gives them from the run's stored profile.

use crate::web_deps;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use orq_core::remote_inbox::{handle_with, RemoteConfig, Request};
use orq_core::storage::StorageRoots;
use orq_orchestrator::{RoleProfile, RunRecord, RunStore};
use orq_remote::projects::StoreProjects;
use serde_json::{json, Value};

struct Fixture {
    roots: StorageRoots,
    scan: PathBuf,
    store: RunStore,
    project: String,
}

fn fixture(name: &str) -> Fixture {
    let base = web_deps::private_temp_dir(name);
    let roots = StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    let scan = base.join("code");
    let alpha = scan.join("alpha");
    std::fs::create_dir_all(&alpha).unwrap();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&alpha)
        .status()
        .unwrap()
        .success());
    let project = orq_git::project_id(&orq_git::resolve_project(&alpha).unwrap());
    let store = RunStore::new(&roots.state);
    Fixture {
        roots,
        scan,
        store,
        project,
    }
}

impl Fixture {
    fn run(&self, id: &str, profiles: BTreeMap<String, RoleProfile>) {
        let record = RunRecord {
            run_id: id.into(),
            project_id: self.project.clone(),
            feature_id: "f-".to_string() + id,
            remote: String::new(),
            provider: String::new(),
            target_branch: "main".into(),
            base_sha: "a".repeat(40),
            branch: format!("orq/{id}"),
            worktree: self.roots.data.join("wt"),
            repository: String::new(),
            profiles,
            delivery: Default::default(),
        };
        self.store.create(&record).unwrap();
    }

    fn get(&self, path: &str) -> Value {
        let provider = StoreProjects::new(self.roots.clone(), self.scan.clone());
        let config = RemoteConfig {
            token: "tok".into(),
        };
        let request = Request {
            method: "GET",
            path,
            peer: "127.0.0.1".parse().unwrap(),
            authorization: Some("Bearer tok"),
        };
        let reply = handle_with(
            &self.roots,
            &config,
            "server-project",
            "server",
            &request,
            &provider,
        );
        assert_eq!(reply.status, 200, "{path}: {:?}", reply.body);
        serde_json::to_value(&reply.body).unwrap()
    }
}

fn profile(model: &str, thinking: Option<&str>, sources: Option<(&str, &str)>) -> RoleProfile {
    RoleProfile {
        harness: "claude".into(),
        model: model.into(),
        thinking: thinking.map(str::to_string),
        thinking_source: sources.map(|(thinking, _)| thinking.to_string()),
        model_source: sources.map(|(_, model)| model.to_string()),
    }
}

#[test]
fn a_run_s_detail_gives_its_implementer_s_effort_and_model_and_where_they_came_from() {
    let f = fixture("implementer-choice");
    let mut profiles = BTreeMap::new();
    profiles.insert(
        "implementer".to_string(),
        profile("opus", Some("high"), Some(("feature", "profile"))),
    );
    profiles.insert("reviewer".to_string(), profile("sonnet", None, None));
    f.run("r-chosen", profiles);
    // A run from before the sources were recorded, and one with no implementer profile at all.
    let mut older = BTreeMap::new();
    older.insert("implementer".to_string(), profile("haiku", None, None));
    f.run("r-older", older);
    f.run("r-none", BTreeMap::new());

    let detail = f.get("/api/projects/alpha/runs/r-chosen");
    assert_eq!(
        detail["run"]["implementer"],
        json!({"harness": "claude", "model": "opus", "thinking": "high", "thinking_source": "feature", "model_source": "profile"}),
        "{detail}"
    );
    let older = f.get("/api/projects/alpha/runs/r-older");
    assert_eq!(
        older["run"]["implementer"],
        json!({"harness": "claude", "model": "haiku", "thinking": null}),
        "{older}"
    );
    let none = f.get("/api/projects/alpha/runs/r-none");
    assert!(none["run"].get("implementer").is_none(), "{none}");
}

#[test]
fn a_run_s_implementer_is_redacted_before_the_api_gives_it() {
    let f = fixture("implementer-redacted");
    let secret = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let mut profiles = BTreeMap::new();
    profiles.insert(
        "implementer".to_string(),
        RoleProfile {
            harness: format!("claude {secret}"),
            model: format!("opus {secret}"),
            thinking: Some(format!("high {secret}")),
            thinking_source: Some(format!("feature {secret}")),
            model_source: Some(format!("flag {secret}")),
        },
    );
    f.run("r-secret", profiles);

    let detail = f.get("/api/projects/alpha/runs/r-secret");
    let implementer = &detail["run"]["implementer"];
    assert!(!implementer.to_string().contains(secret), "{implementer}");
    for key in [
        "harness",
        "model",
        "thinking",
        "thinking_source",
        "model_source",
    ] {
        assert!(implementer[key].is_string(), "{key}: {implementer}");
    }
}

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";
const SELECTOR: &str = "[data-run-implementer]";

/// The run page of `run`, after signing in; `None` when the web deps are missing.
fn run_page(run: Value) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let id = run["run_id"].as_str().unwrap().to_string();
    let body = json!({"status": 200, "json": {"run": run, "events": [], "next_cursor": null, "remote_actions": false}});
    let projects = json!({"status": 200, "json": {"projects": [{"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24}]}});
    let responses = vec![
        body,
        projects,
        json!({"status": 200, "stream": [], "end": "hold"}),
    ];
    let dir = env!("CARGO_MANIFEST_DIR");
    let scenario = json!({"url": format!("/projects/alpha/orchestrations/{id}"), "responses": responses, "steps": [{"submit": TOKEN}], "selectors": [SELECTOR], "token": TOKEN});
    let output = Command::new("node")
        .arg(format!("{dir}/tests/web_react_harness.mjs"))
        .arg(format!("{dir}/web/app.react.js"))
        .arg(scenario.to_string())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(serde_json::from_slice(&output.stdout).unwrap())
}

fn settled(out: &Value) -> &Value {
    &out["frames"].as_array().unwrap().last().unwrap()["settled"]
}

fn shown(out: &Value) -> Vec<String> {
    settled(out)["texts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .map(String::from)
        .collect()
}

fn run_row(id: &str, implementer: Option<Value>) -> Value {
    let mut row = json!({"run_id": id, "feature": "f-".to_string() + id, "state": "running", "stage": null, "started_at": null, "updated_at": null, "target_branch": "main"});
    if let Some(implementer) = implementer {
        row["implementer"] = implementer;
    }
    row
}

#[test]
fn the_run_page_shows_the_implementer_s_model_and_effort_with_where_each_came_from() {
    let chosen = run_row(
        "r-chosen",
        Some(
            json!({"harness": "claude", "model": "opus", "thinking": "high", "thinking_source": "feature", "model_source": "flag"}),
        ),
    );
    let Some(out) = run_page(chosen) else {
        return;
    };
    assert_eq!(settled(&out)["matches"][SELECTOR], 1, "{out}");
    let texts = shown(&out);
    assert!(
        texts.iter().any(|t| t
            == "Implementer: claude opus (from the run's flag), effort high (from the feature)"),
        "{texts:?}"
    );

    // A run that recorded no sources, and no effort, says only what it used.
    let older = run_row(
        "r-older",
        Some(json!({"harness": "claude", "model": "haiku", "thinking": null})),
    );
    let Some(out) = run_page(older) else {
        return;
    };
    assert!(
        shown(&out).iter().any(|t| t == "Implementer: claude haiku"),
        "{:?}",
        shown(&out)
    );

    let Some(out) = run_page(run_row("r-none", None)) else {
        return;
    };
    assert_eq!(settled(&out)["matches"][SELECTOR], 0, "{out}");
}
