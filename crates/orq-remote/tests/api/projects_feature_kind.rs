//! The features and runs lists say each feature's kind, and every one is standard: `orq feature kind` is
//! removed, and the frontend kinds an older orq kept in orq.db are ignored, never a parse error.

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
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&path)
        .status()
        .unwrap()
        .success());
    std::fs::write(
        path.join(".tdd-features.json"),
        r#"[{"featureName":"page","status":"pending"},{"featureName":"engine","status":"draft"}]"#,
    )
    .unwrap();
    path
}

fn call(
    s: &Setup,
    method: &str,
    path: &str,
    authorization: Option<&str>,
    body: &[u8],
) -> (u16, Value) {
    let provider = StoreProjects::new(s.roots.clone(), s.scan.clone());
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let request = Request {
        method,
        path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization,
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

/// Keeps `feature` of project alpha frontend in orq.db, as the removed `orq feature kind` of an older orq did.
fn old_frontend_row(s: &Setup, feature: &str) {
    let git = orq_git::resolve_project(&s.scan.join("alpha")).unwrap();
    let root = orq_git::main_checkout_root(&git).unwrap_or_else(|| git.root.clone());
    drop(orq_core::store::Store::open(&s.roots.database()).unwrap());
    rusqlite::Connection::open(s.roots.database())
        .unwrap()
        .execute(
            "INSERT INTO feature_kinds (project_root, feature, kind) VALUES (?1, ?2, 'frontend')",
            [root.to_str().unwrap(), feature],
        )
        .unwrap();
}

fn kinds(s: &Setup) -> Vec<(String, String)> {
    let (status, body) = call(
        s,
        "GET",
        "/api/projects/alpha/features",
        Some("Bearer tok"),
        b"",
    );
    assert_eq!(status, 200, "{body}");
    body["features"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["name"].as_str().unwrap().to_string(),
                f["kind"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn pair(name: &str, kind: &str) -> (String, String) {
    (name.to_string(), kind.to_string())
}

#[test]
fn a_feature_an_older_orq_kept_frontend_lists_as_standard() {
    let s = setup("kind-set");
    git_repo(&s.scan, "alpha");

    assert_eq!(
        kinds(&s),
        [pair("page", "standard"), pair("engine", "standard")],
        "standard by default"
    );
    old_frontend_row(&s, "page");
    assert_eq!(
        kinds(&s),
        [pair("page", "standard"), pair("engine", "standard")],
        "the frontend kind kept in orq.db is ignored"
    );
}

fn create_run(s: &Setup, repo: &Path, run: &str, feature: &str) {
    use orq_orchestrator::{Event, RunRecord, RunStore};
    let project = orq_git::project_id(&orq_git::resolve_project(repo).unwrap());
    let runs = RunStore::new(&s.roots.state);
    runs.create(&RunRecord {
        run_id: run.into(),
        project_id: project.clone(),
        feature_id: feature.into(),
        remote: String::new(),
        provider: String::new(),
        target_branch: "main".into(),
        base_sha: "a".repeat(40),
        branch: format!("orq/{run}"),
        worktree: repo.join(run),
        repository: String::new(),
        profiles: Default::default(),
        delivery: Default::default(),
    })
    .unwrap();
    runs.append_event(&Event {
        schema_version: 1,
        event_id: format!("{run}-1"),
        run_id: run.into(),
        project_id: project,
        feature_id: feature.into(),
        kind: "run.started".into(),
        stage: None,
        attempt: 1,
        occurred_at: "2026-11-20T10:00:00Z".into(),
        payload: json!({}),
    })
    .unwrap();
}

#[test]
fn each_run_says_the_kind_of_its_feature() {
    let s = setup("kind-runs");
    let alpha = git_repo(&s.scan, "alpha");
    create_run(&s, &alpha, "r-page", "page");
    create_run(&s, &alpha, "r-engine", "engine");
    let run_kinds = |s: &Setup| {
        let (status, body) = call(
            s,
            "GET",
            "/api/projects/alpha/runs",
            Some("Bearer tok"),
            b"",
        );
        assert_eq!(status, 200, "{body}");
        let mut listed: Vec<(String, String)> = body["runs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["feature"].as_str().unwrap().to_string(),
                    r["feature_kind"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        listed.sort();
        listed
    };
    assert_eq!(
        run_kinds(&s),
        [pair("engine", "standard"), pair("page", "standard")],
        "standard by default"
    );
    old_frontend_row(&s, "page");
    assert_eq!(
        run_kinds(&s),
        [pair("engine", "standard"), pair("page", "standard")],
        "the frontend kind kept in orq.db is ignored"
    );
}

/// Listing reads orq.db without writing to it: a database from before feature kinds is neither migrated nor
/// upgraded by a list of features or runs, and its features read as standard.
#[test]
fn listing_reads_an_older_database_as_all_standard_without_upgrading_it() {
    let s = setup("kind-list-read-only");
    let alpha = git_repo(&s.scan, "alpha");
    create_run(&s, &alpha, "r-page", "page");
    old_frontend_row(&s, "page");
    let db = s.roots.database();
    let version = || -> u32 {
        rusqlite::Connection::open(&db)
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    };
    let tables = || -> i64 {
        rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'feature_kinds'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    };
    // Schema 16 added feature_kinds, and 18 review_stale_changes.
    let before_kinds = 15;
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("ALTER TABLE feature_kinds RENAME TO feature_kinds_old; ALTER TABLE review_stale_changes RENAME TO review_stale_changes_old;")
        .unwrap();
    conn.pragma_update(None, "user_version", before_kinds)
        .unwrap();
    drop(conn);

    assert_eq!(
        kinds(&s),
        [pair("page", "standard"), pair("engine", "standard")]
    );
    let (status, body) = call(
        &s,
        "GET",
        "/api/projects/alpha/runs",
        Some("Bearer tok"),
        b"",
    );
    assert_eq!(
        (status, &body["runs"][0]["feature_kind"]),
        (200, &json!("standard")),
        "{body}"
    );
    assert_eq!(version(), before_kinds, "left as it was");
    assert_eq!(tables(), 0, "not migrated by a listing");
}
