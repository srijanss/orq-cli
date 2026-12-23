//! `/api/projects/{id}/reviews` takes the same filter, sort and cursor parameters as the runs list.

use crate::support::{self, git_repo, plain_provider, project_id, send};

use orq_core::store::Store;
use serde_json::{json, Value};

fn setup(label: &str) -> impl Fn(&str) -> (u16, Value) {
    let s = support::setup(label);
    let key = project_id(&git_repo(&s.scan, "alpha"));
    let store = Store::open(&s.roots.database()).unwrap();
    for (n, status) in [(1, "current"), (2, "stale"), (3, "current")] {
        let report = serde_json::to_vec(&json!({"status": status, "summary": {"files_changed": 1, "added": 1, "deleted": 0}, "files": [], "tests": {"status": "passed", "commands": []}, "risks": [], "rounds": [], "gaps": []})).unwrap();
        store
            .save_review(
                &s.roots.data,
                &format!("run-{n}"),
                &key,
                &format!("f{n}"),
                &format!("{n}").repeat(40),
                &report,
            )
            .unwrap();
    }
    let provider = plain_provider(&s);
    move |path: &str| send(&s.roots, &provider, "GET", path, b"")
}

fn ids(body: &Value) -> Vec<String> {
    body["reviews"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["run_id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn reviews_page_with_a_cursor_and_report_the_count_of_the_whole_filtered_set() {
    let ask = setup("reviews-paging");
    let (status, all) = ask("/api/projects/alpha/reviews");
    assert_eq!(status, 200, "{all}");
    let order = ids(&all);
    assert_eq!(order.len(), 3, "{all}");

    let (_, first) = ask("/api/projects/alpha/reviews?limit=2");
    assert_eq!(ids(&first), order[..2], "{first}");
    assert_eq!(first["total"], 3, "{first}");
    let cursor = first["next_cursor"]
        .as_str()
        .expect("more reviews remain")
        .to_string();
    let (_, second) = ask(&format!(
        "/api/projects/alpha/reviews?limit=2&cursor={cursor}"
    ));
    assert_eq!(ids(&second), order[2..], "{second}");
    assert_eq!(second["next_cursor"], Value::Null, "{second}");
}

#[test]
fn reviews_filter_by_status_and_refuse_a_bad_parameter() {
    let ask = setup("reviews-filter");
    let (_, all) = ask("/api/projects/alpha/reviews");
    let statuses: Vec<String> = all["reviews"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["status"].as_str().unwrap_or("?").to_string())
        .collect();
    let wanted = statuses[0].clone();
    let expected = statuses.iter().filter(|s| **s == wanted).count();
    let (_, body) = ask(&format!("/api/projects/alpha/reviews?status={wanted}"));
    assert_eq!(ids(&body).len(), expected, "{body}");
    assert_eq!(body["total"], expected, "{body}");
    assert_eq!(ask("/api/projects/alpha/reviews?limit=0").0, 400);
    assert_eq!(ask("/api/projects/alpha/reviews?cursor=nope").0, 404);
}
