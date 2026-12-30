//! A `chore` feature (ledger kind `chore`: a dependency upgrade, a migration, a build step, a config change)
//! runs without the TDD cycle: its session makes the change, checks it with the project's allowed commands and
//! run_tests in check mode, and commits; review, the gate and delivery are as for a tdd run.

use std::path::Path;
use std::process::Output;

use orq_test_support::{
    write_executable, write_ledger, write_ledger_bytes, FakeAgent, GitFixture, LedgerEntry,
};

use crate::support::{
    agent_script, github, ledger, ledger_text, orq_beside, printed, status_of, stderr, text,
    ProviderWorld, World,
};

pub(crate) fn feature(repo: &GitFixture, command: &str, args: &[&str]) -> Output {
    orq_beside(repo)
        .args(["feature", command, "--repo"])
        .arg(repo.root())
        .args(args)
        .output()
        .unwrap()
}

/// `orq run --check` of `args` (a `--feature` or `--group`) in a project with an origin remote.
fn run_check(repo: &GitFixture, args: &[&str]) -> Output {
    let git = std::process::Command::new("git")
        .arg("-C")
        .arg(repo.root())
        .args(["remote", "add", "origin", "git@github.com:o/r.git"])
        .output()
        .unwrap();
    assert!(git.status.success() || stderr(&git).contains("already exists"));
    orq_beside(repo)
        .args(["run", "--repo"])
        .arg(repo.root())
        .args(["--remote", "origin", "--target", "main", "--check"])
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn a_chore_feature_may_start_a_run_and_an_investigate_feature_only_on_its_own() {
    let repo = GitFixture::new();
    write_ledger(
        repo.root(),
        &[
            LedgerEntry::new("plain", "pending"),
            LedgerEntry::new("sweep", "pending"),
            LedgerEntry::new("probe", "pending"),
        ],
    );
    for (name, kind) in [("sweep", "chore"), ("probe", "investigate")] {
        let out = feature(&repo, "edit", &["--name", name, "--kind", kind]);
        assert!(out.status.success(), "stderr: {}", stderr(&out));
    }

    for args in [["--feature", "sweep"], ["--group", "plain,sweep"]] {
        let out = run_check(&repo, &args);
        assert!(
            out.status.success(),
            "{args:?}: a chore starts: {}",
            stderr(&out)
        );
    }
    let out = run_check(&repo, &["--feature", "probe"]);
    assert!(
        out.status.success(),
        "an investigate feature starts on its own: {}",
        stderr(&out)
    );
    let out = run_check(&repo, &["--group", "plain,probe"]);
    let stderr = stderr(&out);
    assert_eq!(out.status.code(), Some(20), "{stderr}");
    assert!(
        stderr.contains(
            "feature probe may not start a run: an investigate feature runs on its own, never in a group"
        ),
        "{stderr}"
    );
}

/// Runs `orq <args> --repo <the project>` in `w`, with the ledger the project itself names.
pub(crate) fn orq_in_project(w: &ProviderWorld, args: &[&str]) -> Output {
    World::orq(w, &w.path)
        .env_remove("TDD_FEATURES_PATH")
        .args(args)
        .arg("--repo")
        .arg(w.repo.root())
        .output()
        .unwrap()
}

/// What an `orq run` of the features `entries` describe (one `--feature`, or several as a `--group`) left: the
/// prompt its implement session was started with, if one was, and what orq said. `run_toml(project root)` is
/// added to the project's run settings. The session's `claude` is a fake agent that keeps its prompt, changes
/// a file and commits.
pub(crate) struct Ran {
    pub(crate) prompt: Option<String>,
    pub(crate) out: Output,
    w: ProviderWorld,
}

impl Ran {
    pub(crate) fn said(&self) -> String {
        printed(&self.out)
    }

    pub(crate) fn prompt(&self) -> &str {
        self.prompt
            .as_deref()
            .unwrap_or_else(|| panic!("no implement prompt kept\n{}", self.said()))
    }
}

pub(crate) fn run(
    tag: &str,
    entries: &[serde_json::Value],
    run_toml: impl Fn(&Path) -> String,
) -> Ran {
    let w = World::new("orq-chore-kind", tag);
    let names: Vec<&str> = entries
        .iter()
        .map(|entry| entry["featureName"].as_str().unwrap())
        .collect();
    let ledger = serde_json::Value::Array(entries.to_vec()).to_string();
    write_ledger_bytes(w.repo.root(), ledger.as_bytes());
    w.run_settings(&format!(
        "explain_failures = false\n{}",
        run_toml(w.repo.root())
    ));

    let agent = FakeAgent::builder()
        .write_file("src/feature.rs", "changed\n")
        .commit("chore: the change")
        .build();
    let prompt = w.base.join("prompt.txt");
    let keep = format!(
        "case \"$*\" in *'Before start_review'*) printf '%s' \"$*\" > '{}';; esac",
        prompt.display()
    );
    agent_script(&w.base.join("bin/claude"), &keep, &agent);

    let which = if names.len() == 1 {
        "--feature"
    } else {
        "--group"
    };
    let w = w.with_provider(github().build());
    let out = orq_in_project(
        &w,
        &[
            "run",
            which,
            &names.join(","),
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

pub(crate) fn entry(name: &str, kind: Option<&str>) -> serde_json::Value {
    let mut entry = serde_json::json!({"featureName": name, "status": "pending", "dependsOn": [], "testFile": "tests/feature_test.rs", "targetFiles": ["src/feature.rs"]});
    if let Some(kind) = kind {
        entry["kind"] = kind.into();
    }
    entry
}

/// The chore's own wording, which a tdd feature's prompt never has.
const CHORE_WORDING: [&str; 6] = [
    "Chore features: sweep.",
    "runs without the TDD cycle",
    "Do what the spec says; add or change tests only where behaviour changes.",
    "run the affected suites before finishing",
    "through run_tests with no feature open",
    "The finish rule applies.",
];

#[test]
fn a_chore_runs_implement_prompt_has_the_chore_wording_and_no_init_feature_instruction() {
    let mut sweep = entry("sweep", Some("chore"));
    sweep["description"] = "Upgrade the thing.".into();
    let ran = run("wording", &[sweep], |_| String::new());
    let prompt = ran.prompt();
    assert!(
        prompt.contains(r#"{"feature":"sweep","spec":"Upgrade the thing."}"#),
        "the spec is read with the kind: {prompt}"
    );
    for wording in CHORE_WORDING {
        assert!(
            prompt.contains(wording),
            "{wording:?} missing from:\n{prompt}"
        );
    }
    // init_feature is named only for a review finding's fix, under the finding's own name.
    for opens in [
        "call init_feature with",
        "start it with init_feature(kind=",
        "init_feature(featureName",
    ] {
        assert!(
            !prompt.contains(opens),
            "a chore opens no TDD feature ({opens}):\n{prompt}"
        );
    }
    assert!(
        prompt.contains("open no TDD feature for it and make the change with your own file tools"),
        "{prompt}"
    );
    assert!(prompt.contains("with init_feature(reviewFindingId=..., reviewFindingScope=...) under the finding's own name"), "{prompt}");

    let ran = run("wording-plain", &[entry("plain", None)], |_| String::new());
    assert!(
        !ran.prompt().contains("Chore features") && !ran.prompt().contains("without the TDD cycle"),
        "{}",
        ran.prompt()
    );
}

/// A chore opens no TDD feature, so its session never marks it completed: a group of chores is not failed as
/// unfinished, and the run's delivery completes them as it does a tdd feature.
#[test]
fn a_group_of_chores_is_delivered_without_its_session_completing_them_in_the_ledger() {
    let ran = run(
        "group",
        &[entry("sweep", Some("chore")), entry("tidy", Some("chore"))],
        |_| String::new(),
    );
    assert!(ran.out.status.success(), "{}", ran.said());
    assert!(!ran.said().contains("was completed"), "{}", ran.said());
    for name in ["sweep", "tidy"] {
        assert_eq!(
            status_of(ran.w.repo.root(), name),
            "completed",
            "{name}: {}",
            ran.said()
        );
    }
}

/// The page of the run, as orq serve's API gives it.
fn run_page(ran: &Ran) -> serde_json::Value {
    use orq_core::remote_inbox::{handle_with, RemoteConfig, Request};
    let roots = ran.w.roots();
    let provider = orq_remote::projects::StoreProjects::new(
        roots.clone(),
        ran.w.repo.root().parent().unwrap().to_path_buf(),
    );
    let config = RemoteConfig {
        token: "tok".into(),
    };
    let ask = |path: &str| {
        let request = Request {
            method: "GET",
            path,
            peer: "127.0.0.1".parse().unwrap(),
            authorization: Some("Bearer tok"),
        };
        let response = handle_with(
            &roots,
            &config,
            "server-project",
            "server",
            &request,
            &provider,
        );
        assert_eq!(response.status, 200, "{path}: {}", response.body);
        response.body
    };
    let name = ran.w.repo.root().file_name().unwrap().to_str().unwrap();
    let projects = ask("/api/projects");
    let id = projects["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == name)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let run = ran.w.only_run();
    ask(&format!("/api/projects/{id}/runs/{run}"))
}

/// The run page says the ledger kind of the run's feature, `tdd` when its entry has none.
#[test]
fn the_run_page_of_a_run_says_the_ledger_kind_of_its_feature() {
    let ran = run("page", &[entry("sweep", Some("chore"))], |_| String::new());
    assert_eq!(
        run_page(&ran)["run"]["ledger_kind"],
        "chore",
        "{}",
        ran.said()
    );
    let ran = run("page-plain", &[entry("plain", None)], |_| String::new());
    assert_eq!(
        run_page(&ran)["run"]["ledger_kind"],
        "tdd",
        "{}",
        ran.said()
    );
}

/// A chore is reviewed (its session told it is a chore), gated and delivered as a tdd feature is, and its run
/// page says its kind.
#[test]
fn a_chore_run_is_reviewed_gated_and_delivered_as_a_tdd_run_and_its_run_page_shows_the_kind() {
    let gate = |root: &Path| {
        format!(
            "gate = [\"sh\", \"-c\", \"echo gated >> '{}'\"]\n",
            root.with_extension("gated").display()
        )
    };
    for (name, kind) in [("sweep", Some("chore")), ("plain", None)] {
        let ran = run(&format!("gated-{name}"), &[entry(name, kind)], gate);
        assert!(ran.out.status.success(), "{name}: {}", ran.said());
        let gated =
            std::fs::read_to_string(ran.w.repo.root().with_extension("gated")).unwrap_or_default();
        assert_eq!(
            gated,
            "gated\n",
            "{name}: the gate ran once: {}",
            ran.said()
        );
        assert_eq!(
            status_of(ran.w.repo.root(), name),
            "completed",
            "{name}: {}",
            ran.said()
        );
        assert_eq!(
            ran.prompt()
                .contains("Review runs as usual, and this is a chore"),
            kind.is_some(),
            "{name}: {}",
            ran.prompt()
        );
        assert!(
            ran.prompt().contains("start_review"),
            "{name}: reviewed as usual: {}",
            ran.prompt()
        );
        let page = run_page(&ran);
        assert_eq!(
            page["run"]["ledger_kind"],
            kind.unwrap_or("tdd"),
            "{name}: {page}"
        );
    }

    // The page's source, whichever of its files holds the run page, and the bundle built from it.
    let web = concat!(env!("CARGO_MANIFEST_DIR"), "/../orq-remote");
    let bundle = std::fs::read_to_string(format!("{web}/web/app.react.js")).unwrap();
    for (file, text) in [
        ("the web source", orq_test_support::web_source()),
        ("web/app.react.js", bundle),
    ] {
        assert!(
            text.contains("data-run-ledger-kind"),
            "{file}: the run page shows the kind"
        );
    }
}

/// A run of the tdd feature `sweep` whose session left it open in the TDD state and failed, with its kind
/// changed to `chore` afterwards: the world a resume of it starts in.
struct Stale {
    w: ProviderWorld,
    first_run: String,
}

impl Stale {
    /// `orq run resume` of `run`, its session being `agent`.
    fn resume(&self, run: &str, agent: &FakeAgent) -> Output {
        std::fs::write(
            self.w.base.join("resume-agent"),
            agent.path().display().to_string(),
        )
        .unwrap();
        orq_in_project(&self.w, &["run", "resume", run, "--yes", "--no-ci-check"])
    }

    /// What the resumed session saw when it started: `state` is `present` or `absent` (the TDD state file),
    /// `status` the ledger's statuses, `prompt` its prompt.
    fn seen(&self, what: &str) -> Option<String> {
        std::fs::read_to_string(self.w.base.join("seen").join(what)).ok()
    }

    /// The person edits the feature `sweep`'s kind in the ledger by hand.
    fn change_kind(&self, kind: &str) {
        let mut entries = ledger(self.w.repo.root());
        entries[0]["kind"] = kind.into();
        write_ledger_bytes(self.w.repo.root(), entries.to_string().as_bytes());
    }
}

/// An agent that finishes the feature in one commit with this message.
fn finishing(message: &str) -> FakeAgent {
    FakeAgent::builder()
        .write_file("src/feature.rs", "done\n")
        .commit(message)
        .build()
}

/// `open` is the name of the feature the first session leaves open in the TDD state, and `after_first` shell run in
/// its worktree once its agent has ended.
fn stale_run(tag: &str, open: &str, after_first: &str) -> Stale {
    let w = World::new("orq-stale-kind", tag);
    let seen = w.base.join("seen");
    let bin = w.base.join("bin");
    std::fs::create_dir_all(&seen).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    let entries = serde_json::json!([entry("sweep", None)]).to_string();
    let ledger = write_ledger_bytes(w.repo.root(), entries.as_bytes());
    w.run_settings("explain_failures = false\n");

    // The first session opens the feature in the TDD state, marks it in progress, commits and fails.
    let failing = FakeAgent::builder()
        .write_file("src/feature.rs", "half\n")
        .commit("wip")
        .exit_code(3)
        .build();
    let open_state = format!(
        r#"{{"featureName":"{open}","stack":[{{"testFile":"tests/feature_test.rs","targetFiles":[],"phase":"implement"}}],"phase":"implement"}}"#
    );
    let script = format!(
        r#"#!/bin/sh
case "$*" in
*'This run continues'*)
  printf '%s' "$*" > '{seen}/prompt'
  if [ -e .tdd-state.json ]; then echo present > '{seen}/state'; else echo absent > '{seen}/state'; fi
  grep -o '"status": *"[a-z_]*"' '{ledger}' > '{seen}/status'
  exec "$(cat '{home}/resume-agent')" "$@"
  ;;
*)
  # Only the first run's implement session fails; later sessions (the review's) are the resume's agent.
  if [ -e '{home}/first-done' ]; then
    # The first session of a resume whose prompt is not a continuing one (an investigation's).
    if [ ! -e '{seen}/other-state' ]; then
      if [ -e .tdd-state.json ]; then echo present > '{seen}/other-state'; else echo absent > '{seen}/other-state'; fi
    fi
    exec "$(cat '{home}/resume-agent')" "$@"
  fi
  touch '{home}/first-done'
  printf '%s' '{open_state}' > .tdd-state.json
  sed -i -E 's/"status": ?"[a-z_]+"/"status":"in_progress"/' '{ledger}'
  '{failing}' "$@"
  code=$?
  {after_first}
  exit $code
  ;;
esac
"#,
        seen = seen.display(),
        ledger = ledger.display(),
        home = w.base.display(),
        failing = failing.path().display(),
    );
    write_executable(&bin.join("claude"), &script);

    let w = w.with_provider(github().build());
    let first = orq_in_project(
        &w,
        &[
            "run",
            "--feature",
            "sweep",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
        ],
    );
    assert!(
        text(&first.stdout).contains("failed"),
        "{}",
        printed(&first)
    );
    let first_run = w.only_run();
    let stale = Stale { w, first_run };
    // The person changes the kind in the ledger by hand: `orq feature edit` changes only a pending feature's.
    stale.change_kind("chore");
    stale
}

/// A run started as tdd whose feature the session left open, resumed after its kind changed to chore, has the
/// stale TDD feature closed before the session starts, so the session carries on as a chore and reaches the review
/// instead of failing on start_review.
#[test]
fn a_resumed_run_whose_kind_changed_to_chore_has_its_stale_tdd_feature_closed_before_the_session() {
    let stale = stale_run("to-chore", "sweep", "");
    let finishing = finishing("chore(sweep): the change");

    let resumed = stale.resume(&stale.first_run, &finishing);

    let said = printed(&resumed);
    assert!(said.contains("state: review_ready"), "{said}");
    assert_eq!(
        stale.seen("state").as_deref(),
        Some("absent\n"),
        "the stale feature is closed when the session starts: {said}"
    );
    let prompt = stale.seen("prompt").unwrap();
    assert!(
        !prompt.contains("still open in the TDD state"),
        "a chore is not told to finish the feature: {prompt}"
    );
    assert!(
        prompt.contains("Continue sweep from those commits, without the TDD cycle"),
        "{prompt}"
    );
}

/// Closing the stale feature leaves its ledger entry as it was (never `abandoned`), so when the resumed session
/// fails, a later resume is accepted and reaches the review.
#[test]
fn closing_a_stale_tdd_feature_does_not_abandon_its_ledger_entry_and_a_later_resume_is_accepted() {
    let stale = stale_run("later-resume", "sweep", "");
    let failing = FakeAgent::builder().exit_code(3).build();
    let finishing = finishing("chore(sweep): the change");

    let second = stale.resume(&stale.first_run, &failing);

    let said = printed(&second);
    assert_eq!(
        stale.seen("state").as_deref(),
        Some("absent\n"),
        "the stale feature was closed: {said}"
    );
    let ledger = ledger_text(stale.w.repo.root());
    assert!(!ledger.contains("abandoned"), "{ledger}");
    assert!(
        !stale.seen("status").unwrap().contains("abandoned"),
        "{said}"
    );
    let later = stale.w.resumed_run(&stale.first_run);

    let third = stale.resume(&later, &finishing);

    let said = printed(&third);
    assert!(said.contains("state: review_ready"), "{said}");
}

/// A TDD feature the ledger does not list as a chore of this run stays open: only the stale feature of a changed
/// kind is closed.
#[test]
fn a_tdd_feature_open_under_another_name_is_left_open_when_the_run_resumes() {
    let stale = stale_run("another-name", "fix-the-finding", "");
    let finishing = finishing("chore(sweep): the change");

    stale.resume(&stale.first_run, &finishing);

    assert_eq!(
        stale.seen("state").as_deref(),
        Some("present\n"),
        "another feature's state is not touched"
    );
    let prompt = stale.seen("prompt").unwrap();
    assert!(
        prompt.contains("still open in the TDD state"),
        "the session is still told of the open feature: {prompt}"
    );
}

/// A feature whose kind still opens a TDD feature keeps its open state across a resume, whatever name matches: the
/// session is told to carry it on.
#[test]
fn a_tdd_or_refactor_feature_open_under_its_own_name_is_kept_open_when_the_run_resumes() {
    for kind in ["tdd", "refactor"] {
        let stale = stale_run(&format!("to-{kind}"), "sweep", "");
        stale.change_kind(kind);
        let finishing = finishing("feat(sweep): the change");

        stale.resume(&stale.first_run, &finishing);

        assert_eq!(
            stale.seen("state").as_deref(),
            Some("present\n"),
            "{kind}: the open feature's state is kept"
        );
        let prompt = stale.seen("prompt").unwrap();
        assert!(
            prompt.contains("The feature sweep is still open in the TDD state"),
            "{kind}: {prompt}"
        );
    }
}

/// An investigate feature opens no TDD feature either: its resumed session starts with the stale one closed too.
#[test]
fn a_resumed_run_whose_kind_changed_to_investigate_has_its_stale_tdd_feature_closed_before_the_session(
) {
    let stale = stale_run("to-investigate", "sweep", "");
    stale.change_kind("investigate");
    let finishing = FakeAgent::builder().build();

    let resumed = stale.resume(&stale.first_run, &finishing);

    let said = printed(&resumed);
    assert_eq!(
        stale.seen("other-state").as_deref(),
        Some("absent\n"),
        "the investigation's session starts with the stale feature closed: {said}"
    );
}

/// A stale feature orq cannot close stops the resumed run before its session, naming the feature and the kind.
#[test]
fn a_stale_tdd_feature_that_cannot_be_closed_stops_the_resumed_run_before_its_session() {
    // The first session leaves the worktree unwritable, so its state file cannot be removed.
    let stale = stale_run("unwritable", "sweep", "chmod a-w .");
    let worktree = stale.w.repo.root().join(".claude/worktrees/fix--sweep");
    let finishing = finishing("chore(sweep): the change");

    let resumed = stale.resume(&stale.first_run, &finishing);

    let _ = std::process::Command::new("chmod")
        .arg("u+w")
        .arg(&worktree)
        .status();
    let said = printed(&resumed);
    assert!(said.contains("state: failed"), "{said}");
    assert!(
        said.contains("cannot close the TDD feature sweep the run it continues left open: its kind is now chore"),
        "{said}"
    );
    assert_eq!(
        stale.seen("prompt"),
        None,
        "the session is never started: {said}"
    );
}

/// The group of the chore `setup` and the tdd feature `backend`, which depends on it. Each implement session keeps
/// its prompt and the ledger it starts with in `seen`.
struct MixedGroup {
    w: ProviderWorld,
}

impl MixedGroup {
    fn new(tag: &str) -> Self {
        let w = World::new("orq-mixed-group", tag);
        std::fs::create_dir_all(w.base.join("seen")).unwrap();
        w.run_settings("explain_failures = false\n");
        let group = Self {
            w: w.with_provider(github().build()),
        };
        group.write_pending_ledger();
        group
    }

    /// The ledger with both features pending, held by no run.
    fn write_pending_ledger(&self) {
        let mut backend = entry("backend", None);
        backend["dependsOn"] = serde_json::json!(["setup"]);
        let entries = serde_json::json!([entry("setup", Some("chore")), backend]);
        write_ledger_bytes(self.w.repo.root(), entries.to_string().as_bytes());
    }

    /// `orq <args>` with sessions that are `agent`; with `completes` the implement session sets what is still
    /// pending completed, as the TDD tool does for a feature it finishes.
    fn orq(&self, agent: &FakeAgent, completes: bool, args: &[&str]) -> Output {
        let ledger = self.w.repo.root().join(".tdd-features.json");
        let complete = if completes {
            format!(
                "sed -i -E 's/\"status\": ?\"pending\"/\"status\":\"completed\"/g' '{}'",
                ledger.display()
            )
        } else {
            String::new()
        };
        let first = format!(
            "case \"$*\" in *'Before start_review'*)\nprintf '%s' \"$*\" > '{seen}/prompt'\ncp '{ledger}' '{seen}/ledger'\n{complete}\n;; esac",
            seen = self.w.base.join("seen").display(),
            ledger = ledger.display(),
        );
        agent_script(&self.w.base.join("bin/claude"), &first, agent);
        orq_in_project(&self.w, args)
    }

    fn run(&self, agent: &FakeAgent, completes: bool) -> Output {
        let args = [
            "run",
            "--group",
            "setup,backend",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
        ];
        self.orq(agent, completes, &args)
    }

    /// A run whose session commits something else and fails, with neither feature built.
    fn stopped_run(&self) -> String {
        let agent = FakeAgent::builder()
            .write_file("notes.txt", "started\n")
            .commit("wip")
            .exit_code(3)
            .build();
        let out = self.run(&agent, false);
        assert!(text(&out.stdout).contains("failed"), "{}", printed(&out));
        self.w.only_run()
    }

    /// The last session started with the chore held on the branch of `run`, and `backend` still to start.
    fn assert_session_saw_the_chore_held_by(&self, run: &str, said: &str) {
        let seen = std::fs::read_to_string(self.w.base.join("seen/ledger")).unwrap();
        let seen: serde_json::Value = serde_json::from_str(&seen).unwrap();
        let branch = self.w.store().load(run).unwrap().branch;
        assert_eq!(seen[0]["status"], "awaiting_delivery", "{seen}\n{said}");
        assert_eq!(seen[0]["heldOn"], branch.as_str(), "{seen}");
        assert_eq!(seen[0]["heldBy"], run, "{seen}");
        assert_eq!(seen[1]["status"], "pending", "{seen}");
    }

    fn assert_statuses(&self, setup: &str, backend: &str, said: &str) {
        let root = self.w.repo.root();
        assert_eq!(status_of(root, "setup"), setup, "{said}");
        assert_eq!(status_of(root, "backend"), backend, "{said}");
    }
}

/// The session of a group starts with its chore held on the run's branch, which the TDD tool counts as a met
/// dependency there and nowhere else; delivery completes the chore.
#[test]
fn a_group_session_starts_with_its_chore_awaiting_delivery_on_the_runs_branch() {
    let group = MixedGroup::new("run");

    let out = group.run(&finishing("chore(setup): the change"), true);

    let said = printed(&out);
    assert!(out.status.success(), "{said}");
    group.assert_session_saw_the_chore_held_by(&group.w.only_run(), &said);
    group.assert_statuses("completed", "completed", &said);
}

/// A stopped run keeps its chore held, never completed, and discarding the run makes it pending again.
#[test]
fn discarding_a_stopped_group_makes_its_held_chore_pending_again() {
    let group = MixedGroup::new("discard");
    let run = group.stopped_run();
    group.assert_statuses("awaiting_delivery", "pending", "stopped");

    let out = orq_in_project(&group.w, &["run", "discard", &run, "--yes"]);

    let said = printed(&out);
    assert!(out.status.success(), "{said}");
    group.assert_statuses("pending", "pending", &said);
}

/// A run stopped by an orq that left its chore `pending`, and unbuilt, is resumed with the chore held on the run's
/// branch, and its session is told that status does not say the chore is built.
#[test]
fn a_resumed_group_holds_its_pending_chore_and_tells_the_session_it_may_not_be_built() {
    let group = MixedGroup::new("resume");
    let first = group.stopped_run();
    group.write_pending_ledger();

    let out = group.orq(
        &finishing("chore(setup): the change"),
        true,
        &["run", "resume", &first, "--yes", "--no-ci-check"],
    );

    let said = printed(&out);
    assert!(said.contains("state: review_ready"), "{said}");
    group.assert_session_saw_the_chore_held_by(&group.w.resumed_run(&first), &said);
    let prompt = std::fs::read_to_string(group.w.base.join("seen/prompt")).unwrap();
    assert!(
        prompt.contains("that status does not say the chore is built"),
        "{prompt}"
    );
    group.assert_statuses("completed", "completed", &said);
}
