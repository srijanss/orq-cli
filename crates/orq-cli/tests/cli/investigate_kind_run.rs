//! An `investigate` feature (ledger kind `investigate`: why does X happen, a debugging or design question) runs
//! one session that reads, searches and runs tests in check mode, makes no commits and writes its report to the
//! `report.md` orq names in the run's state folder. There is no review, gate or delivery: the run ends
//! `completed` with the report, and the feature is completed with it.

use std::path::{Path, PathBuf};
use std::process::Output;

use orq_test_support::GitFixture;

/// The orq binary with this test's own orq folders, kept beside its repository, so tests in parallel never
/// create the same orq.db at once.
fn orq(repo: &GitFixture) -> std::process::Command {
    let home = repo.root().with_extension("orq-home");
    let mut command = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"));
    command
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env_remove("HERDR_ACTIVE_PANE_CWD")
        .env_remove("TDD_FEATURES_PATH");
    command
}

fn git(dir: &Path, args: &[&str]) {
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
}

/// The report the fake session writes where its prompt says to.
const REPORT: &str = "# Why the thing happens\n\
\n\
It happens because src/feature.rs:1 says so (known); the cache is probably stale too (guessed).\n\
\n\
## Suggested drafts\n\
\n\
### fix-the-thing\n\
Make the thing stop happening by reading the setting once.\n\
\n\
### log-the-thing\n\
Log each time the thing happens, with the setting it read.\n";

/// What an `orq run --feature probe` of an investigate feature left: the prompt its session was started with,
/// and what orq said. The session's `claude` keeps its prompt, writes [`REPORT`] to the report file its prompt
/// names, and then does what `agent` builds (nothing, or a change and a commit).
struct Ran {
    prompt: Option<String>,
    out: Output,
    repo: GitFixture,
}

impl Ran {
    fn said(&self) -> String {
        format!(
            "{}{}",
            String::from_utf8_lossy(&self.out.stdout),
            String::from_utf8_lossy(&self.out.stderr)
        )
    }

    fn prompt(&self) -> &str {
        self.prompt
            .as_deref()
            .unwrap_or_else(|| panic!("no session prompt kept\n{}", self.said()))
    }

    fn home(&self) -> PathBuf {
        self.repo.root().with_extension("orq-home")
    }

    fn store(&self) -> orq_orchestrator::RunStore {
        orq_orchestrator::RunStore::new(&self.home().join("state/orq"))
    }

    fn run_id(&self) -> String {
        self.store().run_ids().unwrap().pop().unwrap()
    }

    fn events(&self) -> Vec<orq_orchestrator::Event> {
        self.store().events(&self.run_id()).unwrap()
    }
}

fn run(
    entries: &[serde_json::Value],
    agent: impl FnOnce(orq_test_support::FakeAgentBuilder) -> orq_test_support::FakeAgentBuilder,
) -> Ran {
    run_with(entries, Some(REPORT.as_bytes()), agent)
}

/// [`run`] with the session writing `report` as its report, or no report at all for `None`.
fn run_with(
    entries: &[serde_json::Value],
    report: Option<&[u8]>,
    agent: impl FnOnce(orq_test_support::FakeAgentBuilder) -> orq_test_support::FakeAgentBuilder,
) -> Ran {
    let written = report;
    let repo = GitFixture::new();
    let home = repo.root().with_extension("orq-home");
    std::fs::create_dir_all(home.join("config/orq")).unwrap();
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
    std::fs::write(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::write(
        repo.root().join(".tdd-features.json"),
        serde_json::Value::Array(entries.to_vec()).to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(repo.root().join(".orq")).unwrap();
    std::fs::write(
        repo.root().join(".orq/run.toml"),
        format!(
            "explain_failures = false\ngate = [\"sh\", \"-c\", \"echo gated >> '{}'\"]\n",
            repo.root().with_extension("gated").display()
        ),
    )
    .unwrap();

    let url = "https://github.example/o/r/pull/7";
    let github = orq_test_support::FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .reply(&["pr", "create"], &format!("{url}\n"))
        .reply(
            &["pr", "view"],
            &format!("{{\"number\":7,\"url\":\"{url}\"}}\n"),
        )
        .build();
    let agent = agent(orq_test_support::FakeAgent::builder()).build();
    let prompt = home.join("prompt.txt");
    let report = home.join("report-fixture.md");
    let copy = match written {
        Some(text) => {
            std::fs::write(&report, text).unwrap();
            format!(
                "to=$(printf '%s' \"$*\" | grep -o '/[^ `]*/report\\.md' | head -n 1)\n\
                 [ -n \"$to\" ] && cp '{}' \"$to\"\n",
                report.display()
            )
        }
        None => String::new(),
    };
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\n\
         printf '%s' \"$*\" > '{prompt}'\n\
         {copy}\
         exec '{agent}' \"$@\"\n",
        prompt = prompt.display(),
        agent = agent.path().display()
    );
    std::fs::write(bin.join("claude"), script).unwrap();
    std::fs::set_permissions(
        bin.join("claude"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let mut dirs = vec![bin, github.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));

    let names: Vec<&str> = entries
        .iter()
        .map(|entry| entry["featureName"].as_str().unwrap())
        .collect();
    let out = orq(&repo)
        .args(["run", "--repo"])
        .arg(repo.root())
        .args([
            "--feature",
            &names.join(","),
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
        ])
        .env("ORQ_FORGE", "gh")
        .env("GIT_SSH_COMMAND", &ssh)
        .env("PATH", std::env::join_paths(dirs).unwrap())
        .output()
        .unwrap();
    Ran {
        prompt: std::fs::read_to_string(&prompt).ok(),
        out,
        repo,
    }
}

fn entry(name: &str, kind: &str) -> serde_json::Value {
    serde_json::json!({"featureName": name, "status": "pending", "dependsOn": [], "kind": kind,
        "description": "Why does the thing happen?", "testFile": "tests/feature_test.rs", "targetFiles": []})
}

fn ledger_status(repo: &GitFixture, name: &str) -> String {
    let ledger: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(repo.root().join(".tdd-features.json")).unwrap(),
    )
    .unwrap();
    ledger
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["featureName"] == name)
        .unwrap()["status"]
        .as_str()
        .unwrap()
        .to_string()
}

/// The stages a run that delivers has after its session; an investigate run has none of them.
const DELIVERY_STAGES: [&str; 8] = [
    "verify",
    "gate_fix",
    "review",
    "review_draft",
    "push",
    "merge_local",
    "ci",
    "rebase",
];

#[test]
fn an_investigate_run_ends_completed_with_its_report_and_no_review_gate_or_delivery() {
    let ran = run(&[entry("probe", "investigate")], |agent| agent);
    assert!(ran.out.status.success(), "{}", ran.said());

    let events = ran.events();
    for event in &events {
        if let Some(stage) = event.stage.as_deref() {
            assert!(
                !DELIVERY_STAGES.contains(&stage),
                "an investigate run has no {stage} stage: {}",
                ran.said()
            );
        }
    }
    assert!(
        !ran.repo.root().with_extension("gated").exists(),
        "the gate never ran: {}",
        ran.said()
    );
    let completed = events
        .iter()
        .rfind(|event| event.kind == "run.completed")
        .unwrap_or_else(|| panic!("the run completed: {}", ran.said()));
    assert_eq!(completed.payload["ending"], "completed", "{completed:?}");

    let report = ran
        .home()
        .join("state/orq/logs")
        .join(ran.run_id())
        .join("report.md");
    assert_eq!(
        std::fs::read_to_string(&report).unwrap_or_default(),
        REPORT,
        "the report is stored in the run's state folder: {}",
        ran.said()
    );
    assert_eq!(
        ledger_status(&ran.repo, "probe"),
        "completed",
        "{}",
        ran.said()
    );
}

/// The investigate session's own wording.
const INVESTIGATE_WORDING: [&str; 8] = [
    "Investigate feature: probe.",
    "answer the question in the spec",
    "Show the evidence: files and lines, command output, test results.",
    "Say what is known and what is guessed.",
    "## Suggested drafts",
    "a one-paragraph description",
    "run tests through run_tests with no feature open",
    "Make no commits and leave the worktree as you found it",
];

#[test]
fn an_investigate_sessions_prompt_has_the_investigate_wording_and_no_init_feature_instruction() {
    let ran = run(&[entry("probe", "investigate")], |agent| agent);
    let prompt = ran.prompt();
    for wording in INVESTIGATE_WORDING {
        assert!(
            prompt.contains(wording),
            "{wording:?} missing from:\n{prompt}"
        );
    }
    assert!(
        prompt.contains(r#"{"feature":"probe","spec":"Why does the thing happen?"}"#),
        "the question is in the prompt: {prompt}"
    );
    let report = format!(
        "{}/report.md",
        ran.home()
            .join("state/orq/logs")
            .join(ran.run_id())
            .display()
    );
    assert!(
        prompt.contains(&report),
        "the report goes to {report}: {prompt}"
    );
    for never in [
        "init_feature",
        "start_review",
        "implement-and-review",
        "complete_feature",
    ] {
        assert!(
            !prompt.contains(never),
            "an investigate session is never told {never}:\n{prompt}"
        );
    }
}

#[test]
fn an_investigate_feature_may_not_run_in_a_group() {
    let repo = GitFixture::new();
    std::fs::write(
        repo.root().join(".tdd-features.json"),
        serde_json::json!([entry("probe", "investigate"), entry("plain", "tdd")]).to_string(),
    )
    .unwrap();
    git(
        repo.root(),
        &["remote", "add", "origin", "git@github.com:o/r.git"],
    );
    let out = orq(&repo)
        .args(["run", "--repo"])
        .arg(repo.root())
        .args([
            "--remote",
            "origin",
            "--target",
            "main",
            "--check",
            "--group",
            "plain,probe",
        ])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(20), "{stderr}");
    assert!(
        stderr.contains(
            "feature probe may not start a run: an investigate feature runs on its own, never in a group"
        ),
        "{stderr}"
    );
}

/// What orq serve's API answers `method` on `path` with, for the run's project; `body` is a POST's.
fn ask(ran: &Ran, method: &str, path: &str, body: &[u8]) -> (u16, serde_json::Value) {
    use orq_core::remote_inbox::{handle_with_body, RemoteConfig, Request};
    let home = ran.home();
    let roots = orq_core::storage::StorageRoots {
        data: home.join("data"),
        config: home.join("config/orq"),
        state: home.join("state/orq"),
        cache: home.join("cache"),
    };
    std::fs::write(roots.config_file(), "remote_actions = true\n").unwrap();
    let provider = orq_remote::projects::StoreProjects::new(
        roots.clone(),
        ran.repo.root().parent().unwrap().to_path_buf(),
    );
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let request = Request {
        method,
        path,
        peer: "127.0.0.1".parse().unwrap(),
        authorization: Some("Bearer tok"),
    };
    let response = handle_with_body(
        &roots,
        &config,
        "server-project",
        "server",
        &request,
        body,
        &provider,
    );
    (response.status, response.body)
}

/// The id orq serve gives the run's project.
fn project_id(ran: &Ran) -> String {
    let name = ran.repo.root().file_name().unwrap().to_str().unwrap();
    let (_, projects) = ask(ran, "GET", "/api/projects", b"");
    projects["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == name)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn the_run_page_shows_the_report_with_create_draft_buttons_and_create_stores_a_draft() {
    let ran = run(&[entry("probe", "investigate")], |agent| agent);
    assert!(ran.out.status.success(), "{}", ran.said());
    let id = project_id(&ran);
    let (status, page) = ask(
        &ran,
        "GET",
        &format!("/api/projects/{id}/runs/{}", ran.run_id()),
        b"",
    );
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["run"]["investigate"]["report"], REPORT, "{page}");
    assert_eq!(
        page["run"]["investigate"]["drafts"],
        serde_json::json!([
            {"name": "fix-the-thing", "description": "Make the thing stop happening by reading the setting once."},
            {"name": "log-the-thing", "description": "Log each time the thing happens, with the setting it read."},
        ]),
        "{page}"
    );

    // Create draft adds the suggested draft the way `orq feature add` does, from a signed-in page that
    // stepped up.
    let features = format!("/api/projects/{id}/features");
    let body = serde_json::json!({
        "fields": {"name": "fix-the-thing", "description": "Make the thing stop happening by reading the setting once."},
        "from_run": ran.run_id(),
    })
    .to_string();
    assert_eq!(
        orq_core::remote_inbox::step_up_action("POST", &features, body.as_bytes(), None),
        Some("feature.add_from_run"),
        "a draft created from a run asks for a step-up"
    );
    let (status, created) = ask(&ran, "POST", &features, body.as_bytes());
    assert_eq!(status, 200, "{created}");
    assert_eq!(ledger_status(&ran.repo, "fix-the-thing"), "draft");
    let ledger: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(ran.repo.root().join(".tdd-features.json")).unwrap(),
    )
    .unwrap();
    let draft = ledger
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["featureName"] == "fix-the-thing")
        .unwrap();
    assert_eq!(
        draft["description"], "Make the thing stop happening by reading the setting once.",
        "{draft}"
    );

    // The page's source, whichever of its files holds the run page, and the bundle built from it.
    let web = concat!(env!("CARGO_MANIFEST_DIR"), "/../orq-remote");
    let bundle = std::fs::read_to_string(format!("{web}/web/app.react.js")).unwrap();
    for (file, text) in [
        ("the web source", orq_test_support::web_source()),
        ("web/app.react.js", bundle),
    ] {
        for shown in [
            "data-run-investigate-report",
            "data-create-draft",
            "Create draft",
            "from_run",
        ] {
            assert!(text.contains(shown), "{file}: the run page has {shown}");
        }
    }
}

/// The reason the run ended with, from its `run.completed` event.
fn ended(ran: &Ran) -> (String, String) {
    let completed = ran
        .events()
        .into_iter()
        .rfind(|event| event.kind == "run.completed")
        .unwrap_or_else(|| panic!("the run completed: {}", ran.said()));
    (
        completed.payload["ending"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        completed.payload["reason"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
    )
}

#[test]
fn an_investigate_session_that_commits_or_leaves_the_worktree_dirty_fails_the_run_with_that_reason()
{
    let ran = run(&[entry("probe", "investigate")], |agent| {
        agent
            .write_file("src/feature.rs", "changed\n")
            .commit("fix: the thing")
    });
    assert!(!ran.out.status.success(), "{}", ran.said());
    let (ending, detail) = ended(&ran);
    assert_eq!(ending, "failed", "{}", ran.said());
    assert!(
        detail.contains("the investigate session made a commit"),
        "{detail}"
    );
    assert!(ran.said().contains("made a commit"), "{}", ran.said());
    assert_ne!(ledger_status(&ran.repo, "probe"), "completed");

    let ran = run(&[entry("probe", "investigate")], |agent| {
        agent.write_file("README.md", "changed\n")
    });
    assert!(!ran.out.status.success(), "{}", ran.said());
    let (ending, detail) = ended(&ran);
    assert_eq!(ending, "failed", "{}", ran.said());
    assert!(
        detail.contains("the investigate session left the worktree dirty")
            && detail.contains("README.md"),
        "{detail}"
    );
}

/// The report and drafts the run's `investigate.report` event keeps.
fn kept_report(ran: &Ran) -> serde_json::Value {
    ran.events()
        .into_iter()
        .rfind(|event| event.kind == "investigate.report")
        .unwrap_or_else(|| panic!("the report is kept: {}", ran.said()))
        .payload
}

#[test]
fn a_large_report_is_kept_within_its_bounds_with_at_most_twenty_drafts_of_bounded_descriptions() {
    // Many short drafts: only the first twenty are kept.
    let mut many = String::from("# Why\n\nBecause.\n\n## Suggested drafts\n\n");
    for at in 0..50 {
        many.push_str(&format!("### draft-{at}\nDo thing {at}.\n\n"));
    }
    let ran = run_with(
        &[entry("probe", "investigate")],
        Some(many.as_bytes()),
        |agent| agent,
    );
    assert!(ran.out.status.success(), "{}", ran.said());
    let kept = kept_report(&ran);
    let drafts = kept["drafts"].as_array().unwrap();
    assert_eq!(drafts.len(), 20, "{kept}");
    assert_eq!(drafts[0]["name"], "draft-0");
    assert_eq!(drafts[19]["name"], "draft-19");

    // Long descriptions and a report far over the cap: the report, each description and the event are
    // bounded.
    let mut huge = String::from("# Why\n\nBecause.\n\n## Suggested drafts\n\n");
    for at in 0..40 {
        huge.push_str(&format!("### big-{at}\n{}\n\n", "word ".repeat(2_000)));
    }
    huge.push_str(&"tail ".repeat(100_000));
    let ran = run_with(
        &[entry("probe", "investigate")],
        Some(huge.as_bytes()),
        |agent| agent,
    );
    assert!(ran.out.status.success(), "{}", ran.said());
    let kept = kept_report(&ran);
    assert!(kept["report"].as_str().unwrap().len() <= 64 * 1024);
    let drafts = kept["drafts"].as_array().unwrap();
    assert!(!drafts.is_empty() && drafts.len() <= 20, "{}", drafts.len());
    for draft in drafts {
        let description = draft["description"].as_str().unwrap();
        assert!(
            !description.is_empty() && description.len() <= 2 * 1024,
            "{}",
            description.len()
        );
    }
    assert!(
        kept.to_string().len() <= 64 * 1024 + 20 * (2 * 1024 + 256),
        "the event is bounded: {} bytes",
        kept.to_string().len()
    );
}

/// Asserts `ran` failed with a reason saying `why`, kept no report and left the feature uncompleted.
fn failed_without_report(ran: &Ran, why: &str) {
    assert!(!ran.out.status.success(), "{}", ran.said());
    let (ending, detail) = ended(ran);
    assert_eq!(ending, "failed", "{}", ran.said());
    assert!(detail.contains(why), "{why:?} not in {detail:?}");
    assert_ne!(ledger_status(&ran.repo, "probe"), "completed");
    assert!(
        !ran.events()
            .iter()
            .any(|event| event.kind == "investigate.report"),
        "no report is kept: {}",
        ran.said()
    );
}

#[test]
fn a_session_that_writes_no_readable_report_or_fails_after_writing_one_fails_the_run() {
    let ran = run_with(&[entry("probe", "investigate")], None, |agent| agent);
    failed_without_report(&ran, "the investigate session wrote no report to report.md");

    let not_utf8: &[u8] = b"# Why\n\xff\xfe broken\n";
    let ran = run_with(&[entry("probe", "investigate")], Some(not_utf8), |agent| {
        agent
    });
    failed_without_report(&ran, "the investigate session wrote no report to report.md");

    let ran = run_with(
        &[entry("probe", "investigate")],
        Some(REPORT.as_bytes()),
        |agent| agent.exit_code(3),
    );
    failed_without_report(&ran, "the investigate session failed");
}

#[test]
fn a_short_report_ending_in_a_broken_character_fails_but_one_the_cap_cuts_is_kept() {
    let ran = run_with(
        &[entry("probe", "investigate")],
        Some(b"# Why\nAnswer\n\xe2"),
        |agent| agent,
    );
    failed_without_report(&ran, "the investigate session wrote no report to report.md");

    // A three-byte character that straddles the 64 KiB cap is left out, and the rest is kept.
    let mut long = b"# Why\n".to_vec();
    long.resize(64 * 1024 - 1, b'a');
    long.extend_from_slice("€ and more\n".as_bytes());
    let ran = run_with(&[entry("probe", "investigate")], Some(&long), |agent| agent);
    assert!(ran.out.status.success(), "{}", ran.said());
    let kept = kept_report(&ran);
    let report = kept["report"].as_str().unwrap();
    assert_eq!(report.len(), 64 * 1024 - 1);
    assert!(report.ends_with('a'));
}

#[test]
fn an_empty_report_fails_the_run_and_leaves_the_feature_uncompleted() {
    for empty in ["", "  \n\n\t\n"] {
        let ran = run_with(
            &[entry("probe", "investigate")],
            Some(empty.as_bytes()),
            |agent| agent,
        );
        assert!(!ran.out.status.success(), "{}", ran.said());
        let (ending, detail) = ended(&ran);
        assert_eq!(ending, "failed", "{}", ran.said());
        assert!(
            detail.contains("the investigate session wrote an empty report"),
            "{detail}"
        );
        assert_ne!(ledger_status(&ran.repo, "probe"), "completed");
        assert!(
            !ran.events()
                .iter()
                .any(|event| event.kind == "investigate.report"),
            "an empty report is not kept as the run's report"
        );
    }
}
