//! A run whose rebase stops on a conflict lets a session of its implementer resolve it, before the
//! gate and at a local merge, instead of stopping blocked for a person.

use std::path::PathBuf;
use std::process::{Command, Output};

use orq_test_support::{git, write_executable, write_ledger, FakeAgent, LedgerEntry};

use crate::support::{committing_agent, path_with, printed, stderr, text, World};

struct Project {
    world: World,
    agent: FakeAgent,
}

impl std::ops::Deref for Project {
    type Target = World;

    fn deref(&self) -> &World {
        &self.world
    }
}

/// The words the conflict-fix session's task starts with; the fake harness knows it by them.
const FIX_TASK: &str = "The rebase of this run's branch onto";

/// Resolves the conflict on feature.txt and finishes the rebase.
const RESOLVE: &str = "printf 'merged\\n' > feature.txt && git add feature.txt && GIT_EDITOR=true git rebase --continue";

fn world(tag: &str) -> Project {
    let world = World::new("orq-rebase-session", tag);
    write_ledger(world.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    world.run_settings("gate = [\"true\"]\n");
    std::fs::create_dir_all(world.base.join("bin")).unwrap();
    Project {
        world,
        agent: committing_agent(),
    }
}

/// The fake harness: the implement session commits feature.txt after `on_implement` ran; a
/// conflict-fix session runs `on_fix` (sh) in the worktree and leaves its task in `fix-task.txt`.
fn harness(w: &Project, on_implement: &str, on_fix: &str) {
    let task = w.base.join("fix-task.txt");
    write_executable(
        &w.base.join("bin/claude"),
        &format!(
            "#!/bin/sh\ncase \"$*\" in\n*'local gate failed'*) exit 0;;\n*\"{FIX_TASK}\"*) printf '%s' \"$*\" > '{task}'; {on_fix}; exit 0;;\nesac\n{on_implement}\nexec '{agent}' \"$@\"\n",
            task = task.display(),
            agent = w.agent.path().display(),
        ),
    );
}

/// Shell that, once, pushes a commit giving feature.txt other contents to the remote's main.
fn remote_main_takes_feature(w: &World) -> String {
    let done = w.base.join("moved");
    let clone = w.base.join("other");
    format!(
        "[ -f '{done}' ] || {{ touch '{done}'; git clone -q -b main '{remote}' '{clone}' && printf 'theirs\\n' > '{clone}/feature.txt' && git -C '{clone}' add feature.txt && git -C '{clone}' -c user.name=Someone -c user.email=someone@example.invalid commit -q -m 'other: feature.txt' && git -C '{clone}' push -q origin HEAD:main; }}",
        done = done.display(),
        remote = w.remote.display(),
        clone = clone.display(),
    )
}

/// Shell that, once, commits feature.txt with other contents on the repository's local main, as
/// another run's local merge does while this one works.
fn local_main_takes_feature(w: &World) -> String {
    let done = w.base.join("moved");
    let root = w.repo.root().display().to_string();
    format!(
        "[ -f '{done}' ] || {{ touch '{done}'; printf 'theirs\\n' > '{root}/feature.txt' && git -C '{root}' add feature.txt && git -C '{root}' -c user.name=Someone -c user.email=someone@example.invalid commit -q -m 'other: feature.txt'; }}",
        done = done.display(),
    )
}

/// `orq run` of COM-01 with `how` it is delivered.
fn run(w: &World, how: &[&str]) -> Output {
    w.run_feature(&path_with(&[w.base.join("bin")]), "COM-01")
        .arg("--no-ci-check")
        .args(how)
        .output()
        .unwrap()
}

/// The events of the only run.
fn events(w: &World) -> Vec<orq_orchestrator::Event> {
    w.store().events(&w.only_run()).unwrap()
}

#[test]
fn a_conflict_before_the_gate_is_resolved_by_a_session_and_the_run_goes_on_to_the_gate_and_merges()
{
    let w = world("before-gate");
    harness(&w, &local_main_takes_feature(&w), RESOLVE);

    let out = run(&w, &["--delivery", "merge-local"]);

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    assert!(
        text(&out.stdout).contains("state: merged"),
        "{}",
        text(&out.stdout)
    );
    let events = events(&w);
    let conflict = events
        .iter()
        .find(|e| e.kind == "rebase.conflict")
        .expect("a rebase.conflict event");
    assert_eq!(conflict.payload["where"], "before_gate");
    assert_eq!(
        conflict.payload["files"],
        serde_json::json!(["feature.txt"])
    );
    let local_main = git(w.repo.root(), &["rev-parse", ":/other: feature.txt"]);
    assert_eq!(
        conflict.payload["onto"],
        local_main.trim(),
        "the conflict is with the local main, found before the gate"
    );
    let at = |pred: &dyn Fn(&orq_orchestrator::Event) -> bool| {
        events.iter().position(|e| pred(e)).unwrap_or(usize::MAX)
    };
    let conflict_at = at(&|e| e.kind == "rebase.conflict");
    let fix_at = at(&|e| e.kind == "stage.started" && e.stage.as_deref() == Some("rebase_fix"));
    let resolved_at =
        at(&|e| e.kind == "rebase.completed" && e.payload["resolved_by"] == "session");
    let gate_at = at(&|e| e.kind == "stage.started" && e.stage.as_deref() == Some("verify"));
    assert!(
        conflict_at < fix_at && fix_at < resolved_at && resolved_at < gate_at,
        "{:?}",
        events
            .iter()
            .map(|e| (&e.kind, &e.stage))
            .collect::<Vec<_>>()
    );
    let merged = git(w.repo.root(), &["show", "refs/heads/main:feature.txt"]);
    assert_eq!(merged.trim(), "merged", "main has the resolved work");
    assert_eq!(
        git(w.repo.root(), &["rev-parse", "refs/heads/main~1"]),
        local_main,
        "the run's work sits on the moved base"
    );
}

/// Makes the gate, once, commit feature.txt with other contents on the repository's main, so the
/// merge finds main moved and the rebase onto it conflicts; every gate run is counted in `gates`.
fn gate_moves_local_main(w: &World) -> PathBuf {
    let gates = w.base.join("gates");
    let done = w.base.join("local-moved");
    let root = w.repo.root().display().to_string();
    let script = format!(
        "echo run >> '{gates}'; [ -f '{done}' ] && exit 0; touch '{done}'; printf 'theirs\\n' > '{root}/feature.txt' && git -C '{root}' add feature.txt && git -C '{root}' -c user.name=Someone -c user.email=someone@example.invalid commit -q -m 'local: feature.txt'",
        gates = gates.display(),
        done = done.display(),
    );
    w.run_settings(&format!(
        "gate = [\"sh\", \"-c\", {}]\n",
        serde_json::to_string(&script).unwrap()
    ));
    gates
}

#[test]
fn a_conflict_at_the_merge_is_resolved_by_a_session_and_the_gate_runs_again_before_main_is_fast_forwarded(
) {
    let w = world("at-merge");
    harness(&w, "", RESOLVE);
    let gates = gate_moves_local_main(&w);

    let out = run(&w, &["--delivery", "merge-local"]);

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    assert!(
        text(&out.stdout).contains("state: merged"),
        "{}",
        text(&out.stdout)
    );
    let events = events(&w);
    let conflict = events
        .iter()
        .find(|e| e.kind == "rebase.conflict")
        .expect("a rebase.conflict event");
    assert_eq!(conflict.payload["where"], "at_merge");
    assert!(events
        .iter()
        .any(|e| e.kind == "rebase.completed" && e.payload["resolved_by"] == "session"));
    assert_eq!(
        std::fs::read_to_string(&gates).unwrap().lines().count(),
        2,
        "the gate checks the resolved branch again"
    );
    let merged = git(w.repo.root(), &["show", "refs/heads/main:feature.txt"]);
    assert_eq!(merged.trim(), "merged");
    assert_eq!(
        git(
            w.repo.root(),
            &["log", "-1", "--format=%s", "refs/heads/main~1"]
        )
        .trim(),
        "local: feature.txt",
        "the run's work sits on the moved main"
    );
}

#[test]
fn a_session_that_aborts_the_rebase_leaves_the_run_blocked_before_the_gate_with_the_task_it_was_given(
) {
    let w = world("aborted");
    harness(&w, &local_main_takes_feature(&w), "git rebase --abort");
    w.run_settings("gate = [\"true\"]\n[rebase]\ngenerated = [\"web/app.js\"]\nrebuild = [\"node\", \"build.mjs\"]\n");

    let out = run(&w, &["--delivery", "merge-local"]);

    assert_eq!(out.status.code(), Some(30), "blocked: {}", printed(&out));
    assert!(
        stderr(&out).contains("ended the rebase onto main without completing it"),
        "{}",
        stderr(&out)
    );
    let events = events(&w);
    assert!(
        !events
            .iter()
            .any(|e| e.kind == "stage.started" && e.stage.as_deref() == Some("verify")),
        "no gate on an unresolved branch"
    );
    let task =
        std::fs::read_to_string(w.base.join("fix-task.txt")).expect("the session was started");
    assert!(task.contains("feature.txt"), "{task}");
    assert!(task.contains("other: feature.txt"), "main's commit: {task}");
    assert!(
        task.contains("feat: add the feature"),
        "the run's commit: {task}"
    );
    assert!(
        task.contains("`web/app.js`") && task.contains("`node build.mjs`"),
        "the [rebase] settings: {task}"
    );
}

#[test]
fn a_run_with_rebasing_off_never_starts_a_conflict_session() {
    let w = world("rebase-off");
    harness(&w, &local_main_takes_feature(&w), RESOLVE);

    let out = run(&w, &["--delivery", "merge-local", "--no-rebase"]);

    assert!(!w.base.join("fix-task.txt").exists(), "{}", printed(&out));
    assert!(!events(&w).iter().any(|e| e.kind == "rebase.conflict"));
}

#[test]
fn a_published_branch_whose_rebase_conflicts_is_blocked_without_a_session_editing_the_checkout() {
    let w = world("publish");
    harness(&w, "", RESOLVE);
    let root = w.repo.root();
    git(root, &["checkout", "-q", "-b", "topic"]);
    std::fs::write(root.join("feature.txt"), "mine\n").unwrap();
    git(root, &["add", "feature.txt"]);
    git(
        root,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-q",
            "-m",
            "topic: feature.txt",
        ],
    );
    let script = remote_main_takes_feature(&w);
    assert!(Command::new("sh")
        .arg("-c")
        .arg(&script)
        .status()
        .unwrap()
        .success());

    let out = run(&w, &["--publish"]);

    assert_eq!(out.status.code(), Some(30), "blocked: {}", printed(&out));
    assert!(
        stderr(&out).contains("stopped on a conflict"),
        "{}",
        stderr(&out)
    );
    assert!(
        !w.base.join("fix-task.txt").exists(),
        "no conflict-fix session on the user's checkout"
    );
    assert!(!events(&w)
        .iter()
        .any(|e| e.stage.as_deref() == Some("rebase_fix")));
    assert_eq!(
        std::fs::read_to_string(root.join("feature.txt"))
            .unwrap_or_default()
            .contains("merged"),
        false,
        "no agent edit"
    );
}
