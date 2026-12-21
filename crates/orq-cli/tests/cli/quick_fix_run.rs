//! A quick fix (a ledger entry with `quickFix: true`) runs light: one session told to make the smallest change,
//! with Sonnet when the entry names no model; a gate scoped to the changed files, the full suite left to CI; one
//! review round; and in a merge-local project it ends waiting for the person to merge it, while in a review project
//! it opens its review as a normal run does. A change that outgrows the lane stops as too big and goes back to the
//! normal lane.

use std::path::{Path, PathBuf};
use std::process::Output;

use orq_core::project_settings::{Delivery, ProjectSettings, SaveOutcome};
use orq_core::storage::StorageRoots;
use orq_core::store::Store;
use orq_test_support::GitFixture;

/// The orq binary with this test's own orq folders, kept beside its repository.
fn orq(repo: &GitFixture) -> std::process::Command {
    let home = repo.root().with_extension("orq-home");
    let mut command = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"));
    command
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env_remove("TDD_FEATURES_PATH")
        .env_remove("TDD_CONFIG_PATH");
    command
}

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
fn save_delivery(home: &Path, repo: &Path, delivery: Delivery) {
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
        delivery,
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
    repo: GitFixture,
    home: PathBuf,
    remote: PathBuf,
    main_before: String,
    /// Every call the run made to the fake forge.
    forge_calls: Vec<orq_test_support::ProviderCall>,
}

impl Ran {
    fn said(&self) -> String {
        format!(
            "{}{}",
            String::from_utf8_lossy(&self.out.stdout),
            String::from_utf8_lossy(&self.out.stderr)
        )
    }

    /// The prompt and arguments the implement session was started with.
    fn session_args(&self) -> String {
        std::fs::read_to_string(self.home.join("args.txt"))
            .unwrap_or_else(|_| panic!("no quick-fix session was started\n{}", self.said()))
    }

    /// The `.tdd-config.json` the session found in its worktree.
    fn session_tdd_config(&self) -> serde_json::Value {
        let text = std::fs::read_to_string(self.home.join("tdd-config.seen"))
            .unwrap_or_else(|_| panic!("the worktree had no .tdd-config.json\n{}", self.said()));
        serde_json::from_str(&text).unwrap()
    }

    /// What the config the session's TDD server was pointed at held.
    fn session_served_tdd_config(&self) -> serde_json::Value {
        let text = std::fs::read_to_string(self.home.join("tdd-config-served.seen"))
            .unwrap_or_else(|_| {
                panic!(
                    "the session's server was pointed at no config\n{}",
                    self.said()
                )
            });
        serde_json::from_str(&text).unwrap()
    }

    /// The config the session's TDD server was pointed at.
    fn session_tdd_config_path(&self) -> String {
        std::fs::read_to_string(self.home.join("tdd-config-path.seen")).unwrap_or_default()
    }

    fn gated(&self) -> String {
        std::fs::read_to_string(self.home.join("gated")).unwrap_or_default()
    }

    fn record(&self) -> orq_orchestrator::RunRecord {
        let store = orq_orchestrator::RunStore::new(&self.home.join("state/orq"));
        let id = store.run_ids().unwrap().pop().unwrap();
        store.load(&id).unwrap()
    }

    fn gate_log(&self) -> String {
        let id = self.record().run_id;
        std::fs::read_to_string(
            self.home
                .join("state/orq/runs")
                .join(id)
                .join("logs/gate.log"),
        )
        .unwrap_or_default()
    }

    fn entry(&self) -> serde_json::Value {
        let ledger: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(self.repo.root().join(".tdd-features.json")).unwrap(),
        )
        .unwrap();
        ledger.as_array().unwrap()[0].clone()
    }
}

/// An `orq run` of the quick fix `fix` in a project whose delivery is merge-local, whose full gate and member gate
/// each say which ran, and whose TDD config allows two review rounds. Its session writes `files` and commits.
fn run(files: &[&str]) -> Ran {
    run_with(files, "", true)
}

/// [`run`] with `settings`, lines of TOML, added to the project's run settings, and its member gate only when
/// `member_gate` says so.
fn run_with(files: &[&str], settings: &str, member_gate: bool) -> Ran {
    run_in(&Setup {
        files,
        settings,
        member_gate,
        ..Setup::default()
    })
}

/// What a quick-fix run starts from, beyond [`run`]'s project.
#[derive(Default)]
struct Setup<'a> {
    /// The files the session writes.
    files: &'a [&'a str],
    /// Lines of TOML added to the project's run settings.
    settings: &'a str,
    /// Whether the project sets its member gate.
    member_gate: bool,
    /// The orq config.toml, when the run needs model profiles.
    config: &'a str,
    /// Fields added to the quick fix's ledger entry.
    entry: Option<serde_json::Value>,
    /// Arguments added to `orq run`.
    args: &'a [&'a str],
    /// The project's committed `.gitattributes`, when it has one.
    attributes: &'a str,
    /// A `.gitattributes` the session itself commits, when it writes one.
    session_attributes: &'a str,
    /// The project's delivery; merge-local when not given.
    delivery: Option<Delivery>,
    /// With files, the run waits for CI on a GitLab whose pipeline fails until a CI fix session writes these
    /// files, commits them and makes it pass; without, CI is not checked and the forge is GitHub.
    ci_fix_files: &'a [&'a str],
    /// The project's TDD config; the main checkout's own, untracked and allowing two rounds, when not given.
    tdd_config: Option<TddConfig>,
}

/// A TDD config other than the main checkout's untracked one.
#[derive(Debug, Clone, Copy)]
enum TddConfig {
    /// Committed with this text, so every branch tracks it.
    Tracked(&'static str),
    /// None anywhere.
    Missing,
}

/// The review a GitLab run opens.
const MR_URL: &str = "https://gitlab.example/o/r/-/merge_requests/3";

fn run_in(setup: &Setup<'_>) -> Ran {
    let Setup {
        files,
        settings,
        member_gate,
        config,
        ..
    } = *setup;
    let repo = GitFixture::new();
    let home = repo.root().with_extension("orq-home");
    std::fs::create_dir_all(home.join("config/orq")).unwrap();
    if !config.is_empty() {
        std::fs::write(home.join("config/orq/config.toml"), config).unwrap();
    }
    let mut entry = serde_json::json!({"featureName": "fix", "status": "pending", "dependsOn": [], "testFile": "tests/fix_test.rs", "targetFiles": ["src/fix.rs"], "quickFix": true, "description": "Pad the button."});
    if let Some(serde_json::Value::Object(fields)) = &setup.entry {
        for (key, value) in fields {
            entry[key] = value.clone();
        }
    }
    if !setup.attributes.is_empty() {
        std::fs::write(repo.root().join(".gitattributes"), setup.attributes).unwrap();
        git(repo.root(), &["add", ".gitattributes"]);
        git(
            repo.root(),
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t.example",
                "commit",
                "-qm",
                "attributes",
            ],
        );
    }
    if let Some(TddConfig::Tracked(text)) = setup.tdd_config {
        std::fs::write(repo.root().join(".tdd-config.json"), text).unwrap();
        git(repo.root(), &["add", "--force", ".tdd-config.json"]);
        git(
            repo.root(),
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t.example",
                "commit",
                "-qm",
                "tdd config",
            ],
        );
    }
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
    if setup.tdd_config.is_none() {
        std::fs::write(
            repo.root().join(".tdd-config.json"),
            "{\"adapter\": \"cargo-adapter\", \"maxAdapterTimeoutSeconds\": 900, \"reviewers\": {\"maxRounds\": 2}}\n",
        )
        .unwrap();
    }
    std::fs::create_dir_all(repo.root().join(".orq")).unwrap();
    let gated = home.join("gated");
    let member_gate = if member_gate {
        format!(
            "member_gate = [\"sh\", \"-c\", \"echo scoped >> '{}'\"]\n",
            gated.display()
        )
    } else {
        String::new()
    };
    std::fs::write(
        repo.root().join(".orq/run.toml"),
        format!(
            "explain_failures = false\ngate = [\"sh\", \"-c\", \"echo full >> '{gated}'\"]\n{member_gate}{settings}",
            gated = gated.display()
        ),
    )
    .unwrap();
    save_delivery(
        &home,
        repo.root(),
        setup.delivery.unwrap_or(Delivery::MergeLocal),
    );
    let main_before = git(repo.root(), &["rev-parse", "main"]);

    let ci = !setup.ci_fix_files.is_empty();
    let github = orq_test_support::FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .reply(&["pr", "create"], "https://github.example/o/r/pull/7\n")
        .reply(
            &["pr", "view"],
            "{\"number\":7,\"url\":\"https://github.example/o/r/pull/7\"}\n",
        )
        .reply(&["mr", "list"], "[]\n")
        .reply(&["mr", "create"], &format!("{MR_URL}\n"))
        .reply(
            &["mr", "view"],
            &format!("{{\"iid\":3,\"web_url\":\"{MR_URL}\"}}\n"),
        )
        .build();
    let mut agent = orq_test_support::FakeAgent::builder();
    for file in files {
        agent = agent.write_file(file, "changed\n");
    }
    if !setup.session_attributes.is_empty() {
        agent = agent.write_file(".gitattributes", setup.session_attributes);
    }
    let agent = agent.commit("fix: pad the button").build();
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let keep = format!(
        "case \"$*\" in *'Quick fix'*) printf '%s' \"$*\" > '{args}'; cp .tdd-config.json '{config}'; printf '%s' \"$TDD_CONFIG_PATH\" > '{path}'; cp \"$TDD_CONFIG_PATH\" '{served}' 2>/dev/null;; esac",
        args = home.join("args.txt").display(),
        config = home.join("tdd-config.seen").display(),
        path = home.join("tdd-config-path.seen").display(),
        served = home.join("tdd-config-served.seen").display(),
    );
    // A CI fix session (told by `ORQ_UNRELATED_FAILURE_FILE`) writes the CI fix files, commits them and makes CI pass.
    let ci_status = home.join("ci-status");
    let ci_fix = if ci {
        let writes: String = setup
            .ci_fix_files
            .iter()
            .map(|file| {
                format!("mkdir -p \"$(dirname '{file}')\"; echo ci > '{file}'; git add '{file}'; ")
            })
            .collect();
        format!(
            "if [ -n \"$ORQ_UNRELATED_FAILURE_FILE\" ]; then export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1; {writes}\
             git -c user.name=t -c user.email=t@t -c core.hooksPath=/dev/null -c commit.gpgsign=false commit -q -m 'fix: CI'; \
             echo success > '{status}'; exit 0; fi",
            status = ci_status.display()
        )
    } else {
        String::new()
    };
    for harness in ["claude", "pi"] {
        executable(
            &bin.join(harness),
            &format!(
                "#!/bin/sh\n{ci_fix}\n{keep}\nexec '{}' \"$@\"\n",
                agent.path().display()
            ),
        );
    }
    if ci {
        // A `glab` ahead of the fake: the pipeline of any commit failed, until the CI fix makes it pass.
        executable(
            &bin.join("glab"),
            &format!(
                "#!/bin/sh\nall=\"$*\"\ncase \"$all\" in\n  *'pipelines?sha='*)\n    sha=${{all##*pipelines?sha=}}\n    sha=${{sha%%&*}}\n    status=failed\n    if [ -f '{status}' ]; then status=$(cat '{status}'); fi\n    printf '[{{\"id\":4,\"sha\":\"%s\",\"status\":\"%s\"}}]\\n' \"$sha\" \"$status\" ;;\n  *) exec '{fake}' \"$@\" ;;\nesac\n",
                fake = github.glab().display(),
                status = ci_status.display(),
            ),
        );
    }
    let mut dirs = vec![bin, github.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));

    let out = orq(&repo)
        .args(["run", "--repo"])
        .arg(repo.root())
        .args(["--feature", "fix", "--remote", "origin", "--target", "main"])
        .args(if ci { &[][..] } else { &["--no-ci-check"][..] })
        .args(setup.args)
        .env("ORQ_FORGE", if ci { "glab" } else { "gh" })
        // The fake forge answers at once: do not sit out the real pause between CI polls.
        .env("ORQ_TEST_CI_POLL_INTERVAL_MS", "100")
        .env("GIT_SSH_COMMAND", &ssh)
        .env("PATH", std::env::join_paths(dirs).unwrap())
        .output()
        .unwrap();
    Ran {
        out,
        repo,
        home,
        remote,
        main_before,
        forge_calls: github.calls(),
    }
}

/// What the session is told of the quick-fix lane.
const QUICK_FIX_WORDING: [&str; 6] = [
    "Quick fix: fix.",
    "make the smallest change that gives the expected result",
    "add or adjust one regression test when behaviour changes",
    "run only the tests related to what changed",
    "one external review round",
    "no planning step",
];

#[test]
fn test_acceptance_quick_fix_run_is_light() {
    let ran = run(&["src/fix.rs"]);
    let said = ran.said();

    // The session: the quick-fix wording, and Sonnet, as the entry names no model.
    let args = ran.session_args();
    for wording in QUICK_FIX_WORDING {
        assert!(args.contains(wording), "{wording:?} missing from:\n{args}");
    }
    assert!(args.contains("--model sonnet"), "{args}");

    // One review round, in the worktree's TDD config the session's server reads; the project's is untouched.
    let config = ran.session_tdd_config();
    assert_eq!(config["reviewers"]["maxRounds"], 1, "{config}");
    let worktree = ran.record().worktree;
    assert_eq!(
        Path::new(&ran.session_tdd_config_path()),
        worktree.join(".tdd-config.json"),
        "{said}"
    );
    let project: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(ran.repo.root().join(".tdd-config.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(project["reviewers"]["maxRounds"], 2);

    // The gate: the scoped one, never the full suite, and the log says so.
    assert_eq!(ran.gated(), "scoped\n", "{said}");
    assert!(
        ran.gate_log().contains("full suite left to CI"),
        "{}",
        ran.gate_log()
    );

    // It waits for the person under a merge-local project: nothing merged, nothing pushed.
    assert!(said.contains("state: needs_review"), "{said}");
    assert!(said.contains("ready to merge"), "{said}");
    assert!(said.contains("full suite left to CI"), "{said}");
    assert_eq!(
        git(ran.repo.root(), &["rev-parse", "main"]),
        ran.main_before
    );
    let pushed = git(&ran.remote, &["for-each-ref", "--format=%(refname)"]);
    assert_eq!(pushed, "refs/heads/main", "nothing but main on the remote");
    assert_ne!(ran.entry()["status"], "completed", "{said}");

    // Too big for the lane: six files, or a migration. It stops, back to pending in the normal lane, its branch kept.
    for files in [
        &[
            "src/a.rs", "src/b.rs", "src/c.rs", "src/d.rs", "src/e.rs", "src/f.rs",
        ][..],
        &["app/migrations/0002_padding.py"][..],
    ] {
        let ran = run(files);
        let said = ran.said();
        assert!(
            said.contains("too big for a quick fix"),
            "{files:?}: {said}"
        );
        assert!(said.contains("state: blocked"), "{files:?}: {said}");
        let entry = ran.entry();
        assert_eq!(entry["status"], "pending", "{files:?}: {entry}");
        assert_ne!(entry["quickFix"], true, "{files:?}: {entry}");
        assert_eq!(ran.gated(), "", "{files:?}: no gate for a stopped run");
        let branch = ran.record().branch;
        assert!(
            !git(ran.repo.root(), &["branch", "--list", &branch]).is_empty(),
            "{files:?}: the branch {branch} is kept"
        );
        assert_eq!(
            git(ran.repo.root(), &["rev-parse", "main"]),
            ran.main_before
        );
    }
}

/// One review round holds when the branch tracks its own TDD config allowing three, and when there is no config at
/// all; neither the branch's file nor the main checkout is changed by it.
#[test]
fn a_quick_fix_reviews_once_whether_its_branch_tracks_a_tdd_config_or_has_none() {
    let tracked = "{\"adapter\": \"cargo-adapter\", \"reviewers\": {\"maxRounds\": 3}}\n";
    for config in [TddConfig::Tracked(tracked), TddConfig::Missing] {
        let ran = run_in(&Setup {
            files: &["src/fix.rs"],
            member_gate: true,
            tdd_config: Some(config),
            ..Setup::default()
        });
        let said = ran.said();
        assert!(said.contains("state: needs_review"), "{config:?}: {said}");

        // The session's TDD server reads a config allowing one round.
        let served = ran.session_served_tdd_config();
        assert_eq!(
            served["reviewers"]["maxRounds"], 1,
            "{config:?}: {served}\n{said}"
        );

        // The delivered branch holds the fix and nothing of the limit.
        let branch = ran.record().branch;
        let changed = git(
            ran.repo.root(),
            &["diff", "--name-only", &format!("main...{branch}")],
        );
        assert_eq!(changed, "src/fix.rs", "{config:?}");
        let main_config = ran.repo.root().join(".tdd-config.json");
        match config {
            TddConfig::Tracked(text) => {
                assert_eq!(served["adapter"], "cargo-adapter", "{served}");
                assert_eq!(
                    git(
                        ran.repo.root(),
                        &["show", &format!("{branch}:.tdd-config.json")]
                    ),
                    text.trim_end()
                );
                assert_eq!(std::fs::read_to_string(&main_config).unwrap(), text);
            }
            TddConfig::Missing => {
                assert!(!main_config.exists(), "the main checkout gets no config");
                assert_eq!(
                    git(
                        ran.repo.root(),
                        &["ls-tree", "--name-only", &branch, ".tdd-config.json"]
                    ),
                    ""
                );
            }
        }
    }
}

/// A quick fix sent back to the normal lane as too big leaves its worktree with none of the one-round limit, so a
/// resumed run reviews as the project's config allows.
#[test]
fn a_quick_fix_sent_back_as_too_big_drops_its_one_round_limit() {
    let tracked = "{\"adapter\": \"cargo-adapter\", \"reviewers\": {\"maxRounds\": 3}}\n";
    for config in [TddConfig::Tracked(tracked), TddConfig::Missing] {
        let ran = run_in(&Setup {
            files: &[
                "src/a.rs", "src/b.rs", "src/c.rs", "src/d.rs", "src/e.rs", "src/f.rs",
            ],
            member_gate: true,
            tdd_config: Some(config),
            ..Setup::default()
        });
        let said = ran.said();
        assert!(
            said.contains("too big for a quick fix"),
            "{config:?}: {said}"
        );
        assert_eq!(
            ran.session_served_tdd_config()["reviewers"]["maxRounds"],
            1,
            "{config:?}: the session itself had one round"
        );

        let worktree = ran.record().worktree;
        let git_dir = git(&worktree, &["rev-parse", "--absolute-git-dir"]);
        let left: Vec<String> = std::fs::read_dir(&git_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("orq-review") || name == "orq-tdd-config.json")
            .collect();
        assert!(left.is_empty(), "{config:?}: {left:?} left in {git_dir}");
        let config_file = worktree.join(".tdd-config.json");
        match config {
            TddConfig::Tracked(text) => {
                assert_eq!(std::fs::read_to_string(&config_file).unwrap(), text);
            }
            TddConfig::Missing => {
                assert!(
                    !config_file.exists(),
                    "{config:?}: orq's limit-only config is gone"
                );
            }
        }
    }
}

#[test]
fn a_quick_fix_in_a_review_project_opens_its_review_instead_of_waiting_to_be_merged() {
    let ran = run_in(&Setup {
        files: &["src/fix.rs"],
        member_gate: true,
        delivery: Some(Delivery::Review),
        ..Setup::default()
    });
    let said = ran.said();

    // It ends as a normal run does: its review opened, with its URL.
    assert!(said.contains("state: review_ready"), "{said}");
    assert!(
        said.contains("review: https://github.example/o/r/pull/7"),
        "{said}"
    );
    assert!(!said.contains("ready to merge"), "{said}");

    // Its branch is pushed; the local main is not touched.
    let branch = ran.record().branch;
    let pushed = git(&ran.remote, &["for-each-ref", "--format=%(refname)"]);
    assert!(
        pushed
            .lines()
            .any(|line| line == format!("refs/heads/{branch}")),
        "{pushed}"
    );
    assert_eq!(
        git(ran.repo.root(), &["rev-parse", "main"]),
        ran.main_before
    );

    // Its review says it is a quick fix whose gate ran only the related tests, the full suite left to CI.
    let create = ran
        .forge_calls
        .iter()
        .find(|call| {
            call.args
                .starts_with(&["pr".to_string(), "create".to_string()])
        })
        .unwrap_or_else(|| panic!("no review was opened: {:?}\n{said}", ran.forge_calls));
    let request = create.args.join(" ");
    assert!(request.contains("quick fix"), "{request}");
    assert!(request.contains("full suite left to CI"), "{request}");

    // The quick-fix lane skips the delivery review: the review request is where the person looks.
    let store = orq_orchestrator::RunStore::new(&ran.home.join("state/orq"));
    let reviewed = orq_orchestrator::stored_delivery_review(&store, &ran.record().run_id).unwrap();
    assert!(reviewed.is_none(), "{reviewed:?}");
}

#[test]
fn a_quick_fix_a_ci_fix_grew_past_the_lane_stops_rather_than_ending_review_ready() {
    // One file from its session, five more from the CI fix: six files, too big for a quick fix.
    let ran = run_in(&Setup {
        files: &["src/fix.rs"],
        member_gate: true,
        delivery: Some(Delivery::Review),
        ci_fix_files: &["src/a.rs", "src/b.rs", "src/c.rs", "src/d.rs", "src/e.rs"],
        ..Setup::default()
    });
    let said = ran.said();
    assert!(
        ran.home.join("ci-status").exists(),
        "no CI fix session ran: {said}"
    );

    // It stops as too big, back to the normal lane, rather than ending ready without its delivery review.
    assert!(said.contains("too big for a quick fix"), "{said}");
    assert!(said.contains("state: blocked"), "{said}");
    assert!(!said.contains("state: review_ready"), "{said}");
    let entry = ran.entry();
    assert_eq!(entry["status"], "pending", "{entry}");
    assert_ne!(entry["quickFix"], true, "{entry}");
    assert_eq!(
        git(ran.repo.root(), &["rev-parse", "main"]),
        ran.main_before
    );
}

#[test]
fn a_quick_fix_ready_to_merge_in_a_review_project_is_never_merged_locally() {
    // A quick fix that stopped ready to merge before review projects opened its review: its record delivers by review.
    let ran = run(&["src/fix.rs"]);
    let said = ran.said();
    assert!(said.contains("ready to merge"), "{said}");
    let run_id = ran.record().run_id;
    let run_file = ran
        .home
        .join("state/orq/runs")
        .join(&run_id)
        .join("run.json");
    let mut record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&run_file).unwrap()).unwrap();
    record["delivery"] = "review".into();
    std::fs::write(&run_file, record.to_string()).unwrap();
    let store = orq_orchestrator::RunStore::new(&ran.home.join("state/orq"));

    let refusal = "this project delivers by review: merge its PR/MR instead";
    let checked = orq_orchestrator::merge_quick_fix_check(&store, &run_id).unwrap_err();
    assert!(checked.contains(refusal), "{checked}");
    let merged =
        orq_orchestrator::merge_quick_fix_run(&store, &run_id, "cli", &|_| Ok(()), &|_, _, _| {
            Ok(Vec::new())
        })
        .unwrap_err();
    assert!(merged.contains(refusal), "{merged}");
    assert_eq!(
        git(ran.repo.root(), &["rev-parse", "main"]),
        ran.main_before,
        "the local main is untouched"
    );
}

#[test]
fn a_quick_fix_touching_a_security_path_the_project_lists_is_too_big() {
    let ran = run_with(
        &["app/accounts/views.py"],
        "security_paths = [\"app/accounts\", \"config/secrets.py\"]\n",
        true,
    );
    let said = ran.said();
    assert!(
        said.contains("too big for a quick fix: app/accounts/views.py is on a security path"),
        "{said}"
    );
    assert!(said.contains("state: blocked"), "{said}");
    let entry = ran.entry();
    assert_eq!(entry["status"], "pending", "{entry}");
    assert_ne!(entry["quickFix"], true, "{entry}");
    assert_eq!(ran.gated(), "", "no gate for a stopped run");

    // A path that only starts like a listed one is not on it.
    let ran = run_with(
        &["app/accounts_list.py"],
        "security_paths = [\"app/accounts\", \"config/secrets.py\"]\n",
        true,
    );
    let said = ran.said();
    assert!(said.contains("ready to merge"), "{said}");
}

#[test]
fn a_security_path_listed_with_dots_or_extra_slashes_still_counts() {
    for listed in ["./app/accounts", "app//accounts/", "./app/./accounts//"] {
        let ran = run_with(
            &["app/accounts/views.py"],
            &format!("security_paths = [\"{listed}\"]\n"),
            true,
        );
        let said = ran.said();
        assert!(
            said.contains("too big for a quick fix: app/accounts/views.py is on a security path"),
            "{listed}: {said}"
        );
        assert_eq!(ran.entry()["status"], "pending", "{listed}");
    }
}

/// Model profiles: claude's opus, which the implementer role uses; claude's haiku; and a pi model.
const PROFILES: &str = "[models.opus]\nharness = \"claude\"\nmodel = \"opus\"\n\n\
     [models.quick]\nharness = \"claude\"\nmodel = \"haiku\"\n\n\
     [models.team-pi]\nharness = \"pi\"\nmodel = \"team/model\"\n\n\
     [roles]\nimplementer = \"opus\"\n";

#[test]
fn a_model_anyone_named_for_a_quick_fix_is_kept_over_sonnet() {
    let implementer = |ran: &Ran| {
        let profile = ran.record().profiles["implementer"].clone();
        (profile.model, profile.model_source.unwrap_or_default())
    };
    // Nobody named one: Sonnet, recorded as the quick fix's choice.
    let ran = run_in(&Setup {
        files: &["src/fix.rs"],
        config: PROFILES,
        ..Setup::default()
    });
    assert_eq!(
        implementer(&ran),
        ("sonnet".into(), "quick_fix".into()),
        "{}",
        ran.said()
    );

    let named: [(Setup, &str, &str); 4] = [
        (
            Setup {
                entry: Some(serde_json::json!({"model": "opus"})),
                ..Setup::default()
            },
            "opus",
            "feature",
        ),
        (
            Setup {
                args: &["--model", "haiku"],
                ..Setup::default()
            },
            "haiku",
            "flag",
        ),
        (
            Setup {
                settings: "model = \"opus\"\n",
                ..Setup::default()
            },
            "opus",
            "setting",
        ),
        (
            Setup {
                args: &["--implementer", "quick"],
                ..Setup::default()
            },
            "haiku",
            "flag",
        ),
    ];
    for (setup, model, source) in named {
        let ran = run_in(&Setup {
            files: &["src/fix.rs"],
            config: PROFILES,
            ..setup
        });
        assert_eq!(
            implementer(&ran),
            (model.into(), source.into()),
            "{:?}: {}",
            setup_text(&ran),
            ran.said()
        );
        assert!(
            ran.session_args().contains(&format!("--model {model}")),
            "{}",
            ran.session_args()
        );
    }

    // A harness other than claude keeps its own model.
    let ran = run_in(&Setup {
        files: &["src/fix.rs"],
        config: &PROFILES.replace("implementer = \"opus\"", "implementer = \"team-pi\""),
        ..Setup::default()
    });
    assert_eq!(
        implementer(&ran),
        ("team/model".into(), "profile".into()),
        "{}",
        ran.said()
    );
}

/// The ledger entry and the profiles the run recorded, to tell the cases apart in a failure.
fn setup_text(ran: &Ran) -> String {
    format!("{} {:?}", ran.entry(), ran.record().profiles)
}

#[test]
fn a_quick_fix_never_runs_the_projects_full_gate() {
    // The project's gate is its full suite, and it sets no member gate to scope it.
    let ran = run_with(&["src/fix.rs"], "", false);
    let said = ran.said();
    assert_eq!(ran.gated(), "", "the full gate ran: {said}");
    assert!(said.contains("member_gate"), "{said}");
    assert!(said.contains("full suite left to CI"), "{said}");
    assert!(said.contains("ready to merge"), "{said}");
}

#[test]
fn a_quick_fix_that_grows_after_its_session_is_still_too_big() {
    // The session's own change is small; a later step (here the gate) commits a migration to the branch.
    let ran = run_with(
        &["src/fix.rs"],
        "member_gate = [\"sh\", \"-c\", \"mkdir -p app/migrations && echo x > app/migrations/0003_grow.py && git add app && git -c user.name=t -c user.email=t@t.example commit -qm grow\"]\n",
        false,
    );
    let said = ran.said();
    assert!(
        said.contains("too big for a quick fix: app/migrations/0003_grow.py"),
        "{said}"
    );
    assert!(said.contains("state: blocked"), "{said}");
    assert!(!said.contains("ready to merge"), "{said}");
    let entry = ran.entry();
    assert_eq!(entry["status"], "pending", "{entry}");
    assert_ne!(entry["quickFix"], true, "{entry}");
    let branch = ran.record().branch;
    assert!(
        !git(ran.repo.root(), &["branch", "--list", &branch]).is_empty(),
        "the branch {branch} is kept"
    );
}

/// Attributes marking everything under `gen/` as generated, and `dist/` as no-diff.
const GENERATED_ATTRIBUTES: &str = "gen/* linguist-generated\ndist/* -diff\n";

const HAND_WRITTEN: [&str; 6] = [
    "src/a.rs", "src/b.rs", "src/c.rs", "src/d.rs", "src/e.rs", "src/f.rs",
];

#[test]
fn generated_files_do_not_count_toward_the_quick_fix_file_limit() {
    // Four hand-written files and three generated ones: seven in all, but only four count.
    let mut files = HAND_WRITTEN[..4].to_vec();
    files.extend(["gen/one.js", "gen/two.js", "dist/three.js"]);
    let ran = run_in(&Setup {
        files: &files,
        member_gate: true,
        attributes: GENERATED_ATTRIBUTES,
        ..Setup::default()
    });
    let said = ran.said();
    assert!(!said.contains("too big for a quick fix"), "{said}");
    assert!(said.contains("ready to merge"), "{said}");
    assert_eq!(ran.entry()["quickFix"], true, "{said}");
}

#[test]
fn too_many_hand_written_files_still_send_a_quick_fix_back_and_the_reason_names_the_skipped_count()
{
    let mut files = HAND_WRITTEN.to_vec();
    files.extend(["gen/one.js", "gen/two.js", "dist/three.js"]);
    let ran = run_in(&Setup {
        files: &files,
        member_gate: true,
        attributes: GENERATED_ATTRIBUTES,
        ..Setup::default()
    });
    let said = ran.said();
    assert!(
        said.contains(
            "too big for a quick fix: it changes 6 files (3 generated not counted), more than 5"
        ),
        "{said}"
    );
    assert!(said.contains("state: blocked"), "{said}");
    assert_ne!(ran.entry()["quickFix"], true, "{said}");
}

#[test]
fn only_a_set_or_true_linguist_generated_and_an_unset_diff_skip_a_file() {
    // `=true` skips; `=false` and a set `diff` do not. Eight changed files, two of them skipped.
    let ran = run_in(&Setup {
        files: &[
            "src/a.rs",
            "src/b.rs",
            "src/c.rs",
            "src/d.rs",
            "src/e.rs",
            "gen/one.js",
            "gen/two.js",
            "dist/three.js",
        ],
        member_gate: true,
        attributes: "gen/* linguist-generated=true\nsrc/* linguist-generated=false\ndist/* diff\n",
        ..Setup::default()
    });
    let said = ran.said();
    assert!(
        said.contains(
            "too big for a quick fix: it changes 6 files (2 generated not counted), more than 5"
        ),
        "{said}"
    );
}

#[test]
fn a_quick_fix_that_marks_its_own_files_generated_still_counts_them() {
    // Six hand-written files, and the session itself commits a rule calling them all generated.
    let ran = run_in(&Setup {
        files: &HAND_WRITTEN,
        member_gate: true,
        session_attributes: "src/* linguist-generated\n",
        ..Setup::default()
    });
    let said = ran.said();
    assert!(
        said.contains("too big for a quick fix: it changes 7 files, more than 5"),
        "{said}"
    );
    assert!(said.contains("state: blocked"), "{said}");
    assert_ne!(ran.entry()["quickFix"], true, "{said}");
}

#[test]
fn a_generated_file_in_a_migrations_folder_still_sends_a_quick_fix_back() {
    let ran = run_in(&Setup {
        files: &["src/a.rs", "app/migrations/0002_gen.py"],
        member_gate: true,
        attributes: "app/migrations/* linguist-generated\n",
        ..Setup::default()
    });
    let said = ran.said();
    assert!(
        said.contains("too big for a quick fix: app/migrations/0002_gen.py is a migration"),
        "{said}"
    );
    assert!(said.contains("state: blocked"), "{said}");
}

#[test]
fn a_generated_file_on_a_security_path_still_sends_a_quick_fix_back() {
    let ran = run_in(&Setup {
        files: &["src/a.rs", "app/accounts/views.py"],
        settings: "security_paths = [\"app/accounts\"]\n",
        member_gate: true,
        attributes: "app/accounts/* linguist-generated\n",
        ..Setup::default()
    });
    let said = ran.said();
    assert!(
        said.contains("too big for a quick fix: app/accounts/views.py is on a security path"),
        "{said}"
    );
    assert!(said.contains("state: blocked"), "{said}");
}

#[test]
fn without_a_gitattributes_every_changed_file_counts() {
    let ran = run_in(&Setup {
        files: &[
            "src/a.rs",
            "gen/one.js",
            "gen/two.js",
            "gen/three.js",
            "dist/four.js",
            "dist/five.js",
        ],
        member_gate: true,
        ..Setup::default()
    });
    let said = ran.said();
    assert!(
        said.contains("too big for a quick fix: it changes 6 files, more than 5"),
        "{said}"
    );
    assert!(!said.contains("generated not counted"), "{said}");
}
