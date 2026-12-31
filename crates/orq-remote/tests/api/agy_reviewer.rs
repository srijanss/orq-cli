//! `agy` (Google Antigravity) is offered by the web as the implementer and, where its lock works, as the
//! reviewer: the settings, a start, the queue and a switch take it, and Draft with orq refuses it.

use crate::projects_run_start_options::Launcher;
use crate::support::{
    add_run_of_kinds, git_repo_on_main, plain_provider, project_id, setup_with_config,
    write_pending, Setup,
};

use std::path::PathBuf;
use std::sync::Arc;

use orq_core::remote_inbox::LaunchProfiles;
use orq_features::AgentRole;
use orq_remote::projects::AgentOption;
use serde_json::{json, Value};

const CONFIG: &str = "remote_actions = true\n\n[models.opus]\nharness = \"claude\"\nmodel = \"opus\"\n\n[models.gemini]\nharness = \"agy\"\nmodel = \"Gemini Neon\"\nthinking = \"high\"\n";

fn setup(label: &str) -> (Setup, PathBuf) {
    let s = setup_with_config(label, CONFIG);
    let alpha = git_repo_on_main(&s.scan, "alpha");
    (s, alpha)
}

/// The answer of a machine that offers `claude` and `agy`.
fn ask(s: &Setup, method: &str, path: &str, body: Value) -> (u16, Value) {
    let agy = Some(vec!["Gemini Neon".to_string()]);
    ask_with(s, agy, Arc::default(), method, path, body)
}

/// As `ask`, with the models that `agy` gave in its lock (`None` where it is not installed, none where the
/// lock does not work) and the launcher.
fn ask_with(
    s: &Setup,
    agy: Option<Vec<String>>,
    launcher: Arc<Launcher>,
    method: &str,
    path: &str,
    body: Value,
) -> (u16, Value) {
    let provider = plain_provider(s)
        .with_launcher(launcher)
        .with_agent_options(Arc::new(move || {
            let mut options = vec![AgentOption::new("claude", vec!["opus".to_string()])];
            if let Some(reviewing) = agy.clone() {
                let building = AgentOption::new("agy", vec!["Gemini Neon".to_string()]);
                options.push(building.only(AgentRole::Implementer));
                options.push(AgentOption::new("agy", reviewing).only(AgentRole::Reviewer));
            }
            options
        }));
    let body = match method {
        "GET" => String::new(),
        _ => body.to_string(),
    };
    crate::support::send(&s.roots, &provider, method, path, body.as_bytes())
}

fn get(s: &Setup, path: &str) -> Value {
    let (status, body) = ask(s, "GET", path, Value::Null);
    assert_eq!(status, 200, "{body}");
    body
}

#[test]
fn the_settings_take_agy_for_each_role_with_a_model_it_offers_and_not_for_a_draft() {
    let (s, alpha) = setup("agy-settings");
    let post = |path: &str, body: Value| ask(&s, "POST", path, body);
    let agy = json!({"harness": "agy", "model": "Gemini Neon", "effort": "high"});
    let claude = json!({"harness": "agy", "model": "Claude Sonnet", "effort": "high"});
    let options = get(&s, "/api/settings/options");
    for (at, role) in [(1, "implementer"), (2, "reviewer")] {
        assert_eq!(
            options["options"][at],
            json!({
                "harness": "agy",
                "models": ["Gemini Neon"],
                "efforts": ["low", "medium", "high"],
                "roles": [role]
            }),
            "{options}"
        );
    }
    assert!(options["options"][0].get("roles").is_none(), "{options}");

    let machine = |role: &str, agent: &Value| {
        let version = get(&s, "/api/settings")["settings"]["version"].clone();
        post(
            "/api/settings/agents",
            json!({role: agent, "version": version}),
        )
    };
    let project = |implementer: &Value, reviewer: &Value| {
        let body = json!({
            "implementer": implementer, "reviewer": reviewer, "delivery": "merge_local",
            "revision": 0, "max_active_runs": null, "min_free_disk_gb": null
        });
        post("/api/projects/alpha/settings", body)
    };
    write_pending(&alpha, &["ready"]);
    let ledger = std::fs::read_to_string(alpha.join(".tdd-features.json")).unwrap();
    std::fs::write(
        alpha.join(".tdd-features.json"),
        ledger.replace("pending", "draft"),
    )
    .unwrap();
    let draft = json!({"harness": "agy", "model": "Gemini Neon"});
    for (what, (status, body)) in [
        ("the machine's implementer", machine("implementer", &claude)),
        ("the project's implementer", project(&claude, &Value::Null)),
        (
            "a draft",
            post(
                "/api/projects/alpha/features/ready/draft-with-claude",
                draft,
            ),
        ),
    ] {
        assert_eq!(status, 422, "{what}: {body}");
        assert_eq!(
            body["error"], "That harness or model is not one this machine offers",
            "{what}"
        );
    }

    for role in ["implementer", "reviewer"] {
        let (status, body) = machine(role, &agy);
        assert_eq!(status, 200, "{role}: {body}");
    }
    let (status, body) = project(&agy, &agy);
    assert_eq!(status, 200, "{body}");
    for role in ["implementer", "reviewer"] {
        assert_eq!(body["settings"][role]["project"], agy, "{role}");
    }
}

/// `agy` and its lock are stand-ins that list a model as agy 1.6.4 does.
#[test]
fn a_model_that_agy_lists_is_saved_as_the_backup_reviewer() {
    let name = "a_model_that_agy_lists_is_saved_as_the_backup_reviewer";
    let base = orq_test_support::process_temp_dir().join("agy-listed");
    let (bin, home) = (base.join("bin"), base.join("home"));
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let env: [(&str, &std::ffi::OsStr); 6] = [
        ("HOME", home.as_ref()),
        ("PATH", path.as_ref()),
        ("XDG_CACHE_HOME", "".as_ref()),
        ("XDG_CONFIG_HOME", "".as_ref()),
        ("XDG_DATA_HOME", "".as_ref()),
        ("XDG_STATE_HOME", "".as_ref()),
    ];
    if orq_test_support::in_own_process_with_env(&format!("agy_reviewer::{name}"), &env) {
        return;
    }
    let home = PathBuf::from(std::env::var("HOME").unwrap());
    let bin = home.with_file_name("bin");
    std::fs::create_dir_all(home.join(".gemini/antigravity-cli")).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    for (program, script) in [
        ("agy", "exit 1"),
        ("systemctl", "echo ActiveState=inactive"),
        (
            "systemd-run",
            "case \"$*\" in *try-out*) echo ok; exit;; esac\n\
             echo 'agy-lock: starting agy' >&2\n\
             echo 'Fetching available models...'\n\
             for effort in high xhigh medium low; do\n\
             printf 'gemini-4-carbon-%s\\tGemini Carbon (%s)\\n' $effort $effort\n\
             done",
        ),
    ] {
        let script = format!("#!/bin/sh\n{script}\n");
        orq_test_support::write_executable(&bin.join(program), &script);
    }
    let offered = orq_orchestrator::agy_models(&bin.join("agy")).unwrap();
    let (s, _alpha) = setup("agy-listed-backup");
    let backup = json!({"harness": "agy", "model": offered.last(), "effort": "low"});
    let body = json!({
        "implementer": null, "reviewer": null, "backup_reviewer": backup,
        "delivery": "merge_local", "revision": 0, "max_active_runs": null, "min_free_disk_gb": null
    });

    let path = "/api/projects/alpha/settings";
    let (status, body) = ask_with(&s, Some(offered), Arc::default(), "POST", path, body);

    assert_eq!(status, 200, "{body}");
    let saved = &get(&s, path)["settings"]["backup_reviewer"]["project"];
    assert_eq!(
        *saved,
        json!({"harness": "agy", "model": "gemini-4-carbon", "effort": "low"})
    );
}

#[test]
fn a_run_is_started_queued_and_switched_with_agy_as_its_implementer_or_its_reviewer() {
    let with_a_paused_run = |label: &str| {
        let (s, alpha) = setup(label);
        write_pending(&alpha, &["ready", "next"]);
        add_run_of_kinds(
            &s,
            "r-paused",
            &project_id(&alpha),
            &["run.started", "run.pause_requested", "run.paused"],
        );
        s
    };
    let s = with_a_paused_run("agy-runs");
    let path = "/api/projects/alpha/launch-profiles";
    let offered = get(&s, path);
    assert_eq!(offered["profiles"], json!(["opus"]), "{offered}");
    let of_agy = json!([
        "gemini",
        "agy/Gemini Neon/low",
        "agy/Gemini Neon/medium",
        "agy/Gemini Neon/high"
    ]);
    assert_eq!(offered["implementer_profiles"], of_agy, "{offered}");
    assert_eq!(offered["reviewer_profiles"], of_agy, "{offered}");
    // Not installed, and installed where its lock does not work: then it can still build.
    for (models, building) in [(None, None), (Some(vec![]), Some(&of_agy))] {
        let (status, without) = ask_with(&s, models, Arc::default(), "GET", path, Value::Null);
        assert_eq!(status, 200, "{without}");
        assert_eq!(without["profiles"], json!(["opus"]), "{without}");
        assert_eq!(without.get("implementer_profiles"), building, "{without}");
        assert!(without.get("reviewer_profiles").is_none(), "{without}");
    }

    let start = "/api/projects/alpha/features/ready/runs";
    let queue = "/api/projects/alpha/queue";
    let switch = "/api/projects/alpha/runs/r-paused/model";
    let post = |path: &str, body: Value| ask(&s, "POST", path, body);
    // agy also lists Claude models: orq does not build with those on it.
    let name = "agy/Claude Sonnet/high";
    let chosen = json!({"implementer": name, "reviewer": "opus"});
    let queued = json!({"features": ["ready"], "implementer": name, "reviewer": "opus"});
    let switched = json!({"role": "implementer", "profile": name});
    for (path, body) in [(start, chosen), (queue, queued), (switch, switched)] {
        let (status, reply) = post(path, body);
        assert_eq!(status, 409, "{path}: {reply}");
        assert!(reply["error"].as_str().unwrap().contains(name), "{reply}");
    }

    let name = "agy/Gemini Neon/high";
    for (role, implementer, reviewer) in [("implementer", name, "opus"), ("reviewer", "opus", name)]
    {
        let s = with_a_paused_run(&format!("agy-runs-{role}"));
        let post = |path: &str, body: Value| ask(&s, "POST", path, body);
        let launcher = Arc::new(Launcher::default());
        let (status, reply) = ask_with(
            &s,
            Some(vec!["Gemini Neon".to_string()]),
            launcher.clone(),
            "POST",
            start,
            json!({"implementer": implementer, "reviewer": reviewer}),
        );
        assert_eq!(status, 202, "{role}: {reply}");
        let chosen = LaunchProfiles {
            implementer: implementer.into(),
            reviewer: reviewer.into(),
        };
        assert_eq!(
            *launcher.started.lock().unwrap(),
            [("ready".to_string(), Some(chosen))]
        );
        let (status, reply) = post(switch, json!({"role": role, "profile": name}));
        assert_eq!(status, 202, "{role}: {reply}");
        let queued =
            json!({"features": ["next"], "implementer": implementer, "reviewer": reviewer});
        let (status, reply) = post(queue, queued);
        assert_eq!(status, 200, "{role}: {reply}");
        let entry = &reply["queue"]["entries"][1];
        assert_eq!(entry["feature"], "next", "{reply}");
        assert_eq!(entry[role], name, "{reply}");
    }
}

/// `agy` set for a role by the project or by the machine is what a start is offered first for it, by its own
/// profile, or by Project default when it has no level, so no start uses another by surprise.
#[test]
fn an_agent_on_agy_is_what_a_start_is_offered_first() {
    let set = |label: &str, role: &str, by_project: bool, effort: Option<&str>| {
        let (s, alpha) = setup(&format!("{label}-{role}"));
        if by_project {
            let agent = Some(orq_core::project_settings::ProjectAgent {
                harness: "agy".into(),
                model: "Gemini Neon".into(),
                effort: effort.map(Into::into),
            });
            let mut settings = orq_core::project_settings::ProjectSettings::default();
            match role {
                "implementer" => settings.implementer = agent,
                _ => settings.reviewer = agent,
            }
            crate::support::save_settings(&s.roots, &alpha, &settings);
        } else {
            let agent = json!({"harness": "agy", "model": "Gemini Neon", "effort": effort});
            let version = get(&s, "/api/settings")["settings"]["version"].clone();
            let body = json!({role: agent, "version": version});
            assert_eq!(ask(&s, "POST", "/api/settings/agents", body).0, 200);
        }
        let offered = get(&s, "/api/projects/alpha/launch-profiles");
        (offered[role].clone(), offered["project_default"].clone())
    };
    for role in ["implementer", "reviewer"] {
        let low = (json!("agy/Gemini Neon/low"), json!(false));
        assert_eq!(set("agy-first-project", role, true, Some("low")), low);
        assert_eq!(set("agy-first-machine", role, false, Some("low")), low);
        let default = (Value::Null, json!(true));
        assert_eq!(set("agy-first-no-level", role, false, None), default);
    }
}
