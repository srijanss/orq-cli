//! The `[env]` table of `.orq/run.toml`: variables a project gives its runs.

use std::fs;

use orq_orchestrator::load_run_settings;
use orq_test_support::GitFixture;

fn repo_with(run_toml: &str) -> GitFixture {
    let repo = GitFixture::new();
    fs::create_dir_all(repo.root().join(".orq")).unwrap();
    fs::write(repo.root().join(".orq/run.toml"), run_toml).unwrap();
    repo
}

fn settings_error(run_toml: &str) -> String {
    let repo = repo_with(run_toml);
    match load_run_settings(repo.root(), &|_| None) {
        Ok(settings) => panic!("accepted: {:?}", settings.env),
        Err(err) => err.to_string(),
    }
}

#[test]
fn an_env_table_is_read_as_names_and_values() {
    let repo = repo_with("[env]\nCARGO_INCREMENTAL = \"0\"\nRUSTFLAGS = \"-C debuginfo=0\"\n");

    let settings = load_run_settings(repo.root(), &|_| None).unwrap();

    assert_eq!(
        settings.env,
        vec![
            ("CARGO_INCREMENTAL".to_string(), "0".to_string()),
            ("RUSTFLAGS".to_string(), "-C debuginfo=0".to_string()),
        ]
    );
}

#[test]
fn orqs_own_variables_a_non_string_value_and_a_bad_name_are_each_refused_naming_the_key() {
    for (toml, key) in [
        ("[env]\nPATH = \"/bin\"\n", "PATH"),
        ("[env]\nHOME = \"/tmp\"\n", "HOME"),
        ("[env]\nTERM = \"dumb\"\n", "TERM"),
        ("[env]\nGATE_BASE = \"abc\"\n", "GATE_BASE"),
        ("[env]\nORQ_X = \"1\"\n", "ORQ_X"),
        ("[env]\nCARGO_INCREMENTAL = 0\n", "CARGO_INCREMENTAL"),
        ("[env]\n\"A=B\" = \"1\"\n", "A=B"),
        (
            "[env]\nCARGO_INCREMENTAL = \"0\\u0000\"\n",
            "CARGO_INCREMENTAL",
        ),
    ] {
        let error = settings_error(toml);
        assert!(error.contains(key), "{toml:?} names {key}: {error}");
    }
}
