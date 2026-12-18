//! orq-orchestrator's integration tests, as modules of one test binary: every file under `tests/`
//! used to be its own binary, and sccache cannot cache a compile that links one, so one binary
//! instead of 120 is what keeps the build short and `target/` small (docs/test-speed.md, section 5).
//!
//! Eleven test files stay in the tests folder as their own binaries, because each sets an
//! environment variable in its own process (`std::env::set_var` / `remove_var`) and is safe only
//! while it is the one test file in its process. In one binary, under `cargo test`'s threads, they
//! would race with each other and with every other test that starts a child process or reads the
//! variable:
//! - discard_branch_inspected_before_removal.rs, discard_merge_check_git_fails.rs,
//!   discard_merge_check_rev_parse_fails.rs, discard_status_scans.rs,
//!   review_escalation_git_calls.rs and worktree_cleanup_ls_tree_fails.rs put a fake `git` first
//!   on `PATH` for the test's duration.
//! - notify.rs sets DBUS_SESSION_BUS_ADDRESS and secrets to check which variables a notifier keeps.
//! - push_stage.rs sets GIT_SSH_COMMAND to a fake ssh for the whole process.
//! - review_request.rs sets GH_TOKEN, GITHUB_TOKEN, GH_HOST and a secret to check what a review
//!   request's `gh` receives.
//! - start_limits.rs sets and removes ORQ_TEST_FREE_DISK_BYTES to fake a nearly full disk, which
//!   every other test that starts a run would see.
//! - worktree_step_env.rs sets CARGO_HOME to check that a gate step does not inherit it.
//!
//! The tests that rerun one of their own tests in a child of this binary name it by its module path
//! (`stopped_owner_ends_children::…`, `design_capture::…`, `terminal_handback::…`,
//! `run_settings::…`).

mod accept_environment;
mod accept_events;
mod accept_log;
mod accept_merge_local;
mod accept_run;
mod accept_run_tests_step;
mod ci_failing_job_logs;
mod ci_fix_loop;
mod ci_wait;
mod delivery_review;
mod delivery_review_post;
mod delivery_review_send_back;
mod design_benchmark;
mod design_capture;
mod design_fix_parts;
mod design_infer;
mod design_infer_viewports;
mod design_issue_needs_file;
mod design_loop;
mod design_package;
mod design_person_issues;
mod design_review;
mod design_review_baseline;
mod design_review_rules;
mod design_shared_package;
mod design_token_check;
mod design_tokens;
mod discard_run;
mod fix_features;
mod format_only_own_files;
mod gate_detection;
mod gate_failed_tests;
mod gate_fix_loop;
mod gate_stage;
mod handoff_prompt;
mod handoff_read;
mod implement_exit_marker;
mod implement_log_progress;
mod implement_outcome;
mod implement_stage;
mod interrupted_run;
mod kept_worktrees;
mod ledger_events;
mod local_files;
mod local_files_tdd_config;
mod machine_run_limit_store;
mod mcp_setup_paths;
mod merge_local;
mod orq_written_ownership;
mod plan_prompt_design;
mod private_settings_lock;
mod project_run_limit_store;
mod quick_fix_ci_watch;
mod quick_fix_gate;
mod quick_fix_landing;
mod quick_fix_pages;
mod quick_fix_review_rounds;
mod reap;
mod reap_databases;
mod reap_orphans;
mod rebase_conflict_fix;
mod rebase_onto_local_base;
mod rebase_stage;
mod report_evidence;
mod resume;
mod resume_after_escalation;
mod resume_answer_after_ci_failure;
mod resume_interrupted;
mod resume_later_run;
mod resume_review_left_open;
mod retention_facts;
mod retention_facts_single_run;
mod retention_facts_worktree_errors;
mod review_draft;
mod review_escalation;
mod review_escalation_open_round;
mod review_events;
mod review_observe;
mod review_observe_failures;
mod run_activity;
mod run_checkpoint_validity;
mod run_env_event;
mod run_group_store;
mod run_list;
mod run_merged_by_hand;
mod run_pane;
mod run_pause_boundary;
mod run_pause_checkpoint;
mod run_pause_request;
mod run_settings;
mod run_settings_design;
mod run_settings_env;
mod run_settings_tables;
mod run_status;
mod run_store;
mod session_allowlist_setting;
mod session_files;
mod session_permissions;
mod session_settings;
mod session_settings_mcpctl_names;
mod session_settings_scripts;
mod stop_run;
mod stopped_owner_ends_children;
mod target_push;
mod terminal_handback;
mod terminal_session;
mod test_database_drop;
mod test_failures;
mod worktree_cleanup;
mod worktree_databases;
mod worktree_setup;
