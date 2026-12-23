//! MVP3 acceptance: two repositories share one state directory, each starts a detached run of the
//! same feature at the same time, and each sees only its own run. The launchers have exited by then
//! (as when a popup closes), and both runs still finish.

use orq_test_support::{git, write_ledger, LedgerEntry, TempDir};

use crate::support::{
    agent_script, committing_agent, github, orq_in, path_with, printed, stderr, text, wait_until,
    World,
};

/// A project with a remote of its own. Its runs do not use the world's own folders for orq.
fn project(tag: &str) -> World {
    // Both repositories sit in a directory called `repo`: same name, different projects.
    let w = World::new("orq-mvp3-project", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    w
}

#[test]
fn two_projects_run_the_same_feature_at_once_and_each_sees_only_its_own_run() {
    let base = TempDir::new("orq-mvp3");
    std::fs::create_dir_all(base.join("config/orq")).unwrap();
    std::fs::create_dir(base.join("state")).unwrap();
    // Nobody else can have planted anything here: the scripts below are run.
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&base).unwrap().permissions())
            & 0o777,
        0o700
    );

    let agent = committing_agent();
    let provider = github().build();
    // Each agent reports in and then waits for the test to release it (giving up after a minute),
    // so the runs can only finish once both are known to be running at the same time.
    let (ready, release) = (base.join("ready"), base.join("release"));
    std::fs::create_dir(&ready).unwrap();
    let first = format!(
        "if [ \"$1\" = -p ] && [ \"$2\" != --model ]; then printf 'Add the feature\\n\\nThe feature.\\n'; exit 0; fi\ntouch '{}'/$$\nn=0; while [ ! -e '{}' ] && [ $n -lt 600 ]; do n=$((n+1)); sleep 0.1; done",
        ready.display(),
        release.display()
    );
    agent_script(&base.join("bin/claude"), &first, &agent);
    let path = path_with(&[base.join("bin"), provider.bin_dir()]);

    let projects = [project("one"), project("two")];
    let launch = |p: &World| {
        let output = orq_in(&base)
            .args(["run", "--repo"])
            .arg(p.repo.root())
            .args([
                "--feature",
                "COM-01",
                "--remote",
                "origin",
                "--target",
                "main",
                "--no-ci-check",
                "--detach",
            ])
            .env("ORQ_FORGE", "gh")
            .env("GIT_SSH_COMMAND", &p.ssh)
            .env("PATH", &path)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{}", printed(&output));
        let stdout = text(&output.stdout);
        stdout
            .lines()
            .find_map(|l| l.strip_prefix("run: "))
            .expect(&stdout)
            .to_string()
    };
    let first = launch(&projects[0]);
    let second = launch(&projects[1]);
    assert_ne!(first, second);

    // Each project lists exactly its own run.
    let listed = |p: &World| -> Vec<String> {
        let output = orq_in(&base)
            .args(["runs", "--repo"])
            .arg(p.repo.root())
            .arg("--json")
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", stderr(&output));
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        value["runs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["run_id"].as_str().unwrap().to_string())
            .collect()
    };
    // Both agents are up at once, held at the barrier, and both launchers have already exited: the
    // runs overlap and carry on without the launchers.
    wait_until("both agents to be running", || {
        std::fs::read_dir(&ready).unwrap().count() == 2
    });
    for (p, run_id) in [(&projects[0], &first), (&projects[1], &second)] {
        wait_until("the run to be listed", || !listed(p).is_empty());
        assert_eq!(listed(p), vec![run_id.clone()]);
    }
    std::fs::write(&release, "").unwrap();

    // Both finish on their own, though both launchers have exited.
    let store = orq_orchestrator::RunStore::new(&base.join("state/orq"));
    for run_id in [&first, &second] {
        wait_until("a detached run to complete", || {
            store
                .events(run_id)
                .map(|e| e.iter().any(|e| e.kind == "worktree.removed"))
                .unwrap_or(false)
        });
        let kinds: Vec<String> = store
            .events(run_id)
            .unwrap()
            .into_iter()
            .map(|e| e.kind)
            .collect();
        assert!(
            kinds.contains(&"review.created".to_string()),
            "{run_id}: {kinds:?}"
        );
    }
    for p in &projects {
        assert!(
            git(&p.remote, &["branch", "--list"]).contains("fix--COM-01"),
            "the run branch was pushed to its own remote"
        );
    }
}
