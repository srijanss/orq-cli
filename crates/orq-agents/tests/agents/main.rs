//! orq-agents' integration tests, as modules of one test binary: every file under `tests/` used to
//! be its own binary, and sccache cannot cache a compile that links one, so one binary instead of
//! 23 is what keeps the build short and `target/` small (docs/test-speed.md, section 5).
//!
//! No file stays its own binary: none sets an environment variable or installs a global allocator.
//! A test selector for one of these modules names the binary and the module path, for example
//! `--test agents changed_crates_prompt::`.

mod adapters;
mod changed_crates_prompt;
mod chore_prompt;
mod continuing_prompt;
mod declared_files_prompt;
mod design_in_session_prompt;
mod design_skills;
mod feature_spec_prompt;
mod finish_rules_prompt;
mod frontend_tests_prompt;
mod full_suite_prompt;
mod gate_fix_prompt;
mod gate_fix_rerun_rule;
mod handoff_argv;
mod implementer_contract;
mod quick_fix_pages_prompt;
mod quick_fix_prompt;
mod refactor_prompt;
mod release_level;
mod resumed_tdd_phase_prompt;
mod review_again_argv;
mod summary_argv;
mod unattended_prompt;
