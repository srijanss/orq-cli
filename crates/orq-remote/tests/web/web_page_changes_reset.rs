//! A page opened in the app starts at its top with the focus on its title, as a page loaded by the browser
//! does, and names itself in the tab; Back and Forward keep the browser's own restoration. A list's pager
//! brings the list's top back into view and says which page it shows.

use crate::web_chromium::{self, get, Reply};
use crate::web_deps;

use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

/// A window low enough that every page in these tests is taller than it.
const WINDOW: (u32, u32) = (1280, 400);

/// Before a feature or a list's next page is opened the page is at its end, as after reading the list down to
/// it; `#go-back` is the browser's Back button.
const READER: &str = r#"
document.addEventListener('click', function (event) {
  if (!event.target.closest('[data-feature-open], [data-page-next]')) return;
  window.scrollTo(0, 99999);
  window.__left = window.scrollY;
}, true);
document.addEventListener('DOMContentLoaded', function () {
  var back = document.createElement('button');
  back.id = 'go-back';
  back.textContent = 'Back';
  back.onclick = function () { back.focus({preventScroll: true}); history.back(); };
  document.body.append(back);
});
"#;

const WHERE: &str = "var at = document.activeElement; return {left: window.__left, y: Math.round(window.scrollY), tag: at.tagName, text: at.textContent, title: document.title, path: location.pathname};";

fn project(id: &str) -> Value {
    json!({"id": id, "name": id, "available": true, "features": 1, "active_runs": 0, "reviews_waiting": 0, "failed_runs": 0, "failed_window_hours": 24})
}

fn projects() -> Reply {
    get("/api/projects", json!({"projects": [project("alpha")]}))
}

/// `count` features, each with a description longer than the window.
fn features(count: u32) -> Reply {
    let rows: Vec<Value> = (1..=count)
        .map(|n| json!({"name": format!("f{n:02}"), "description": "A long text.\n\n".repeat(40), "status": "pending", "depends_on": [], "recorded_at": null}))
        .collect();
    get("/api/projects/alpha/features", json!({"features": rows}))
}

fn visit(size: (u32, u32), path: &str, replies: &[Reply], steps: Value) -> Option<Value> {
    let chromium = web_chromium::binary()?;
    Some(visit_in(&chromium, size, path, replies, steps))
}

/// Where the page is once `steps` ran: its scroll offset, the focused element and the tab's title.
fn visit_in(
    chromium: &Path,
    size: (u32, u32),
    path: &str,
    replies: &[Reply],
    mut steps: Value,
) -> Value {
    steps
        .as_array_mut()
        .unwrap()
        .push(json!({"eval": "where", "js": WHERE}));
    let out = web_chromium::measure_sized(
        chromium,
        size,
        path,
        replies,
        steps,
        READER,
        Duration::from_secs(60),
    );
    assert!(out.result.get("error").is_none(), "{path}: {}", out.result);
    out.result["evals"]["where"].clone()
}

#[test]
fn opening_a_page_goes_to_its_title_at_the_top_and_back_returns_to_the_old_place() {
    let replies = [projects(), features(10)];
    let open = json!({"click": "[data-feature-open=f10]"});
    let opened = json!({"wait": ".content h1", "text": "Feature"});
    let list = "/projects/alpha/features";
    let Some(forward) = visit(WINDOW, list, &replies, json!([open, opened])) else {
        return;
    };
    assert_eq!(forward["path"], "/projects/alpha/features/f10", "{forward}");
    assert!(forward["left"].as_u64().unwrap() > 0, "{forward}");
    assert_eq!(forward["y"], 0, "the new page shows its top: {forward}");
    assert_eq!(
        (forward["tag"].as_str(), forward["text"].as_str()),
        (Some("H1"), Some("Feature")),
        "{forward}"
    );

    let steps = json!([open, {"wait": "[role=tab]"}, {"click": "#go-back"}, {"wait": "[data-feature-row]"}]);
    let back = visit(WINDOW, list, &replies, steps).unwrap();
    assert_eq!(back["path"], list, "{back}");
    assert_eq!(
        back["y"], back["left"],
        "Back returns to where the list was left: {back}"
    );
    assert_eq!(back["text"], "Back", "Back moves no focus: {back}");
}

/// Where a list's filter bar is (`top`, `bottom`, below a phone's top bar at `free`), and its pager's text and
/// how a change of it is announced.
const PAGER: &str = "var bar = document.querySelector('.feature-filters, .review-filters').getBoundingClientRect(); var chrome = document.querySelector('.topbar'); var status = document.querySelector('.pager-status'); return {left: window.__left, top: Math.round(bar.top), bottom: Math.round(bar.bottom), free: chrome === null ? 0 : Math.round(chrome.getBoundingClientRect().bottom), height: window.innerHeight, status: status.textContent, live: status.getAttribute('aria-live')};";

#[test]
fn another_page_of_a_list_starts_at_its_filters_and_is_announced() {
    let runs: Vec<Value> = (1..=23)
        .map(|n| json!({"run_id": format!("run-{n}"), "feature": format!("f{n:02}"), "target_branch": null, "state": "completed", "stage": null, "started_at": null, "updated_at": null}))
        .collect();
    let reviews: Vec<Value> = (1..=23)
        .map(|n| json!({"run_id": format!("run-{n}"), "feature": format!("f{n:02}"), "status": "approved", "risk": "low", "stale": false, "freshness": "current", "generated_at": "2026-10-01T10:00:00Z"}))
        .collect();
    let replies = [
        projects(),
        features(23),
        get("/api/projects/alpha/runs", json!({"runs": runs})),
        get("/api/projects/alpha/reviews", json!({"reviews": reviews})),
    ];
    let phone = (390, 600);
    for (size, list) in [
        (WINDOW, "features"),
        (WINDOW, "orchestrations"),
        (WINDOW, "reviews"),
        (phone, "features"),
        (phone, "orchestrations"),
        (phone, "reviews"),
    ] {
        let path = format!("/projects/alpha/{list}");
        let steps = json!([
            {"click": "[data-page-next]"},
            {"wait": ".pager-status", "text": "Page 2 of 3"},
            {"eval": "pager", "js": PAGER}
        ]);
        let Some(chromium) = web_chromium::binary() else {
            return;
        };
        let out = web_chromium::measure_sized(
            &chromium,
            size,
            &path,
            &replies,
            steps,
            READER,
            Duration::from_secs(60),
        );
        let shown = &out.result["evals"]["pager"];
        let at = |key: &str| {
            shown[key]
                .as_i64()
                .unwrap_or_else(|| panic!("{list} at {size:?}: {}", out.result))
        };
        assert!(at("left") > 0, "{list} at {size:?}: {shown}");
        assert!(
            at("top") >= at("free") && at("bottom") <= at("height"),
            "the filters are in view, {list} at {size:?}: {shown}"
        );
        assert_eq!(shown["live"], "polite", "{list}: {shown}");
    }
}

#[test]
fn every_page_names_itself_and_its_project_in_the_tab() {
    let mut named = project("p-1");
    named["name"] = json!("group/alpha");
    let replies = [get("/api/projects", json!({"projects": [named]}))];
    let title = |path: &str, steps: Value| {
        visit(WINDOW, path, &replies, steps).map(|page| page["title"].clone())
    };
    // Inside a project the name comes with the list of projects, which the sidebar then shows too.
    let listed = json!([{"wait": "[data-project-switcher]", "text": "group/alpha"}]);
    let drawn = json!([{"wait": ".content h1, .content h2"}]);
    for (path, steps, expected) in [
        (
            "/projects/p-1/orchestrations/run-1842",
            &listed,
            "Run run-1842 · alpha · Orq",
        ),
        (
            "/projects/p-1/features/fix%20login",
            &listed,
            "Feature fix login · alpha · Orq",
        ),
        ("/projects/p-1/queue", &listed, "Queue · alpha · Orq"),
        (
            "/projects/p-1/settings",
            &listed,
            "Project settings · alpha · Orq",
        ),
        ("/queue", &drawn, "Queue · Orq"),
        ("/settings", &drawn, "Settings · Orq"),
        ("/nowhere", &drawn, "Page not found · Orq"),
    ] {
        let Some(shown) = title(path, steps.clone()) else {
            return;
        };
        assert_eq!(shown, expected, "{path}");
    }
    let signed_out = json!([{"wait": ".content h1"}, {"click": "[data-sign-out]"}, {"wait": "main:not(.content)"}]);
    assert_eq!(title("/queue", signed_out).unwrap(), "Orq");
}

/// The title is not a control: the focus it is given draws no ring round it, while a control's still does.
#[test]
fn the_title_takes_the_focus_without_a_ring() {
    let Some(chromium) = web_chromium::binary() else {
        return;
    };
    let ring = "return getComputedStyle(document.activeElement).outlineStyle;";
    let control = "document.querySelector('[data-project-switcher]').focus(); return getComputedStyle(document.activeElement).outlineStyle;";
    let steps = json!([
        {"click": "[data-feature-open=f10]"},
        {"wait": ".content h1", "text": "Feature"},
        {"eval": "where", "js": WHERE},
        {"eval": "title", "js": ring},
        {"eval": "control", "js": control}
    ]);
    let out = web_chromium::measure_sized(
        &chromium,
        WINDOW,
        "/projects/alpha/features",
        &[projects(), features(10)],
        steps,
        READER,
        Duration::from_secs(60),
    );
    let evals = &out.result["evals"];
    assert_eq!(evals["where"]["tag"], "H1", "{}", out.result);
    assert_eq!(evals["title"], "none", "{}", out.result);
    assert_eq!(evals["control"], "solid", "{}", out.result);
}

/// The sidebar's project switch keeps the section, so from an unknown address it opens another one.
#[test]
fn an_unknown_page_opened_in_the_app_gives_its_heading_the_focus() {
    let Some(chromium) = web_chromium::binary() else {
        return;
    };
    let listed = get(
        "/api/projects",
        json!({"projects": [project("alpha"), project("beta")]}),
    );
    let ring = "return getComputedStyle(document.activeElement).outlineStyle;";
    let steps = json!([
        {"wait": "[data-project-switcher]", "text": "alpha"},
        {"wait": ".not-found h2"},
        {"click": "[data-project-switcher]"},
        {"click": "[data-project-option=beta]"},
        {"wait": "[data-project-switcher]", "text": "beta"},
        {"eval": "where", "js": WHERE},
        {"eval": "ring", "js": ring}
    ]);
    let out = web_chromium::measure_sized(
        &chromium,
        WINDOW,
        "/projects/alpha/timeline",
        &[listed],
        steps,
        "",
        Duration::from_secs(60),
    );
    let evals = &out.result["evals"];
    let at = &evals["where"];
    assert_eq!(at["path"], "/projects/beta/timeline", "{}", out.result);
    assert_eq!(
        (at["tag"].as_str(), at["text"].as_str()),
        (Some("H2"), Some("Page not found")),
        "{}",
        out.result
    );
    assert_eq!(evals["ring"], "none", "{}", out.result);
}

const TOKEN: &str = "typed-token-0123456789abcdef0123456789";

/// The page in jsdom: what `steps` drew, frame by frame, with `selectors` counted and matched to the focus.
fn app(url: &str, responses: Value, steps: Value, selectors: Value) -> Option<Value> {
    if !web_deps::ready() {
        return None;
    }
    let bundle = concat!(env!("CARGO_MANIFEST_DIR"), "/web/app.react.js").to_string();
    let scenario =
        json!({"url": url, "responses": responses, "steps": steps, "selectors": selectors});
    let output = web_deps::react_harness(bundle, scenario.to_string()).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(serde_json::from_slice(&output.stdout).unwrap())
}

fn ok(body: Value) -> Value {
    json!({"status": 200, "json": body})
}

fn project_list() -> Value {
    ok(json!({"projects": [project("alpha"), project("beta")]}))
}

#[test]
fn an_unknown_address_is_not_found_and_projects_opens_the_dashboard() {
    let replies = [projects()];
    let heading = json!([{"wait": ".not-found h2"}, {"eval": "heading", "js": "return document.querySelector('.not-found h2').textContent;"}]);
    for (path, says) in [
        ("/projects/alpha/timeline", "Page not found"),
        ("/projects/alpha/features/f1/more", "Page not found"),
        ("/projects/gone/queue", "Not found"),
    ] {
        let Some(chromium) = web_chromium::binary() else {
            return;
        };
        let mut steps = heading.clone();
        steps
            .as_array_mut()
            .unwrap()
            .push(json!({"eval": "where", "js": WHERE}));
        let out = web_chromium::measure_sized(
            &chromium,
            WINDOW,
            path,
            &replies,
            steps,
            "",
            Duration::from_secs(60),
        );
        assert_eq!(
            out.result["evals"]["heading"], says,
            "{path}: {}",
            out.result
        );
        let title = out.result["evals"]["where"]["title"].as_str().unwrap();
        assert!(title.starts_with("Page not found · "), "{path}: {title}");
        assert!(!title.contains("gone"), "{path}: {title}");
    }

    // Opened from outside, and come to by Back or Forward.
    let dashboard = || json!([project_list(), project_list(), project_list()]);
    for (url, steps) in [
        ("/projects?x=1", json!([{"submit": TOKEN}])),
        (
            "/settings",
            json!([{"submit": TOKEN}, {"go": "/projects?x=1"}]),
        ),
    ] {
        let Some(out) = app(url, dashboard(), steps, json!([])) else {
            return;
        };
        let page = last(&out);
        assert_eq!(page["path"], "/dashboard?x=1", "{out}");
        let said = page["texts"].to_string();
        assert!(said.contains("Monitor Orq projects"), "{out}");
        assert!(!said.contains("not available yet"), "{out}");
    }
}

#[test]
fn a_project_chosen_where_there_is_no_section_to_keep_opens_its_features() {
    for url in ["/dashboard", "/todos", "/settings", "/projects/alpha"] {
        let responses = json!(vec![project_list(); 10]);
        let steps =
            json!([{"submit": TOKEN}, {"nav": "[data-project-switcher]"}, {"select": "beta"}]);
        let Some(out) = app(url, responses, steps, json!([])) else {
            return;
        };
        assert_eq!(
            last(&out)["path"],
            "/projects/beta/features",
            "{url}: {out}"
        );
    }
}

fn last(out: &Value) -> &Value {
    &out["frames"].as_array().unwrap().last().unwrap()["settled"]
}

/// A project removed since the dashboard was read: its page is drawn, and given up once the list comes without it.
#[test]
fn a_page_that_turns_out_not_to_exist_passes_the_focus_on_to_its_heading() {
    let gone = ok(json!({"projects": [project("beta")]}));
    let responses = json!([project_list(), gone, gone, gone, gone, gone, gone]);
    let selectors = json!([".not-found h2", "body"]);
    let open = json!([{"submit": TOKEN}, {"nav": "[data-card-stat='alpha/queue']"}]);
    let Some(out) = app("/dashboard", responses.clone(), open, selectors.clone()) else {
        return;
    };
    let page = last(&out);
    assert_eq!(page["path"], "/projects/alpha/queue", "{out}");
    assert_eq!(page["matches"][".not-found h2"], 1, "{out}");
    assert_eq!(page["focusMatches"][".not-found h2"], true, "{out}");

    // Come to by Forward, the same page moves no focus.
    let forward = json!([
        {"submit": TOKEN},
        {"nav": "[data-card-stat='alpha/queue']"},
        {"go": "/dashboard"},
        {"go": "/projects/alpha/queue"}
    ]);
    let out = app("/dashboard", responses, forward, selectors).unwrap();
    let page = last(&out);
    assert_eq!(page["path"], "/projects/alpha/queue", "{out}");
    assert_eq!(page["matches"][".not-found h2"], 1, "{out}");
    assert_eq!(page["focusMatches"][".not-found h2"], false, "{out}");
}

#[test]
fn the_title_keeps_the_focus_when_its_count_arrives() {
    let ledger = ok(
        json!({"features": [{"name": "busy", "description": null, "status": "in_progress", "depends_on": [], "recorded_at": null}]}),
    );
    let count = "h1 + [data-in-progress-count]";
    let Some(out) = app(
        "/dashboard",
        json!([project_list(), project_list(), ledger, ledger]),
        json!([{"submit": TOKEN}, {"nav": ".sidebar a[href='/features']"}]),
        json!(["h1", count]),
    ) else {
        return;
    };
    let page = last(&out);
    assert_eq!(page["path"], "/features", "{out}");
    assert_eq!(page["matches"][count], 1, "the count is shown: {out}");
    assert_eq!(page["focusMatches"]["h1"], true, "{out}");
}
