# Test speed

How long orq-cli's gate takes, and where the time goes. The gate is two commands:

```
cargo nextest run --workspace --no-fail-fast --no-tests=pass
cargo test --workspace --doc
```

Goal for the work that follows: the same tests with the same results, in a few minutes.

## Where these numbers come from

They were **not** measured by a dedicated run on a quiet machine. They are read from the log of a gate that orq ran
on 2026-12-10 for `web-split-queue-and-ask-pages` (`run-1796883792-1129981-1/gate.log` in orq's state folder), in which
every test passed. **The machine's load and CPU count were not recorded**, so treat the times as one ordinary gate run,
not as a quiet-machine baseline.

Some numbers are still missing (see [Not measured yet](#not-measured-yet)). `scripts/test-speed.sh` is meant to
produce them. None of its modes has been run on this project. `report` has been tried on small made-up files, `web`
against a fake harness, and `gate` against a fake cargo and on a tiny throwaway project; `sccache` has never been run.

```
scripts/test-speed.sh gate            # both gate commands, timed; per binary and the 50 slowest
scripts/test-speed.sh report <file>   # the same tables from a JUnit file or a gate.log
scripts/test-speed.sh web             # one web test: node start, jsdom + bundle, scenario
scripts/test-speed.sh sccache         # sccache statistics around a second worktree's build
```

## 1. Wall time

| step | time |
|---|---:|
| nextest: build, up to the first test | 4 min 20 s |
| nextest: test run | 820 s (13 min 40 s) |
| doc tests: build | under 1 s (nothing left to compile) |
| doc tests: run | 0 doc tests in each of the 8 library crates; wall time not logged |
| **total** | **about 18 min** |

5,784 tests ran in 536 test binaries; 5,784 passed, 8 were skipped, and the log shows no retried test.

A busier run shows how far this moves: in `run-1796857247-3522756-1` the build alone took 7 min 02 s, and the gate
passed its 1800 s limit with no failing test.

## 2. Test binaries

Test targets per crate, from `cargo metadata`. They add up to the 536 binaries of the run.

| crate | binaries | of which files under `tests/` |
|---|---:|---:|
| orq-core | 133 | 132 |
| orq-cli | 116 | 115 |
| orq-orchestrator | 115 | 114 |
| orq-features | 88 | 87 |
| orq-agents | 22 | 21 |
| orq-remote | 20 | 19 |
| orq-test-support | 18 | 17 |
| orq-git | 18 | 17 |
| orq-herdr | 6 | 5 |

Every one of them is linked separately in the build.

**Time and test count per binary are not here yet.** `report` on a gate log gives the count and summed time; only a
`gate` run (JUnit has start times) gives each binary's wall time too.

## 3. The 50 slowest tests

Picked out of the log by reading it, not by a parser, so run `report` on the log before relying on an exact rank.
Times are under the load of the other tests running beside them. The 50 add up to about 546 s of test time. The
slowest takes 42 s of an 820 s run, so no single test bounds the run.

"(name)" marks a cause guessed from the test's name; the others come from its code. "orq process" means the test
starts the built `orq` binary, often several times.

| # | s | binary | test | what makes it slow |
|---:|---:|---|---|---|
| 1 | 41.6 | orq-remote::api | queue_run_actions::a_failed_queued_accept_pauses_the_queue_before_anything_starts_fifty_times_in_a_row | repeats its scenario 50 times, polling with sleeps |
| 2 | 36.1 | orq-remote::api | projects_todo::a_value_over_a_limit_is_refused_with_the_reason_and_nothing_is_written | adds 499 items over HTTP to reach the 500-item limit |
| 3 | 34.9 | orq-cli::run_resume_answer_after_ci_failure | an_answered_resume_whose_ci_cannot_be_read_says_that_the_answer_reached_no_session | orq processes: a run to failed CI, then a resume |
| 4 | 31.8 | orq-cli::ci_fix_failure_log_has_job_logs | a_ci_that_passes_fetches_no_job_log | orq process: a whole run against a fake forge |
| 5 | 30.8 | orq-orchestrator::implement_exit_marker | tasks_repeated_across_many_sessions_are_listed_once_in_first_recorded_order | records 2,000 events one at a time |
| 6 | 16.9 | orq-test-support::sandboxed_orq | a_leaking_start_fails_even_when_the_checkout_is_inside_the_temp_dir | orq process |
| 7 | 16.0 | orq-remote::api | projects_event_stream::a_quiet_stream_sends_a_keepalive_line_and_then_the_next_event | server start, then waits for the keepalive line |
| 8 | 15.1 | orq-orchestrator::design_capture | a_browser_that_never_answers_blocks_soon_and_it_and_the_server_are_stopped | waits out the browser deadline (name) |
| 9 | 15.0 | orq-test-support::sandboxed_orq | a_leaking_start_fails_naming_the_real_folder_and_writes_nothing_there | orq process |
| 10 | 14.3 | orq-core::passkey_store | a_store_cannot_grow_past_the_size_it_can_be_read_back_at | adds 4 KB keys, up to 400, until the store reaches 1 MiB |
| 11 | 11.9 | orq-remote::web | web_push_dispatch::serve_pushes_its_restart_once_then_keeps_pushing_what_runs_record_until_its_rounds_stop | server start and push rounds (name) |
| 12 | 11.3 | orq-test-support::nextest_retries | a_test_that_fails_both_attempts_fails_the_run_after_exactly_two_attempts | runs nextest inside the test |
| 13 | 11.2 | orq-test-support::nextest_retries | orq_nextest_config_retries_a_failing_test_once_and_reports_it_flaky | runs nextest inside the test |
| 14 | 10.6 | orq-remote::web | web_push_dispatch::a_push_endpoint_that_hangs_does_not_delay_the_runs_events_and_is_given_up_after_ten_seconds | waits out a 10 s timeout |
| 15 | 10.5 | orq-cli::run_resume_side_effects | a_resume_for_the_web_while_herdr_is_running_runs_in_the_foreground_of_a_herdr_pane | orq processes (name) |
| 16 | 10.4 | orq-cli::feature_effort_flags | a_pi_model_is_refused_when_pi_cannot_list_its_models_and_nothing_is_written | one case is a fake `pi` that hangs until orq gives up |
| 17 | 10.1 | orq-git::fetch_times_out | test_a_limit_of_zero_or_nonsense_is_not_a_limit_that_cuts_the_fetch_short | five fetches through a fake ssh that sleeps 1 s |
| 18 | 10.1 | orq-cli::run_in_herdr | a_run_started_for_the_web_while_herdr_is_running_runs_in_the_foreground_of_a_herdr_pane | orq processes (name) |
| 19 | 10.0 | orq-core::review_inbox_latest | many_runs_each_show_their_newest_report_once_in_first_seen_order | saves 80 reports one at a time |
| 20 | 10.0 | orq-remote::web | web_long_words_layout::the_run_detail_page_and_each_of_its_confirms_fit_a_phone | starts headless Chromium for each page measured |
| 21 | 8.4 | orq-remote::web | web_push_dispatch::a_queue_pausing_on_a_failure_or_a_review_and_a_queue_running_out_each_send_one_push | server start and push rounds (name) |
| 22 | 7.8 | orq-test-support::sandboxed_orq | the_helper_keeps_orq_data_inside_the_temp_home | orq process (name) |
| 23 | 7.6 | orq-remote::web | web_ask_orq_layout::the_tools_menu_the_run_picker_and_an_action_form_fit_between_the_head_and_the_composer_and_scroll_inside | headless Chromium |
| 24 | 7.3 | orq-remote::api | projects_run_logs::a_log_over_the_read_cap_shows_its_readable_prefix_marked_truncated_with_secrets_and_odd_bytes_handled | a log larger than the read cap (name) |
| 25 | 7.2 | orq-orchestrator::implement_log_progress | output_from_a_descendant_that_escaped_the_session_is_not_written_after_the_stage_ends | fixed 5 s sleep |
| 26 | 7.1 | orq-remote::web | web_report_detail::only_a_safe_https_link_is_offered_and_it_opens_without_opener_or_referrer | not obvious |
| 27 | 7.1 | orq-cli::run_interactive_terminal | the_terminal_driver_fails_and_ends_orq_when_orq_has_not_exited_by_its_deadline | orq process, waits out a deadline (name) |
| 28 | 6.9 | orq-remote::ask_orq_tools | reviews_waiting_lists_every_waiting_review_however_many_and_no_finished_one | seeds many reviews (name) |
| 29 | 6.8 | orq-orchestrator::implement_exit_marker | terminal_session_descendants_do_not_outlive_a_closed_or_exited_session | two fixed 3 s sleeps |
| 30 | 6.8 | orq-remote::web | web_push_dispatch::a_review_that_is_ready_or_stale_after_a_push_and_an_mr_merged_each_send_their_kind_once | server start and push rounds (name) |
| 31 | 6.7 | orq-core::todo_store | the_list_holds_at_most_500_items | adds 500 items one at a time |
| 32 | 6.6 | orq-cli::run_resume_answer_after_ci_failure | a_run_that_ended_with_ci_still_failing_resumed_with_an_answer_starts_a_ci_fix_session_whose_failure_log_starts_with_the_answer | orq processes (name) |
| 33 | 6.4 | orq-cli::mvp2_acceptance | a_green_pipeline_on_gitlab_ends_at_review_ready_and_a_red_one_fails_the_run | orq processes: two runs (name) |
| 34 | 6.3 | orq-orchestrator::run_store | a_duplicate_release_never_frees_the_next_owners_lock | 200 rounds of racing threads |
| 35 | 6.2 | orq-cli::run_resume_answer_after_ci_failure | the_answered_resume_has_a_fresh_set_of_fix_attempts_and_each_fix_session_gets_the_answer | orq processes (name) |
| 36 | 6.1 | orq-cli::run_interactive_terminal | a_red_ci_opens_its_fix_session_on_the_terminal_then_pushes_the_fix_and_waits_again | orq processes (name) |
| 37 | 6.0 | orq-cli::run_resume_answer_after_ci_failure | the_same_run_resumed_without_an_answer_goes_on_as_before_with_no_answer_in_a_failure_log | orq processes (name) |
| 38 | 6.0 | orq-cli::run_command | claude_push_stays_off_when_turned_off_or_remote_control_is_off_and_follows_notify_on | orq processes (name) |
| 39 | 5.9 | orq-remote::web | web_run_timeline::a_run_page_shows_its_delivery_mode_and_a_delivered_runs_ending | not obvious |
| 40 | 5.5 | orq-remote::web | web_untrusted_text::a_review_report_is_literal_and_only_plain_https_links_are_offered | not obvious |
| 41 | 5.5 | orq-remote::web | web_queue_actions_design::a_resume_the_server_refuses_or_never_answers_keeps_the_queue_paused_and_asks_again_on_retry | not obvious |
| 42 | 5.5 | orq-remote::api | ask_orq_api::the_stream_sends_a_chats_items_as_the_reply_is_written_and_only_to_a_passkey_session | server start, streamed reply (name) |
| 43 | 5.4 | orq-remote::web | web_push_dispatch::many_pushes_to_a_hanging_endpoint_wait_on_a_few_sends_at_a_time_and_a_burst_to_a_healthy_one_all_arrive | waits on a hanging endpoint (name) |
| 44 | 5.3 | orq-cli::run_refuses_frontend_without_design | a_pi_listing_that_never_ends_is_bounded_and_refused | fake `pi` sleeps; waits out orq's timeout |
| 45 | 5.2 | orq-remote::web | web_project_settings_design_agents::a_pi_that_hangs_says_too_much_or_fails_after_a_good_table_is_refused_in_bounded_time_and_nothing_is_saved | waits out a `pi` timeout (name) |
| 46 | 5.2 | orq-remote::web | web_project_settings_design_agents::a_pi_whose_descendant_keeps_its_output_open_is_given_up_on_and_the_descendant_is_stopped | waits out a `pi` timeout (name) |
| 47 | 5.2 | orq-cli::run_interactive_terminal | a_red_gate_opens_its_fix_session_on_the_terminal_and_closes_it_when_the_session_says_it_is_done | orq processes (name) |
| 48 | 5.1 | orq-cli::feature_effort_model | with_a_pi_implementer_a_run_is_refused_before_any_session_when_pi_cannot_list_its_models | one case is a fake `pi` that hangs until orq gives up |
| 49 | 5.1 | orq-features::archive | archiving_waits_for_the_ledger_lock_and_writes_nothing_when_it_stays_held | waits out the lock timeout (name) |
| 50 | 5.1 | orq-remote::api | action_body_transport::a_body_that_never_finishes_arriving_is_refused_after_a_short_deadline | waits out the request deadline (name) |

## 4. Web tests

`crates/orq-remote/tests/web/` holds 195 files with 1,338 `#[test]` lines (found with `git grep`), all in the one
binary `orq-remote::web`. A page test starts `node tests/web_react_harness.mjs` once per scenario. What that process
does, from its code:

1. starts node,
2. loads jsdom and builds a page,
3. evaluates the whole bundle, `web/app.react.js` (618 KB),
4. runs the scenario, waiting a fixed 10 × 5 ms after the page loads and again after every step, so at least 50 ms
   each time.

In the part of the log that was sampled, page tests mostly took 0.5 to 2.9 s each, and tests in the same binary that
only call the server took 0.06 to 0.18 s.

**The split between node start, jsdom plus bundle, and the scenario has not been measured.**
`scripts/test-speed.sh web` takes the median of repeated runs of the real harness on a scenario with one reply and no
steps. It marks the phases on node's own clock: "node start" ends where the harness is about to load, "jsdom and
bundle" ends when the bundle has been evaluated (the harness's setup of the page is in it), and "scenario" ends when
the process exits (the first render and the fixed waits are in it). The whole process is also timed from outside.

## 5. Build

| question | answer |
|---|---|
| debug settings | `debug = "line-tables-only"` for workspace crates, `debug = false` for dependencies (`Cargo.toml`, and again in `~/.cargo/config.toml`) |
| compiler cache and linker | `sccache` as `rustc-wrapper`, `mold` as linker on aarch64 (`~/.cargo/config.toml`) |
| incremental builds | off in the run that wrote this page: its shell had `CARGO_INCREMENTAL=0` and `target/debug/incremental` stayed empty. No setting in the repository sets it, and it was not read from inside a gate. |
| size of `target/` | 9.5 GB after `cargo build --workspace --tests` in a fresh run worktree. This is **not** the size after a gate. |
| sccache hits across two worktrees | **not measured** |

## Not measured yet

- A gate run on a quiet machine, with its load written down.
- Per binary: test count, summed time and wall time.
- The split of one web test's time.
- sccache statistics before and after a second worktree's build.
- The size of `target/` after a gate.

On a quiet machine, with `cargo-nextest`, `python3` and `npm ci` done in `crates/orq-remote/web-src`:

```
scripts/test-speed.sh gate
scripts/test-speed.sh web
scripts/test-speed.sh sccache
```
