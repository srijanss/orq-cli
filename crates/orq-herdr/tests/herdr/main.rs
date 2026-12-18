//! orq-herdr's integration tests, as modules of one test binary: every file under `tests/` used to
//! be its own binary, and sccache cannot cache a compile that links one, so one binary instead of
//! 5 is what keeps the build short and `target/` small (docs/test-speed.md, section 5).
//!
//! No file stays its own binary: none sets an environment variable or installs a global allocator.

mod command_pane;
mod focus_pane;
mod grid_pane;
mod launch_cwd;
mod run_pane;
