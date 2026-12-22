use std::path::{Path, PathBuf};
use std::process::Output;

use orq_test_support::{write_ledger, LedgerEntry};

use crate::support::{agent_script, committing_agent, github, path_with, printed, stderr, World};

fn world(tag: &str) -> World {
    let w = World::new("orq-model", tag);
    write_ledger(w.repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    w
}

/// A `claude` that files each session under `with` (it was given the model) or `without`, then behaves as `agent`.
fn run(w: &World, extra: &[&str], model: &str) -> (Output, PathBuf, PathBuf) {
    run_with_fix(w, extra, model, "exit 0")
}

/// As `run`, but a session asked to repair a red gate runs `fix` in the worktree instead of the agent.
fn run_with_fix(w: &World, extra: &[&str], model: &str, fix: &str) -> (Output, PathBuf, PathBuf) {
    let agent = committing_agent();
    let provider = github().build();
    let (with, without) = (w.base.join("with"), w.base.join("without"));
    let bin = w.base.join("bin");
    let first = format!(
        "case \"$*\" in *'--model {model}'*) echo x >> '{}';; *) echo x >> '{}';; esac\ncase \"$*\" in *'local gate failed'*) {fix};; esac",
        with.display(),
        without.display()
    );
    agent_script(&bin.join("claude"), &first, &agent);
    let out = w
        .run_feature(&path_with(&[bin, provider.bin_dir()]), "COM-01")
        .arg("--no-ci-check")
        .args(extra)
        .env_remove("ORQ_MODEL")
        .output()
        .unwrap();
    (out, with, without)
}

fn sessions(file: &Path) -> usize {
    std::fs::read_to_string(file)
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

#[test]
fn the_model_flag_is_used_for_the_implement_session_and_the_review_draft() {
    let w = world("flag");
    w.run_settings("gate = [\"true\"]\n");

    let (out, with, without) = run(&w, &["--model", "custom-x"], "custom-x");

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    assert_eq!(
        sessions(&with),
        2,
        "the implement session and the draft were given the model"
    );
    assert_eq!(sessions(&without), 0, "no session ran on another model");
}

#[test]
fn the_model_setting_applies_and_the_flag_wins_over_it() {
    let w = world("setting");
    w.run_settings("gate = [\"true\"]\nmodel = \"from-file\"\n");
    let (out, with, without) = run(&w, &[], "from-file");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        (sessions(&with), sessions(&without)),
        (2, 0),
        "the setting was used"
    );

    let w = world("flag-wins");
    w.run_settings("gate = [\"true\"]\nmodel = \"from-file\"\n");
    let (out, with, without) = run(&w, &["--model", "from-flag"], "from-flag");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        (sessions(&with), sessions(&without)),
        (2, 0),
        "the flag was used"
    );
}

#[test]
fn a_model_that_could_be_an_option_is_refused_before_anything_starts() {
    let w = world("bad");
    w.run_settings("gate = [\"true\"]\n");

    let (out, with, without) = run(&w, &["--model", "--dangerous"], "--dangerous");

    assert_ne!(out.status.code(), Some(0));
    assert!(stderr(&out).contains("--model"), "{}", stderr(&out));
    assert_eq!(
        (sessions(&with), sessions(&without)),
        (0, 0),
        "no session was started"
    );
}

#[test]
fn the_repair_session_for_a_red_gate_runs_on_the_run_model_and_the_flag_wins() {
    let w = world("fix");
    w.run_settings("gate = [\"test\", \"-f\", \"fixed\"]\nmodel = \"from-file\"\n");
    let repair = "touch fixed; git add fixed; git -c user.name=t -c user.email=t@example.com commit -q -m 'fix: repair the gate'; exit 0";

    let (out, with, without) = run_with_fix(&w, &["--model", "from-flag"], "from-flag", repair);

    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    assert_eq!(
        sessions(&with),
        3,
        "the implement session, the repair session and the draft"
    );
    assert_eq!(sessions(&without), 0, "no session ran on another model");
}

#[test]
fn the_repair_sessions_use_the_model_setting_and_a_gate_they_cannot_fix_fails_the_run() {
    let w = world("fix-red");
    w.run_settings("gate = [\"false\"]\nmodel = \"from-file\"\n");

    let (out, with, without) = run_with_fix(&w, &[], "from-file", "exit 0");

    assert_eq!(out.status.code(), Some(31), "{}", stderr(&out));
    assert!(
        sessions(&with) >= 2,
        "the implement session and at least one repair session were given the model"
    );
    assert_eq!(sessions(&without), 0, "no session ran on another model");
}
