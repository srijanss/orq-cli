//! An `investigate` feature (ledger kind `investigate`: why does X happen, a debugging or design question) runs
//! one session that reads, searches and runs tests in check mode, makes no commits and writes its report to the
//! `report.md` orq names in the run's state folder. There is no review, gate or delivery: the run ends
//! `completed` with the report, and the feature is completed with it.

use std::process::Output;

use orq_test_support::{git, write_ledger_bytes, FakeAgent, FakeAgentBuilder, GitFixture};

use crate::chore_kind_run::orq_in_project;
use crate::support::{
    agent_script, github, ledger, orq_beside, printed, status_of, stderr, ProviderWorld, World,
};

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
    w: ProviderWorld,
}

impl Ran {
    fn said(&self) -> String {
        printed(&self.out)
    }

    fn prompt(&self) -> &str {
        self.prompt
            .as_deref()
            .unwrap_or_else(|| panic!("no session prompt kept\n{}", self.said()))
    }

    /// Where the session's report is kept.
    fn report_file(&self) -> std::path::PathBuf {
        let run = self.w.state.join("orq/runs").join(self.w.only_run());
        run.join("logs/report.md")
    }

    fn events(&self) -> Vec<orq_orchestrator::Event> {
        self.w.store().events(&self.w.only_run()).unwrap()
    }
}

fn run(tag: &str, agent: impl FnOnce(FakeAgentBuilder) -> FakeAgentBuilder) -> Ran {
    run_with(tag, Some(REPORT.as_bytes()), agent)
}

/// [`run`] with the session writing `report` as its report, or no report at all for `None`.
fn run_with(
    tag: &str,
    report: Option<&[u8]>,
    agent: impl FnOnce(FakeAgentBuilder) -> FakeAgentBuilder,
) -> Ran {
    let w = World::new("orq-investigate-kind", tag);
    let entries = serde_json::json!([entry("probe", "investigate")]).to_string();
    write_ledger_bytes(w.repo.root(), entries.as_bytes());
    w.run_settings(&format!(
        "explain_failures = false\ngate = [\"sh\", \"-c\", \"echo gated >> '{}'\"]\n",
        w.repo.root().with_extension("gated").display()
    ));

    let agent = agent(FakeAgent::builder()).build();
    let prompt = w.base.join("prompt.txt");
    let mut first = format!("printf '%s' \"$*\" > '{}'", prompt.display());
    if let Some(text) = report {
        let report = w.base.join("report-fixture.md");
        std::fs::write(&report, text).unwrap();
        first += &format!(
            "\nto=$(printf '%s' \"$*\" | grep -o '/[^ `]*/report\\.md' | head -n 1)\n\
             [ -n \"$to\" ] && cp '{}' \"$to\"",
            report.display()
        );
    }
    agent_script(&w.base.join("bin/claude"), &first, &agent);

    let w = w.with_provider(github().build());
    let out = orq_in_project(
        &w,
        &[
            "run",
            "--feature",
            "probe",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
        ],
    );
    Ran {
        prompt: std::fs::read_to_string(&prompt).ok(),
        out,
        w,
    }
}

fn entry(name: &str, kind: &str) -> serde_json::Value {
    serde_json::json!({"featureName": name, "status": "pending", "dependsOn": [], "kind": kind,
        "description": "Why does the thing happen?", "testFile": "tests/feature_test.rs", "targetFiles": []})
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
    let ran = run("completed", |agent| agent);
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
        !ran.w.repo.root().with_extension("gated").exists(),
        "the gate never ran: {}",
        ran.said()
    );
    let completed = events
        .iter()
        .rfind(|event| event.kind == "run.completed")
        .unwrap_or_else(|| panic!("the run completed: {}", ran.said()));
    assert_eq!(completed.payload["ending"], "completed", "{completed:?}");

    assert_eq!(
        std::fs::read_to_string(ran.report_file()).unwrap_or_default(),
        REPORT,
        "the report is stored in the run's state folder: {}",
        ran.said()
    );
    assert_eq!(
        status_of(ran.w.repo.root(), "probe"),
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
    let ran = run("wording", |agent| agent);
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
    let report = ran.report_file().display().to_string();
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
    let entries = serde_json::json!([entry("probe", "investigate"), entry("plain", "tdd")]);
    write_ledger_bytes(repo.root(), entries.to_string().as_bytes());
    git(
        repo.root(),
        &["remote", "add", "origin", "git@github.com:o/r.git"],
    );
    let out = orq_beside(&repo)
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
    let stderr = stderr(&out);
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
    let roots = ran.w.roots();
    std::fs::write(roots.config_file(), "remote_actions = true\n").unwrap();
    let provider = orq_remote::projects::StoreProjects::new(
        roots.clone(),
        ran.w.repo.root().parent().unwrap().to_path_buf(),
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
    let name = ran.w.repo.root().file_name().unwrap().to_str().unwrap();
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
    let ran = run("page", |agent| agent);
    assert!(ran.out.status.success(), "{}", ran.said());
    let id = project_id(&ran);
    let (status, page) = ask(
        &ran,
        "GET",
        &format!("/api/projects/{id}/runs/{}", ran.w.only_run()),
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
        "from_run": ran.w.only_run(),
    })
    .to_string();
    assert_eq!(
        orq_core::remote_inbox::step_up_action("POST", &features, body.as_bytes(), None),
        Some("feature.add_from_run"),
        "a draft created from a run asks for a step-up"
    );
    let (status, created) = ask(&ran, "POST", &features, body.as_bytes());
    assert_eq!(status, 200, "{created}");
    assert_eq!(status_of(ran.w.repo.root(), "fix-the-thing"), "draft");
    let ledger = ledger(ran.w.repo.root());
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
    let ran = run("commits", |agent| {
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
    assert_ne!(status_of(ran.w.repo.root(), "probe"), "completed");

    let ran = run("dirty", |agent| agent.write_file("README.md", "changed\n"));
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
    let ran = run_with("many-drafts", Some(many.as_bytes()), |agent| agent);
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
    let ran = run_with("huge", Some(huge.as_bytes()), |agent| agent);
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
    assert_ne!(status_of(ran.w.repo.root(), "probe"), "completed");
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
    let ran = run_with("no-report", None, |agent| agent);
    failed_without_report(&ran, "the investigate session wrote no report to report.md");

    let not_utf8: &[u8] = b"# Why\n\xff\xfe broken\n";
    let ran = run_with("not-utf8", Some(not_utf8), |agent| agent);
    failed_without_report(&ran, "the investigate session wrote no report to report.md");

    let ran = run("fails-after", |agent| agent.exit_code(3));
    failed_without_report(&ran, "the investigate session failed");
}

#[test]
fn a_short_report_ending_in_a_broken_character_fails_but_one_the_cap_cuts_is_kept() {
    let broken: &[u8] = b"# Why\nAnswer\n\xe2";
    let ran = run_with("broken-end", Some(broken), |agent| agent);
    failed_without_report(&ran, "the investigate session wrote no report to report.md");

    // A three-byte character that straddles the 64 KiB cap is left out, and the rest is kept.
    let mut long = b"# Why\n".to_vec();
    long.resize(64 * 1024 - 1, b'a');
    long.extend_from_slice("€ and more\n".as_bytes());
    let ran = run_with("cut-by-the-cap", Some(&long), |agent| agent);
    assert!(ran.out.status.success(), "{}", ran.said());
    let kept = kept_report(&ran);
    let report = kept["report"].as_str().unwrap();
    assert_eq!(report.len(), 64 * 1024 - 1);
    assert!(report.ends_with('a'));
}

#[test]
fn an_empty_report_fails_the_run_and_leaves_the_feature_uncompleted() {
    for (tag, empty) in [("empty", ""), ("blank", "  \n\n\t\n")] {
        let ran = run_with(tag, Some(empty.as_bytes()), |agent| agent);
        assert!(!ran.out.status.success(), "{}", ran.said());
        let (ending, detail) = ended(&ran);
        assert_eq!(ending, "failed", "{}", ran.said());
        assert!(
            detail.contains("the investigate session wrote an empty report"),
            "{detail}"
        );
        assert_ne!(status_of(ran.w.repo.root(), "probe"), "completed");
        assert!(
            !ran.events()
                .iter()
                .any(|event| event.kind == "investigate.report"),
            "an empty report is not kept as the run's report"
        );
    }
}
