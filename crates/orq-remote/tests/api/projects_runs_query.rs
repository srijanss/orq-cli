//! `/api/projects/{id}/runs`: that project's orchestration runs, newest first, read-only, behind the same checks.

use crate::support::{
    add_timed_run as add_run, git_repo, plain_provider, project_id, send, setup, Setup,
};

use serde_json::Value;

fn get(s: &Setup, path: &str) -> (u16, Value) {
    send(&s.roots, &plain_provider(s), "GET", path, b"")
}

fn seeded(label: &str) -> Setup {
    let s = setup(label);
    let alpha = git_repo(&s.scan, "alpha");
    let a = project_id(&alpha);
    add_run(
        &s,
        "r1",
        &a,
        "main",
        &[
            ("run.started", None, "2026-11-01T10:00:00Z"),
            ("run.failed", None, "2026-11-01T11:00:00Z"),
        ],
    );
    add_run(
        &s,
        "r2",
        &a,
        "main",
        &[("run.started", None, "2026-11-02T10:00:00Z")],
    );
    add_run(
        &s,
        "r3",
        &a,
        "main",
        &[
            ("run.started", None, "2026-11-03T10:00:00Z"),
            ("run.failed", None, "2026-11-03T11:00:00Z"),
        ],
    );
    add_run(
        &s,
        "r4",
        &a,
        "main",
        &[("run.started", None, "2026-11-04T10:00:00Z")],
    );
    s
}

fn ids(body: &Value) -> Vec<String> {
    body["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["run_id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_page_of_runs_gives_the_next_cursor_and_the_cursor_continues_where_it_stopped() {
    let s = seeded("runs-paging");
    let (status, first) = get(&s, "/api/projects/alpha/runs?limit=3");
    assert_eq!(status, 200, "{first}");
    assert_eq!(ids(&first), ["r4", "r3", "r2"], "{first}");
    let cursor = first["next_cursor"]
        .as_str()
        .expect("more runs remain")
        .to_string();
    let (_, second) = get(
        &s,
        &format!("/api/projects/alpha/runs?limit=3&cursor={cursor}"),
    );
    assert_eq!(ids(&second), ["r1"], "{second}");
    assert_eq!(second["next_cursor"], Value::Null, "{second}");
}

#[test]
fn the_running_count_covers_the_whole_set_not_the_page_or_the_filter() {
    let s = seeded("runs-count");
    let (_, page) = get(&s, "/api/projects/alpha/runs?limit=1&state=failed");
    assert_eq!(ids(&page), ["r3"], "{page}");
    assert_eq!(page["running"], 2, "{page}");
    assert_eq!(page["total"], 2, "{page}");
}

#[test]
fn runs_sort_oldest_first_on_request_and_an_unknown_sort_or_limit_is_refused() {
    let s = seeded("runs-sort");
    let (_, body) = get(&s, "/api/projects/alpha/runs?sort=oldest");
    assert_eq!(ids(&body), ["r1", "r2", "r3", "r4"], "{body}");
    assert_eq!(get(&s, "/api/projects/alpha/runs?sort=sideways").0, 400);
    assert_eq!(get(&s, "/api/projects/alpha/runs?limit=0").0, 400);
    assert_eq!(get(&s, "/api/projects/alpha/runs?limit=abc").0, 400);
}

#[test]
fn a_cursor_naming_no_run_is_not_found() {
    let s = seeded("runs-cursor");
    assert_eq!(get(&s, "/api/projects/alpha/runs?cursor=nope").0, 404);
}

#[test]
fn percent_encoded_keys_values_and_cursors_mean_what_they_decode_to() {
    let s = seeded("runs-encoded");
    let (status, body) = get(&s, "/api/projects/alpha/runs?%73tate=%72unning");
    assert_eq!(status, 200, "{body}");
    assert_eq!(ids(&body), ["r4", "r2"], "{body}");
    let (_, page) = get(&s, "/api/projects/alpha/runs?cursor=r%34");
    assert_eq!(ids(&page), ["r3", "r2", "r1"], "{page}");
    assert_eq!(get(&s, "/api/projects/alpha/runs?limit=%31").0, 200);
    assert_eq!(get(&s, "/api/projects/alpha/runs?cursor=%ZZ").0, 400);
}
