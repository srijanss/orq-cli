//! Stage logic for a pipeline run: what each stage decides and does, kept
//! apart from the CLI and the popup that drive it.

mod accept;
mod checkpoint;
mod child_groups;
mod ci_fix;
mod ci_wait;
mod cleanup;
mod conflict_fix;
mod delivery_review;
mod delivery_review_post;
mod delivery_send_back;
mod design_benchmark;
mod design_capture;
mod design_infer;
mod design_loop;
mod design_package;
mod design_review;
mod design_tokens;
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
mod pane;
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
mod run_list;
mod run_settings;
mod run_status;
mod session_files;
mod session_references;
mod session_settings;
mod session_usage;
mod setup;
mod start_limits;
mod stop;
mod store;
mod target_push;
mod tdd_edit_guard;
mod terminal_session;
mod test_failures;
mod worktree_databases;

pub use accept::{
    accept_check, accept_run, accept_run_by, accept_run_delivering, drop_quick_fix,
    fail_interrupted_accept, merge_accepted_check, merge_accepted_run, merge_after_accept_pending,
    merge_held_check, merge_held_run, merge_quick_fix_check, merge_quick_fix_run,
    quick_fix_merge_refusal, quick_fix_ready, review_url, run_steps, run_steps_with_env,
    run_worktree_tests, CompleteFeatures, ReopenFeatures, ACCEPT_INTERRUPTED, QUICK_FIX_READY,
};
pub use checkpoint::{
    carry_conflict, latest_checkpoint, pause_at_boundary, record_checkpoint,
    record_rebase_finished_by_hand, validate_checkpoint, Checkpoint,
};
pub use child_groups::end_children_with_this_process;
pub use ci_fix::{
    failing_job_logs, run_ci_fix_loop, CiFixConfig, CiFixOutcome, CiFixSteps, FailingJobLogs,
};
pub use ci_wait::{
    check_ci_syntax, ci_files_changed, push_and_watch_quick_fix_ci, quick_fix_changed_files,
    quick_fix_ci_check, quick_fix_ci_merge_refusal, quick_fix_ci_pushed_other_head,
    quick_fix_ci_state, retry_ci, wait_for_ci, wait_for_ci_logged, CiOutcome, CiWaitConfig,
    QuickFixCi, QUICK_FIX_CI_FINISHED, QUICK_FIX_CI_STARTED,
};
pub use cleanup::{cleanup_worktree, CleanupOutcome};
pub use conflict_fix::{conflict_fix_task, fix_rebase_conflicts, ConflictFixOutcome};
pub use delivery_review::{
    held_by_delivery_review, run_delivery_review, stored_delivery_review, AgentDeliveryReviewer,
    DeliveryReview, DeliveryReviewOutcome, DeliveryReviewRequest, DeliveryReviewer, ReviewerAnswer,
    DELIVERY_REVIEW_FILE, DELIVERY_REVIEW_STAGE,
};
pub use delivery_review_post::post_delivery_review;
pub use delivery_send_back::{
    cancel_send_back, ready_for_review, send_back_delivery_review, sent_back_before,
    sent_back_since_ending, SEND_BACK_LIMIT,
};
pub use design_benchmark::{
    run_design_benchmark, Agreement, BenchmarkTotals, CaseResult, DesignBenchmarkOutcome,
    DesignBenchmarkRun, RepeatResult,
};
pub use design_capture::{
    capture_design, capture_quick_fix_pages, capture_viewports, design_routes, find_chromium_in,
    named_pages, CaptureOutcome, CaptureRecord, CaptureRun, CaptureViewport, NamedPages,
    PageCapture, QuickFixPage, QuickFixPagesRun, QuickFixScreenshots, QuickFixShot,
    QUICK_FIX_PAGES_DIR,
};
pub use design_infer::{
    prepare_design, AgentPreparer, DesignPrepareOutcome, DesignPreparer, InferenceLabel,
    InferredValue, PrepareAnswer, PrepareConflict, PrepareRequest, PreparedDesign, PreparedFile,
    PreparerNeed,
};
pub use design_loop::{
    carry_design, check_design_person_issues, design_code_review_task, design_fix_task,
    design_round_label, design_run_viewports, design_scope_note, plan_correction_parts,
    plan_correction_parts_noted, record_design_package, record_design_person_issues,
    run_design_code_review, run_design_correction, run_design_correction_part, run_design_group,
    run_design_group_review, run_design_loop, run_design_loop_member, CorrectionOutcome,
    CorrectionPart, DesignGroupMember, DesignGroupSteps, DesignGroupStop, DesignLoopOutcome,
    DesignLoopSteps, MemberAt, Refreeze, DESIGN_CODE_REVIEW_STAGE, DESIGN_FIX_STAGE,
    DESIGN_FIX_TASK_LIMIT, DESIGN_PACKAGE_STAGE, DESIGN_REVIEW_STAGE, GROUP_CODE_REVIEW_STAGE,
    GROUP_DESIGN_CODE_REVIEW_STAGE,
};
pub use design_package::{
    design_components, design_scope, frozen_design_scope, member_design_logs,
    refreeze_design_package, refreeze_design_package_scoped, resume_design_package,
    resume_design_package_scoped, start_design_package, start_design_package_scoped,
    AssignedViewport, DesignFilesNeeded, DesignManifest, DesignPackageOutcome, DesignPackageRun,
    DesignScope, ManifestFile, MissingPieces, NeededFile, PackageLimits,
};
pub use design_review::{
    drop_refused_needs, person_issues, review_design, review_design_with_baseline,
    review_design_with_person, CheckStatus, DesignAgent, DesignBaseline, DesignReview,
    DesignReviewOutcome, DesignReviewRun, DesignVerdict, IssueBasis, IssueNeeds, IssueStatus,
    PersonGrant, ReviewCheck, ReviewIssue, Severity,
};
pub use design_tokens::{
    apply_token_issues, check_design_tokens, normalize_token_value, parse_token_rules,
    parse_tokens_css, parse_tokens_json, token_rule_selectors, DesignTokens, Rgba, RuleResult,
    RuleStatus, TokenBinding, TokenCheck, TokenCheckStatus, TokenRule, TokenValue, TokenWarning,
};
pub use discard::{
    discard_preview, discard_run, discard_run_before_remove, discard_run_then,
    features_finished_elsewhere, features_no_later_run_took, DeletedBranch, DiscardOutcome,
};
pub use fix_features::{carry_fix_features, fix_features, record_fix_features_added};
pub use format_revert::{undo_formatting_outside, FORMAT_REVERTED, FORMAT_REVERT_MESSAGE};
pub use gate::{
    choose_gate, choose_gate_scoped, choose_gate_with, choose_quick_fix_gate, scoped_test_apps,
    Gate, GateError, GateOptions,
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
    followups_drafted, left_for_later, run_implement_stage, tasks_for_you, ImplementOutcome,
    ImplementSession, LeftForLater,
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
    record_input_given, record_needs_input, record_prompt_submitted, NeedsInput,
};
pub use notify::{
    notification_message, review_ready_message, send_notification, send_notification_with,
    wants_notification,
};
pub use orq_written::{limit_review_rounds, record_orq_written, release_review_round_limit};
pub use outcome::{check_implement_outcome, record_implement_unfinished, ImplementCheck};
pub use pane::{record_pane, run_pane, PaneRef};
pub use push_stage::{push_run_branch, push_run_branch_with, PushOutcome, RetryPolicy};
pub use reap::{
    plan_orphans, plan_reap, reap_orphan_ref, reap_run, reap_run_databases, Orphans, ReapItem,
    ReapVerdict,
};
pub use rebase::{private_ref_name, rebase_onto_commit, rebase_onto_target, RebaseOutcome};
pub use report_evidence::{recorded_evidence, RecordedEvidence};
pub use resume::{
    active_runs, carry_rebase, check_answer_reaches_session, check_group_resume,
    check_group_resume_fixing, check_group_resume_reviewing_again,
    check_group_resume_with_design_issues, design_review_stopped, holds_run_slot, later_run_of,
    newest_run_of, newest_runs_of, plan_group_resume, plan_group_resume_fixing,
    plan_group_resume_reviewing_again, plan_group_resume_with, plan_resume, rebased_onto,
    record_group, record_inherited_implement, resumable_members, resume_check, resume_takes_a_slot,
    run_members, supersede_resumed, supersede_resumed_answered, supersede_resumed_with_session,
    ResumePlan, DESIGN_STOPPED_REASON,
};
pub use retention_facts::{collect_run_facts, collect_run_facts_for, parse_rfc3339};
pub use review_draft::{
    draft_review_description, issue_number, link_issue, plan_agent_args, plan_marker, plan_prompt,
    record_plan_event, run_plan, DraftSession, DraftSource, PlanIdea, PlanMarker, ReviewDraft,
    DEFAULT_DRAFT_PROMPT, PLAN_ENDING, PLAN_MARKER, PLAN_STAGE, PLAN_TIMEOUT, PLAN_TOOLS,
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
    activity_line, newest_log_tail, run_activity, step_lines, test_progress, test_total_line,
    LogTail, RunActivity, TestProgress,
};
pub use run_list::{
    list_runs, list_runs_report, mark_merged_runs, was_unattended, work_is_on_target, RunList,
    RunListing, UNATTENDED_EVENT,
};
pub use run_settings::{
    load_run_settings, lock_private_settings, model as checked_model, private_settings_waiters,
    restore_private_settings, save_design_review_setting, save_mcp_servers_setting,
    save_session_allow_setting, session_allow_refusal, session_allow_rule, DesignMode,
    DesignReviewBy, DesignSettings, PrivateSettingsLock, RunSettings, SettingsError, Viewport,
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
pub use session_usage::{remember_transcript, usage_from_result, ModelUsage, SessionUsage};
pub use setup::{plan_setup, run_setup, run_setup_with_env, SetupError, SetupFailure, SetupPlan};
pub use start_limits::{
    disk_refusal, free_disk, limit_refusal, machine_disk_refusal, machine_limit_refusal,
    record_limit_refusal, recorded_limit_refusal, worktrees_free_disk, FreeDisk, LimitRefusal,
    RunLimit, LIMIT_REFUSAL_FILE,
};
pub use stop::{
    owner_state, owner_state_in, run_ending_lock, stop_run, terminate_process, OwnerState,
};
pub use store::{
    feature_id, is_quick_fix_run, quick_fix_ids, quick_fix_lane, Claim, DiscardedRun, Event,
    LaneRun, RoleProfile, RunLimits, RunRecord, RunStore, StoreError,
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
    derive_worktree_databases, derive_worktree_databases_with, drop_baseline_databases,
    drop_test_databases, drop_test_databases_within, WorktreeDatabases,
};
