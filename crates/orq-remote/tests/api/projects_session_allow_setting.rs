//! `/api/projects/{id}/settings` gives the commands a project's run sessions may run beside orq's own,
//! from its run settings, and a save writes them to the project's private run settings: a bad form is
//! refused with its reason, and nothing is written.

use crate::support::{
    git_repo_on_main as git_repo, plain_provider, read_ok, send, setup_with_actions as setup, Setup,
};

use serde_json::{json, Value};

const SETTINGS: &str = "/api/projects/alpha/settings";

fn get(s: &Setup) -> Value {
    read_ok(&s.roots, &plain_provider(s), SETTINGS)["settings"].clone()
}

fn post(s: &Setup, session_allow: Value) -> (u16, Value) {
    let body = json!({"implementer": null, "reviewer": null, "delivery": "review", "max_active_runs": null, "min_free_disk_gb": null, "session_allow": session_allow, "revision": get(s)["revision"]});
    let body = body.to_string();
    send(
        &s.roots,
        &plain_provider(s),
        "POST",
        SETTINGS,
        body.as_bytes(),
    )
}

#[test]
fn the_settings_give_the_projects_session_commands_and_none_when_it_sets_none() {
    let s = setup("session-allow-read");
    let alpha = git_repo(&s.scan, "alpha");
    assert_eq!(get(&s)["session_allow"], json!([]));

    std::fs::create_dir_all(alpha.join(".orq")).unwrap();
    std::fs::write(
        alpha.join(".orq/run.toml"),
        "[session]\nallow = [\"npm run webpack\", \"uv lock *\"]\n",
    )
    .unwrap();

    assert_eq!(
        get(&s)["session_allow"],
        json!(["npm run webpack", "uv lock *"])
    );
}

#[test]
fn a_saved_list_is_written_to_the_private_run_settings_and_a_bad_form_is_refused_with_its_reason() {
    let s = setup("session-allow-save");
    let alpha = git_repo(&s.scan, "alpha");
    let private = alpha.join(".git/orq/run.toml");

    let (status, body) = post(&s, json!(["npm run webpack", "sudo npm ci"]));
    assert_eq!(status, 422, "{body}");
    assert!(body["error"].as_str().unwrap().contains("sudo"), "{body}");
    assert!(!private.exists(), "a refused list writes nothing");

    let (status, body) = post(&s, json!(["uv lock"]));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["settings"]["session_allow"], json!(["uv lock"]));
    assert!(std::fs::read_to_string(&private)
        .unwrap()
        .contains("uv lock"));
    assert_eq!(get(&s)["session_allow"], json!(["uv lock"]));
}
