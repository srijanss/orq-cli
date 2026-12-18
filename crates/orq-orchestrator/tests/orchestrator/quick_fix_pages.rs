//! The pages a quick fix's screenshots are taken of: what its session names on a `Pages:` line of its finish note,
//! and whether the change is to something a page is made of at all.

use std::path::PathBuf;
use std::time::Duration;

use orq_orchestrator::{
    capture_quick_fix_pages, named_pages, CaptureOutcome, CaptureRecord, CaptureRun, DesignMode,
    DesignReviewBy, DesignSettings, PageCapture, QuickFixPagesRun,
};
use serde_json::{json, Value};

fn settings(start_command: Option<Vec<String>>) -> DesignSettings {
    DesignSettings {
        start_command,
        ready_path: "/".to_string(),
        ready_timeout: Duration::from_secs(5),
        max_correction_rounds: 3,
        verify_after_rounds: 2,
        mode: DesignMode::Infer,
        review: DesignReviewBy::Rounds,
        viewports: Default::default(),
    }
}

/// A capture no test of a change that makes no screenshots may reach.
fn never(_: &CaptureRun) -> CaptureOutcome {
    panic!("no page may be captured")
}

/// A new, empty folder of this test's own.
fn folder(name: &str) -> PathBuf {
    let dir = orq_test_support::process_temp_dir().join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The screenshots of a change to `changed` that names `/a/`, captured with `capture`, and the run's logs.
fn shoot(
    name: &str,
    design: Option<&DesignSettings>,
    changed: &[&str],
    capture: &dyn Fn(&CaptureRun) -> CaptureOutcome,
) -> (Option<Value>, PathBuf) {
    let logs = folder(&format!("{name}-logs"));
    let changed: Vec<String> = changed.iter().map(|path| path.to_string()).collect();
    let notes = vec!["Pages: /a/ /b/".to_string()];
    let shots = capture_quick_fix_pages(
        &QuickFixPagesRun {
            worktree: &folder(&format!("{name}-worktree")),
            design,
            changed: &changed,
            notes: &notes,
            run_logs: &logs,
            env: &[],
        },
        capture,
    );
    (
        shots.map(|shots| serde_json::to_value(shots).unwrap()),
        logs,
    )
}

#[test]
fn a_change_to_no_template_stylesheet_or_script_gets_no_screenshots_and_a_project_without_a_start_command_says_why(
) {
    let with_start = settings(Some(vec!["serve".to_string()]));
    for changed in [
        &["app/views.py", "README.md", "tests/test_views.py"][..],
        &["app/migrations/0002_a.py"][..],
        &[][..],
    ] {
        let (shots, logs) = shoot("quick-fix-pages-python", Some(&with_start), changed, &never);
        assert_eq!(shots, None, "{changed:?}");
        assert!(!logs.join("quick-fix-pages").exists(), "{changed:?}");
    }

    // Every kind of file a page is made of counts.
    for changed in [
        "templates/account/dashboard.html",
        "app/templates/base.jinja2",
        "static/css/site.css",
        "assets/site.scss",
        "static/js/app.js",
        "web/src/Button.tsx",
    ] {
        let (shots, _) = shoot("quick-fix-pages-kinds", None, &[changed], &never);
        assert!(shots.is_some(), "{changed}");
    }

    // Without a start command, or without a [design] table at all, the record says why there are none.
    for design in [None, Some(settings(None))] {
        let (shots, logs) = shoot(
            "quick-fix-pages-no-start",
            design.as_ref(),
            &["static/site.css"],
            &never,
        );
        let shots = shots.unwrap();
        assert_eq!(shots["status"], "not_captured", "{shots}");
        assert!(
            shots["reason"].as_str().unwrap().contains("start_command"),
            "{shots}"
        );
        assert_eq!(shots["pages"], json!([]));
        let written: Value = serde_json::from_str(
            &std::fs::read_to_string(logs.join("quick-fix-pages/screenshots.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(written, shots);
    }
}

#[test]
fn a_change_to_a_typescript_module_gets_screenshots_but_one_to_its_tests_or_declarations_does_not()
{
    let with_start = settings(Some(vec!["serve".to_string()]));
    for changed in ["web/src/menu.ts", "web/src/menu.mts"] {
        let (shots, _) = shoot("quick-fix-pages-ts", None, &[changed], &never);
        assert!(shots.is_some(), "{changed}");
    }
    for changed in [
        "web/src/menu.test.ts",
        "web/src/menu.spec.ts",
        "web/src/types.d.ts",
        "web/tests/menu.ts",
    ] {
        let (shots, _) = shoot("quick-fix-pages-ts", Some(&with_start), &[changed], &never);
        assert_eq!(shots, None, "{changed}");
    }
}

/// What a real capture writes for `run`: one PNG per page and viewport (the route `/wide/` wider than the
/// viewport, the route `/down/` not loading), and its record.
fn fake_capture(run: &CaptureRun) -> CaptureOutcome {
    let mut pages = Vec::new();
    for route in run.routes {
        for viewport in run.viewports {
            let slug = route.trim_matches('/').replace('/', "-");
            let relative = format!("{}/{slug}.png", viewport.name);
            let mut page = PageCapture {
                route: route.clone(),
                viewport: viewport.name.clone(),
                viewport_width: viewport.width,
                viewport_height: viewport.height,
                image: None,
                image_width: None,
                image_height: None,
                failure: None,
            };
            if route == "/down/" {
                page.failure = Some("the page answered 500".to_string());
            } else {
                let path = run
                    .run_logs
                    .join("design")
                    .join(format!("round-{}", run.round))
                    .join(&relative);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, b"png").unwrap();
                page.image = Some(relative);
                page.image_width = Some(if route == "/wide/" {
                    viewport.width + 200
                } else {
                    viewport.width
                });
                page.image_height = Some(900);
            }
            pages.push(page);
        }
    }
    CaptureOutcome::Captured(CaptureRecord {
        round: run.round,
        commit: None,
        browser_version: "fake".to_string(),
        port: 1,
        pages,
        failures: vec![],
    })
}

#[test]
fn the_named_pages_are_captured_at_375_and_1280_and_a_wide_one_is_flagged() {
    let design = settings(Some(vec!["serve".to_string()]));
    let seen = std::cell::RefCell::new(Vec::new());
    let capture = |run: &CaptureRun| {
        seen.borrow_mut().push((
            run.routes.to_vec(),
            run.viewports
                .iter()
                .map(|v| (v.name.clone(), v.width))
                .collect::<Vec<_>>(),
            run.round,
            run.run_logs.to_path_buf(),
        ));
        fake_capture(run)
    };
    let logs = folder("quick-fix-pages-captured-logs");
    let changed = vec!["templates/a.html".to_string()];
    let notes =
        vec!["Done. Pages: /a/ /wide/ /down/ Signed-in pages: /account/ Tests pass.".to_string()];
    let shots = capture_quick_fix_pages(
        &QuickFixPagesRun {
            worktree: &folder("quick-fix-pages-captured-worktree"),
            design: Some(&design),
            changed: &changed,
            notes: &notes,
            run_logs: &logs,
            env: &[],
        },
        &capture,
    )
    .unwrap();
    let shots = serde_json::to_value(shots).unwrap();

    // One capture, of the pages that need no sign-in, at 1280 and 375 wide, in the quick fix's own folder.
    let seen = seen.into_inner();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, ["/a/", "/wide/", "/down/"]);
    assert_eq!(
        seen[0].1,
        [("desktop".to_string(), 1280), ("mobile".to_string(), 375)]
    );
    assert_eq!(seen[0].3, logs.join("quick-fix-pages"));

    assert_eq!(shots["status"], "captured", "{shots}");
    assert_eq!(shots["reason"], Value::Null);
    let widths = |page: usize| -> Value {
        json!(shots["pages"][page]["screenshots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|shot| shot["viewport_width"].clone())
            .collect::<Vec<_>>())
    };
    assert_eq!(shots["pages"][0]["route"], "/a/");
    assert_eq!(widths(0), json!([1280, 375]));
    assert_eq!(
        shots["pages"][0]["screenshots"][0]["scrolls_sideways"],
        false
    );
    assert_eq!(shots["pages"][1]["route"], "/wide/");
    assert_eq!(
        shots["pages"][1]["screenshots"][1]["scrolls_sideways"],
        true
    );
    let image = shots["pages"][0]["screenshots"][0]["image"]
        .as_str()
        .unwrap();
    assert_eq!(image, "design/round-1/desktop/a.png");
    assert!(logs.join("quick-fix-pages").join(image).is_file());

    // A page that did not load says why, and the pages that did still have theirs.
    assert_eq!(shots["pages"][2]["route"], "/down/");
    assert_eq!(shots["pages"][2]["screenshots"], json!([]));
    assert!(shots["pages"][2]["not_captured"]
        .as_str()
        .unwrap()
        .contains("500"));
    // A page that needs sign-in is listed as not captured: the project has no design login.
    assert_eq!(shots["pages"][3]["route"], "/account/");
    assert!(shots["pages"][3]["not_captured"]
        .as_str()
        .unwrap()
        .contains("sign"));

    let written: Value = serde_json::from_str(
        &std::fs::read_to_string(logs.join("quick-fix-pages/screenshots.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(written, shots);
}

#[test]
fn a_page_that_loads_at_one_viewport_and_not_the_other_keeps_its_screenshot_and_says_what_is_missing(
) {
    let design = settings(Some(vec!["serve".to_string()]));
    // `/a/` loads at desktop and answers 500 at mobile; `/b/` loads at both.
    let capture = |run: &CaptureRun| {
        let CaptureOutcome::Captured(mut record) = fake_capture(run) else {
            unreachable!()
        };
        for page in &mut record.pages {
            if page.route == "/a/" && page.viewport == "mobile" {
                page.image = None;
                page.image_width = None;
                page.image_height = None;
                page.failure = Some("the page answered 500".to_string());
            }
        }
        CaptureOutcome::Captured(record)
    };
    let changed = vec!["static/site.css".to_string()];
    let notes = vec!["Pages: /a/ /b/".to_string()];
    let shots = serde_json::to_value(
        capture_quick_fix_pages(
            &QuickFixPagesRun {
                worktree: &folder("quick-fix-pages-partial-worktree"),
                design: Some(&design),
                changed: &changed,
                notes: &notes,
                run_logs: &folder("quick-fix-pages-partial-logs"),
                env: &[],
            },
            &capture,
        )
        .unwrap(),
    )
    .unwrap();

    assert_eq!(shots["status"], "captured", "{shots}");
    let a = &shots["pages"][0];
    assert_eq!(a["route"], "/a/");
    assert_eq!(a["screenshots"].as_array().unwrap().len(), 1, "{shots}");
    assert_eq!(a["screenshots"][0]["viewport"], "desktop");
    let missing = a["not_captured"].as_str().unwrap();
    assert!(
        missing.contains("mobile") && missing.contains("the page answered 500"),
        "{shots}"
    );
    // A page with both screenshots has nothing missing.
    assert_eq!(
        shots["pages"][1]["screenshots"].as_array().unwrap().len(),
        2
    );
    assert_eq!(shots["pages"][1]["not_captured"], Value::Null, "{shots}");
}

#[test]
fn a_capture_that_is_blocked_or_a_session_that_names_no_page_says_why_and_does_not_fail() {
    let design = settings(Some(vec!["serve".to_string()]));
    let changed = vec!["static/site.css".to_string()];
    let run = |name: &str, note: &str, capture: &dyn Fn(&CaptureRun) -> CaptureOutcome| -> Value {
        let notes = vec![note.to_string()];
        serde_json::to_value(
            capture_quick_fix_pages(
                &QuickFixPagesRun {
                    worktree: &folder(&format!("{name}-worktree")),
                    design: Some(&design),
                    changed: &changed,
                    notes: &notes,
                    run_logs: &folder(&format!("{name}-logs")),
                    env: &[],
                },
                capture,
            )
            .unwrap(),
        )
        .unwrap()
    };

    let blocked = run("quick-fix-pages-blocked", "Pages: /a/", &|_| {
        CaptureOutcome::Blocked("the page never answered 2xx on /".to_string())
    });
    assert_eq!(blocked["status"], "not_captured", "{blocked}");
    assert!(blocked["reason"]
        .as_str()
        .unwrap()
        .contains("never answered"));

    // No page named: the capture is not tried.
    let none = run("quick-fix-pages-none", "Changed the colour.", &never);
    assert_eq!(none["status"], "not_captured", "{none}");
    assert!(none["reason"].as_str().unwrap().contains("Pages:"));

    // Only signed-in pages named: nothing to capture, each listed as not captured.
    let signed_in = run(
        "quick-fix-pages-signed-in",
        "Signed-in pages: /account/",
        &never,
    );
    assert_eq!(signed_in["status"], "not_captured", "{signed_in}");
    assert_eq!(signed_in["pages"][0]["route"], "/account/");

    // Every page failing is not a capture either.
    let down = run("quick-fix-pages-down", "Pages: /down/", &fake_capture);
    assert_eq!(down["status"], "not_captured", "{down}");
    assert_eq!(down["pages"][0]["screenshots"], json!([]));
}

#[test]
fn the_crate_root_exports_the_named_pages_and_their_type() {
    let none: orq_orchestrator::NamedPages = named_pages(&[]);
    assert_eq!(none, orq_orchestrator::NamedPages::default());
}

#[test]
fn the_crate_root_exports_the_quick_fix_screenshots_record_and_where_it_is_kept() {
    let record: Option<orq_orchestrator::QuickFixScreenshots> = None;
    let page: Option<orq_orchestrator::QuickFixPage> = None;
    let shot: Option<orq_orchestrator::QuickFixShot> = None;
    assert!(record.is_none() && page.is_none() && shot.is_none());
    assert_eq!(orq_orchestrator::QUICK_FIX_PAGES_DIR, "quick-fix-pages");
}

fn notes(text: &str) -> Vec<String> {
    vec![text.to_string()]
}

#[test]
fn a_pages_line_names_the_pages_and_a_signed_in_pages_line_the_ones_that_need_sign_in() {
    let named = named_pages(&notes(
        "Padded the cards. Pages: /account/dashboard/ /account/sign-in-security/ Tests pass.",
    ));
    assert_eq!(
        named.pages,
        ["/account/dashboard/", "/account/sign-in-security/"]
    );
    assert!(named.signed_in.is_empty());

    let named = named_pages(&notes(
        "Pages: /pricing/ /pricing/?plan=pro /pricing/ Signed-in pages: /account/ /billing/ Done.",
    ));
    assert_eq!(named.pages, ["/pricing/", "/pricing/?plan=pro"]);
    assert_eq!(named.signed_in, ["/account/", "/billing/"]);

    // Anything that is not a plain path on the project's own server is left out, and so is a missing line.
    let named = named_pages(&notes(
        "Pages: //evil.example/ /ok/ ../up/ http://x.example/ /a/../b/ /fine/",
    ));
    assert_eq!(named.pages, ["/ok/", "/fine/"]);
    assert!(named_pages(&notes("I changed the padding."))
        .pages
        .is_empty());
    assert!(named_pages(&[]).pages.is_empty());
}
