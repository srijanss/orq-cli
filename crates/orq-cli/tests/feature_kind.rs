//! `orq feature kind --repo <path> --id <name> frontend|standard` sets a feature's kind, kept in orq.db by project
//! and feature name, never in the ledger; `orq features` says each feature's kind.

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
        .env_remove("HERDR_ACTIVE_PANE_CWD")
        .env_remove("TDD_FEATURES_PATH");
    command
}

fn set_kind(repo: &GitFixture, from: &Path, id: &str, kind: &str) -> Output {
    orq(repo)
        .args(["feature", "kind", "--repo"])
        .arg(from)
        .args(["--id", id, kind])
        .output()
        .unwrap()
}

fn kinds(repo: &GitFixture) -> Vec<(String, String)> {
    kinds_at(repo, repo.root())
}

fn kinds_at(repo: &GitFixture, at: &Path) -> Vec<(String, String)> {
    let out = orq(repo)
        .args(["features", "--repo"])
        .arg(at)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let list: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    list.as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["name"].as_str().unwrap().to_string(),
                f["kind"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn pair(name: &str, kind: &str) -> (String, String) {
    (name.to_string(), kind.to_string())
}

#[test]
fn a_kind_set_reads_back_in_the_features_list_and_the_ledger_is_untouched() {
    let repo = GitFixture::new();
    write_ledger(
        repo.root(),
        &[
            LedgerEntry::new("page", "pending"),
            LedgerEntry::new("engine", "draft"),
        ],
    );
    let ledger = std::fs::read(repo.root().join(".tdd-features.json")).unwrap();
    assert_eq!(
        kinds(&repo),
        [pair("page", "standard"), pair("engine", "standard")],
        "standard by default"
    );

    let out = set_kind(&repo, repo.nested_dir(), "page", "frontend");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        kinds(&repo),
        [pair("page", "frontend"), pair("engine", "standard")]
    );

    let out = set_kind(&repo, repo.root(), "page", "standard");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        kinds(&repo),
        [pair("page", "standard"), pair("engine", "standard")]
    );
    assert_eq!(
        std::fs::read(repo.root().join(".tdd-features.json")).unwrap(),
        ledger,
        "the ledger gets no new field"
    );
}

/// A linked worktree is the same project as its main checkout: a kind set from either reads back from both.
#[test]
fn a_linked_worktree_shares_the_kinds_of_its_main_checkout() {
    let repo = GitFixture::new();
    let linked = repo.add_linked_worktree("side");
    for root in [repo.root(), linked.as_path()] {
        write_ledger(root, &[LedgerEntry::new("page", "pending")]);
    }

    let out = set_kind(&repo, &linked, "page", "frontend");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        kinds_at(&repo, repo.root()),
        [pair("page", "frontend")],
        "set from the linked worktree, read from the main checkout"
    );
    assert_eq!(kinds_at(&repo, &linked), [pair("page", "frontend")]);

    let out = set_kind(&repo, repo.root(), "page", "standard");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        kinds_at(&repo, &linked),
        [pair("page", "standard")],
        "reset from the main checkout, read from the linked worktree"
    );
    assert_eq!(kinds_at(&repo, repo.root()), [pair("page", "standard")]);
}

#[test]
fn an_unknown_kind_or_a_feature_not_in_the_ledger_is_refused_with_the_reason() {
    let repo = GitFixture::new();
    write_ledger(repo.root(), &[LedgerEntry::new("page", "pending")]);

    let out = set_kind(&repo, repo.root(), "nowhere", "frontend");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("nowhere is not in this project's ledger"),
        "{stderr}"
    );

    let out = set_kind(&repo, repo.root(), "page", "backend");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("frontend or standard"), "{stderr}");

    assert_eq!(
        kinds(&repo),
        [pair("page", "standard")],
        "nothing refused was kept"
    );
}

// The ledger kind (`kind` in `.tdd-features.json`): how a feature's work is done, `tdd` (the default),
// `refactor`, `chore` or `investigate`. Not the frontend or standard kind above, which orq.db keeps.

fn feature(repo: &GitFixture, command: &str, args: &[&str]) -> Output {
    orq(repo)
        .args(["feature", command, "--repo"])
        .arg(repo.root())
        .args(args)
        .output()
        .unwrap()
}

fn ledger(repo: &GitFixture) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(repo.root().join(".tdd-features.json")).unwrap())
        .unwrap()
}

fn printed(out: &Output) -> serde_json::Value {
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// The web's feature view (a draft's too) says the ledger kind, and its editor offers each kind on a draft,
/// in the source and in the bundle built from it.
#[test]
fn the_web_draft_view_shows_the_ledger_kind_and_its_editor_offers_each_one() {
    let web = concat!(env!("CARGO_MANIFEST_DIR"), "/../orq-remote");
    let source = std::fs::read_to_string(format!("{web}/web-src/src/main.jsx")).unwrap();
    let bundle = std::fs::read_to_string(format!("{web}/web/app.react.js")).unwrap();
    for text in [&source, &bundle] {
        assert!(
            text.contains("data-ledger-kind"),
            "the feature view shows the kind"
        );
        assert!(
            text.contains("data-field-kind"),
            "the draft editor offers the kind"
        );
        assert!(
            text.contains("ledger_kind"),
            "the view reads the kind the features list gives"
        );
    }
    for kind in ["tdd", "refactor", "chore", "investigate"] {
        assert!(
            source.contains(&format!("<option value=\"{kind}\">")),
            "the editor offers {kind}"
        );
    }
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

/// The prompt orq gives the implement session of an `orq run` of the feature `entry` describes, the
/// project's only one: its `claude` is a fake agent that keeps the prompt it is started with.
fn implement_prompt_of(entry: serde_json::Value) -> String {
    let (prompt, out) = implement_run(entry, |_| String::new());
    prompt.unwrap_or_else(|| {
        panic!(
            "no implement prompt kept\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

/// An `orq run` of the feature `entry` describes, with `run_toml(project root)` added to the project's run
/// settings: the prompt its implement session was started with, if one was, and what orq said.
fn implement_run(
    entry: serde_json::Value,
    run_toml: impl Fn(&Path) -> String,
) -> (Option<String>, Output) {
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
    let feature = entry["featureName"].as_str().unwrap().to_string();
    std::fs::write(
        repo.root().join(".tdd-features.json"),
        serde_json::json!([entry]).to_string(),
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
        .commit("feat: the feature")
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

    let out = orq(&repo)
        .args(["run", "--repo"])
        .arg(repo.root())
        .args([
            "--feature",
            &feature,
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
    (std::fs::read_to_string(&prompt).ok(), out)
}

fn entry(name: &str, kind: Option<&str>) -> serde_json::Value {
    let mut entry = serde_json::json!({"featureName": name, "status": "pending", "dependsOn": [], "testFile": "tests/feature_test.rs", "targetFiles": ["src/feature.rs"]});
    if let Some(kind) = kind {
        entry["kind"] = kind.into();
    }
    entry
}

#[test]
fn a_refactor_features_implement_prompt_has_the_refactor_wording_and_a_tdd_features_does_not() {
    let mut tidy = entry("tidy", Some("refactor"));
    tidy["description"] = "Tidy the thing.".into();
    let prompt = implement_prompt_of(tidy);
    assert!(
        prompt.contains(r#"{"feature":"tidy","spec":"Tidy the thing."}"#),
        "the spec is read with the kind: {prompt}"
    );
    for wording in [
        "Refactor features: tidy.",
        "start it with init_feature(kind=\"refactor\")",
        "The tests must pass before and after the change.",
        "Do not write a test only to have a RED.",
        "Move or rename tests freely, but do not weaken, skip or delete one without a reason",
        "If init_feature refuses kind",
        "do not fall back to TDD",
        "outside-in-tdd-mcp 0.8.0 or later",
    ] {
        assert!(
            prompt.contains(wording),
            "{wording:?} missing from:\n{prompt}"
        );
    }

    for kind in [None, Some("tdd")] {
        let prompt = implement_prompt_of(entry("plain", kind));
        assert!(
            !prompt.contains("Refactor features") && !prompt.contains("kind=\"refactor\""),
            "{kind:?}: {prompt}"
        );
    }
}

/// A ledger orq cannot read when it builds the session's prompt (here, broken by a setup step after the run's
/// checks read it) leaves the feature's kind unknown: no session starts, rather than one that may treat a
/// refactor as TDD.
#[test]
fn a_ledger_unreadable_when_the_prompt_is_built_starts_no_session() {
    let breaks_the_ledger = |root: &Path| {
        format!(
            "setup = [[\"sh\", \"-c\", \"printf broken > '{}'\"]]\n",
            root.join(".tdd-features.json").display()
        )
    };
    let (prompt, out) = implement_run(entry("tidy", Some("refactor")), breaks_the_ledger);
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        prompt.is_none(),
        "a session started with: {prompt:?}\n{said}"
    );
    assert!(!out.status.success(), "{said}");
    assert!(
        said.contains("cannot read the ledger for the kinds of the session's features"),
        "{said}"
    );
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
fn an_investigate_feature_starts_a_run_on_its_own_and_is_refused_in_a_group() {
    let repo = GitFixture::new();
    write_ledger(
        repo.root(),
        &[
            LedgerEntry::new("plain", "pending"),
            LedgerEntry::new("probe", "pending"),
        ],
    );
    assert!(
        printed(&feature(
            &repo,
            "edit",
            &["--name", "probe", "--kind", "investigate"]
        ))["kind"]
            == "investigate"
    );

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
        stderr
            .contains("feature probe may not start a run: an investigate feature runs on its own"),
        "{stderr}"
    );
    let out = run_check(&repo, &["--feature", "plain"]);
    assert!(
        out.status.success(),
        "a tdd feature still starts: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn an_unknown_ledger_kind_is_refused_by_add_and_edit_and_nothing_is_written() {
    let repo = GitFixture::new();
    write_ledger(repo.root(), &[LedgerEntry::new("old", "pending")]);
    let before = std::fs::read(repo.root().join(".tdd-features.json")).unwrap();

    for out in [
        feature(&repo, "add", &["--name", "new", "--kind", "spike"]),
        feature(&repo, "edit", &["--name", "old", "--kind", "frontend"]),
    ] {
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("--kind must be tdd, refactor, chore or investigate"),
            "{stderr}"
        );
    }
    assert_eq!(
        std::fs::read(repo.root().join(".tdd-features.json")).unwrap(),
        before
    );
}

/// The kind says how a run works the feature, so once a run has started it (or delivered it) the kind stays:
/// a refactor turned tdd mid-run would lose its instructions on resume, a chore could not be resumed at all.
#[test]
fn edit_changes_the_ledger_kind_only_before_a_run_starts_the_feature() {
    let repo = GitFixture::new();
    write_ledger(
        repo.root(),
        &[
            LedgerEntry::new("busy", "in_progress"),
            LedgerEntry::new("done", "completed"),
        ],
    );
    let before = std::fs::read(repo.root().join(".tdd-features.json")).unwrap();

    for (name, status) in [("busy", "in_progress"), ("done", "completed")] {
        let out = feature(&repo, "edit", &["--name", name, "--kind", "refactor"]);
        assert!(!out.status.success(), "{name}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(&format!("the kind of {name} can be changed only while it is a draft or pending, not {status}")), "{stderr}");
    }
    assert_eq!(
        std::fs::read(repo.root().join(".tdd-features.json")).unwrap(),
        before,
        "a refused kind writes nothing"
    );

    let out = feature(&repo, "edit", &["--name", "busy", "--kind", "tdd"]);
    assert_eq!(
        printed(&out)["kind"],
        "tdd",
        "the kind it already has is no change"
    );
}

#[test]
fn add_and_edit_store_each_ledger_kind_and_a_missing_kind_reads_as_tdd() {
    let repo = GitFixture::new();
    write_ledger(repo.root(), &[LedgerEntry::new("old", "pending")]);

    for (index, kind) in ["tdd", "refactor", "chore", "investigate"]
        .into_iter()
        .enumerate()
    {
        let name = format!("added-{kind}");
        let out = feature(&repo, "add", &["--name", &name, "--kind", kind]);
        assert_eq!(printed(&out)["kind"], kind);
        assert_eq!(
            ledger(&repo)[index + 1]["kind"],
            kind,
            "add --kind {kind} is kept in the ledger"
        );
    }

    let out = feature(&repo, "edit", &["--name", "old"]);
    assert_eq!(
        printed(&out)["kind"],
        "tdd",
        "an entry without kind reads as tdd"
    );
    assert!(
        ledger(&repo)[0].get("kind").is_none(),
        "reading it never writes the default"
    );

    for kind in ["refactor", "chore", "investigate", "tdd"] {
        let out = feature(&repo, "edit", &["--name", "old", "--kind", kind]);
        assert_eq!(printed(&out)["kind"], kind);
        assert_eq!(
            ledger(&repo)[0]["kind"],
            kind,
            "edit --kind {kind} is kept in the ledger"
        );
    }
}
