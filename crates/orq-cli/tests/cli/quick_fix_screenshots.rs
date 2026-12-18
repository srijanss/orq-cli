//! A quick fix that changes a template, stylesheet or script is judged by looking at the page: the session names the
//! pages that show the change on a `Pages:` line of its finish note, and orq captures each at 375px and 1280px wide
//! with the design capture and records the screenshots beside the run. A change to nothing a page is made of gets
//! none; a project without `[design].start_command` records why there are none, and the run still waits to be merged.

use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use orq_core::project_settings::{Delivery, ProjectSettings, SaveOutcome};
use orq_core::storage::StorageRoots;
use orq_core::store::Store;
use orq_orchestrator::{
    capture_quick_fix_pages, CaptureOutcome, CaptureRecord, CaptureRun, DesignMode, DesignReviewBy,
    DesignSettings, PageCapture, QuickFixPagesRun,
};
use orq_test_support::GitFixture;
use serde_json::Value;

/// Where a run's screenshots are recorded, under the run's logs.
const RECORD: &str = "quick-fix-pages/screenshots.json";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn executable(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

/// The project's delivery, saved in this machine's orq.db as the web saves it.
fn save_delivery(home: &Path, repo: &Path) {
    let base = home.to_path_buf();
    let roots = StorageRoots::resolve(&|name| match name {
        "XDG_DATA_HOME" => Some(base.join("data").display().to_string()),
        "XDG_CONFIG_HOME" => Some(base.join("config").display().to_string()),
        "XDG_STATE_HOME" => Some(base.join("state").display().to_string()),
        "XDG_CACHE_HOME" => Some(base.join("cache").display().to_string()),
        _ => None,
    })
    .unwrap();
    roots.create_all().unwrap();
    let mut store = Store::open(&roots.database()).unwrap();
    let root = std::fs::canonicalize(repo).unwrap();
    let revision = store.project_settings(&root).unwrap().revision;
    let settings = ProjectSettings {
        delivery: Delivery::MergeLocal,
        ..ProjectSettings::default()
    };
    assert!(matches!(
        store
            .save_project_settings(&root, revision, &settings)
            .unwrap(),
        SaveOutcome::Saved { .. }
    ));
}

/// What a quick-fix run left behind.
struct Ran {
    out: Output,
    home: PathBuf,
}

impl Ran {
    /// The end of what the run printed, on one line.
    fn said(&self) -> String {
        let all = format!(
            "{}{}",
            String::from_utf8_lossy(&self.out.stdout),
            String::from_utf8_lossy(&self.out.stderr)
        )
        .replace('\n', " | ");
        let from = all.char_indices().rev().nth(700).map_or(0, |(at, _)| at);
        all[from..].to_string()
    }

    /// The run's own folder of logs.
    fn logs(&self) -> PathBuf {
        let store = orq_orchestrator::RunStore::new(&self.home.join("state/orq"));
        let id = store.run_ids().unwrap().pop().unwrap();
        self.home.join("state/orq/logs").join(id)
    }

    /// The screenshots record, `None` when the run made none.
    fn record(&self) -> Option<Value> {
        let text = std::fs::read_to_string(self.logs().join(RECORD)).ok()?;
        Some(serde_json::from_str(&text).unwrap())
    }
}

/// An `orq run` of the quick fix `fix` in a merge-local project, whose session writes `files`, commits, and ends
/// with a finish note saying `note`. `design` is lines of TOML for the project's run settings.
fn run(files: &[&str], note: &str, design: &str) -> Ran {
    let repo = GitFixture::new();
    let home = repo.root().with_extension("orq-home");
    std::fs::create_dir_all(home.join("config/orq")).unwrap();
    let entry = serde_json::json!({"featureName": "fix", "status": "pending", "dependsOn": [], "testFile": "tests/fix_test.rs", "targetFiles": files, "quickFix": true, "description": "Pad the button."});
    let remote = repo.add_bare_remote();
    git(repo.root(), &["branch", "-M", "main"]);
    git(repo.root(), &["push", "--quiet", "origin", "main"]);
    git(
        repo.root(),
        &[
            "remote",
            "set-url",
            "origin",
            &format!("forge.example:{}", remote.display()),
        ],
    );
    let ssh = home.join("ssh");
    executable(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    );
    std::fs::write(
        repo.root().join(".tdd-features.json"),
        serde_json::json!([entry]).to_string(),
    )
    .unwrap();
    std::fs::write(
        repo.root().join(".tdd-config.json"),
        "{\"adapter\": \"cargo-adapter\", \"maxAdapterTimeoutSeconds\": 900, \"reviewers\": {\"maxRounds\": 2}}\n",
    )
    .unwrap();
    std::fs::create_dir_all(repo.root().join(".orq")).unwrap();
    std::fs::write(
        repo.root().join(".orq/run.toml"),
        format!("explain_failures = false\ngate = [\"true\"]\nmember_gate = [\"true\"]\n{design}"),
    )
    .unwrap();
    save_delivery(&home, repo.root());

    let github = orq_test_support::FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .build();
    let mut agent = orq_test_support::FakeAgent::builder();
    for file in files {
        agent = agent.write_file(file, "changed\n");
    }
    let agent = agent.commit("fix: pad the button").build();
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // The quick-fix session leaves its finish note where the prompt says, once its work is committed.
    let finish = format!(
        "case \"$*\" in *'Quick fix'*) marker=$(printf '%s' \"$*\" | grep -o '/[^ \"`'\"'\"']*implement[.]done' | head -1); [ -n \"$marker\" ] && printf 'OK\\n%s\\n' '{note}' > \"$marker\";; esac"
    );
    for harness in ["claude", "pi"] {
        executable(
            &bin.join(harness),
            &format!(
                "#!/bin/sh\n'{}' \"$@\"\nstatus=$?\n{finish}\nexit $status\n",
                agent.path().display()
            ),
        );
    }
    let mut dirs = vec![bin, github.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));

    let mut command = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"));
    let out = command
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env_remove("HERDR_ACTIVE_PANE_CWD")
        .env_remove("TDD_FEATURES_PATH")
        .env_remove("TDD_CONFIG_PATH")
        .args(["run", "--repo"])
        .arg(repo.root())
        .args(["--feature", "fix", "--remote", "origin", "--target", "main"])
        .arg("--no-ci-check")
        .env("ORQ_FORGE", "gh")
        .env("ORQ_CHROMIUM", home.join("no-chromium"))
        .env("GIT_SSH_COMMAND", &ssh)
        .env("PATH", std::env::join_paths(dirs).unwrap())
        .output()
        .unwrap();
    // The repository and its folders live as long as the test reads them.
    std::mem::forget(repo);
    Ran { out, home }
}

fn design_settings() -> DesignSettings {
    DesignSettings {
        start_command: Some(vec!["serve".to_string()]),
        ready_path: "/".to_string(),
        ready_timeout: Duration::from_secs(5),
        max_correction_rounds: 3,
        verify_after_rounds: 2,
        mode: DesignMode::Infer,
        review: DesignReviewBy::Rounds,
        viewports: Default::default(),
    }
}

/// A capture that screenshots every route at every viewport asked for, as the real one writes them; the route
/// `/wide/` renders 1500px wide at every viewport.
fn fake_capture(run: &CaptureRun) -> CaptureOutcome {
    let round = run
        .run_logs
        .join("design")
        .join(format!("round-{}", run.round));
    let mut pages = Vec::new();
    for viewport in run.viewports {
        let folder = round.join(&viewport.name);
        std::fs::create_dir_all(&folder).unwrap();
        for route in run.routes {
            let slug = route.trim_matches('/').replace('/', "-");
            let name = format!("{slug}.png");
            std::fs::write(folder.join(&name), b"png").unwrap();
            let width = if route == "/wide/" {
                1500
            } else {
                viewport.width
            };
            pages.push(PageCapture {
                route: route.clone(),
                viewport: viewport.name.clone(),
                viewport_width: viewport.width,
                viewport_height: viewport.height,
                image: Some(format!("{}/{name}", viewport.name)),
                image_width: Some(width),
                image_height: Some(viewport.height),
                failure: None,
            });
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
fn test_acceptance_quick_fix_shows_page_screenshots() {
    // A template changed and two pages named: two screenshots per page, at 375px and 1280px, in the record.
    let worktree = orq_test_support::process_temp_dir().join("quick-fix-screenshots-worktree");
    let logs = orq_test_support::process_temp_dir().join("quick-fix-screenshots-logs");
    std::fs::create_dir_all(&worktree).unwrap();
    std::fs::create_dir_all(&logs).unwrap();
    let settings = design_settings();
    let changed = vec!["templates/account/dashboard.html".to_string()];
    let notes = vec!["Padded the card. Pages: /account/dashboard/ /wide/ Tests pass.".to_string()];
    let shots = capture_quick_fix_pages(
        &QuickFixPagesRun {
            worktree: &worktree,
            design: Some(&settings),
            changed: &changed,
            notes: &notes,
            run_logs: &logs,
            env: &[],
        },
        &fake_capture,
    )
    .expect("a changed template gets screenshots");
    let recorded: Value =
        serde_json::from_str(&std::fs::read_to_string(logs.join(RECORD)).unwrap()).unwrap();
    assert_eq!(recorded, serde_json::to_value(&shots).unwrap());
    assert_eq!(recorded["status"], "captured", "{recorded}");
    let pages = recorded["pages"].as_array().unwrap();
    assert_eq!(pages.len(), 2, "{recorded}");
    for page in pages {
        let shots = page["screenshots"].as_array().unwrap();
        let widths: Vec<u64> = shots
            .iter()
            .map(|shot| shot["viewport_width"].as_u64().unwrap())
            .collect();
        assert_eq!(widths, [1280, 375], "{page}");
        for shot in shots {
            let image = shot["image"].as_str().unwrap();
            assert!(logs.join("quick-fix-pages").join(image).is_file(), "{shot}");
        }
    }
    // A page wider than its viewport is flagged, one that fits is not.
    let sideways = |route: &str| -> Vec<bool> {
        pages.iter().find(|page| page["route"] == route).unwrap()["screenshots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|shot| shot["scrolls_sideways"].as_bool().unwrap())
            .collect()
    };
    assert_eq!(sideways("/account/dashboard/"), [false, false]);
    assert_eq!(sideways("/wide/"), [true, true]);

    // A run that changed only Python gets none, and a project without a start command records why; neither
    // fails the run, which waits for the person to merge it.
    let python = run(
        &["app/views.py"],
        "Pages: /account/dashboard/",
        "[design]\nstart_command = [\"serve\"]\n",
    );
    assert!(
        python.said().contains("state: needs_review"),
        "{}",
        python.said()
    );
    assert!(python.record().is_none(), "{:?}", python.record());

    let no_start = run(
        &["templates/account.html"],
        "Pages: /account/dashboard/",
        "",
    );
    assert!(
        no_start.said().contains("state: needs_review"),
        "{}",
        no_start.said()
    );
    let record = no_start
        .record()
        .unwrap_or_else(|| panic!("no record\n{}", no_start.said()));
    assert_eq!(record["status"], "not_captured", "{record}");
    assert!(
        record["reason"].as_str().unwrap().contains("start_command"),
        "{record}"
    );
    assert_eq!(record["pages"], serde_json::json!([]));
}

#[test]
fn a_quick_fix_run_hands_the_pages_its_finish_note_names_to_the_capture() {
    // The binary reads the `Pages:` line from the session's notes and starts the capture for the pages it names;
    // the browser is missing here, so the capture is blocked and the record says so, and the run still waits.
    let named = run(
        &["templates/account.html"],
        "Padded the card. Pages: /account/dashboard/ /account/sign-in-security/",
        "[design]\nstart_command = [\"serve\"]\n",
    );
    assert!(
        named.said().contains("state: needs_review"),
        "{}",
        named.said()
    );
    let record = named
        .record()
        .unwrap_or_else(|| panic!("no record\n{}", named.said()));
    assert_eq!(record["status"], "not_captured", "{record}");
    assert!(
        record["reason"]
            .as_str()
            .unwrap()
            .contains("could not be captured"),
        "{record}"
    );

    // A note that names no page says so instead of capturing anything.
    let unnamed = run(
        &["templates/account.html"],
        "Padded the card.",
        "[design]\nstart_command = [\"serve\"]\n",
    );
    let record = unnamed
        .record()
        .unwrap_or_else(|| panic!("no record\n{}", unnamed.said()));
    assert_eq!(record["status"], "not_captured", "{record}");
    assert!(
        record["reason"].as_str().unwrap().contains("named no page"),
        "{record}"
    );
}
