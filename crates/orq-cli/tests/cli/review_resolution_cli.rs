//! A run delivered by a local merge resolves its review as merged. Resolving, dismissing, reopening and
//! refreshing a review moved to the web: `orq review resolve|dismiss|reopen|refresh` only say so.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use orq_core::storage::StorageRoots;
use orq_core::store::Store;
use orq_orchestrator::{RunRecord, RunStore};
use orq_test_support::{write_ledger, FakeAgent, FakeProvider, GitFixture, LedgerEntry};

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OLD: &str = "1111111111111111111111111111111111111111";

struct World {
    repo: GitFixture,
    home: PathBuf,
    ssh: PathBuf,
    path: std::ffi::OsString,
    _provider: FakeProvider,
    _agent: FakeAgent,
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn executable(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

fn world(tag: &str) -> World {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let repo = GitFixture::new();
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
    write_ledger(repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    let home = orq_test_support::process_temp_dir().join(format!(
        "orq-review-resolution-{}-{tag}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("config/orq")).unwrap();
    let ssh = home.join("ssh");
    executable(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    );
    let provider = FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .build();
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    executable(
        &bin.join("claude"),
        &format!(
            "#!/bin/sh\ncase \"$*\" in *'local gate failed'*) exit 0;; esac\nexec '{}' \"$@\"\n",
            agent.path().display()
        ),
    );
    let mut dirs = vec![bin, provider.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(dirs).unwrap();
    World {
        repo,
        home,
        ssh,
        path,
        _provider: provider,
        _agent: agent,
    }
}

fn orq(w: &World, args: &[&str]) -> Output {
    orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(args)
        .env("XDG_CONFIG_HOME", w.home.join("config"))
        .env("XDG_DATA_HOME", w.home.join("data"))
        .env("XDG_STATE_HOME", w.home.join("state"))
        .env("XDG_CACHE_HOME", w.home.join("cache"))
        .env("ORQ_FORGE", "gh")
        .env("GIT_SSH_COMMAND", &w.ssh)
        .env("PATH", &w.path)
        .env("USER", "dana")
        .env_remove("HERDR_ACTIVE_PANE_CWD")
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn roots(w: &World) -> StorageRoots {
    let base = w.home.clone();
    let roots = StorageRoots::resolve(&|name| match name {
        "XDG_DATA_HOME" => Some(base.join("data").display().to_string()),
        "XDG_CONFIG_HOME" => Some(base.join("config").display().to_string()),
        "XDG_STATE_HOME" => Some(base.join("state").display().to_string()),
        "XDG_CACHE_HOME" => Some(base.join("cache").display().to_string()),
        _ => None,
    })
    .unwrap();
    roots.create_all().unwrap();
    roots
}

fn runs(w: &World) -> RunStore {
    RunStore::new(&w.home.join("state/orq"))
}

fn rev(dir: &Path, rev: &str) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--verify", "--quiet", rev])
        .output()
        .unwrap();
    text(&out.stdout).trim().to_string()
}

#[test]
fn a_run_delivered_by_a_local_merge_resolves_its_review_as_merged() {
    let w = world("merged");
    let repo = w.repo.root().to_str().unwrap().to_string();
    let out = orq(
        &w,
        &[
            "run",
            "--repo",
            &repo,
            "--feature",
            "COM-01",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
            "--delivery",
            "merge-local",
        ],
    );
    assert!(
        text(&out.stdout).contains("state: merged"),
        "{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let id = runs(&w).run_ids().unwrap().remove(0);
    let head = rev(w.repo.root(), "refs/heads/main");

    let store = Store::open(&roots(&w).database()).unwrap();
    let lifecycles = store.lifecycles_for_run(&id).unwrap();
    let merged = lifecycles
        .iter()
        .find(|l| l.reported_head_sha == head)
        .unwrap_or_else(|| panic!("the delivered head's review is resolved: {lifecycles:?}"));
    assert_eq!(
        (
            merged.provider.as_str(),
            merged.state.as_str(),
            merged.review_id.as_str()
        ),
        ("local", "merged", head.as_str())
    );
}

/// What the removed `orq review resolve|dismiss|reopen|refresh` say instead of doing anything.
const DONE_FROM_THE_WEB: &str = "this is done from the web's Reviews page now (resolve, dismiss and reopen need remote actions on); `orq serve` refreshes reviews itself";

/// A project's run `run-1` reported at OLD and then at HEAD, with its run record in the run store.
fn reported(tag: &str) -> World {
    let w = world(tag);
    let id = orq_git::project_id(&orq_git::resolve_project(w.repo.root()).unwrap());
    let store = Store::open(&roots(&w).database()).unwrap();
    for (run, head) in [("run-1", OLD), ("run-1", HEAD), ("run-2", HEAD)] {
        store
            .save_review(
                &roots(&w).data,
                run,
                &id,
                "COM-01",
                head,
                br#"{"status":"current","risks":[]}"#,
            )
            .unwrap();
    }
    for run in ["run-1", "run-2"] {
        runs(&w)
            .create(&RunRecord {
                delivery: Default::default(),
                run_id: run.into(),
                project_id: id.clone(),
                feature_id: format!("feat-{run}"),
                remote: String::new(),
                provider: String::new(),
                target_branch: "main".into(),
                base_sha: "c".repeat(40),
                branch: format!("orq/{run}"),
                worktree: w.home.join(run),
                repository: String::new(),
                profiles: Default::default(),
            })
            .unwrap();
    }
    w
}

#[test]
fn the_removed_review_commands_point_to_the_web_and_change_nothing() {
    let w = reported("removed");
    let events_before = runs(&w).events("run-1").unwrap().len();
    for args in [
        &["review", "resolve", "run-1", "--head", HEAD][..],
        &["review", "resolve", "run-1"][..],
        &["review", "dismiss", "run-1"][..],
        &["review", "reopen", "run-1"][..],
        &["review", "refresh", "run-1"][..],
        &["review", "refresh"][..],
        &["review", "dismiss", "run-9"][..],
    ] {
        let out = orq(&w, args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?}: {}",
            text(&out.stderr)
        );
        assert!(out.stdout.is_empty(), "{args:?}: {}", text(&out.stdout));
        assert_eq!(
            text(&out.stderr).trim_end(),
            format!("orq: {DONE_FROM_THE_WEB}"),
            "{args:?}"
        );
    }
    assert!(
        Store::open(&roots(&w).database())
            .unwrap()
            .lifecycles_for_run("run-1")
            .unwrap()
            .is_empty(),
        "the review index is unchanged"
    );
    assert_eq!(
        runs(&w).events("run-1").unwrap().len(),
        events_before,
        "the run's events are unchanged"
    );
}

#[test]
fn the_usage_keeps_build_and_show_and_drops_the_removed_commands() {
    let w = world("usage");
    let usage = text(&orq(&w, &["review"]).stderr);
    for kept in ["orq review build", "orq review show"] {
        assert!(usage.contains(kept), "{kept}: {usage}");
    }
    for gone in [
        "orq review refresh",
        "orq review resolve",
        "orq review backfill",
    ] {
        assert!(!usage.contains(gone), "{gone}: {usage}");
    }
}
