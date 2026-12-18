//! A run sent back from its delivery review: the owner picks some of its findings (and may add a
//! note), and the run is resumed with them as its session's task, as a quick fix is sent back. The
//! session fixes them on the run's branch, the gate runs, and the delivery review runs again on the
//! new diff: a merge-local run lands when that review lets it, and a review delivery pushes its
//! branch, which updates its MR.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use orq_orchestrator::RunStore;
use orq_test_support::{write_ledger, FakeAgent, FakeProvider, GitFixture, LedgerEntry};
use serde_json::{json, Value};

const PR_URL: &str = "https://github.example/o/r/pull/7";

struct World {
    repo: GitFixture,
    remote: PathBuf,
    home: PathBuf,
    bin: PathBuf,
    ssh: PathBuf,
    path: std::ffi::OsString,
    _provider: FakeProvider,
    _agent: FakeAgent,
}

fn git(dir: &Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn executable(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

fn quote(path: &Path) -> String {
    path.display().to_string().replace('\'', "'\\''")
}

/// A project with one pending feature, a gate that passes, a remote and a forge. Its `claude` runs
/// the first session as a fake agent that adds feature.txt; a session sent back from the delivery
/// review keeps its arguments as `seen/fix-<n>` and commits fix-<n>.txt.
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
    std::fs::create_dir_all(repo.root().join(".orq")).unwrap();
    std::fs::write(repo.root().join(".orq/run.toml"), "gate = [\"true\"]\n").unwrap();
    let home = orq_test_support::process_temp_dir().join(format!(
        "orq-delivery-send-back-{}-{tag}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("config/orq")).unwrap();
    std::fs::create_dir_all(home.join("seen")).unwrap();
    let ssh = home.join("ssh");
    executable(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    );
    let provider = FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .reply(&["pr", "create"], &format!("{PR_URL}\n"))
        .reply(
            &["pr", "view"],
            &format!("{{\"number\":7,\"url\":\"{PR_URL}\"}}\n"),
        )
        .build();
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    executable(
        &bin.join("claude"),
        &format!(
            "#!/bin/sh\n\
             case \"$*\" in *'local gate failed'*) exit 0;; esac\n\
             case \"$*\" in *'sent this run back from its delivery review'*) ;; *) exec '{agent}' \"$@\";; esac\n\
             n=$(ls '{seen}' | grep -c '^fix-')\n\
             n=$((n + 1))\n\
             printf '%s\\n' \"$@\" > '{seen}'/fix-$n\n\
             echo $n > fix-$n.txt\n\
             export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1\n\
             git add fix-$n.txt\n\
             git -c user.name=t -c user.email=t@t -c core.hooksPath=/dev/null -c commit.gpgsign=false commit -q -m \"fix: delivery review findings $n\"\n",
            agent = quote(agent.path()),
            seen = quote(&home.join("seen")),
        ),
    );
    let mut dirs = vec![bin.clone(), provider.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(dirs).unwrap();
    World {
        repo,
        remote,
        home,
        bin,
        ssh,
        path,
        _provider: provider,
        _agent: agent,
    }
}

/// The project's reviewer (pi) records the head it was started on, then gives `answer`.
fn reviewer_answers(w: &World, answer: &str) {
    std::fs::write(w.bin.join("answer.json"), format!("{answer}\n")).unwrap();
    executable(
        &w.bin.join("pi"),
        &format!(
            "#!/bin/sh\ngit rev-parse HEAD >> '{dir}/heads'\ncat '{dir}/answer.json'\n",
            dir = w.bin.display()
        ),
    );
}

const AREAS: [&str; 13] = [
    "specification_compliance",
    "architecture",
    "functional_correctness",
    "security",
    "testing",
    "regression",
    "maintainability",
    "complexity",
    "performance",
    "dependencies",
    "reliability",
    "deployment",
    "mr_hygiene",
];

fn answer(verdict: &str, findings: Value) -> String {
    let areas: Vec<Value> = AREAS
        .iter()
        .map(|area| {
            let flagged = findings
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["area"] == *area);
            json!({
                "area": area,
                "verdict": if flagged { "findings" } else { "ok" },
                "checked": format!("{area}: read feature.txt"),
            })
        })
        .collect();
    json!({
        "areas": areas,
        "findings": findings,
        "where_to_look": [{"file": "feature.txt", "line": 1, "why": "the run's only change"}],
        "verdict": verdict,
    })
    .to_string()
}

/// Two findings: a critical one that holds the run, and a medium one.
fn two_findings() -> Value {
    json!([
        {
            "area": "functional_correctness",
            "severity": "critical",
            "file": "feature.txt",
            "line": 1,
            "problem": "the feature deletes every order on save",
            "failure_scenario": "a shopper saves a cart and all orders are gone",
            "check": "saving keeps the orders",
        },
        {
            "area": "maintainability",
            "severity": "medium",
            "file": "feature.txt",
            "line": 1,
            "problem": "the file names no owner",
            "failure_scenario": "a reader cannot tell who wrote it",
            "check": "add the owner to feature.txt",
        }
    ])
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
        .env_remove("HERDR_ACTIVE_PANE_CWD")
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn said(out: &Output) -> String {
    format!("{}\n{}", text(&out.stdout), text(&out.stderr))
}

fn run(w: &World, delivery: &str) -> Output {
    let repo = w.repo.root().to_str().unwrap().to_string();
    orq(
        w,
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
            delivery,
        ],
    )
}

/// What the run page's send back does: record the chosen findings with the run, then resume it with
/// the task they make.
fn send_back(w: &World, run_id: &str, chosen: &[usize], note: &str) -> Output {
    let task = orq_orchestrator::send_back_delivery_review(&store(w), run_id, chosen, note)
        .unwrap_or_else(|why| panic!("the send back is refused: {why}"));
    let repo = w.repo.root().to_str().unwrap().to_string();
    orq(
        w,
        &[
            "run",
            "resume",
            run_id,
            "--yes",
            "--repo",
            &repo,
            "--no-ci-check",
            "--answer",
            &task,
        ],
    )
}

fn store(w: &World) -> RunStore {
    RunStore::new(&w.home.join("state/orq"))
}

fn run_ids(w: &World) -> Vec<String> {
    store(w).run_ids().unwrap()
}

/// The run that carried `from` on.
fn resumed_run(w: &World, from: &str) -> String {
    let others: Vec<String> = run_ids(w).into_iter().filter(|run| run != from).collect();
    assert_eq!(others.len(), 1, "one run carried {from} on: {others:?}");
    others[0].clone()
}

/// The run's events, each `stage:kind`.
fn events(w: &World, run_id: &str) -> Vec<String> {
    store(w)
        .events(run_id)
        .unwrap()
        .iter()
        .map(|e| format!("{}:{}", e.stage.as_deref().unwrap_or(""), e.kind))
        .collect()
}

fn position(events: &[String], wanted: &str) -> usize {
    events
        .iter()
        .position(|e| e == wanted)
        .unwrap_or_else(|| panic!("no {wanted} in {events:#?}"))
}

fn fix_session(w: &World, n: usize, out: &Output) -> String {
    std::fs::read_to_string(w.home.join(format!("seen/fix-{n}")))
        .unwrap_or_else(|_| panic!("no fix session {n} ran\n{}", said(out)))
}

#[test]
fn a_held_merge_local_run_sent_back_fixes_the_chosen_findings_then_lands_after_its_review_again() {
    let w = world("merge-local");
    reviewer_answers(&w, &answer("hold", two_findings()));
    let held = run(&w, "merge-local");
    assert!(
        said(&held).contains("held by delivery review"),
        "{}",
        said(&held)
    );
    let run_id = run_ids(&w)[0].clone();
    let main_before = git(w.repo.root(), &["rev-parse", "main"]);
    reviewer_answers(&w, &answer("ready", json!([])));

    let out = send_back(&w, &run_id, &[0], "keep the orders table as it is");

    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    let task = fix_session(&w, 1, &out);
    assert!(
        task.contains("the feature deletes every order on save")
            && task.contains("a shopper saves a cart and all orders are gone")
            && task.contains("saving keeps the orders"),
        "the session is given the chosen finding: {task}"
    );
    assert!(
        !task.contains("the file names no owner"),
        "and no finding that was not chosen: {task}"
    );
    assert!(task.contains("keep the orders table as it is"), "{task}");
    assert!(task.contains("add a test"), "{task}");
    let next = resumed_run(&w, &run_id);
    let kinds = events(&w, &next);
    assert!(
        position(&kinds, "implement_and_review:stage.completed")
            < position(&kinds, "verify:stage.completed")
            && position(&kinds, "verify:stage.completed")
                < position(&kinds, "delivery_review:stage.started"),
        "the session, then the gate, then the delivery review: {kinds:#?}"
    );
    let heads = std::fs::read_to_string(w.bin.join("heads")).unwrap();
    let heads: Vec<&str> = heads.lines().collect();
    assert_eq!(heads.len(), 2, "the delivery review ran again: {heads:?}");
    assert_ne!(heads[0], heads[1], "on the new diff");
    let main = git(w.repo.root(), &["rev-parse", "main"]);
    assert_ne!(main, main_before);
    assert_eq!(main, heads[1], "the reviewed fix landed");
    assert_eq!(
        git(w.repo.root(), &["log", "-1", "--format=%s", "main"]),
        "fix: delivery review findings 1"
    );
}

#[test]
fn a_review_delivery_sent_back_pushes_the_fix_to_its_mr_after_its_review_again() {
    let w = world("review");
    reviewer_answers(&w, &answer("check findings", two_findings()));
    let ready = run(&w, "review");
    assert_eq!(ready.status.code(), Some(0), "{}", said(&ready));
    let run_id = run_ids(&w)[0].clone();
    let branch = store(&w).load(&run_id).unwrap().branch;
    let pushed_before = git(&w.remote, &["rev-parse", &branch]);
    reviewer_answers(&w, &answer("ready", json!([])));

    let out = send_back(&w, &run_id, &[1], "");

    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    let task = fix_session(&w, 1, &out);
    assert!(task.contains("the file names no owner"), "{task}");
    assert!(!task.contains("the feature deletes every order"), "{task}");
    let heads = std::fs::read_to_string(w.bin.join("heads")).unwrap();
    let heads: Vec<&str> = heads.lines().collect();
    assert_eq!(heads.len(), 2, "the delivery review ran again: {heads:?}");
    let pushed = git(&w.remote, &["rev-parse", &branch]);
    assert_ne!(pushed, pushed_before, "the MR's branch is updated");
    assert_eq!(pushed, heads[1], "with the reviewed fix");
    assert_eq!(
        git(&w.remote, &["log", "-1", "--format=%s", &branch]),
        "fix: delivery review findings 1"
    );
    assert_eq!(
        git(&w.remote, &["rev-parse", "main"]),
        git(w.repo.root(), &["rev-parse", "main"]),
        "nothing lands on main"
    );
}
