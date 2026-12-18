//! The orq-remote API, queue and server tests, as modules of one test binary: linking one binary
//! instead of one per file is what keeps an orq-remote sweep short.
//!
//! Four test files stay in the tests folder as their own binaries: project_run_queue.rs,
//! projects_machine_run_limit.rs, projects_run_limit.rs and queue_machine_run_limit.rs. Each has one
//! test that sets and removes ORQ_TEST_FREE_DISK_BYTES in its process to fake a nearly full disk;
//! that is safe only while it is the one test in its binary that touches the variable (its SAFETY
//! comment says so). In one binary, under `cargo test`'s threads, the four would race on it and every
//! other test that starts a run would see the faked disk.

// Shared helpers, declared once. `web_deps` and `web_push_session` stay in the tests folder because
// the web test binary and the four separate binaries use them too.
#[path = "../web_deps/mod.rs"]
mod web_deps;
#[path = "../web_push_session/mod.rs"]
mod web_push_session;

mod action_body_transport;
mod after_merge_cleanup;
mod after_merge_commands;
mod after_merge_release;
mod api_responses_redacted;
mod ask_orq_action_forms;
mod ask_orq_api;
mod ask_orq_explain_run;
mod ask_orq_permissions;
mod ask_orq_propose_ledger;
mod ask_orq_propose_mcp_sync;
mod ask_orq_propose_worktrees;
mod ask_orq_proposed_actions;
mod ask_orq_setup_server_tools;
mod ask_orq_storage_findings_tools;
mod ask_orq_todo_tools;
mod ask_orq_tools;
mod ask_orq_tools_menu;
mod authorization;
mod delivery_review_send_back;
mod design_package_upload;
mod draft_with_claude;
mod failed_run_merged_mr_lands;
mod passkey_server;
mod passkey_session;
mod passkey_token_policy;
mod plan_design_package;
mod project_discovery;
mod projects_accept_failed_tests;
mod projects_attention;
mod projects_audit;
mod projects_delivery_review;
mod projects_event_stream;
mod projects_feature_effort_model;
mod projects_feature_fields;
mod projects_feature_implementer;
mod projects_feature_kind;
mod projects_feature_promote;
mod projects_feature_quick_fix;
mod projects_feature_save;
mod projects_features;
mod projects_features_archive;
mod projects_group_run_start;
mod projects_kept_worktrees;
mod projects_launch_profiles;
mod projects_project_settings;
mod projects_project_settings_save;
mod projects_provider;
mod projects_push_target;
mod projects_resume_check;
mod projects_review_resolution;
mod projects_review_scope;
mod projects_reviews_query;
mod projects_route;
mod projects_run_accept;
mod projects_run_control;
mod projects_run_discard;
mod projects_run_failure_log;
mod projects_run_followups_drafted;
mod projects_run_format_reverted;
mod projects_run_gate_flaky;
mod projects_run_logs;
mod projects_run_merge_set_aside;
mod projects_run_model;
mod projects_run_start;
mod projects_run_start_options;
mod projects_run_start_warning;
mod projects_run_tasks_for_you;
mod projects_run_timeline;
mod projects_run_undeclared_files;
mod projects_runs;
mod projects_runs_query;
mod projects_session_allow_setting;
mod projects_settings;
mod projects_storage_cleanup;
mod projects_test_time_limit;
mod projects_todo;
mod queue_dependency_lands;
mod queue_paused_run_state;
mod queue_pulls_merged_target;
mod queue_run_actions;
mod queue_run_limit_race;
mod queue_start_race_limit;
mod queue_waits_for_review_merge;
mod quick_fix_ci;
mod quick_fix_drafting;
mod quick_fix_queue;
mod quick_fix_run_page;
mod release_on_merge;
mod removed_routes;
mod review_generated_at;
mod review_refresher;
mod review_stale_change;
mod serve_repairs_missing_reviews;
mod serve_upgrade_under_runs;
mod server;
