//! orq-cli's integration tests, as modules of one test binary: every file under `tests/` used to be
//! its own binary, each linking the whole workspace, and sccache cannot cache a compile that links
//! one, so one binary instead of 119 is what keeps the build short and `target/` small
//! (docs/test-speed.md, section 5).
//!
//! No file stays its own binary: none sets or removes an environment variable in its own process
//! (the few that need one set it on a child `Command`, or a `pre_exec` in the child), none installs
//! a `#[global_allocator]`, and none depends on being alone in its process. A file that does must
//! stay directly under `tests/`, be named here with its reason, and be listed in
//! crates/orq-test-support/tests/one_test_binary_per_crate.rs. `CARGO_BIN_EXE_orq` is set by cargo
//! for every integration test of this package, so `orq_test_support::orq_binary()` works here.
//! The two tests that rerun themselves in a child of this binary with variables set
//! (`in_own_process_with_env`) name themselves by module path: `feature_effort_model::…` and
//! `run_delivery_mode::…`.

mod capability_missing_skipped_with_event;
mod chore_kind_run;
mod ci_fix_failure_log_has_job_logs;
mod delivery_review_send_back;
mod delivery_review_stage;
mod design_benchmark_cli;
mod design_group_member_gate;
mod design_group_run;
mod design_preparer_finds_existing_assets;
mod design_review_cli;
mod design_review_in_session;
mod doctor_herdr;
mod doctor_herdr_version;
mod doctor_herdr_version_bounded;
mod doctor_herdr_version_timeout;
mod feature_add;
mod feature_edit;
mod feature_effort_flags;
mod feature_effort_model;
mod feature_kind;
mod feature_quick_fix;
mod feature_set_status;
mod features_archive;
mod features_list;
mod fix_session_logs_in_worktree;
mod frontend_run_steps;
mod gate_fix_reruns_failing_tests;
mod group_awaiting_delivery;
mod group_member_dependencies;
mod group_resume_keeps_completed;
mod handoff_record_written;
mod implementer_handoff_claude_to_pi;
mod implementer_handoff_pi_to_claude;
mod investigate_kind_run;
mod machine_run_limit;
mod models_command;
mod models_machine_defaults;
mod models_project_agents;
mod mvp2_acceptance;
mod mvp3_acceptance;
mod orq_remote_passkey;
mod orq_serve;
mod orq_serve_loopback_token;
mod project_inspect;
mod project_inspect_precedence;
mod project_new;
mod project_setup;
mod project_setup_check;
mod project_setup_lock_rollback;
mod project_setup_mcpctl_output;
mod project_setup_new_file_modes;
mod push_cli;
mod quick_fix_run;
mod quick_fix_screenshots;
mod reap_command;
mod rebase_conflict_resume;
mod rebase_conflict_session;
mod remote_docs;
mod remote_serve;
mod removed_parts;
mod resume_command;
mod resumed_tdd_state;
mod review_build_permalinks;
mod review_build_risks;
mod review_build_summary;
mod review_refresh_cli;
mod review_report_cli;
mod review_report_index_failure;
mod review_report_pair_consistency;
mod review_report_storage_failures;
mod review_resolution_cli;
mod run_active_limit;
mod run_branch_prefix;
mod run_check_flag;
mod run_command;
mod run_compact_window;
mod run_credits_own_features;
mod run_delivery_mode;
mod run_discard_command;
mod run_env_table;
mod run_escalated_review;
mod run_group_flag;
mod run_in_herdr;
mod run_interactive_terminal;
mod run_merged_by_hand;
mod run_model_option;
mod run_model_switch_applied_on_resume;
mod run_model_switch_request;
mod run_needs_input;
mod run_pause_command;
mod run_project_agents;
mod run_queue_cli;
mod run_refuses_frontend_without_design;
mod run_reopens_feature;
mod run_resume_agent_marked_feature;
mod run_resume_answer_after_ci_failure;
mod run_resume_design_issues;
mod run_resume_paused_command;
mod run_resume_side_effects;
mod run_reviewer_switch_between_harnesses;
mod run_stop_command;
mod run_stop_ends_children;
mod run_verify_keeps_in_progress;
mod runs_command;
mod serve_install;
mod serve_restart_idle;
mod session_added_features;
mod snapshots_cli;
mod storage_cli;
mod storage_maintenance;
mod switch_never_shares_session_ids;
mod tdd_edit_guard;
mod ui_command_retired;
mod unattended_queue_run;
mod undeclared_file_changes;
mod unrelated_failure_rerun;
mod version;
mod workspace_build_profile;
mod worktree_cli;
mod worktree_database_env;
mod worktree_local_files_run;
