//! orq-git's integration tests, as modules of one test binary: every file under `tests/` used to be
//! its own binary, and sccache cannot cache a compile that links one, so one binary instead of 17
//! is what keeps the build short and `target/` small (docs/test-speed.md, section 5).
//!
//! Six files stay their own binaries, because they change their own process and, under `cargo
//! test`, would race with the tests of this binary running as threads beside them:
//! - `tests/fetch_times_out.rs` sets and removes GIT_SSH_COMMAND, GIT_SSH, GIT_CONFIG_GLOBAL,
//!   GIT_CONFIG_NOSYSTEM, PATH and the fetch timeout variable in its own process;
//! - `tests/pull_target.rs` puts a fake git first on PATH in its own process;
//! - `tests/resolve_git_unavailable.rs` sets PATH in its own process to hide git;
//! - `tests/resolve_inherited_env.rs` sets GIT_DIR, GIT_WORK_TREE and GIT_COMMON_DIR in its own process;
//! - `tests/resolve_not_a_repo.rs` sets GIT_CEILING_DIRECTORIES in its own process;
//! - `tests/run_worktree.rs` changes the working directory of its own process.

mod diff_evidence;
mod project_id;
mod provider_detection;
mod redact_urls;
mod resolve_bare_names;
mod resolve_linked_worktree;
mod resolve_metadata_errors;
mod resolve_repo_root;
mod resolve_unusual_paths;
mod target_ahead;
mod target_fetch;
