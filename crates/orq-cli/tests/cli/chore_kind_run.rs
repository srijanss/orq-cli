//! A `chore` feature (ledger kind `chore`: a dependency upgrade, a migration, a build step, a config change)
//! runs without the TDD cycle: its session makes the change, checks it with the project's allowed commands and
//! run_tests in check mode, and commits; review, the gate and delivery are as for a tdd run.

use std::path::Path;
use std::process::Output;

use orq_test_support::{write_ledger, GitFixture, LedgerEntry};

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
        .env_remove("TDD_FEATURES_PATH");
    command
}

fn feature(repo: &GitFixture, command: &str, args: &[&str]) -> Output {
    orq(repo)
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
    assert!(
        git.status.success() || String::from_utf8_lossy(&git.stderr).contains("already exists")
    );
    orq(repo)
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
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    for args in [["--feature", "sweep"], ["--group", "plain,sweep"]] {
        let out = run_check(&repo, &args);
        assert!(
            out.status.success(),
            "{args:?}: a chore starts: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let out = run_check(&repo, &["--feature", "probe"]);
    assert!(
        out.status.success(),
        "an investigate feature starts on its own: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = run_check(&repo, &["--group", "plain,probe"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(20), "{stderr}");
    assert!(
        stderr.contains(
            "feature probe may not start a run: an investigate feature runs on its own, never in a group"
        ),
        "{stderr}"
    );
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

/// What an `orq run` of the features `entries` describe (one `--feature`, or several as a `--group`) left: the
/// prompt its implement session was started with, if one was, and what orq said. `run_toml(project root)` is
/// added to the project's run settings. The session's `claude` is a fake agent that keeps its prompt, changes
/// a file and commits.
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
            .unwrap_or_else(|| panic!("no implement prompt kept\n{}", self.said()))
    }
}

fn run(entries: &[serde_json::Value], run_toml: impl Fn(&Path) -> String) -> Ran {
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
    let names: Vec<&str> = entries
        .iter()
        .map(|entry| entry["featureName"].as_str().unwrap())
        .collect();
    std::fs::write(
        repo.root().join(".tdd-features.json"),
        serde_json::Value::Array(entries.to_vec()).to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(repo.root().join(".orq")).unwrap();
    std::fs::write(
        repo.root().join(".orq/run.toml"),
        format!("explain_failures = false\n{}", run_toml(repo.root())),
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
    let agent = orq_test_support::FakeAgent::builder()
        .write_file("src/feature.rs", "changed\n")
        .commit("chore: the change")
        .build();
    let prompt = home.join("prompt.txt");
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let keep = format!(
        "case \"$*\" in *'Before start_review'*) printf '%s' \"$*\" > '{}';; esac",
        prompt.display()
    );
    std::fs::write(
        bin.join("claude"),
        format!(
            "#!/bin/sh\n{keep}\nexec '{}' \"$@\"\n",
            agent.path().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(
        bin.join("claude"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let mut dirs = vec![bin, github.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));

    let which = if names.len() == 1 {
        "--feature"
    } else {
        "--group"
    };
    let out = orq(&repo)
        .args(["run", "--repo"])
        .arg(repo.root())
        .args([
            which,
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

fn entry(name: &str, kind: Option<&str>) -> serde_json::Value {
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
    let ran = run(&[sweep], |_| String::new());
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

    let ran = run(&[entry("plain", None)], |_| String::new());
    assert!(
        !ran.prompt().contains("Chore features") && !ran.prompt().contains("without the TDD cycle"),
        "{}",
        ran.prompt()
    );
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

/// A chore opens no TDD feature, so its session never marks it completed: a group of chores is not failed as
/// unfinished, and the run's delivery completes them as it does a tdd feature.
#[test]
fn a_group_of_chores_is_delivered_without_its_session_completing_them_in_the_ledger() {
    let ran = run(
        &[entry("sweep", Some("chore")), entry("tidy", Some("chore"))],
        |_| String::new(),
    );
    assert!(ran.out.status.success(), "{}", ran.said());
    assert!(!ran.said().contains("was completed"), "{}", ran.said());
    for name in ["sweep", "tidy"] {
        assert_eq!(
            ledger_status(&ran.repo, name),
            "completed",
            "{name}: {}",
            ran.said()
        );
    }
}

/// The page of the run, as orq serve's API gives it.
fn run_page(ran: &Ran) -> serde_json::Value {
    use orq_core::remote_inbox::{handle_with, RemoteConfig, Request};
    let home = ran.repo.root().with_extension("orq-home");
    let roots = orq_core::storage::StorageRoots {
        data: home.join("data"),
        config: home.join("config/orq"),
        state: home.join("state/orq"),
        cache: home.join("cache"),
    };
    let provider = orq_remote::projects::StoreProjects::new(
        roots.clone(),
        ran.repo.root().parent().unwrap().to_path_buf(),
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
    let name = ran.repo.root().file_name().unwrap().to_str().unwrap();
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
    let run = orq_orchestrator::RunStore::new(&home.join("state/orq"))
        .run_ids()
        .unwrap()
        .pop()
        .unwrap();
    ask(&format!("/api/projects/{id}/runs/{run}"))
}

/// The run page says the ledger kind of the run's feature, `tdd` when its entry has none.
#[test]
fn the_run_page_of_a_run_says_the_ledger_kind_of_its_feature() {
    let ran = run(&[entry("sweep", Some("chore"))], |_| String::new());
    assert_eq!(
        run_page(&ran)["run"]["ledger_kind"],
        "chore",
        "{}",
        ran.said()
    );
    let ran = run(&[entry("plain", None)], |_| String::new());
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
        let ran = run(&[entry(name, kind)], gate);
        assert!(ran.out.status.success(), "{name}: {}", ran.said());
        let gated =
            std::fs::read_to_string(ran.repo.root().with_extension("gated")).unwrap_or_default();
        assert_eq!(
            gated,
            "gated\n",
            "{name}: the gate ran once: {}",
            ran.said()
        );
        assert_eq!(
            ledger_status(&ran.repo, name),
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
    repo: GitFixture,
    home: std::path::PathBuf,
    path: std::ffi::OsString,
    first_run: String,
    /// The fake `gh` the `path` finds: kept so its folder lives as long as the world.
    _github: orq_test_support::FakeProvider,
}

impl Stale {
    fn state_dir(&self) -> std::path::PathBuf {
        self.home.join("state/orq")
    }

    /// `orq run resume` of `run`, its session being `agent`.
    fn resume(&self, run: &str, agent: &orq_test_support::FakeAgent) -> Output {
        std::fs::write(
            self.home.join("resume-agent"),
            agent.path().display().to_string(),
        )
        .unwrap();
        orq(&self.repo)
            .args(["run", "resume", run, "--yes", "--no-ci-check", "--repo"])
            .arg(self.repo.root())
            .env("ORQ_FORGE", "gh")
            .env("GIT_SSH_COMMAND", self.home.join("ssh"))
            .env("PATH", &self.path)
            .output()
            .unwrap()
    }

    /// What the resumed session saw when it started: `state` is `present` or `absent` (the TDD state file),
    /// `status` the ledger's statuses, `prompt` its prompt.
    fn seen(&self, what: &str) -> Option<String> {
        std::fs::read_to_string(self.home.join("seen").join(what)).ok()
    }

    /// The person edits the feature `sweep`'s kind in the ledger by hand.
    fn change_kind(&self, kind: &str) {
        let ledger = self.repo.root().join(".tdd-features.json");
        let mut entries: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&ledger).unwrap()).unwrap();
        entries[0]["kind"] = kind.into();
        std::fs::write(&ledger, entries.to_string()).unwrap();
    }

    fn runs(&self) -> Vec<String> {
        orq_orchestrator::RunStore::new(&self.state_dir())
            .run_ids()
            .unwrap()
    }
}

/// `open` is the name of the feature the first session leaves open in the TDD state, and `after_first` shell run in
/// its worktree once its agent has ended.
fn stale_run(open: &str, after_first: &str) -> Stale {
    let repo = GitFixture::new();
    let home = repo.root().with_extension("orq-home");
    std::fs::create_dir_all(home.join("config/orq")).unwrap();
    std::fs::create_dir_all(home.join("seen")).unwrap();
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
    let ledger = repo.root().join(".tdd-features.json");
    std::fs::write(
        &ledger,
        serde_json::Value::Array(vec![entry("sweep", None)]).to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(repo.root().join(".orq")).unwrap();
    std::fs::write(
        repo.root().join(".orq/run.toml"),
        "explain_failures = false\n",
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
    // The first session opens the feature in the TDD state, marks it in progress, commits and fails.
    let failing = orq_test_support::FakeAgent::builder()
        .write_file("src/feature.rs", "half\n")
        .commit("wip")
        .exit_code(3)
        .build();
    let open_state = format!(
        r#"{{"featureName":"{open}","stack":[{{"testFile":"tests/feature_test.rs","targetFiles":[],"phase":"implement"}}],"phase":"implement"}}"#
    );
    let seen = home.join("seen");
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!(
        r#"#!/bin/sh
[ -n "$FAKE_AGENT_PROBE" ] && exit 0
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
        home = home.display(),
        failing = failing.path().display(),
    );
    std::fs::write(bin.join("claude"), script).unwrap();
    std::fs::set_permissions(
        bin.join("claude"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let mut dirs = vec![bin, github.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(dirs).unwrap();

    let first = orq(&repo)
        .args(["run", "--repo"])
        .arg(repo.root())
        .args([
            "--feature",
            "sweep",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
        ])
        .env("ORQ_FORGE", "gh")
        .env("GIT_SSH_COMMAND", &ssh)
        .env("PATH", &path)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&first.stdout).contains("failed"),
        "{}\n{}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    // The person changes the kind in the ledger by hand: `orq feature edit` changes only a pending feature's.
    let mut entries: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&ledger).unwrap()).unwrap();
    entries[0]["kind"] = "chore".into();
    std::fs::write(&ledger, entries.to_string()).unwrap();
    let stale = Stale {
        repo,
        home,
        path,
        first_run: String::new(),
        _github: github,
    };
    let first_run = stale.runs().remove(0);
    Stale { first_run, ..stale }
}

/// A run started as tdd whose feature the session left open, resumed after its kind changed to chore, has the
/// stale TDD feature closed before the session starts, so the session carries on as a chore and reaches the review
/// instead of failing on start_review.
#[test]
fn a_resumed_run_whose_kind_changed_to_chore_has_its_stale_tdd_feature_closed_before_the_session() {
    let stale = stale_run("sweep", "");
    let finishing = orq_test_support::FakeAgent::builder()
        .write_file("src/feature.rs", "done\n")
        .commit("chore(sweep): the change")
        .build();

    let resumed = stale.resume(&stale.first_run, &finishing);

    let said = format!(
        "{}\n{}",
        String::from_utf8_lossy(&resumed.stdout),
        String::from_utf8_lossy(&resumed.stderr)
    );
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
    let stale = stale_run("sweep", "");
    let failing = orq_test_support::FakeAgent::builder().exit_code(3).build();
    let finishing = orq_test_support::FakeAgent::builder()
        .write_file("src/feature.rs", "done\n")
        .commit("chore(sweep): the change")
        .build();

    let second = stale.resume(&stale.first_run, &failing);

    let said = format!(
        "{}\n{}",
        String::from_utf8_lossy(&second.stdout),
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(
        stale.seen("state").as_deref(),
        Some("absent\n"),
        "the stale feature was closed: {said}"
    );
    let ledger = std::fs::read_to_string(stale.repo.root().join(".tdd-features.json")).unwrap();
    assert!(!ledger.contains("abandoned"), "{ledger}");
    assert!(
        !stale.seen("status").unwrap().contains("abandoned"),
        "{said}"
    );
    let later = stale
        .runs()
        .into_iter()
        .find(|run| *run != stale.first_run)
        .expect("the first resume is a run of its own");

    let third = stale.resume(&later, &finishing);

    let said = format!(
        "{}\n{}",
        String::from_utf8_lossy(&third.stdout),
        String::from_utf8_lossy(&third.stderr)
    );
    assert!(said.contains("state: review_ready"), "{said}");
}

/// A TDD feature the ledger does not list as a chore of this run stays open: only the stale feature of a changed
/// kind is closed.
#[test]
fn a_tdd_feature_open_under_another_name_is_left_open_when_the_run_resumes() {
    let stale = stale_run("fix-the-finding", "");
    let finishing = orq_test_support::FakeAgent::builder()
        .write_file("src/feature.rs", "done\n")
        .commit("chore(sweep): the change")
        .build();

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
        let stale = stale_run("sweep", "");
        stale.change_kind(kind);
        let finishing = orq_test_support::FakeAgent::builder()
            .write_file("src/feature.rs", "done\n")
            .commit("feat(sweep): the change")
            .build();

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
    let stale = stale_run("sweep", "");
    stale.change_kind("investigate");
    let finishing = orq_test_support::FakeAgent::builder().build();

    let resumed = stale.resume(&stale.first_run, &finishing);

    let said = format!(
        "{}\n{}",
        String::from_utf8_lossy(&resumed.stdout),
        String::from_utf8_lossy(&resumed.stderr)
    );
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
    let stale = stale_run("sweep", "chmod a-w .");
    let worktree = stale.repo.root().join(".claude/worktrees/fix--sweep");
    let finishing = orq_test_support::FakeAgent::builder()
        .write_file("src/feature.rs", "done\n")
        .commit("chore(sweep): the change")
        .build();

    let resumed = stale.resume(&stale.first_run, &finishing);

    let _ = std::process::Command::new("chmod")
        .arg("u+w")
        .arg(&worktree)
        .status();
    let said = format!(
        "{}\n{}",
        String::from_utf8_lossy(&resumed.stdout),
        String::from_utf8_lossy(&resumed.stderr)
    );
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
