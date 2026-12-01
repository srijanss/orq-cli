//! Who reviews a frontend run's design, `[design] review`, is set under Settings → Frontend design as
//! "Design review: In the session (you) / Automated rounds". It is saved with the other design settings
//! through `POST /api/projects/{id}/settings`, kept in the project's private `.git/orq/run.toml`, and read
//! back by the settings API, which answers it only for a project whose run settings have a `[design]` table.

use crate::web_chromium;
use crate::web_deps;

use std::path::{Path, PathBuf};
use std::process::Command;

use orq_core::remote_inbox::{handle_with_body, RemoteConfig, Request};
use orq_core::storage::StorageRoots;
use orq_remote::projects::StoreProjects;
use serde_json::{json, Value};

struct Setup {
    scan: PathBuf,
    roots: StorageRoots,
}

fn setup(label: &str) -> Setup {
    let base = web_deps::private_temp_dir(label);
    let roots = StorageRoots {
        data: base.join("data"),
        config: base.join("config"),
        state: base.join("state"),
        cache: base.join("cache"),
    };
    roots.create_all().unwrap();
    std::fs::write(roots.config_file(), "remote_actions = true\n").unwrap();
    Setup {
        scan: base.join("code"),
        roots,
    }
}

fn git_repo(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    std::fs::create_dir_all(&path).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "start",
        ],
    ] {
        let out = Command::new("git")
            .args(args)
            .current_dir(&path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    std::fs::canonicalize(path).unwrap()
}

fn send(s: &Setup, method: &str, path: &str, body: &[u8]) -> (u16, Value) {
    let provider = StoreProjects::new(s.roots.clone(), s.scan.clone());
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
        body,
        &provider,
    );
    (r.status, r.body)
}

fn save(s: &Setup, extra: Value) -> (u16, Value) {
    let mut body = json!({"implementer": null, "reviewer": null, "delivery": "review", "max_active_runs": null, "min_free_disk_gb": null, "revision": 0});
    for (key, value) in extra.as_object().unwrap() {
        body[key] = value.clone();
    }
    send(
        s,
        "POST",
        "/api/projects/alpha/settings",
        body.to_string().as_bytes(),
    )
}

fn read(s: &Setup) -> Value {
    send(s, "GET", "/api/projects/alpha/settings", b"").1["settings"].clone()
}

#[test]
fn the_design_review_is_saved_in_the_private_run_settings_read_back_and_an_unknown_value_is_refused(
) {
    let s = setup("design-review-round-trip");
    let alpha = git_repo(&s.scan, "alpha");
    std::fs::create_dir_all(alpha.join(".orq")).unwrap();
    std::fs::write(alpha.join(".orq/run.toml"), "[design]\n").unwrap();
    assert_eq!(read(&s)["design_review"], "rounds", "rounds by default");

    let (status, body) = save(&s, json!({"design_review": "session"}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["settings"]["design_review"], "session", "{body}");
    assert_eq!(read(&s)["design_review"], "session", "read back");
    let private = std::fs::read_to_string(alpha.join(".git/orq/run.toml")).unwrap();
    assert!(
        private.contains("[design]") && private.contains("review = \"session\""),
        "{private}"
    );
    let settings = orq_orchestrator::load_run_settings(&alpha, &|_| None).unwrap();
    assert_eq!(
        settings.design.unwrap().review,
        orq_orchestrator::DesignReviewBy::Session
    );

    // A stale save takes nothing, and the review it would have changed is put back.
    assert_eq!(
        save(&s, json!({"design_review": "rounds", "revision": 0})).0,
        409
    );
    assert_eq!(
        read(&s)["design_review"],
        "session",
        "put back after the conflict"
    );

    let refused = save(&s, json!({"design_review": "later", "revision": 1}));
    assert_eq!(
        refused,
        (
            422,
            json!({"error": "Design review must be session or rounds"})
        )
    );
    assert_eq!(read(&s)["revision"], 1, "nothing saved");

    // A save that leaves it out, as an older page does, keeps it.
    assert_eq!(save(&s, json!({"revision": 1})).0, 200);
    assert_eq!(read(&s)["design_review"], "session");
    assert_eq!(
        save(&s, json!({"design_review": "rounds", "revision": 2})).0,
        200
    );
    assert_eq!(read(&s)["design_review"], "rounds");
}

#[test]
fn a_design_review_that_cannot_be_written_saves_nothing_so_the_same_save_can_be_tried_again() {
    let s = setup("design-review-unwritable");
    let alpha = git_repo(&s.scan, "alpha");
    std::fs::create_dir_all(alpha.join(".orq")).unwrap();
    std::fs::write(alpha.join(".orq/run.toml"), "[design]\n").unwrap();
    std::fs::create_dir_all(alpha.join(".git/orq")).unwrap();
    std::fs::write(alpha.join(".git/orq/run.toml"), "not = [valid\n").unwrap();

    let failed = save(
        &s,
        json!({"delivery": "merge_local", "design_review": "session"}),
    );
    assert_eq!(
        failed,
        (
            500,
            json!({"error": "the design review could not be saved"})
        )
    );
    let stored = orq_core::store::Store::open(&s.roots.database())
        .ok()
        .map(|store| store.project_settings(&alpha).unwrap());
    assert_eq!(
        stored.map_or(0, |stored| stored.revision),
        0,
        "orq.db is unchanged"
    );

    std::fs::write(alpha.join(".git/orq/run.toml"), "").unwrap();
    let (status, body) = save(
        &s,
        json!({"delivery": "merge_local", "design_review": "session"}),
    );
    assert_eq!(status, 200, "the same save, tried again, is taken: {body}");
    assert_eq!(body["settings"]["design_review"], "session");
}

#[test]
fn a_stale_save_leaves_the_private_run_settings_exactly_as_they_were_even_with_no_review_or_no_file(
) {
    let s = setup("design-review-put-back");
    let alpha = git_repo(&s.scan, "alpha");
    assert_eq!(save(&s, json!({})).0, 200, "the record is at revision 1");
    let private = alpha.join(".git/orq/run.toml");

    // No private file: a stale save does not leave one behind.
    assert_eq!(
        save(&s, json!({"design_review": "session", "revision": 0})).0,
        409
    );
    assert!(!private.exists(), "{:?}", std::fs::read_to_string(&private));

    // A private file without a review keeps none, and keeps its every byte.
    let before = "# mine\nmodel = \"opus\"\n\n[design]\nready_timeout_secs = 30\n";
    std::fs::write(&private, before).unwrap();
    assert_eq!(
        save(&s, json!({"design_review": "session", "revision": 0})).0,
        409
    );
    assert_eq!(std::fs::read_to_string(&private).unwrap(), before);
}

#[test]
fn a_project_without_a_design_table_is_answered_no_design_review() {
    let s = setup("design-review-no-table");
    git_repo(&s.scan, "alpha");
    assert!(read(&s).get("design_review").is_none(), "{}", read(&s));
}

// The page, in Chromium.

const URL: &str = "/projects/alpha/settings";
const ROW: &str = "[data-design-agents] [data-design-review-row]";
const SESSION: &str = "[data-design-review=\"session\"]";
const ROUNDS: &str = "[data-design-review=\"rounds\"]";
/// Records each POST body the page sends, for an `eval` step to read.
const RECORD_POSTS: &str = "window.__posts = []; (function () { var real = window.fetch; window.fetch = function (url, init) { if (init && init.method === 'POST') window.__posts.push(String(init.body)); return real.apply(this, arguments); }; })();";

fn page_settings(design_review: &str) -> Value {
    json!({"settings": {
        "implementer": {"project": null, "fallback": {"harness": "claude", "model": "opus", "effort": "high", "source": "machine_default"}},
        "reviewer": {"project": null, "fallback": {"harness": "pi", "model": "kimi", "effort": null, "source": "tdd_config"}},
        "design_preparer": null,
        "design_reviewer": null,
        "design_verifier": null,
        "design_review": design_review,
        "delivery": "review",
        "revision": 2
    }})
}

fn replies(design_review: &str) -> Vec<web_chromium::Reply> {
    use web_chromium::{get, post};
    let project = json!({"id": "alpha", "name": "alpha", "available": true, "features": 1, "active_runs": 0, "max_active_runs": null, "start_blocked": null, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24});
    vec![
        get("/api/projects", json!({"projects": [project]})),
        get("/api/projects/alpha/settings", page_settings(design_review)),
        get(
            "/api/settings",
            json!({"settings": {"implementer": null, "reviewer": null, "models": [], "remote_actions": true, "version": "v-1"}}),
        ),
        get(
            "/api/settings/options",
            json!({"options": [{"harness": "claude", "models": ["opus"], "efforts": ["high"]}, {"harness": "pi", "models": ["openai/gpt-6.1-sol"], "efforts": ["medium"]}]}),
        ),
        post("/api/projects/alpha/settings", page_settings("session")),
    ]
}

fn fits(result: &Value, width: u32) {
    assert!(result.get("error").is_none(), "{width} px: {result}");
    assert!(
        result["scrollWidth"].as_u64() <= result["clientWidth"].as_u64(),
        "{width} px: the page scrolls sideways: {result}"
    );
    assert_eq!(
        result["offenders"],
        json!([]),
        "{width} px: text runs past the screen: {result}"
    );
}

#[test]
fn the_design_review_shows_saves_and_reloads_on_the_settings_page_at_390_and_1280_wide() {
    let Some(chromium) = web_chromium::binary() else {
        return;
    };
    for width in [390, 1280] {
        // It shows what the project has.
        let shown = web_chromium::measure(
            &chromium,
            width,
            URL,
            &replies("rounds"),
            json!([{"wait": ROW}, {"boxes": ROW}, {"boxes": "[data-design-agents]"}]),
        )
        .result;
        fits(&shown, width);
        let text = shown["text"].as_str().unwrap();
        assert!(
            text.contains("Design review") && text.contains("Automated rounds"),
            "{width} px: {text}"
        );
        let (row, group) = (
            &shown["boxes"][ROW][0],
            &shown["boxes"]["[data-design-agents]"][0],
        );
        assert!(
            row["left"].as_i64() >= group["left"].as_i64()
                && row["right"].as_i64() <= group["right"].as_i64(),
            "{width} px: the row {row} is inside {group}"
        );

        // Editing offers both, inside the group.
        let edit = json!([{"wait": "[data-design-agents]"}, {"click": "[data-project-settings-edit]"}, {"wait": SESSION}, {"boxes": SESSION}, {"boxes": ROUNDS}, {"boxes": "[data-design-agents]"}]);
        let editing = web_chromium::measure(&chromium, width, URL, &replies("rounds"), edit).result;
        fits(&editing, width);
        let group = &editing["boxes"]["[data-design-agents]"][0];
        for choice in [SESSION, ROUNDS] {
            let boxes = editing["boxes"][choice]
                .as_array()
                .unwrap_or_else(|| panic!("{width} px: {editing}"));
            assert_eq!(boxes.len(), 1, "{width} px: {choice}: {editing}");
            assert!(
                boxes[0]["left"].as_i64() >= group["left"].as_i64()
                    && boxes[0]["right"].as_i64() <= group["right"].as_i64(),
                "{width} px: {choice} is inside {group}"
            );
        }

        // Choosing the session and saving sends it.
        let steps = json!([
            {"wait": "[data-design-agents]"},
            {"click": "[data-project-settings-edit]"},
            {"wait": SESSION},
            {"click": SESSION},
            {"click": "[data-project-settings-save]"},
            {"click": "[data-confirm]"},
            {"wait": "[data-project-settings-edit]"},
            {"eval": "posts", "js": "return window.__posts;"},
        ]);
        let saved = web_chromium::measure_with(
            &chromium,
            width,
            URL,
            &replies("rounds"),
            steps,
            RECORD_POSTS,
        )
        .result;
        fits(&saved, width);
        let posts = saved["evals"]["posts"]
            .as_array()
            .unwrap_or_else(|| panic!("{width} px: {saved}"));
        assert_eq!(posts.len(), 1, "{width} px: {saved}");
        let sent: Value = serde_json::from_str(posts[0].as_str().unwrap()).unwrap();
        assert_eq!(sent["design_review"], "session", "{sent}");

        // Reloaded, the page shows what was saved.
        let reloaded = web_chromium::measure(
            &chromium,
            width,
            URL,
            &replies("session"),
            json!([{"wait": ROW}]),
        )
        .result;
        fits(&reloaded, width);
        let text = reloaded["text"].as_str().unwrap();
        assert!(text.contains("In the session (you)"), "{width} px: {text}");
    }
}
