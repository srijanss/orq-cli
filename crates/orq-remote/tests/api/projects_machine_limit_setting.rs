//! How many runs may go at once on this machine, on the Settings page: `/api/settings` gives it, and
//! `/api/settings/machine-runs` saves it to `[runs] max_active` in the config file, or clears it.

use crate::support::{plain_provider, read_ok, send, setup_with_config, Setup};
use crate::web_deps::{self, count, last, posts, sent_body, shows, with_token};

use serde_json::{json, Value};

const CONFIG: &str = "# my settings\nremote_actions = true\n\n[runs]\n# not too many\nmax_active = 2 # was 4\nmin_free_disk_gb = 15 # keep some\n\n[models.opus]\nharness = \"claude\"\n";

fn settings(s: &Setup) -> Value {
    read_ok(&s.roots, &plain_provider(s), "/api/settings")["settings"].clone()
}

fn post(s: &Setup, body: Value) -> (u16, Value) {
    let path = "/api/settings/machine-runs";
    let body = body.to_string();
    send(&s.roots, &plain_provider(s), "POST", path, body.as_bytes())
}

fn save(s: &Setup, max_active: Value) -> (u16, Value) {
    let version = settings(s)["version"].clone();
    post(s, json!({"max_active": max_active, "version": version}))
}

fn file(s: &Setup) -> String {
    std::fs::read_to_string(s.roots.config_file()).unwrap()
}

/// The limit the queues and Start follow, read from the file as they read it.
fn followed(s: &Setup) -> Option<usize> {
    let settings = orq_features::Settings::load(&s.roots.config_file()).unwrap();
    settings.machine_run_limits().unwrap().max_active
}

#[test]
fn test_acceptance_a_number_is_saved_and_emptied_with_the_rest_of_the_file_kept() {
    let s = setup_with_config("machine-limit-save", CONFIG);
    assert_eq!(settings(&s)["machine_runs"]["max_active"], 2);

    let (status, body) = save(&s, json!(5));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["settings"]["machine_runs"]["max_active"], 5, "{body}");
    assert_eq!(
        file(&s),
        CONFIG.replace("max_active = 2", "max_active = 5"),
        "only the number changes"
    );
    assert_eq!(followed(&s), Some(5));

    let (status, body) = save(&s, Value::Null);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        settings(&s)["machine_runs"],
        json!({"max_active": null, "problem": null})
    );
    assert_eq!(followed(&s), None);
    for kept in [
        "# my settings",
        "# not too many",
        "# was 4",
        "min_free_disk_gb = 15 # keep some",
        "[models.opus]\nharness = \"claude\"",
    ] {
        assert!(file(&s).contains(kept), "{kept}: {}", file(&s));
    }

    // A file that never had `[runs]` gets it with the first number, and nothing when emptied.
    let s = setup_with_config("machine-limit-first", "remote_actions = true\n");
    assert_eq!(save(&s, Value::Null).0, 200);
    assert_eq!(file(&s), "remote_actions = true\n");
    assert_eq!(save(&s, json!(3)).0, 200);
    assert_eq!(followed(&s), Some(3));
}

#[test]
fn anything_but_a_whole_number_of_1_or_more_is_refused_and_nothing_is_saved() {
    let s = setup_with_config("machine-limit-refused", CONFIG);
    for value in [
        json!(0),
        json!(-1),
        json!(1.5),
        json!("4"),
        json!(""),
        json!(true),
        json!(u64::MAX),
    ] {
        let (status, body) = save(&s, value.clone());
        assert_eq!(status, 422, "{value}: {body}");
        let why = body["error"].as_str().unwrap();
        assert!(why.contains("whole number of 1 or more"), "{value}: {why}");
    }
    // A body that leaves the number out must not read as "no limit".
    let version = settings(&s)["version"].clone();
    assert_eq!(post(&s, json!({ "version": version })).0, 400);
    assert_eq!(file(&s), CONFIG);
}

#[test]
fn typing_a_number_on_the_page_and_saving_sends_it_and_shows_it() {
    let page = |on: bool, max_active: Value, version: &str| {
        let machine = json!({"max_active": max_active, "problem": null});
        let settings = json!({"implementer": null, "reviewer": null, "models": [], "remote_actions": on, "machine_runs": machine, "version": version});
        web_deps::ok(json!({ "settings": settings }))
    };
    let open = |responses: Value, steps: Value| {
        let selectors = ["[data-machine-limit-edit]", "[data-machine-limit-invalid]"];
        web_deps::run(
            json!({"url": "/settings", "responses": responses, "steps": with_token(steps), "selectors": selectors}),
        )
    };

    let answers = json!([
        page(true, Value::Null, "v-1"),
        web_deps::ok(json!({"settings": {}})),
        page(true, json!(3), "v-2")
    ]);
    let steps = json!([
        {"click": "[data-machine-limit-edit]"},
        {"set": "[data-machine-limit-input]", "value": "1.5"},
        {"set": "[data-machine-limit-input]", "value": "3"},
        {"click": "[data-machine-limit-save]"},
    ]);
    let Some(out) = open(answers, steps) else {
        return;
    };
    let frames = out["frames"].as_array().unwrap();
    assert!(shows(&frames[1], "No limit"), "{out}");
    assert_eq!(count(&frames[3], "[data-machine-limit-invalid]"), 1);
    assert_eq!(count(&frames[4], "[data-machine-limit-invalid]"), 0);
    let sent = posts(&out);
    assert_eq!(sent.len(), 1, "{out}");
    assert_eq!(sent[0]["url"], "/api/settings/machine-runs");
    assert_eq!(
        sent_body(&sent[0]),
        json!({"max_active": 3, "version": "v-1"})
    );
    assert!(shows(last(&out), "At most 3"), "{out}");

    // With remote actions off it is shown, without Edit.
    let Some(out) = open(json!([page(false, json!(4), "v-1")]), json!([])) else {
        return;
    };
    assert!(shows(last(&out), "At most 4"), "{out}");
    assert_eq!(count(last(&out), "[data-machine-limit-edit]"), 0, "{out}");
}

#[test]
fn it_is_refused_with_remote_actions_off_and_when_the_file_changed_meanwhile() {
    let off = "[runs]\nmax_active = 2\n";
    let s = setup_with_config("machine-limit-off", off);
    assert_eq!(settings(&s)["machine_runs"]["max_active"], 2, "still shown");
    assert_eq!(save(&s, json!(5)).0, 404);
    assert_eq!(file(&s), off);

    let s = setup_with_config("machine-limit-stale", CONFIG);
    let opened = settings(&s)["version"].clone();
    let edited = CONFIG.replace("max_active = 2", "max_active = 7");
    std::fs::write(s.roots.config_file(), &edited).unwrap();
    let (status, body) = post(&s, json!({"max_active": 5, "version": opened}));
    assert_eq!(status, 409, "{body}");
    assert_eq!(file(&s), edited);
}

#[test]
fn a_value_that_is_not_valid_is_said_and_a_valid_number_is_saved_over_it() {
    for (label, value) in [("zero", "0"), ("text", "\"two\""), ("float", "1.5")] {
        let config = CONFIG.replace("max_active = 2", &format!("max_active = {value}"));
        let s = setup_with_config(&format!("machine-limit-bad-{label}"), &config);
        let shown = settings(&s)["machine_runs"].clone();
        assert_eq!(shown["max_active"], Value::Null, "{value}");
        let problem = shown["problem"].as_str().unwrap();
        assert!(problem.contains("max_active"), "{value}: {problem}");

        assert_eq!(save(&s, json!(4)).0, 200, "{value}");
        assert_eq!(
            settings(&s)["machine_runs"],
            json!({"max_active": 4, "problem": null})
        );
        assert_eq!(file(&s), CONFIG.replace("max_active = 2", "max_active = 4"));
    }

    // `runs` itself is something else: it is left for a person to fix.
    let config = "remote_actions = true\nruns = 3\n";
    let s = setup_with_config("machine-limit-not-a-table", config);
    let problem = settings(&s)["machine_runs"]["problem"].clone();
    assert!(problem.as_str().unwrap().contains("[runs]"), "{problem}");
    let (status, body) = save(&s, json!(4));
    assert_eq!((status, &body["error"]), (422, &problem));
    assert_eq!(file(&s), config);
}
