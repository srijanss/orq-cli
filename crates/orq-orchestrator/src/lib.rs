//! Stage logic for a pipeline run: what each stage decides and does, kept
//! apart from the CLI and the popup that drive it.

mod accept;
mod acp_commands;
mod acp_hooks;
mod acp_rules;
mod acp_servers;
mod acp_session;
mod agent_home;
mod agy_lock;
mod agy_project;
mod agy_review;
mod backup_reviewer;
mod checkpoint;
mod child_groups;
mod ci_fix;
mod ci_wait;
mod cleanup;
mod conflict_fix;
mod delivery_review;
mod delivery_review_post;
mod delivery_send_back;
mod discard;
mod fix_features;
mod format_revert;
mod gate;
mod gate_fix;
mod gate_stage;
mod handoff;
mod implement;
mod interrupted;
mod kept_worktrees;
mod launch;
mod ledger_events;
mod local_files;
mod mcp_setup;
mod merge_local;
mod needs_input;
mod notify;
mod orq_written;
mod outcome;
mod push_stage;
mod reap;
mod rebase;
mod report_evidence;
mod resume;
mod retention_facts;
mod review_draft;
mod review_escalation;
mod review_events;
mod review_observe;
mod review_request;
mod run_activity;
mod run_advice;
mod run_list;
mod run_settings;
mod run_status;
mod session_files;
mod session_references;
mod session_settings;
mod settled_findings;
mod setup;
mod start_limits;
mod stop;
mod stopped_run;
mod store;
mod target_push;
mod tdd_edit_guard;
mod terminal_session;
mod test_failures;
mod worktree_databases;

pub use accept::{
    accept_check, accept_run, accept_run_by, accept_run_delivering, fail_interrupted_accept,
    merge_accepted_check, merge_accepted_run, merge_after_accept_pending, review_url, run_steps,
    run_steps_with_env, run_worktree_tests, CompleteFeatures, ACCEPT_INTERRUPTED,
};
pub use agy_lock::{probe_agy_lock, AGY_LOCK_PROBE};
pub use agy_review::{agy_models, check_agy, AgyDeliveryReviewer};
pub use backup_reviewer::{DeliveryAgents, LostAccess, NamedReviewer, ReviewFailure};
pub use checkpoint::{
    carry_conflict, latest_checkpoint, pause_at_boundary, record_checkpoint,
    record_rebase_finished_by_hand, validate_checkpoint, Checkpoint,
};
pub use child_groups::end_children_with_this_process;
pub use ci_fix::{
    failing_job_logs, run_ci_fix_loop, CiFixConfig, CiFixOutcome, CiFixSteps, FailingJobLogs,
};
pub use ci_wait::{retry_ci, wait_for_ci, wait_for_ci_logged, CiOutcome, CiWaitConfig};
pub use cleanup::{cleanup_worktree, CleanupOutcome};
pub use conflict_fix::{conflict_fix_task, fix_rebase_conflicts, ConflictFixOutcome};
pub use delivery_review::{
    delivery_review_files, fix_now_findings, run_delivery_review, stored_delivery_review,
    AgentDeliveryReviewer, DeliveryReview, DeliveryReviewOutcome, DeliveryReviewRequest,
    DeliveryReviewer, ReviewerAgent, ReviewerAnswer, DELIVERY_REVIEW_FILE, DELIVERY_REVIEW_STAGE,
};
pub use delivery_review_post::post_delivery_review;
pub use delivery_send_back::{
    cancel_send_back, merged_with_review, ready_for_review, send_back_delivery_review,
    sent_back_before, sent_back_by_orq, sent_back_since_ending, SEND_BACK_LIMIT,
};
pub use discard::{
    discard_preview, discard_run, discard_run_before_remove, discard_run_then,
    features_finished_elsewhere, features_no_later_run_took, DeletedBranch, DiscardOutcome,
};
pub use fix_features::{carry_fix_features, fix_features, record_fix_features_added};
pub use format_revert::{undo_formatting_outside, FORMAT_REVERTED, FORMAT_REVERT_MESSAGE};
pub use gate::{
    choose_gate, choose_gate_scoped, choose_gate_with, scoped_test_apps, Gate, GateError,
    GateOptions,
};
pub use gate_fix::{
    rerun_gate, rerun_gate_scoped, run_gate_with_fixes, run_gate_with_fixes_env,
    run_gate_with_fixes_scoped, run_gate_with_fixes_then, FixSessionSpec, GateFixOutcome,
    UNRELATED_FAILURE_FILE,
};
pub use gate_stage::{
    run_gate_stage, run_gate_stage_with_env, run_gate_stage_with_limit, GateOutcome, GateScope,
};
pub use handoff::{
    handoff_prompt, read_handoff, write_handoff, DiffFile, GateResult, Handoff, HandoffDiff,
    PlanItem, HANDOFF_FILE,
};
pub use implement::{
    left_for_later, run_implement_stage, run_implement_stage_within, tasks_for_you,
    ImplementOutcome, ImplementSession, LeftForLater, WorkingTime,
};
pub use interrupted::{
    owner_is_alive_in, process_is_alive, process_is_alive_in, process_start_ticks_in,
    reconcile_interrupted,
};
pub use kept_worktrees::{
    delete_kept_worktree, list_kept_worktrees, ChangeKind, ChangedFile, DeleteRefusal,
    DeletedWorktree, KeptWorktree, RunIndex,
};
pub use launch::{
    record_launch, record_owner, record_resumed_launch, record_upgraded_under_runs,
    RESUME_ANSWER_LOG,
};
pub use ledger_events::record_ledger_features;
pub use local_files::{
    carry_local_files, test_time_limit_seconds, LocalFiles, DEFAULT_TEST_TIME_LIMIT_SECONDS,
};
pub use mcp_setup::{
    run_mcp_setup, McpServerVersion, McpSetupReport, McpSetupRequest, McpTimeouts,
};
pub use merge_local::{
    land_on_target, land_on_target_reviewed, merge_into_base, merge_setting_aside,
    remove_merged_run, waiting_on_dirty_checkout, Landing, MergeOutcome, SetAsideOutcome,
    MERGE_LOCAL_RETRIES,
};
pub use needs_input::{
    parse_needs_input, parse_waiting, prompt_was_submitted, question_was_answered,
    record_input_given, record_needs_input, record_prompt_submitted, unanswered_need, NeedsInput,
};
pub use notify::{
    notification_message, review_ready_message, send_notification, send_notification_with,
    wants_notification,
};
pub use orq_written::{limit_review_rounds, record_orq_written, release_review_round_limit};
pub use outcome::{check_implement_outcome, record_implement_unfinished, ImplementCheck};
pub use push_stage::{push_run_branch, push_run_branch_with, PushOutcome, RetryPolicy};
pub use reap::{
    plan_orphans, plan_reap, reap_orphan_ref, reap_run, reap_run_databases, Orphans, ReapItem,
    ReapVerdict,
};
pub use rebase::{private_ref_name, rebase_onto_commit, rebase_onto_target, RebaseOutcome};
pub use report_evidence::{recorded_evidence, RecordedEvidence};
pub use resume::{
    active_runs, carry_rebase, check_answer_reaches_session, check_group_resume,
    check_group_resume_fixing, check_group_resume_reviewing_again, holds_run_slot, later_run_of,
    newest_run_of, newest_runs_of, plan_group_resume, plan_group_resume_fixing,
    plan_group_resume_reviewing_again, plan_group_resume_with, plan_resume, rebased_onto,
    record_group, record_inherited_implement, resumable_members, resume_check, resume_takes_a_slot,
    run_members, supersede_resumed, supersede_resumed_answered, supersede_resumed_with_session,
    ResumePlan,
};
pub use retention_facts::{collect_run_facts, collect_run_facts_for, parse_rfc3339};
pub use review_draft::{
    describe_from_commits, draft_review_description, issue_number, link_issue, plan_agent_args,
    plan_marker, plan_prompt, record_plan_event, run_plan, DraftSession, DraftSource, PlanIdea,
    PlanMarker, ReviewDraft, DEFAULT_DRAFT_PROMPT, PLAN_ENDING, PLAN_MARKER, PLAN_STAGE,
    PLAN_TIMEOUT, PLAN_TOOLS,
};
pub use review_escalation::{
    escalated_review, last_review, review_left_open, EscalatedFinding, EscalatedReview,
    UnreviewedCommit,
};
pub use review_events::{created_reviews, local_merges, record_review_action};
pub use review_observe::{observe_review, Observed};
pub use review_request::{
    create_review_request, create_review_request_with, recorded_review, resolve_repository_url,
    ReviewPeople, ReviewRef, ReviewRequestOutcome,
};
pub use run_activity::{
    activity_line, expected_to_move, newest_log_tail, run_activity, step_lines, test_progress,
    test_total_line, LogTail, RunActivity, TestProgress,
};
pub use run_advice::{advise_next, request_advice, run_advice, AdviceBrief, Adviser};
pub use run_list::{
    list_runs, list_runs_report, mark_merged_runs, work_is_on_target, RunList, RunListing,
};
pub use run_settings::{
    load_run_settings, lock_private_settings, model as checked_model, private_settings_waiters,
    restore_private_settings, save_mcp_servers_setting, save_session_allow_setting,
    session_allow_refusal, session_allow_rule, PrivateSettingsLock, RunSettings, SettingsError,
};
pub use run_status::{
    record_capability_skipped, record_mcp_setup, record_model_switched, record_run_completed,
    request_model_switch, request_pause, summarize_live_run, summarize_run, summarize_run_with,
    AcceptFailure, RunPhase, RunSummary,
};
pub use session_files::{
    copy_session_files, finish_session_files, remove_session_files, SESSION_FILES_DIR,
};
pub use session_references::{
    carry_session_references, resumable_session, session_references, SessionReference,
};
pub use session_settings::{
    allows_command, exclude_worktrees_dir, prepare_mcp_servers, prepare_project_mcp,
    record_env_settings, record_session_settings, refresh_run_permissions,
    refresh_run_permissions_with_session, remove_needs_input_hook, setup_mcp_servers,
    write_needs_input_hook, write_run_permissions, write_session_settings,
    write_tdd_edit_guard_hook, RunPermissions,
};
pub use settled_findings::{record_settled_findings, settled_reopened_features};
pub use setup::{plan_setup, run_setup, run_setup_with_env, SetupError, SetupFailure, SetupPlan};
pub use start_limits::{
    disk_refusal, free_disk, limit_refusal, machine_disk_refusal, machine_limit_refusal,
    record_limit_refusal, recorded_limit_refusal, worktrees_free_disk, FreeDisk, LimitRefusal,
    RunLimit, LIMIT_REFUSAL_FILE,
};
pub use stop::{
    owner_state, owner_state_in, run_ending_lock, stop_run, terminate_process, OwnerState,
};
pub use stopped_run::{
    auto_resumes, claim_resume, claim_send_back, held_stop, held_stops, hold_stop, is_finished,
    leave_stopped, owner_resumes, record_auto_resume_failed, record_auto_resumed, release_stop,
    resuming_by_itself, stopped_run_step, withhold_stop, AutoResume, HeldStop, StopLook, StopStep,
    LEFT_FOR_REVIEW, LEFT_STOPPED,
};
pub use store::{
    feature_id, Claim, Event, FrozenSettings, RoleProfile, RunLimits, RunRecord, RunStore,
    StoreError,
};
pub use target_push::{
    push_target, target_push_state, PushCommit, TargetPush, TargetPushOutcome, TargetPushState,
    TARGET_FETCH_LIMIT,
};
pub use tdd_edit_guard::{
    decide_edit, deny_output, edits_refused_summary, note_edits_unchecked, record_edit_refused,
    EditDecision,
};
pub use terminal_session::run_in_terminal;
pub use test_failures::{find_test_failures, FailedTest, TestFailures};
pub use worktree_databases::{
    derive_worktree_databases, derive_worktree_databases_with, drop_test_databases,
    drop_test_databases_within, WorktreeDatabases,
};
