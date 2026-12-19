//! Blocks on the web pages keep a gap from their neighbours: Todos' Add feature from the Todos heading, Archive
//! completed (closed and asking) from the search box, the Archived card from the pager or the table, the push
//! block from the queue head and the pull warning from the push block. Measured on the built page in a real
//! headless Chromium, on a phone and on a desktop.

use crate::web_chromium;

use serde_json::{json, Value};
use web_chromium::{get, measure, post, Reply};

const WIDTHS: [u32; 2] = [390, 1280];

#[derive(Clone, Copy, Debug)]
struct Rect {
    top: i64,
    bottom: i64,
}

fn rects(result: &Value, selector: &str) -> Vec<Rect> {
    result["boxes"][selector]
        .as_array()
        .unwrap_or_else(|| panic!("no boxes for {selector}: {result}"))
        .iter()
        .map(|b| Rect {
            top: b["top"].as_i64().unwrap(),
            bottom: b["bottom"].as_i64().unwrap(),
        })
        .collect()
}

fn one(result: &Value, selector: &str) -> Rect {
    let all = rects(result, selector);
    assert_eq!(all.len(), 1, "one {selector}: {result}");
    all[0]
}

/// Loads `url` at `width`, runs `steps`, then measures the boxes of `selectors`.
fn load(
    width: u32,
    url: &str,
    replies: &[Reply],
    mut steps: Vec<Value>,
    selectors: &[&str],
) -> Option<Value> {
    let chromium = web_chromium::binary()?;
    for selector in selectors {
        steps.push(json!({"boxes": selector}));
    }
    let out = measure(&chromium, width, url, replies, Value::Array(steps.clone()));
    assert!(
        out.result.get("error").is_none(),
        "{url} at {width} px, steps {steps:?}: {}\nunanswered: {:?}",
        out.result,
        out.unanswered
    );
    Some(out.result)
}

fn project() -> Reply {
    get(
        "/api/projects",
        json!({"projects": [{"id": "demo", "name": "demo", "available": true, "features": 3, "active_runs": 1, "max_active_runs": null, "start_blocked": null, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24, "queue": null}]}),
    )
}

#[test]
fn todos_add_feature_stays_clear_of_the_todos_heading() {
    let replies = [
        project(),
        get(
            "/api/todo",
            json!({"todos": [{"id": 7, "name": "dark mode", "description": "about it", "created_at": 100, "updated_at": 100, "version": 1}], "remote_actions": true}),
        ),
    ];
    for width in WIDTHS {
        let Some(result) = load(
            width,
            "/todos",
            &replies,
            vec![json!({"wait": "[data-todo-edit]"})],
            &["[data-todos-add]", "[data-todo] .section-title"],
        ) else {
            return;
        };
        let (button, heading) = (
            one(&result, "[data-todos-add]"),
            one(&result, "[data-todo] .section-title"),
        );
        assert!(
            heading.top - button.bottom >= 12,
            "{width} px: Add feature ends {} px above the Todos heading: {result}",
            heading.top - button.bottom
        );
    }
}

fn feature(name: &str, status: &str) -> Value {
    json!({"name": name, "description": null, "status": status, "depends_on": [], "recorded_at": null})
}

/// Over two hundred completed features, so Archive completed shows and the list has a pager; one archived.
fn many_features() -> Vec<Reply> {
    let features: Vec<Value> = (0..201)
        .map(|n| feature(&format!("done-{n:03}"), "completed"))
        .collect();
    vec![
        project(),
        get(
            "/api/projects/demo/features",
            json!({"features": features, "remote_actions": true}),
        ),
        get(
            "/api/projects/demo/features/archived",
            json!({"archived": [{"name": "old", "status": "completed"}]}),
        ),
        get(
            "/api/projects/demo/runs*",
            json!({"runs": [], "next_cursor": null, "total": 0, "running": 0}),
        ),
        post(
            "/api/projects/demo/features/archive",
            json!({"archived": 201, "stripped": []}),
        ),
    ]
}

/// A short list, with no pager, and one archived feature.
fn few_features() -> Vec<Reply> {
    vec![
        project(),
        get(
            "/api/projects/demo/features",
            json!({"features": [feature("page", "pending"), feature("engine", "pending"), feature("done", "completed")], "remote_actions": true}),
        ),
        get(
            "/api/projects/demo/features/archived",
            json!({"archived": [{"name": "old", "status": "completed"}]}),
        ),
        get(
            "/api/projects/demo/runs*",
            json!({"runs": [], "next_cursor": null, "total": 0, "running": 0}),
        ),
    ]
}

#[test]
fn archive_completed_closed_and_asking_stays_clear_of_the_search_box() {
    let opened = [
        vec![json!({"wait": "[data-archive-completed]"})],
        vec![
            json!({"click": "[data-archive-completed]"}),
            json!({"wait": ".archive-completed .confirm"}),
        ],
    ];
    for width in WIDTHS {
        for steps in opened.clone() {
            let Some(result) = load(
                width,
                "/projects/demo/features",
                &many_features(),
                steps.clone(),
                &[".archive-completed", ".feature-filters"],
            ) else {
                return;
            };
            let (archive, filters) = (
                one(&result, ".archive-completed"),
                one(&result, ".feature-filters"),
            );
            assert!(filters.top - archive.bottom >= 12, "{width} px, {steps:?}: Archive completed ends {} px above the search box: {result}", filters.top - archive.bottom);
        }
    }
}

#[test]
fn the_archived_card_stays_clear_of_the_pager_and_of_the_table_without_one() {
    for width in WIDTHS {
        let Some(result) = load(
            width,
            "/projects/demo/features",
            &many_features(),
            vec![json!({"wait": "[data-archived-toggle]"})],
            &[".pager", ".archived-features"],
        ) else {
            return;
        };
        let (pager, card) = (one(&result, ".pager"), one(&result, ".archived-features"));
        assert!(
            card.top - pager.bottom >= 12,
            "{width} px: the Archived card starts {} px below the pager: {result}",
            card.top - pager.bottom
        );

        let Some(result) = load(
            width,
            "/projects/demo/features",
            &few_features(),
            vec![json!({"wait": "[data-archived-toggle]"})],
            &[".pager", ".feature-table-wrap", ".archived-features"],
        ) else {
            return;
        };
        assert!(
            rects(&result, ".pager").is_empty(),
            "{width} px: three features have no pager: {result}"
        );
        let (table, card) = (
            one(&result, ".feature-table-wrap"),
            one(&result, ".archived-features"),
        );
        assert!(
            card.top - table.bottom >= 12,
            "{width} px: the Archived card starts {} px below the table: {result}",
            card.top - table.bottom
        );
    }
}

#[test]
fn the_push_block_stays_clear_of_the_queue_head_and_the_pull_warning_of_the_push_block() {
    let entry = json!({"feature": "COM-01", "state": "queued", "run": null, "reason": null, "added_at": 1, "added_by": "web", "implementer": null, "reviewer": null});
    let unpushed = json!({"target": "main", "count": 2, "message": "2 commits on main are not on origin", "subjects": ["one", "two"], "sha": "abc1234", "provider": "github"});
    let queue = json!({"entries": [entry], "count": 1, "paused": null, "unpushed": unpushed, "target_pull_warning": "main could not be pulled after the merge"});
    let replies = [
        project(),
        get(
            "/api/projects/demo/queue",
            json!({"queue": queue, "remote_actions": true}),
        ),
    ];
    for width in WIDTHS {
        let Some(result) = load(
            width,
            "/projects/demo/queue",
            &replies,
            vec![json!({"wait": "[data-unpushed]"})],
            &[
                "[data-target-pull-warning]",
                "[data-unpushed]",
                ".queue-head",
            ],
        ) else {
            return;
        };
        let (warning, push, head) = (
            one(&result, "[data-target-pull-warning]"),
            one(&result, "[data-unpushed]"),
            one(&result, ".queue-head"),
        );
        assert!(
            head.top - push.bottom >= 12,
            "{width} px: the push block ends {} px above the queue head: {result}",
            head.top - push.bottom
        );
        assert!(
            push.top - warning.bottom >= 12,
            "{width} px: the pull warning ends {} px above the push block: {result}",
            push.top - warning.bottom
        );
    }
}
