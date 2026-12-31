//! orq-test-support's integration tests, as modules of one test binary: every file under `tests/`
//! used to be its own binary, and sccache cannot cache a compile that links one, so one binary
//! instead of 18 is what keeps the build short and `target/` small (docs/test-speed.md, section 5).
//! The guard tests CLAUDE.md names live here too.
//!
//! Three files stay their own binaries, because they set an environment variable in their own
//! process and, under `cargo test`, would race with the tests of this binary running as threads
//! beside them:
//! - `tests/fake_agent_paths.rs` sets TMPDIR;
//! - `tests/fixture_isolation.rs` sets GIT_CONFIG_GLOBAL;
//! - `tests/private_temp_dirs.rs` sets TMPDIR.

mod acp_agent;
mod claude_md_rules;
mod fake_agent;
mod fake_agent_makes_commits;
mod fake_provider;
mod fixture_git_repo;
mod gate_script;
mod ledger_fixture;
mod nextest_retries;
mod nextest_scratch_on_tmpfs;
mod no_shared_temp_dirs;
mod one_test_binary_per_crate;
mod own_process_env;
mod process_temp_dir;
mod sandboxed_orq;
mod temp_dir;
mod test_speed_script;
mod web_source;
mod write_executable;
