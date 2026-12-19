//! The `[design]` table an older orq read from `.orq/run.toml`, and its `ORQ_DESIGN_*` variables, are
//! ignored: a file that still has the table loads, whatever the table holds.

use std::fs;

use orq_orchestrator::load_run_settings;
use orq_test_support::GitFixture;

#[test]
fn a_design_table_and_the_design_variables_are_ignored() {
    let repo = GitFixture::new();
    fs::create_dir_all(repo.root().join(".orq")).unwrap();
    fs::write(
        repo.root().join(".orq/run.toml"),
        "base_branch = \"main\"\n\n[design]\nstart_command = [\"npm\", \"run\", \"dev\", \"{other}\"]\n\
         max_correction_rounds = 99\nreview = \"nobody\"\nunknown = true\n\n[design.viewports]\nwide = \"1x1\"\n",
    )
    .unwrap();
    fs::create_dir_all(repo.root().join(".git/orq")).unwrap();
    fs::write(
        repo.root().join(".git/orq/run.toml"),
        "design = \"not a table\"\n",
    )
    .unwrap();
    let env = |key: &str| {
        key.starts_with("ORQ_DESIGN_")
            .then(|| "not json".to_string())
    };

    let settings = load_run_settings(repo.root(), &env)
        .map_err(|e| e.to_string())
        .unwrap();

    assert_eq!(settings.base_branch.as_deref(), Some("main"));
}
