//! Draft with orq on a frontend feature whose design package is installed (`designs/<name>/`): the planning
//! session is told to read the package and write the build brief, and the saved draft keeps its
//! `Design package: <name>` line. Other drafts are planned as before. The planner is a fake CLI that
//! records its arguments and prints a marker.

use crate::web_deps;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use orq_core::remote_inbox::{handle_with_body, RemoteConfig, Request};
use orq_core::storage::StorageRoots;
use orq_remote::projects::StoreProjects;
use serde_json::{json, Value};

struct Setup {
    base: PathBuf,
    scan: PathBuf,
    roots: StorageRoots,
    agent: PathBuf,
}

const LEDGER: &str = r#"[{"featureName":"home","description":"The homepage.\n\nDesign package: egift-home\n","status":"draft"},{"featureName":"engine","description":"The engine.","status":"draft"}]"#;

/// A project alpha with the drafts `home` (naming package egift-home, installed) and `engine`, and a fake
/// planner answering `answer`.
fn setup(label: &str, answer: &Value) -> (Setup, PathBuf) {
    let base = web_deps::private_temp_dir(label);
    let roots = StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    std::fs::write(roots.config_file(), "remote_actions = true\n").unwrap();
    let s = Setup {
        scan: base.join("code"),
        agent: base.join("fake-claude"),
        base,
        roots,
    };
    let alpha = s.scan.join("alpha");
    std::fs::create_dir_all(alpha.join("designs/egift-home")).unwrap();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&alpha)
        .status()
        .unwrap()
        .success());
    std::fs::write(alpha.join("designs/egift-home/README.md"), "the package").unwrap();
    std::fs::write(alpha.join(".tdd-features.json"), LEDGER).unwrap();
    std::fs::write(s.base.join("answer"), answer.to_string()).unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\0' \"$@\" > '{args}'\ncat '{answer}'\n",
        args = s.base.join("args").display(),
        answer = s.base.join("answer").display()
    );
    std::fs::write(&s.agent, script).unwrap();
    std::fs::set_permissions(&s.agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    (s, alpha)
}

fn send(s: &Setup, method: &str, path: &str, body: &str) -> (u16, Value) {
    let options: std::sync::Arc<orq_remote::projects::AgentOptionsSource> =
        std::sync::Arc::new(|| vec![("claude".to_string(), vec!["opus".to_string()])]);
    let provider = StoreProjects::new(s.roots.clone(), s.scan.clone())
        .with_plan_agent(s.agent.clone())
        .with_agent_options(options);
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let request = Request {
        method,
        path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let r = handle_with_body(
        &s.roots,
        &config,
        "server-project",
        "server",
        &request,
        body.as_bytes(),
        &provider,
    );
    (r.status, r.body)
}

fn post(s: &Setup, path: &str, body: Value) -> (u16, Value) {
    send(s, "POST", path, &body.to_string())
}

fn set_frontend(s: &Setup, feature: &str) {
    let (status, body) = post(
        s,
        &format!("/api/projects/alpha/features/{feature}/kind"),
        json!({"kind": "frontend"}),
    );
    assert_eq!(status, 200, "{body}");
}

/// Starts Draft with orq on `feature` of project alpha and waits for the run to end.
fn improve(s: &Setup, feature: &str) -> (String, Value) {
    let (status, started) = post(
        s,
        &format!("/api/projects/alpha/features/{feature}/draft-with-claude"),
        json!({"harness": "claude", "model": "opus"}),
    );
    assert_eq!(status, 200, "{started}");
    let run = started["run"].as_str().unwrap().to_string();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let (status, body) = send(
            s,
            "GET",
            &format!("/api/projects/alpha/runs/{run}/plan"),
            "",
        );
        assert_eq!(status, 200, "{body}");
        if body["plan"]["state"] != "running" || Instant::now() > deadline {
            return (run, body["plan"].clone());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The prompt the fake planner was last started with.
fn prompt(s: &Setup) -> String {
    let bytes = std::fs::read(s.base.join("args")).unwrap();
    bytes
        .split(|b| *b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

fn ledger(repo: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(repo.join(".tdd-features.json")).unwrap()).unwrap()
}

fn answer(name: &str, description: &str) -> Value {
    json!({"name": name, "description": description, "test_file": null, "target_files": [], "depends_on": []})
}

#[test]
fn a_frontend_draft_with_an_installed_package_is_planned_from_the_package() {
    let (s, _alpha) = setup(
        "plan-design-frontend",
        &answer("home", "The brief.\n\nDesign package: egift-home\n"),
    );
    set_frontend(&s, "home");
    let (_, plan) = improve(&s, "home");
    assert_eq!(plan["state"], "completed", "{plan}");
    let prompt = prompt(&s);
    assert!(
        prompt.contains("<design-package>"),
        "the planner is told about the package: {prompt}"
    );
    assert!(
        prompt.contains("designs/egift-home/"),
        "the planner is told where the package is: {prompt}"
    );
}

#[test]
fn an_answer_without_the_package_line_is_saved_with_it_added_back() {
    let (s, alpha) = setup(
        "plan-design-line",
        &answer("home", "## Where it goes\n\nThe brief."),
    );
    set_frontend(&s, "home");
    let (run, plan) = improve(&s, "home");
    assert_eq!(plan["state"], "completed", "{plan}");
    let proposed = plan["proposal"]["description"].as_str().unwrap();
    assert!(
        proposed.starts_with("## Where it goes\n\nThe brief.")
            && proposed.contains("Design package: egift-home"),
        "the proposal shows the line: {proposed}"
    );
    let (status, body) = post(
        &s,
        &format!("/api/projects/alpha/runs/{run}/plan-replace"),
        json!({}),
    );
    assert_eq!(status, 200, "{body}");
    let saved = ledger(&alpha)[0]["description"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        saved.starts_with("## Where it goes\n\nThe brief."),
        "the answer is saved: {saved}"
    );
    let line = orq_orchestrator::design_scope("home", Some(&saved))
        .unwrap()
        .unwrap();
    assert_eq!(
        line.package, "egift-home",
        "the saved draft names its package: {saved}"
    );
}

/// Plans frontend draft `home` with the planner answering `description`, then Replaces it, and returns the
/// proposal's description and the saved one.
fn proposed_and_saved(label: &str, description: &str) -> (String, String) {
    let (s, alpha) = setup(label, &answer("home", description));
    set_frontend(&s, "home");
    let (run, plan) = improve(&s, "home");
    assert_eq!(plan["state"], "completed", "{plan}");
    let proposed = plan["proposal"]["description"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = post(
        &s,
        &format!("/api/projects/alpha/runs/{run}/plan-replace"),
        json!({}),
    );
    assert_eq!(status, 200, "{body}");
    (
        proposed,
        ledger(&alpha)[0]["description"]
            .as_str()
            .unwrap()
            .to_string(),
    )
}

/// The package lines of `description`.
fn package_lines(description: &str) -> Vec<&str> {
    description
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("Design package:"))
        .collect()
}

#[test]
fn an_answer_naming_another_package_is_saved_with_the_runs_package() {
    let (proposed, saved) = proposed_and_saved(
        "plan-design-other-package",
        "The brief.\n\nDesign package: other-package\n",
    );
    for text in [&proposed, &saved] {
        assert_eq!(
            package_lines(text),
            ["Design package: egift-home"],
            "{text}"
        );
        assert!(text.starts_with("The brief."), "the answer is kept: {text}");
    }
}

#[test]
fn an_empty_or_repeated_package_line_is_saved_as_the_runs_one_line() {
    for (label, description) in [
        (
            "plan-design-empty-line",
            "The brief.\nDesign package:\nMore brief.",
        ),
        (
            "plan-design-repeated-line",
            "The brief.\nDesign package: egift-home\nDesign package: other-package\nMore brief.",
        ),
        (
            "plan-design-twice-same",
            "The brief.\nDesign package: egift-home\nMore brief.\nDesign package: egift-home",
        ),
    ] {
        let (proposed, saved) = proposed_and_saved(label, description);
        for text in [&proposed, &saved] {
            assert_eq!(
                package_lines(text),
                ["Design package: egift-home"],
                "{label}: {text}"
            );
            assert!(
                text.starts_with("The brief.\n") && text.contains("More brief."),
                "{label}: the answer is kept: {text}"
            );
            assert_eq!(
                orq_orchestrator::design_scope("home", Some(text))
                    .unwrap()
                    .unwrap()
                    .package,
                "egift-home",
                "{label}: {text}"
            );
        }
    }
}

#[test]
fn a_standard_draft_or_a_frontend_one_without_its_package_is_planned_as_before() {
    let (s, alpha) = setup(
        "plan-design-other",
        &answer("engine", "The engine, better."),
    );
    let (run, plan) = improve(&s, "engine");
    assert_eq!(plan["state"], "completed", "{plan}");
    let standard = prompt(&s);
    assert!(
        !standard.contains("<design-package>") && !standard.contains("designs/"),
        "a standard draft has no design part: {standard}"
    );
    assert_eq!(
        plan["proposal"]["description"], "The engine, better.",
        "nothing is added to a standard draft: {plan}"
    );
    let (status, body) = post(
        &s,
        &format!("/api/projects/alpha/runs/{run}/plan-replace"),
        json!({}),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(ledger(&alpha)[1]["description"], "The engine, better.");

    std::fs::remove_dir_all(alpha.join("designs/egift-home")).unwrap();
    set_frontend(&s, "home");
    let (_, plan) = improve(&s, "home");
    assert_eq!(plan["state"], "completed", "{plan}");
    assert!(
        !prompt(&s).contains("<design-package>"),
        "a frontend draft whose package is not installed has no design part"
    );
}
