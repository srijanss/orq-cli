use std::process::Output;

use orq_test_support::{git, write_ledger, LedgerEntry};

use crate::support::{agent_script, committing_agent, github, path_with, stderr, World};

fn world(tag: &str) -> World {
    let w = World::new("orq-prefix", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    w
}

fn run(w: &World) -> Output {
    let agent = committing_agent();
    let provider = github().build();
    let bin = w.base.join("bin");
    agent_script(&bin.join("claude"), "", &agent);
    w.run_feature(&path_with(&[bin, provider.bin_dir()]), "COM-01")
        .arg("--no-ci-check")
        .env_remove("ORQ_BRANCH_PREFIX")
        .output()
        .unwrap()
}

fn branches(w: &World) -> String {
    git(w.repo.root(), &["branch", "--format=%(refname:short)"])
}

#[test]
fn a_run_branch_takes_the_configured_prefix_or_the_default_one() {
    for (tag, setting, branch) in [
        ("setting", "branch_prefix = \"feat/\"\n", "feat/COM-01"),
        ("default", "", "fix--COM-01"),
        ("empty", "branch_prefix = \"\"\n", "COM-01"),
    ] {
        let w = world(tag);
        w.run_settings(&format!("gate = [\"true\"]\n{setting}"));

        let out = run(&w);

        assert_eq!(out.status.code(), Some(0), "{tag}: {}", stderr(&out));
        let list = branches(&w);
        assert!(list.lines().any(|b| b == branch), "{tag}: {list}");
        assert_eq!(list.contains("fix--"), tag == "default", "{tag}: {list}");
    }
}

#[test]
fn an_unusable_prefix_is_refused_before_anything_is_created() {
    let w = world("bad");
    w.run_settings("gate = [\"true\"]\nbranch_prefix = \"../x\"\n");

    let out = run(&w);

    assert_ne!(out.status.code(), Some(0));
    assert!(stderr(&out).contains("branch_prefix"), "{}", stderr(&out));
    assert_eq!(
        branches(&w).lines().count(),
        1,
        "only main exists: {}",
        branches(&w)
    );
}
