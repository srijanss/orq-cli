//! A project's test time limit is `maxAdapterTimeoutSeconds` in its main checkout's .tdd-config.json. Its
//! Settings page reads it in minutes (30 when the config sets none) and saves it in seconds; a save orq.db
//! refuses puts the config back as it was.

use crate::support::{
    self, git_repo_on_main as git_repo, plain_provider, setup_with_actions as setup, Setup,
};

use serde_json::{json, Value};

fn send(s: &Setup, method: &str, path: &str, body: &[u8]) -> (u16, Value) {
    support::send(&s.roots, &plain_provider(s), method, path, body)
}

fn save(s: &Setup, minutes: u64, revision: u64) -> (u16, Value) {
    let body = json!({"implementer": null, "reviewer": null, "delivery": "review", "max_active_runs": null, "min_free_disk_gb": null, "test_time_limit_minutes": minutes, "revision": revision});
    send(
        s,
        "POST",
        "/api/projects/alpha/settings",
        body.to_string().as_bytes(),
    )
}

fn read(s: &Setup) -> Value {
    let (status, body) = send(s, "GET", "/api/projects/alpha/settings", b"");
    assert_eq!(status, 200, "{body}");
    body["settings"].clone()
}

const CONFIG: &str = "{\"adapter\":\"cargo-adapter\",\"reviewers\":{\"default\":{\"reviewer\":\"pi\",\"model\":\"m\"}}}";

#[test]
fn a_saved_test_time_limit_is_written_to_the_project_s_tdd_config_in_seconds_and_read_back_in_minutes(
) {
    let s = setup("test-time-limit-save");
    let alpha = git_repo(&s.scan, "alpha");
    let config = alpha.join(".tdd-config.json");
    std::fs::write(&config, CONFIG).unwrap();
    assert_eq!(
        read(&s)["test_time_limit_minutes"],
        30,
        "a config that sets none has the default"
    );

    let (status, body) = save(&s, 40, 0);
    assert_eq!(status, 200, "{body}");
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    assert_eq!(written["maxAdapterTimeoutSeconds"], 2400);
    assert_eq!(
        written["adapter"], "cargo-adapter",
        "the other keys are kept"
    );
    assert_eq!(written["reviewers"]["default"]["model"], "m");
    assert_eq!(read(&s)["test_time_limit_minutes"], 40);

    // A stale save changes nothing in orq.db, so the config is put back to exactly its text before.
    let before = std::fs::read_to_string(&config).unwrap();
    assert_eq!(save(&s, 90, 0).0, 409);
    assert_eq!(std::fs::read_to_string(&config).unwrap(), before);
}

#[test]
fn a_save_replaces_the_config_whole_so_a_reader_of_the_old_one_never_sees_it_cut_short() {
    use std::io::Read;
    let s = setup("test-time-limit-atomic");
    let alpha = git_repo(&s.scan, "alpha");
    let config = alpha.join(".tdd-config.json");
    std::fs::write(&config, CONFIG).unwrap();
    // A TDD server that opened the config before the save.
    let mut reader = std::fs::File::open(&config).unwrap();

    let (status, body) = save(&s, 40, 0);
    assert_eq!(status, 200, "{body}");

    let mut seen = String::new();
    reader.read_to_string(&mut seen).unwrap();
    assert_eq!(
        seen, CONFIG,
        "the old config, whole: the new one is put in its place, not written over it"
    );
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    assert_eq!(written["maxAdapterTimeoutSeconds"], 2400);
}

#[test]
fn putting_the_config_back_never_writes_through_a_link_put_in_its_place() {
    use orq_core::remote_inbox::ProjectsProvider;
    let s = setup("test-time-limit-restore-link");
    let alpha = git_repo(&s.scan, "alpha");
    let config = alpha.join(".tdd-config.json");
    let elsewhere = s.scan.join("elsewhere.json");
    std::fs::write(&elsewhere, "outside\n").unwrap();
    // Between the save and its undoing, the config became a link to a file outside the project.
    std::os::unix::fs::symlink(&elsewhere, &config).unwrap();

    let provider = plain_provider(&s);
    provider
        .restore_test_time_limit("alpha", Some(CONFIG.to_string()))
        .unwrap();

    assert_eq!(
        std::fs::read_to_string(&elsewhere).unwrap(),
        "outside\n",
        "the link's target is untouched"
    );
    assert!(
        std::fs::symlink_metadata(&config).unwrap().is_file(),
        "the link itself is replaced"
    );
    assert_eq!(std::fs::read_to_string(&config).unwrap(), CONFIG);
}

#[test]
fn a_project_without_a_tdd_config_shows_no_limit_and_cannot_save_one() {
    let s = setup("test-time-limit-none");
    let alpha = git_repo(&s.scan, "alpha");
    assert_eq!(read(&s)["test_time_limit_minutes"], Value::Null);
    let (status, body) = save(&s, 40, 0);
    assert_eq!(status, 500, "{body}");
    assert!(
        !alpha.join(".tdd-config.json").exists(),
        "no config is made up"
    );
}
