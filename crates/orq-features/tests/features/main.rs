//! orq-features' integration tests, as modules of one test binary: every file under `tests/` used to
//! be its own binary, and sccache cannot cache a compile that links one, so one binary instead of 87
//! is what keeps the build short and `target/` small (docs/test-speed.md, section 5).
//!
//! Two files stay their own binaries, because each changes process-wide state that, under `cargo
//! test`, the tests running beside it as threads of one process would share:
//! - `tests/ledger_location.rs` calls `std::env::set_var("TDD_FEATURES_PATH", ...)` in its own
//!   process, and the other ledger tests resolve their ledger path in the same process.
//! - `tests/settings_bare_relative_path.rs` calls `std::env::set_current_dir`, which moves every
//!   relative path of the tests beside it.

mod archive;
mod diagnostics_redaction;
mod diagnostics_redaction_structured;
mod feature_name_problem;
mod generation_accept_commits_atomically;
mod generation_agent_invocation;
mod generation_cancel_before_spawn;
mod generation_cancel_descendants;
mod generation_cancellation;
mod generation_candidate_chain_perf;
mod generation_candidate_dedup_perf;
mod generation_candidate_dependency_propagation;
mod generation_candidate_validation;
mod generation_capture_paths;
mod generation_descendant_timeout;
mod generation_diagnostics;
mod generation_output_bounds;
mod generation_output_extraction;
mod generation_process_group_cleanup;
mod generation_report_argv;
mod generation_report_file;
mod generation_section_focus;
mod harness_cli_compat;
mod harness_model_selection;
mod harness_read_only_profiles;
mod launch_default_profiles;
mod launch_request;
mod ledger_absent_snapshot;
mod ledger_append_existing_problems;
mod ledger_append_feature;
mod ledger_array_shape_guard;
mod ledger_atomic_write;
mod ledger_atomic_write_concurrent;
mod ledger_atomic_write_temp_safety;
mod ledger_await_delivery;
mod ledger_close_run_features;
mod ledger_conflict;
mod ledger_cycle_report;
mod ledger_duplicate_fields;
mod ledger_edit_boundaries;
mod ledger_edit_duplicate_keys;
mod ledger_edit_duplicate_other_names;
mod ledger_edit_feature_fields;
mod ledger_edit_preserves_content;
mod ledger_edit_validates_whole_array;
mod ledger_effort_model;
mod ledger_field_removal;
mod ledger_from_bytes;
mod ledger_kind;
mod ledger_load_paths;
mod ledger_location_dot_git_named;
mod ledger_location_error_paths;
mod ledger_location_inspect_error;
mod ledger_location_separate_git_dir;
mod ledger_lock;
mod ledger_malformed;
mod ledger_minimal_draft_valid;
mod ledger_parallelizable_field;
mod ledger_parse;
mod ledger_positional_entries;
mod ledger_reopen_features;
mod ledger_reopen_unfinished;
mod ledger_unknown_status;
mod ledger_whole_array_validation;
mod mcp_compat_fixtures;
mod model_profiles_config;
mod mvp11_end_to_end_demo;
mod promote;
mod quick_fix_extract;
mod quick_fix_flag;
mod redaction_long_keys;
mod reopen_finding;
mod resume_eligibility;
mod reviewer_config_strict_shapes;
mod run_eligibility;
mod run_group_order;
mod run_models;
mod settings_agent_profiles;
mod settings_concurrent_save;
mod settings_file_xdg;
mod settings_io_failures;
mod settings_machine_run_limits;
mod settings_respect_tdd_config_reviewer;
mod spec_file_choice_bounds;
mod spec_file_choices;
mod spec_file_picker;
mod validation_error_escapes_names;
